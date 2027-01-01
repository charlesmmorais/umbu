//! Roda uma carga, corta a energia e compara o banco com um modelo.

use crate::midia::{Config, Midia, Tipo};
use crate::motor::*;
use crate::sorte::Sorte;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Defeito {
    /// Voltou a um commit antigo: perdeu transação confirmada.
    Perda,
    /// Conteúdo que nunca existiu: transação pela metade ou dado errado.
    Mistura,
    /// O banco não abre ou não lê depois do corte.
    NaoAbre,
    /// Dois boots seguidos, sem gravações no meio, mostram conteúdos diferentes.
    Instavel,
    /// Uma gravação normal falhou, sem corte.
    ErroEmUso,
    Panico,
}

#[derive(Clone, Debug)]
pub struct Achado {
    pub defeito: Defeito,
    pub detalhe: String,
    pub caso: String,
}

#[derive(Default, Debug)]
pub struct Resultado {
    pub casos: u64,
    pub cortes: u64,
    pub defeitos: BTreeMap<Defeito, u64>,
    pub exemplos: BTreeMap<Defeito, Achado>,
}

impl Resultado {
    pub fn aprovado(&self) -> bool {
        self.defeitos.is_empty()
    }
}

pub fn universo() -> Vec<Chave> {
    let mut u = vec![];
    for i in 0..12 {
        u.push(format!("1/{i:02}").into_bytes());
    }
    for a in 0..4 {
        for b in 0..4 {
            u.push(format!("2/{a}/{b}").into_bytes());
            u.push(format!("3/{b}/{a}").into_bytes());
        }
    }
    u
}

/// Linhas e, quando o motor permite, arestas gravadas nos dois sentidos.
fn transacao(s: &mut Sorte, multi: bool) -> Transacao {
    let mut tx = Transacao::new();
    let valor = |s: &mut Sorte| {
        let n = if s.chance(10) { 400 } else { s.ate(60) };
        (!s.chance(20)).then(|| (0..n).map(|_| s.u64() as u8).collect::<Vec<u8>>())
    };
    if !multi {
        let u = universo();
        let k = u[s.ate(u.len())].clone();
        tx.insert(k, valor(s));
        return tx;
    }
    for _ in 0..1 + s.ate(3) {
        let k = format!("1/{:02}", s.ate(12)).into_bytes();
        tx.insert(k, valor(s));
    }
    if s.chance(60) {
        let (a, b, v) = (s.ate(4), s.ate(4), valor(s));
        tx.insert(format!("3/{b}/{a}").into_bytes(), v.as_ref().map(|_| vec![]));
        tx.insert(format!("2/{a}/{b}").into_bytes(), v);
    }
    tx
}

fn aplicar_no_modelo(e: &Estado, tx: &Transacao) -> Estado {
    let mut n = e.clone();
    for (k, v) in tx {
        match v {
            Some(v) => n.insert(k.clone(), v.clone()),
            None => n.remove(k),
        };
    }
    n
}

#[derive(Clone, Copy)]
enum Plano {
    /// Um corte exatamente nesta operação.
    Em(u64),
    /// Cortes sucessivos a distâncias aleatórias, inclusive na recuperação.
    Aleatorio { cortes: u32 },
}

struct Caso<'a> {
    f: &'a dyn Fabrica,
    m: M,
    s: Sorte,
    universo: Vec<Chave>,
    cortes: u64,
}

/// Numa queda real o programa para no ato. Se o motor entra em pânico porque a
/// mídia desligou, isso é o corte, não um defeito.
fn ate_o_corte<T>(m: &M, f: impl FnOnce() -> Result<T, Falha>) -> Result<T, Falha> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) if m.borrow().desligada => Err(Falha::SemEnergia),
        Err(p) => std::panic::resume_unwind(p),
    }
}

impl Caso<'_> {
    fn abrir_e_ler(&mut self) -> Result<(Box<dyn Motor>, Estado), Falha> {
        ate_o_corte(&self.m, || {
            let mut b = self.f.abrir(&self.m)?;
            let e = b.ler_tudo(&self.universo)?;
            Ok((b, e))
        })
    }

    fn rodar(&mut self, plano: Plano, n_tx: u32) -> Result<(), (Defeito, String)> {
        let multi = self.f.multichave();
        let (mut banco, inicial) = self
            .abrir_e_ler()
            .map_err(|e| (Defeito::NaoAbre, format!("banco novo: {e:?}")))?;
        if !inicial.is_empty() {
            return Err((Defeito::Mistura, "banco novo não está vazio".into()));
        }
        let mut historico = vec![Estado::new()];
        let mut restantes = match plano {
            Plano::Em(op) => {
                self.m.borrow_mut().corte = Some(op);
                0
            }
            Plano::Aleatorio { cortes } => {
                self.armar(600);
                cortes - 1
            }
        };
        let mut i = 0;
        loop {
            let fim = match plano {
                Plano::Em(_) => i >= n_tx,
                Plano::Aleatorio { .. } => restantes == 0 && i >= n_tx,
            };
            if fim {
                break;
            }
            i += 1;
            let tx = transacao(&mut self.s, multi);
            let novo = aplicar_no_modelo(historico.last().unwrap(), &tx);
            match ate_o_corte(&self.m, || banco.aplicar(&tx)) {
                Ok(()) => historico.push(novo),
                Err(Falha::Erro(e)) => return Err((Defeito::ErroEmUso, e)),
                Err(Falha::SemEnergia) => {
                    drop(banco);
                    self.cortes += 1;
                    let visto;
                    (banco, visto) = self.recuperar(plano, &mut restantes)?;
                    if visto == novo {
                        historico.push(novo);
                    } else if visto != *historico.last().unwrap() {
                        return Err(match historico.iter().rposition(|h| *h == visto) {
                            Some(p) => {
                                let n = historico.len() - 1 - p;
                                (Defeito::Perda, format!("{n} commits confirmados perdidos"))
                            }
                            None => (Defeito::Mistura, "conteúdo não é de nenhum commit".into()),
                        });
                    }
                    if restantes > 0 {
                        restantes -= 1;
                        self.armar(600);
                    }
                }
            }
        }
        self.m.borrow_mut().corte = None;
        let agora = banco.ler_tudo(&self.universo).map_err(|e| (Defeito::ErroEmUso, format!("{e:?}")))?;
        if agora != *historico.last().unwrap() {
            return Err((Defeito::Mistura, "leitura final difere do modelo".into()));
        }
        Ok(())
    }

    fn armar(&mut self, max: usize) {
        let n = 1 + self.s.ate(max) as u64;
        let mut m = self.m.borrow_mut();
        m.corte = Some(m.ops + n);
    }

    fn recuperar(&mut self, plano: Plano, restantes: &mut u32) -> Result<(Box<dyn Motor>, Estado), (Defeito, String)> {
        loop {
            self.m.borrow_mut().religar();
            let corta = matches!(plano, Plano::Aleatorio { .. }) && *restantes > 0 && self.s.chance(40);
            if corta {
                self.armar(40);
            }
            match self.abrir_e_ler() {
                Ok((b, visto)) => {
                    drop(b);
                    // Segundo boot, sem gravar nada: precisa mostrar o mesmo.
                    self.m.borrow_mut().religar();
                    let (b, de_novo) = self
                        .abrir_e_ler()
                        .map_err(|e| (Defeito::Instavel, format!("2º boot: {e:?}")))?;
                    if de_novo != visto {
                        return Err((Defeito::Instavel, "2º boot mostra outro conteúdo".into()));
                    }
                    return Ok((b, visto));
                }
                Err(Falha::SemEnergia) => {
                    self.cortes += 1;
                    *restantes -= 1;
                }
                Err(Falha::Erro(e)) => return Err((Defeito::NaoAbre, e)),
            }
        }
    }
}

fn formatada(f: &dyn Fabrica, cfg: Config) -> Midia {
    let m: M = Rc::new(RefCell::new(Midia::nova(cfg, 1)));
    f.formatar(&m).expect("formatar");
    let mut m = Rc::try_unwrap(m).ok().expect("mídia presa").into_inner();
    m.cfg.mente = false;
    if cfg.tipo == Tipo::Cartao {
        m.sincronizar().unwrap();
    }
    m.cfg.mente = cfg.mente;
    m
}

fn um_caso(f: &dyn Fabrica, base: &Midia, semente: u64, sem_midia: u64, plano: Plano, n_tx: u32) -> (u64, Option<(Defeito, String)>) {
    let mut midia = base.clone();
    midia.semear(sem_midia);
    let mut c = Caso {
        f,
        m: Rc::new(RefCell::new(midia)),
        s: Sorte::nova(semente),
        universo: universo(),
        cortes: 0,
    };
    let r = catch_unwind(AssertUnwindSafe(|| c.rodar(plano, n_tx)));
    let d = match r {
        Ok(Ok(())) => None,
        Ok(Err(d)) => Some(d),
        Err(p) => Some((
            Defeito::Panico,
            p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default(),
        )),
    };
    (c.cortes, d)
}

/// Conta as operações da carga e corta em cada uma, com `variantes` estragos diferentes.
pub fn exaustiva(f: &dyn Fabrica, cfg: Config, semente: u64, n_tx: u32, variantes: u64) -> Resultado {
    let base = formatada(f, cfg);
    let total = {
        let m: M = Rc::new(RefCell::new(base.clone()));
        m.borrow_mut().semear(7);
        let mut b = f.abrir(&m).expect("abrir");
        let mut s = Sorte::nova(semente);
        for _ in 0..n_tx {
            b.aplicar(&transacao(&mut s, f.multichave())).expect("carga sem corte");
        }
        let n = m.borrow().ops;
        n
    };
    let ini = base.ops + 1;
    em_paralelo((ini..=total).flat_map(|op| (0..variantes).map(move |v| (op, v))).collect(), |(op, v)| {
        // A semente da mídia define o estrago; `v = 0` repete a contagem acima.
        let (c, d) = um_caso(f, &base, semente, 7 + v, Plano::Em(op), n_tx);
        (c, d, format!("exaustiva semente={semente} op={op} variante={v}"))
    })
}

/// `casos` cargas longas, cada uma com `cortes` cortes seguidos.
pub fn aleatoria(f: &dyn Fabrica, cfg: Config, semente: u64, casos: u64, cortes: u32) -> Resultado {
    let base = formatada(f, cfg);
    em_paralelo((0..casos).collect(), |i| {
        let s = Sorte::nova(semente ^ i.wrapping_mul(0xA5A5_1234_5678_9ABD)).u64();
        let (c, d) = um_caso(f, &base, s, !s, Plano::Aleatorio { cortes }, 20);
        (c, d, format!("aleatoria semente={semente} caso={i}"))
    })
}

fn em_paralelo<T: Copy + Sync>(itens: Vec<T>, f: impl Fn(T) -> (u64, Option<(Defeito, String)>, String) + Sync) -> Resultado {
    let prox = AtomicU64::new(0);
    let res = Mutex::new(Resultado::default());
    let n = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|e| {
        for _ in 0..n {
            e.spawn(|| loop {
                let i = prox.fetch_add(1, Ordering::Relaxed) as usize;
                let Some(&t) = itens.get(i) else { break };
                let (cortes, d, caso) = f(t);
                let mut r = res.lock().unwrap();
                r.casos += 1;
                r.cortes += cortes;
                if let Some((defeito, detalhe)) = d {
                    *r.defeitos.entry(defeito).or_default() += 1;
                    r.exemplos.entry(defeito).or_insert(Achado { defeito, detalhe, caso });
                }
            });
        }
    });
    res.into_inner().unwrap()
}

/// Repete um caso aleatório; útil para depurar com `RUST_BACKTRACE=1`.
pub fn um_aleatorio(f: &dyn Fabrica, cfg: Config, semente: u64, i: u64, cortes: u32) -> (u64, Option<(Defeito, String)>) {
    let base = formatada(f, cfg);
    let s = Sorte::nova(semente ^ i.wrapping_mul(0xA5A5_1234_5678_9ABD)).u64();
    um_caso(f, &base, s, !s, Plano::Aleatorio { cortes }, 20)
}
