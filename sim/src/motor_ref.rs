//! Motor de referência: serve para testar o *simulador*, não é o motor do Umbu.
//!
//! Guarda tudo na RAM e grava um log em duas áreas. Cada transação é um
//! registro com CRC, completado até o fim do bloco. As sabotagens removem uma
//! proteção por vez; o simulador precisa reprovar todas.

use crate::motor::*;
use crate::midia::Tipo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sabotagem {
    Nenhuma,
    /// Confirma sem sincronizar.
    SemSync,
    /// Aceita registros sem conferir o CRC.
    SemCrc,
    /// Deixa dois registros dividirem o mesmo bloco.
    SemBloco,
    /// Não regrava, ao abrir, o que pode ter ficado instável.
    SemEstabilizar,
}

const MARCA_AREA: u32 = 0x4241_5255;
const MARCA_REG: u32 = 0x5245_4731;
/// Blocos reservados para cópias do cabeçalho. Cada abertura usa um bloco novo:
/// dois cortes seguidos podem deixar duas cópias instáveis, e nada as denuncia.
const COPIAS: usize = 12;

fn crc(d: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in d {
        c ^= b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0x82F6_3B78 & (c & 1).wrapping_neg());
        }
    }
    !c
}

fn u32s(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
}

struct Ref {
    m: M,
    sab: Sabotagem,
    area: usize,
    geracao: u32,
    fim: usize,
    estado: Estado,
}

impl Ref {
    fn meia(&self) -> usize {
        self.m.borrow().cfg.tamanho / 2
    }
    fn bloco(&self) -> usize {
        self.m.borrow().cfg.bloco
    }
    fn passo(&self) -> usize {
        if self.sab == Sabotagem::SemBloco { 16 } else { self.bloco() }
    }
    fn gravar(&self, pos: usize, d: &[u8]) -> Result<(), Falha> {
        self.m.borrow_mut().gravar(pos, d).map_err(|_| Falha::SemEnergia)
    }
    fn ler(&self, pos: usize, n: usize) -> Result<Vec<u8>, Falha> {
        let mut b = vec![0; n];
        self.m.borrow_mut().ler(pos, &mut b).map_err(|_| Falha::SemEnergia)?;
        Ok(b)
    }
    fn sync(&self) -> Result<(), Falha> {
        if self.sab == Sabotagem::SemSync {
            return Ok(());
        }
        self.m.borrow_mut().sincronizar().map_err(|_| Falha::SemEnergia)
    }

    fn cabecalho(ger: u32) -> Vec<u8> {
        let mut b = [MARCA_AREA.to_le_bytes(), ger.to_le_bytes()].concat();
        b.extend(crc(&b).to_le_bytes());
        b
    }
    fn ler_cabecalho(&self, pos: usize) -> Result<Option<u32>, Falha> {
        let b = self.ler(pos, 12)?;
        Ok((u32s(&b, 0) == MARCA_AREA && u32s(&b, 2) == crc(&b[..8])).then(|| u32s(&b, 1)))
    }

    fn registro(&self, ger: u32, tx: &Transacao) -> Vec<u8> {
        let mut p = vec![];
        for (k, v) in tx {
            p.push(k.len() as u8);
            p.extend(k);
            p.extend(v.as_ref().map_or(u16::MAX, |v| v.len() as u16).to_le_bytes());
            p.extend(v.iter().flatten());
        }
        let mut b = [MARCA_REG, ger, p.len() as u32].map(u32::to_le_bytes).concat();
        let c = crc(&[&b[..], &p[..]].concat());
        b.extend(c.to_le_bytes());
        b.extend(p);
        b.resize(b.len().next_multiple_of(self.passo()), 0);
        b
    }

    /// Lê o registro em `pos`; `None` se ele não existe ou não está íntegro.
    fn ler_registro(&self, pos: usize) -> Result<Option<(Transacao, usize)>, Falha> {
        let limite = (self.area + 1) * self.meia();
        if pos + 16 > limite {
            return Ok(None);
        }
        let h = self.ler(pos, 16)?;
        let n = u32s(&h, 2) as usize;
        if u32s(&h, 0) != MARCA_REG || u32s(&h, 1) != self.geracao || n > limite - pos - 16 {
            return Ok(None);
        }
        let p = self.ler(pos + 16, n)?;
        if self.sab != Sabotagem::SemCrc && crc(&[&h[..12], &p[..]].concat()) != u32s(&h, 3) {
            return Ok(None);
        }
        let (mut tx, mut i) = (Transacao::new(), 0);
        while i < n {
            let passo = (|| {
                let k = p.get(i + 1..i + 1 + p[i] as usize)?;
                i += 1 + k.len();
                let t = u16::from_le_bytes(p.get(i..i + 2)?.try_into().ok()?);
                i += 2;
                if t == u16::MAX {
                    return Some((k.to_vec(), None));
                }
                let v = p.get(i..i + t as usize)?;
                i += v.len();
                Some((k.to_vec(), Some(v.to_vec())))
            })();
            match passo {
                Some((k, v)) => tx.insert(k, v),
                None => return Ok(None),
            };
        }
        Ok(Some((tx, (16 + n).next_multiple_of(self.passo()))))
    }

    fn incorporar(&mut self, tx: &Transacao) {
        for (k, v) in tx {
            match v {
                Some(v) => self.estado.insert(k.clone(), v.clone()),
                None => self.estado.remove(k),
            };
        }
    }

    /// Copia o estado para a outra área; o cabeçalho vem por último.
    fn compactar(&mut self) -> Result<(), Falha> {
        let (destino, ger) = (1 - self.area, self.geracao + 1);
        let base = destino * self.meia();
        let (tipo, pg) = { let m = self.m.borrow(); (m.cfg.tipo, m.cfg.pagina) };
        if tipo == Tipo::Flash {
            for p in (base..base + self.meia()).step_by(pg) {
                self.m.borrow_mut().apagar(p).map_err(|_| Falha::SemEnergia)?;
            }
        }
        let tudo = self.estado.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
        let r = self.registro(ger, &tudo);
        let inicio = base + COPIAS * self.bloco();
        if inicio + r.len() > base + self.meia() {
            return Err(Falha::Erro("cheio".into()));
        }
        self.gravar(inicio, &r)?;
        self.sync()?;
        self.gravar(base, &Self::cabecalho(ger))?;
        self.sync()?;
        (self.area, self.geracao, self.fim) = (destino, ger, inicio + r.len());
        Ok(())
    }

    fn abrir(&mut self) -> Result<(), Falha> {
        let b = self.bloco();
        let mut melhor: Option<(u32, usize)> = None;
        for a in 0..2 {
            for c in 0..COPIAS {
                if let Some(g) = self.ler_cabecalho(a * self.meia() + c * b)? {
                    melhor = melhor.max(Some((g, a)));
                }
            }
        }
        let Some((g, a)) = melhor else {
            return Err(Falha::Erro("nenhuma área válida".into()));
        };
        (self.geracao, self.area) = (g, a);
        let base = a * self.meia();
        let estabiliza = self.sab != Sabotagem::SemEstabilizar;
        if estabiliza {
            // A cópia lida pode sumir no próximo boot: grava outra em bloco limpo
            // antes de mexer na área antiga.
            for c in 1..COPIAS {
                let pos = base + c * b;
                let livre = self.ler(pos, b)?.iter().all(|x| *x == 0xFF);
                if livre || self.m.borrow().cfg.tipo == Tipo::Cartao {
                    self.gravar(pos, &Self::cabecalho(g))?;
                    self.sync()?;
                    break;
                }
            }
        }
        self.fim = base + COPIAS * b;
        while let Some((tx, n)) = self.ler_registro(self.fim)? {
            self.incorporar(&tx);
            self.fim += n;
        }
        let resto = (a + 1) * self.meia() - self.fim;
        let suja = self.ler(self.fim, resto)?.iter().any(|x| *x != 0xFF);
        // O último registro pode estar instável: regrava tudo antes de liberar.
        if estabiliza || (suja && self.m.borrow().cfg.tipo == Tipo::Flash) {
            self.compactar()?;
        }
        Ok(())
    }
}

impl Motor for Ref {
    fn aplicar(&mut self, tx: &Transacao) -> Result<(), Falha> {
        let r = self.registro(self.geracao, tx);
        if self.fim + r.len() > (self.area + 1) * self.meia() {
            self.incorporar(tx);
            return self.compactar();
        }
        self.gravar(self.fim, &r)?;
        self.sync()?;
        self.fim += r.len();
        self.incorporar(tx);
        Ok(())
    }
    fn ler_tudo(&mut self, _: &[Chave]) -> Result<Estado, Falha> {
        Ok(self.estado.clone())
    }
}

pub struct FabricaRef(pub Sabotagem);

impl FabricaRef {
    fn novo(&self, m: &M) -> Ref {
        Ref { m: m.clone(), sab: self.0, area: 1, geracao: 0, fim: 0, estado: Estado::new() }
    }
}

impl Fabrica for FabricaRef {
    fn nome(&self) -> String {
        match self.0 {
            Sabotagem::Nenhuma => "referência".into(),
            s => format!("referência sabotada: {s:?}"),
        }
    }
    fn formatar(&self, m: &M) -> Result<(), Falha> {
        self.novo(m).compactar()
    }
    fn abrir(&self, m: &M) -> Result<Box<dyn Motor>, Falha> {
        let mut r = self.novo(m);
        r.abrir()?;
        Ok(Box::new(r))
    }
}
