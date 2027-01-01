//! O banco visto por quem usa: executa comandos e cuida das transações.

use crate::armazem::{Armazem, Arquivo, Memoria};
use crate::catalogo::{ler_expr, min, Aresta, Catalogo, Coluna, Indice, Ligacao, Tabela};
use crate::cofre::Lembranca;
use crate::consulta::*;
use crate::erro::{Erro, Res};
use crate::expr::{data, mudar, Env, Linha, Params};
use crate::motor::{self, agora_ms, Motor, Raiz};
use crate::sql::*;
use crate::valor::{depois, Tipo, Valor};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resultado {
    pub colunas: Vec<String>,
    pub linhas: Vec<Vec<Valor>>,
    /// Linhas ou arestas criadas, mudadas ou apagadas.
    pub afetadas: u64,
    /// Chave da última linha inserida por este comando.
    pub ultimo_id: Option<Valor>,
}

/// Como abrir o banco.
#[derive(Clone)]
pub struct Opcoes {
    pub senha: Option<String>,
    pub so_leitura: bool,
    /// Quanto esperar quando outra conexão ou outro programa está usando o banco.
    pub espera: Duration,
    /// Tempo máximo de cada comando.
    pub limite: Option<Duration>,
}
impl Default for Opcoes {
    fn default() -> Self {
        Opcoes { senha: None, so_leitura: false, espera: Duration::from_secs(5), limite: None }
    }
}

/// O que cada conexão tem de seu.
#[derive(Default)]
struct Sessao {
    /// Versão em que os comandos trabalham; difere da confirmada dentro de BEGIN.
    raiz: Raiz,
    cat: Arc<Catalogo>,
    em_tx: bool,
    /// Se as chaves estrangeiras são conferidas.
    ligacoes: bool,
    /// Commit visto pela primeira leitura da transação.
    visto: Option<u64>,
}

/// O que as conexões do processo dividem: o motor e a vez de gravar.
struct Exec {
    m: Motor,
    s: Sessao,
    /// Conexão que está com uma gravação em curso.
    dono: Option<u64>,
    /// A conexão que está com a trava é a dona.
    dono_sou: bool,
    /// Catálogo do último commit, com o número dele.
    atual: (u64, Arc<Catalogo>),
    pendentes: Vec<Pendente>,
}

/// Conferência de chave estrangeira, feita no fim do comando.
enum Pendente {
    Filha(Arc<Tabela>, Valor),
    Mae(Arc<Tabela>, Vec<Valor>),
}

struct Nucleo {
    e: Mutex<Exec>,
    vez: Condvar,
    lembranca: Mutex<Option<Lembranca>>,
    so_leitura: bool,
}

/// Arquivos abertos neste processo, para várias conexões usarem o mesmo.
static ABERTOS: Mutex<BTreeMap<PathBuf, Weak<Nucleo>>> = Mutex::new(BTreeMap::new());
static CONEXOES: AtomicU64 = AtomicU64::new(1);

/// Uma conexão. Várias podem usar o mesmo arquivo: uma grava por vez, e as
/// outras leem a última versão confirmada.
pub struct Banco {
    n: Arc<Nucleo>,
    id: u64,
    s: Sessao,
    so_leitura: bool,
    espera: Duration,
    pub limite: Option<Duration>,
    parar: Arc<AtomicBool>,
    lidos: HashMap<String, Arc<Cmd>>,
}

/// Senha da cópia de segurança.
pub enum SenhaCopia<'a> {
    Mesma,
    Nova(&'a str),
    Nenhuma,
}

fn regra<X>(m: impl Into<String>) -> Res<X> {
    Err(Erro::Regra(m.into()))
}

fn coluna(d: &DefColuna) -> Res<Coluna> {
    let padrao = d.padrao.as_ref().map(|p| ler_expr(p).map(|e| (p.clone(), e))).transpose()?;
    Ok(Coluna { nome: d.nome.clone(), tipo: d.tipo, nao_nulo: d.nao_nulo, padrao, sem_caixa: d.sem_caixa })
}
fn colunas(d: &[DefColuna]) -> Res<Vec<Coluna>> {
    let c = d.iter().map(coluna).collect::<Res<Vec<_>>>()?;
    repetidas(&c)?;
    Ok(c)
}

/// Documento muito aninhado não poderia ser lido de volta.
fn fundo(j: &serde_json::Value, resta: u32) -> bool {
    use serde_json::Value as J;
    resta == 0
        || match j {
            J::Array(l) => l.iter().any(|x| fundo(x, resta - 1)),
            J::Object(m) => m.values().any(|x| fundo(x, resta - 1)),
            _ => false,
        }
}

fn ajustar(c: &Coluna, onde: &str, v: Valor) -> Res<Valor> {
    let v = v.para(c.tipo).or_else(|v| {
        let t: String = v.texto().chars().take(40).collect();
        regra(format!("{onde}.{} é {} e não aceita {} ({t})", c.nome, c.tipo.nome(), v.tipo()))
    })?;
    if v.nulo() && c.nao_nulo {
        return regra(format!("{onde}.{} não pode ser nulo", c.nome));
    }
    if matches!(&v, Valor::Doc(j) if fundo(j, 100)) {
        return regra(format!("{onde}.{}: o documento tem mais de 100 níveis", c.nome));
    }
    Ok(v)
}

fn repetidas(c: &[Coluna]) -> Res<()> {
    for (i, a) in c.iter().enumerate() {
        if c[..i].iter().any(|b| min(&b.nome) == min(&a.nome)) {
            return regra(format!("a coluna {} aparece duas vezes", a.nome));
        }
    }
    Ok(())
}

/// Coluna, caminho dentro do documento e o novo valor.
type Mudanca = (usize, Vec<Passo>, Expr);

fn bytes(v: &[Valor]) -> Vec<u8> {
    let mut b = vec![];
    v.iter().for_each(|v| v.gravar(&mut b));
    b
}

/// Ordem das colunas informadas: para cada valor, a posição na definição.
fn posicoes(cols: &[Coluna], dadas: &Option<Vec<String>>, nome: &str) -> Res<Vec<usize>> {
    let Some(d) = dadas else { return Ok((0..cols.len()).collect()) };
    let mut v = vec![];
    for n in d {
        let Some(i) = cols.iter().position(|c| min(&c.nome) == min(n)) else {
            return Err(Erro::Sql(format!("{nome} não tem a coluna {n}")));
        };
        if v.contains(&i) {
            return Err(Erro::Sql(format!("a coluna {n} aparece duas vezes")));
        }
        v.push(i);
    }
    Ok(v)
}

/// Comandos que mudam o arquivo e, por isso, precisam da vez de gravar.
fn grava(c: &Cmd) -> bool {
    match c {
        Cmd::Pragma(n, v) => n == "user_version" && v.is_some(),
        Cmd::Consultar(_) | Cmd::Explicar(_) | Cmd::Comecar(false) | Cmd::Confirmar | Cmd::Desfazer => false,
        Cmd::Verificar | Cmd::AutoCompactar(_) => false,
        _ => true,
    }
}

impl Nucleo {
    fn novo(m: Motor, senha: Option<&str>) -> Res<Arc<Nucleo>> {
        let cat = Arc::new(Catalogo::carregar(&m, &m.raiz())?);
        let so_leitura = m.so_leitura();
        let lembranca = Mutex::new(senha.map(Lembranca::nova).transpose()?);
        let e = Exec { atual: (m.numero(), cat), m, s: Sessao::default(), dono: None, dono_sou: false, pendentes: vec![] };
        Ok(Arc::new(Nucleo { e: Mutex::new(e), vez: Condvar::new(), lembranca, so_leitura }))
    }
    fn senha(&self) -> MutexGuard<'_, Option<Lembranca>> {
        self.lembranca.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn trava(&self) -> Res<MutexGuard<'_, Exec>> {
        // Uma trava envenenada vem de um erro interno, e o comando pode ter ficado pela metade.
        self.e.lock().map_err(|_| Erro::Midia("erro interno anterior; feche e abra o banco de novo".into()))
    }
}

impl Banco {
    pub fn abrir(caminho: impl AsRef<Path>) -> Res<Banco> {
        Self::abrir_com(caminho, &Opcoes::default())
    }

    pub fn abrir_com(caminho: impl AsRef<Path>, o: &Opcoes) -> Res<Banco> {
        let caminho = caminho.as_ref();
        // Mesmo sem espera, tenta por um instante: outra conexão pode estar terminando de fechar.
        let ate = Instant::now() + o.espera.max(Duration::from_millis(200));
        loop {
            match Self::tentar(caminho, o) {
                Err(Erro::EmUso(_)) if Instant::now() < ate => std::thread::sleep(Duration::from_millis(20)),
                r => return r,
            }
        }
    }

    fn tentar(caminho: &Path, o: &Opcoes) -> Res<Banco> {
        let mut abertos = ABERTOS.lock().unwrap_or_else(|e| e.into_inner());
        abertos.retain(|_, n| n.strong_count() > 0);
        if let Ok(c) = caminho.canonicalize() {
            if let Some(n) = abertos.get(&c).and_then(Weak::upgrade) {
                match (&*n.senha(), &o.senha) {
                    (None, None) => {}
                    (Some(l), Some(s)) if l.confere(s) => {}
                    (Some(_), Some(_)) => return Err(Erro::Senha("senha incorreta".into())),
                    (Some(_), None) => return Err(Erro::Senha("este banco é protegido por senha".into())),
                    (None, Some(_)) => return Err(Erro::Senha("este banco não tem senha".into())),
                }
                if n.so_leitura && !o.so_leitura {
                    return Err(Erro::EmUso("o banco já está aberto neste programa só para leitura".into()));
                }
                return Ok(Self::conexao(n, o));
            }
        }
        let arm = Box::new(Arquivo::abrir(caminho, o.so_leitura)?);
        let m = Motor::abrir_com(arm, &motor::Opcoes { senha: o.senha.clone(), so_leitura: o.so_leitura, custo: None })?;
        let n = Nucleo::novo(m, o.senha.as_deref())?;
        if let Ok(c) = caminho.canonicalize() {
            abertos.insert(c, Arc::downgrade(&n));
        }
        Ok(Self::conexao(n, o))
    }

    fn conexao(n: Arc<Nucleo>, o: &Opcoes) -> Banco {
        Banco {
            id: CONEXOES.fetch_add(1, Ordering::Relaxed),
            s: Sessao { ligacoes: true, ..Default::default() },
            so_leitura: o.so_leitura,
            espera: o.espera,
            limite: o.limite,
            parar: Default::default(),
            lidos: HashMap::new(),
            n,
        }
    }

    /// Outra conexão ao mesmo banco, com as mesmas opções.
    pub fn outra(&self) -> Banco {
        let o = Opcoes { senha: None, so_leitura: self.so_leitura, espera: self.espera, limite: self.limite };
        Self::conexao(self.n.clone(), &o)
    }

    pub fn em_memoria() -> Res<Banco> {
        Self::com(Box::new(Memoria::default()))
    }
    /// Banco sobre qualquer mídia que implemente `Armazem`.
    pub fn com(arm: Box<dyn Armazem + Send>) -> Res<Banco> {
        Self::com_motor(Motor::abrir(arm)?)
    }
    pub fn com_motor(m: Motor) -> Res<Banco> {
        Ok(Self::conexao(Nucleo::novo(m, None)?, &Opcoes::default()))
    }

    /// Avisos de dano encontrados ao abrir.
    pub fn avisos(&self) -> Vec<String> {
        self.n.trava().map_or(vec![], |e| e.m.avisos.clone())
    }
    pub fn commit(&self) -> u64 {
        self.n.trava().map_or(0, |e| e.m.numero())
    }
    pub fn em_transacao(&self) -> bool {
        self.s.em_tx
    }
    pub fn tem_senha(&self) -> bool {
        self.n.senha().is_some()
    }
    /// Para cancelar, de outra thread, o comando em curso.
    pub fn cancelador(&self) -> Arc<AtomicBool> {
        self.parar.clone()
    }

    /// Roda `f` com a trava do núcleo e o estado desta conexão.
    fn com_exec<X>(&mut self, grava: bool, f: impl FnOnce(&mut Exec) -> Res<X>) -> Res<X> {
        let mut e = self.n.trava()?;
        let ja_era = e.dono == Some(self.id);
        if grava && !ja_era {
            if self.so_leitura {
                return regra("o banco foi aberto só para leitura");
            }
            let ate = Instant::now() + self.espera;
            while e.dono.is_some() {
                let resta = ate.saturating_duration_since(Instant::now());
                if resta.is_zero() {
                    return Err(Erro::EmUso("outra conexão está gravando; tente de novo".into()));
                }
                let (g, _) = self.n.vez.wait_timeout(e, resta).map_err(|_| Erro::Midia("erro interno anterior; feche e abra o banco de novo".into()))?;
                e = g;
            }
            if self.s.visto.is_some_and(|v| v != e.m.numero()) {
                return Err(Erro::EmUso("outra conexão mudou o banco depois que esta transação o leu; desfaça e tente de novo".into()));
            }
            e.dono = Some(self.id);
        }
        // Quem acabou de ganhar a vez precisa partir do último commit, não do que tinha lido.
        if !ja_era {
            self.s.raiz = e.m.raiz();
            self.s.cat = e.atual.1.clone();
        }
        e.dono_sou = e.dono == Some(self.id);
        self.parar.store(false, Ordering::Relaxed);
        e.m.parar = self.parar.clone();
        e.m.prazo.set(self.limite.map(|l| Instant::now() + l));
        std::mem::swap(&mut e.s, &mut self.s);
        let r = f(&mut e);
        std::mem::swap(&mut e.s, &mut self.s);
        e.m.prazo.set(None);
        e.pendentes.clear();
        if !self.s.em_tx {
            self.s.visto = None;
            if e.dono == Some(self.id) {
                e.dono = None;
                self.n.vez.notify_all();
            }
        }
        r
    }

    /// Executa um único comando.
    pub fn executar(&mut self, sql: &str, params: &Params) -> Res<Resultado> {
        let Some(c) = self.lido(sql)? else { return Ok(Resultado::default()) };
        match &*c {
            Cmd::Consultar(q) => self.com_exec(false, |e| e.consultar(q, params)),
            c => self.comando(c.clone(), params),
        }
    }
    /// O comando já lido. Guarda os últimos, porque programas repetem os mesmos.
    fn lido(&mut self, sql: &str) -> Res<Option<Arc<Cmd>>> {
        if let Some(c) = self.lidos.get(sql) {
            return Ok(Some(c.clone()));
        }
        let Some(c) = Self::um_comando(sql)?.map(Arc::new) else { return Ok(None) };
        if self.lidos.len() >= 128 {
            self.lidos.clear();
        }
        // Comando enorme costuma vir com os valores colados, e não se repete.
        if sql.len() < 4096 {
            self.lidos.insert(sql.into(), c.clone());
        }
        Ok(Some(c))
    }
    fn um_comando(sql: &str) -> Res<Option<Cmd>> {
        let mut l = Leitor::novo(sql)?;
        let c = l.comando()?;
        if c.is_some() && l.comando()?.is_some() {
            return Err(Erro::Sql("há mais de um comando; execute um por vez ou use o script".into()));
        }
        Ok(c)
    }

    /// Executa o mesmo comando para cada conjunto de parâmetros. Ou valem todos ou
    /// não vale nenhum, também dentro de uma transação.
    pub fn executar_varios(&mut self, sql: &str, lista: &[Params]) -> Res<Resultado> {
        let Some(c) = Self::um_comando(sql)? else { return Ok(Resultado::default()) };
        if !grava(&c) || matches!(c, Cmd::Comecar(_) | Cmd::Compactar) {
            return Err(Erro::Sql("a execução em lote só aceita comandos que mudam dados".into()));
        }
        if lista.is_empty() {
            return Ok(Resultado::default());
        }
        self.com_exec(true, |e| {
            let nossa = !e.s.em_tx;
            let antes = (e.s.raiz.clone(), e.s.cat.clone());
            e.s.em_tx = true;
            let r = e.lote(c, lista);
            e.s.em_tx = !nossa;
            match r {
                Ok(_) if nossa => e.confirmar()?,
                Ok(_) => {}
                Err(_) => (e.s.raiz, e.s.cat) = antes,
            }
            r
        })
    }

    /// Executa vários comandos separados por `;` e devolve o resultado de cada um.
    pub fn script(&mut self, sql: &str) -> Res<Vec<Resultado>> {
        let mut l = Leitor::novo(sql)?;
        let mut v = vec![];
        while let Some(c) = l.comando()? {
            v.push(self.comando(c, &Params::default())?);
        }
        Ok(v)
    }

    pub fn comando(&mut self, c: Cmd, params: &Params) -> Res<Resultado> {
        self.com_exec(grava(&c), |e| e.comando(c, params))
    }

    /// Confere tudo: registros, índices e arestas.
    pub fn verificar(&mut self) -> Res<u64> {
        self.com_exec(false, |e| e.verificar())
    }
    /// Commits recentes: número e data em UTC.
    pub fn historico(&mut self, max: usize) -> Res<Vec<(u64, String)>> {
        self.com_exec(false, |e| Ok(e.m.historico(max)?.into_iter().map(|c| (c.numero, data(c.horario))).collect()))
    }
    /// Comandos que recriam a estrutura do banco.
    pub fn esquema(&mut self) -> Res<Vec<String>> {
        self.com_exec(false, |e| Ok(e.esquema()))
    }
    pub fn catalogo(&mut self) -> Res<Arc<Catalogo>> {
        self.com_exec(false, |e| Ok(e.s.cat.clone()))
    }

    /// Grava em `destino`, que não pode existir, a última versão confirmada. O banco
    /// pode continuar aberto. O histórico não vai junto.
    pub fn copiar(&mut self, destino: &Path, senha: SenhaCopia) -> Res<()> {
        if destino.exists() {
            return regra(format!("{} já existe; a cópia não substitui arquivos", destino.display()));
        }
        // O nome final só aparece quando a cópia está completa.
        let mut nome = destino.as_os_str().to_owned();
        nome.push(format!(".{}.parcial", std::process::id()));
        let parcial = PathBuf::from(nome);
        let r = self.com_exec(false, |e| e.m.copiar_para(Box::new(Arquivo::novo(&parcial)?), &senha));
        let r = r.and_then(|_| {
            std::fs::rename(&parcial, destino)?;
            #[cfg(unix)]
            if let Some(d) = destino.parent() {
                let d = if d.as_os_str().is_empty() { Path::new(".") } else { d };
                std::fs::File::open(d)?.sync_all()?;
            }
            Ok(())
        });
        if r.is_err() {
            let _ = std::fs::remove_file(&parcial);
        }
        r
    }

    /// Troca a senha de um banco que já tem senha. Exige ser a única conexão.
    pub fn trocar_senha(&mut self, nova: &str) -> Res<()> {
        if self.s.em_tx {
            return regra("a senha não pode mudar dentro de uma transação");
        }
        let _abertos = ABERTOS.lock().unwrap_or_else(|e| e.into_inner());
        if Arc::strong_count(&self.n) > 1 {
            return Err(Erro::EmUso("feche as outras conexões antes de trocar a senha".into()));
        }
        let l = Lembranca::nova(nova)?;
        self.com_exec(true, |e| e.m.trocar_senha(nova))?;
        *self.n.senha() = Some(l);
        Ok(())
    }
}

impl Drop for Banco {
    fn drop(&mut self) {
        // O que não foi confirmado só existe nesta conexão; basta passar a vez.
        if let Ok(mut e) = self.n.e.lock() {
            if e.dono == Some(self.id) {
                e.dono = None;
                self.n.vez.notify_all();
            }
        }
    }
}

impl Exec {
    fn leitura<'a>(&'a self, params: &'a Params) -> Leitura<'a> {
        Leitura::nova(&self.m, self.s.raiz.clone(), self.s.cat.clone(), params, agora_ms())
    }

    fn lote(&mut self, c: Cmd, lista: &[Params]) -> Res<Resultado> {
        // Um INSERT comum vira um comando só, com todas as linhas.
        if let Cmd::Inserir { tabela, colunas, origem: Origem::Valores(v), conflito } = &c {
            if !matches!(conflito, Conflito::Atualiza(..)) {
                let mut linhas = Vec::with_capacity(lista.len() * v.len());
                for p in lista {
                    let l = self.leitura(p);
                    for v in v {
                        linhas.push(v.iter().map(|e| l.valor(e)).collect::<Res<Vec<_>>>()?);
                    }
                }
                let r = self.inserir_linhas(tabela, colunas, linhas, conflito, &Params::default())?;
                self.conferir()?;
                return Ok(r);
            }
        }
        let mut t = Resultado::default();
        for p in lista {
            let x = self.comando(c.clone(), p)?;
            t.afetadas += x.afetadas;
            t.ultimo_id = x.ultimo_id.or(t.ultimo_id);
        }
        Ok(t)
    }

    fn consultar(&mut self, q: &Select, params: &Params) -> Res<Resultado> {
        if self.s.em_tx {
            self.s.visto.get_or_insert(self.m.numero());
        }
        let r = self.leitura(params).consultar(q)?;
        Ok(Resultado { colunas: r.colunas, linhas: r.linhas, ..Default::default() })
    }

    fn comando(&mut self, c: Cmd, params: &Params) -> Res<Resultado> {
        match c {
            Cmd::Consultar(q) => self.consultar(&q, params),
            Cmd::Explicar(c) => match *c {
                Cmd::Consultar(q) => {
                    let r = self.leitura(params).explicar(&q)?;
                    Ok(Resultado { colunas: r.colunas, linhas: r.linhas, ..Default::default() })
                }
                _ => Err(Erro::Sql("EXPLAIN só aceita SELECT".into())),
            },
            Cmd::Comecar(_) => {
                if self.s.em_tx {
                    return regra("já existe uma transação aberta");
                }
                self.s.em_tx = true;
                Ok(Resultado::default())
            }
            Cmd::Confirmar => {
                if !self.s.em_tx {
                    return regra("não há transação aberta");
                }
                self.s.em_tx = false;
                // Sem a vez de gravar, a transação só leu.
                if self.dono_sou {
                    self.confirmar()?;
                }
                Ok(Resultado::default())
            }
            Cmd::Desfazer => {
                if !self.s.em_tx {
                    return regra("não há transação aberta");
                }
                self.s.em_tx = false;
                self.s.raiz = self.m.raiz();
                self.s.cat = self.atual.1.clone();
                Ok(Resultado::default())
            }
            Cmd::Compactar => {
                if self.s.em_tx {
                    return regra("COMPACT não pode rodar dentro de uma transação");
                }
                self.m.compactar()?;
                self.voltar()?;
                Ok(Resultado::default())
            }
            Cmd::Pragma(n, v) if !(n == "user_version" && v.is_some()) => self.pragma(&n, v.as_deref()),
            Cmd::AutoCompactar(liga) => {
                self.m.auto_compactar = liga;
                Ok(Resultado::default())
            }
            Cmd::Verificar => {
                let n = self.verificar()?;
                Ok(Resultado {
                    colunas: vec!["resultado".into()],
                    linhas: vec![vec![Valor::Texto(format!("íntegro: {n} registros conferidos"))]],
                    ..Default::default()
                })
            }
            c => {
                // Cada comando vale por inteiro ou não vale.
                let (raiz, cat) = (self.s.raiz.clone(), self.s.cat.clone());
                match self.alterar(c, params).and_then(|r| self.conferir().map(|_| r)) {
                    Ok(r) => {
                        if !self.s.em_tx {
                            self.confirmar()?;
                        }
                        Ok(r)
                    }
                    Err(e) => {
                        (self.s.raiz, self.s.cat) = (raiz, cat);
                        Err(e)
                    }
                }
            }
        }
    }

    fn voltar(&mut self) -> Res<()> {
        self.s.raiz = self.m.raiz();
        self.s.cat = Arc::new(Catalogo::carregar(&self.m, &self.s.raiz)?);
        self.atual = (self.m.numero(), self.s.cat.clone());
        Ok(())
    }
    fn confirmar(&mut self) -> Res<()> {
        let r = self.m.confirmar(&self.s.raiz);
        match r {
            Ok(_) => {
                self.s.raiz = self.m.raiz();
                self.atual = (self.m.numero(), self.s.cat.clone());
                Ok(())
            }
            Err(e) => {
                self.voltar()?;
                Err(e)
            }
        }
    }

    fn por(&mut self, k: &[u8], v: &[u8]) -> Res<()> {
        self.m.inserir(&mut self.s.raiz, k, v)
    }
    fn tirar(&mut self, k: &[u8]) -> Res<bool> {
        self.m.remover(&mut self.s.raiz, k)
    }
    fn chaves(&self, p: &[u8]) -> Res<Vec<Vec<u8>>> {
        let mut v = vec![];
        self.m.varrer::<Erro>(&self.s.raiz, p, depois(p).as_deref(), false, &mut |k, _| {
            v.push(k.to_vec());
            Ok(true)
        })?;
        Ok(v)
    }
    fn mudar_catalogo(&mut self, f: impl FnOnce(&mut Catalogo)) -> Res<()> {
        let mut c = (*self.s.cat).clone();
        f(&mut c);
        self.por(&[0], &c.bytes())?;
        self.s.cat = Arc::new(c);
        Ok(())
    }

    // ---------- alterações ----------

    /// Bytes dos valores de uma linha ou de uma aresta, no formato do arquivo.
    fn bytes(&self, v: &[Valor], pk: Option<usize>) -> Vec<u8> {
        if !self.m.curto() {
            return bytes(v);
        }
        let mut b = Vec::with_capacity(16 * v.len());
        for (i, v) in v.iter().enumerate() {
            // A chave da linha já está na chave da árvore.
            if Some(i) == pk { Valor::Nulo } else { v.clone() }.gravar_curto(&mut b);
        }
        b
    }

    fn alterar(&mut self, c: Cmd, params: &Params) -> Res<Resultado> {
        let mut r = Resultado::default();
        match c {
            Cmd::CriarTabela(d) => self.criar_tabela(d, params)?,
            Cmd::Pragma(_, v) => {
                let Some(n) = v.and_then(|v| v.parse().ok()) else { return Err(Erro::Sql("user_version espera um número inteiro".into())) };
                self.mudar_catalogo(|c| c.versao = n)?;
            }
            Cmd::CriarIndice { nome, tabela, se_nao, unico, campos, onde } => {
                if self.ja_existe(&nome, se_nao)? {
                    return Ok(r);
                }
                self.criar_indice(nome, &tabela, unico, &campos, onde)?;
            }
            Cmd::CriarAresta { nome, se_nao, de, para, colunas } => {
                if self.ja_existe(&nome, se_nao)? {
                    return Ok(r);
                }
                if colunas.iter().any(|c| c.pk || c.unico) {
                    return regra("propriedade de aresta não aceita PRIMARY KEY nem UNIQUE");
                }
                let (de, para) = (min(&self.s.cat.tabela(&de)?.nome), min(&self.s.cat.tabela(&para)?.nome));
                let colunas = self::colunas(&colunas)?;
                if let Some(c) = colunas.iter().find(|c| ["origem", "destino"].contains(&min(&c.nome).as_str())) {
                    return regra(format!("{} é um nome reservado em arestas", c.nome));
                }
                self.padroes(&nome, &colunas, params)?;
                self.mudar_catalogo(|c| {
                    let a = Aresta { id: c.novo_id(), nome: nome.clone(), de, para, colunas };
                    c.arestas.insert(min(&nome), Arc::new(a));
                })?;
            }
            Cmd::Remover { tipo, nome, se_existe } => self.remover_definicao(tipo, &nome, se_existe)?,
            Cmd::NovaColuna { tabela, coluna: d, checks, ligacoes } => {
                let t = self.s.cat.tabela(&tabela)?;
                if d.pk || d.unico {
                    return regra("a coluna nova não pode ser PRIMARY KEY nem UNIQUE; crie um índice depois");
                }
                let mut nova = (*t).clone();
                nova.colunas.push(coluna(&d)?);
                repetidas(&nova.colunas)?;
                self.padroes(&t.nome, &nova.colunas, params)?;
                let velhas = self.leitura(params).achar(&t.nome, &None)?;
                let padrao = self.padrao(nova.colunas.last().unwrap(), params)?;
                if !ligacoes.is_empty() && !padrao.nulo() {
                    return regra("coluna nova com REFERENCES não aceita DEFAULT");
                }
                for c in checks {
                    nova.por_check(c)?;
                }
                nova.ligacoes.extend(Self::ligacoes(&nova, ligacoes)?);
                let nova = Arc::new(nova);
                self.mudar_catalogo(|c| {
                    c.tabelas.insert(min(&t.nome), nova.clone());
                })?;
                for l in velhas {
                    let mut v = l.vals.clone();
                    v.truncate(t.colunas.len());
                    v.push(padrao.clone());
                    let v = self.validar(&nova, &l.id, v)?;
                    if !padrao.nulo() {
                        let b = self.bytes(&v.vals, nova.pk);
                        self.por(&chave_linha(t.id, &l.id), &b)?;
                    }
                }
            }
            Cmd::Inserir { tabela, colunas, origem, conflito } => return self.inserir(&tabela, colunas, origem, conflito, params),
            Cmd::InserirAresta { aresta, de, para, colunas, valores } => {
                let a = self.s.cat.aresta(&aresta)?;
                let l = self.leitura(params);
                let (de, para) = (l.valor(&de)?, l.valor(&para)?);
                let valores = valores.iter().map(|e| l.valor(e)).collect::<Res<Vec<_>>>()?;
                self.inserir_aresta(&a, de, para, &colunas, valores, params)?;
                r.afetadas = 1;
            }
            Cmd::ApagarAresta { aresta, de, para } => {
                let a = self.s.cat.aresta(&aresta)?;
                let l = self.leitura(params);
                let (de, para) = (l.valor(&de)?, l.valor(&para)?);
                let ids = (Leitura::como_id(&*self.s.cat.tabela(&a.de)?, de), Leitura::como_id(&*self.s.cat.tabela(&a.para)?, para));
                if let (Some(de), Some(para)) = ids {
                    let k = chave_aresta(a.id, true, &de, &para, 0);
                    for k in self.chaves(&k[..k.len() - 4])? {
                        r.afetadas += self.apagar_aresta(&a, &k)? as u64;
                    }
                }
            }
            Cmd::Atualizar { tabela, mudancas, onde } => r.afetadas = self.atualizar(&tabela, mudancas, onde, params)?,
            Cmd::Apagar { tabela, onde, soltar } => {
                let achadas = self.leitura(params).achar(&tabela, &onde)?;
                r.afetadas = achadas.len() as u64;
                if let Some(a) = self.s.cat.arestas.get(&min(&tabela)).cloned() {
                    for l in achadas {
                        let Valor::Int(n) = l.id else { unreachable!() };
                        self.apagar_aresta(&a, &chave_aresta(a.id, true, &l.vals[0], &l.vals[1], n as u32))?;
                    }
                    return Ok(r);
                }
                let t = self.s.cat.tabela(&tabela)?;
                for l in achadas {
                    self.apagar_linha(&t, &l, soltar)?;
                }
            }
            _ => unreachable!("comando tratado antes"),
        }
        Ok(r)
    }

    /// Tabelas, arestas e índices dividem os mesmos nomes.
    fn ja_existe(&self, nome: &str, se_nao: bool) -> Res<bool> {
        let n = min(nome);
        let tem = self.s.cat.tabelas.contains_key(&n) || self.s.cat.arestas.contains_key(&n) || self.s.cat.indices.contains_key(&n);
        if tem && !se_nao {
            return regra(format!("{nome} já existe"));
        }
        Ok(tem)
    }

    fn padrao(&self, c: &Coluna, params: &Params) -> Res<Valor> {
        match &c.padrao {
            Some((_, Expr::Lit(v))) => Ok(v.clone()),
            Some((_, e)) => self.leitura(params).valor(e),
            None => Ok(Valor::Nulo),
        }
    }
    /// Confere os valores de DEFAULT já na criação.
    fn padroes(&self, nome: &str, cols: &[Coluna], params: &Params) -> Res<()> {
        for c in cols.iter().filter(|c| c.padrao.is_some()) {
            ajustar(c, nome, self.padrao(c, params)?)?;
        }
        Ok(())
    }

    fn criar_tabela(&mut self, d: DefTabela, params: &Params) -> Res<()> {
        if self.ja_existe(&d.nome, d.se_nao)? {
            return Ok(());
        }
        let nome = d.nome;
        let colunas = colunas(&d.colunas)?;
        self.padroes(&nome, &colunas, params)?;
        let pks: Vec<usize> = (0..colunas.len()).filter(|i| d.colunas[*i].pk).collect();
        if pks.len() > 1 || (!pks.is_empty() && !d.chave.is_empty()) {
            return regra("só uma coluna pode ter PRIMARY KEY; para chave composta, use PRIMARY KEY (a, b)");
        }
        let mut pk = pks.first().copied();
        let mut t = Tabela { id: 0, nome: nome.clone(), colunas, pk: None, chave: vec![], checks: vec![], ligacoes: vec![] };
        if !d.chave.is_empty() {
            t.chave = posicoes(&t.colunas, &Some(d.chave), &nome)?;
        }
        if let Some(i) = pk {
            if !matches!(t.colunas[i].tipo, Tipo::Int | Tipo::Texto) {
                return regra("PRIMARY KEY precisa ser INT ou TEXT");
            }
            if t.colunas[i].sem_caixa {
                // A chave da linha é guardada como foi escrita; quem ignora maiúsculas é um índice.
                (pk, t.chave) = (None, vec![i]);
            }
        }
        t.pk = pk;
        for i in t.chave.clone() {
            t.colunas[i].nao_nulo = true;
        }
        for c in d.checks {
            t.por_check(c)?;
        }
        t.ligacoes = Self::ligacoes(&t, d.ligacoes)?;
        let da_chave = (!t.chave.is_empty()).then(|| t.chave.iter().map(|i| t.colunas[*i].nome.clone()).collect::<Vec<_>>());
        t.id = self.s.cat.proximo;
        self.mudar_catalogo(|c| {
            c.novo_id();
            c.tabelas.insert(min(&nome), Arc::new(t));
        })?;
        let um = d.colunas.iter().filter(|c| c.unico && !c.pk).map(|c| vec![c.nome.clone()]);
        let mut feitos: Vec<String> = vec![];
        for cols in da_chave.into_iter().chain(um).chain(d.unicos).collect::<Vec<_>>() {
            let base = format!("{nome}_{}_unico", cols.join("_"));
            if feitos.contains(&min(&base)) {
                continue; // PRIMARY KEY e UNIQUE sobre as mesmas colunas
            }
            let campos: Vec<_> = cols.into_iter().map(|c| vec![Passo::Campo(c)]).collect();
            self.ja_existe(&base, false)?;
            feitos.push(min(&base));
            self.criar_indice(base, &nome, true, &campos, None)?;
        }
        Ok(())
    }

    fn ligacoes(t: &Tabela, d: Vec<DefLigacao>) -> Res<Vec<Ligacao>> {
        let uma = |l: DefLigacao| {
            if !l.alvo.is_empty() && l.alvo.len() != l.colunas.len() {
                return regra("FOREIGN KEY precisa do mesmo número de colunas dos dois lados");
            }
            Ok(Ligacao { colunas: posicoes(&t.colunas, &Some(l.colunas), &t.nome)?, tabela: min(&l.tabela), alvo: l.alvo, apagar: l.apagar })
        };
        d.into_iter().map(uma).collect()
    }

    fn criar_indice(&mut self, nome: String, tabela: &str, unico: bool, campos: &[Vec<Passo>], onde: Option<String>) -> Res<()> {
        let t = self.s.cat.tabela(tabela)?;
        let mut v = vec![];
        for c in campos {
            let Passo::Campo(n) = &c[0] else { unreachable!() };
            // Aceita também tabela.coluna.
            let (n, resto) = match &c[1..] {
                [Passo::Campo(m), r @ ..] if t.coluna(n).is_none() && min(n) == min(&t.nome) => (m, r),
                r => (n, r),
            };
            let Some(i) = t.coluna(n) else { return Err(Erro::Sql(format!("{} não tem a coluna {n}", t.nome))) };
            if !resto.is_empty() && t.colunas[i].tipo != Tipo::Doc {
                return regra(format!("{n} não é DOC e não tem campos"));
            }
            v.push((i, resto.to_vec()));
        }
        if onde.is_some() && !unico {
            return regra("índice com WHERE precisa ser UNIQUE; para acelerar a busca, crie o índice sem WHERE");
        }
        let i = Indice::novo(self.s.cat.proximo, nome.clone(), &t, v, unico, onde)?;
        self.mudar_catalogo(|c| {
            c.novo_id();
            c.indices.insert(min(&nome), Arc::new(i.clone()));
        })?;
        let p = Params::default();
        for l in self.leitura(&p).achar(&t.nome, &None)? {
            self.indexar(&t, &i, &l)?;
        }
        Ok(())
    }

    fn remover_definicao(&mut self, tipo: &str, nome: &str, se_existe: bool) -> Res<()> {
        let n = min(nome);
        let (ti, ix, ar) = (self.s.cat.tabelas.get(&n).cloned(), self.s.cat.indices.get(&n).cloned(), self.s.cat.arestas.get(&n).cloned());
        let mut limpar = vec![];
        match (tipo, ti, ix, ar) {
            ("tabela", Some(t), ..) => {
                if let Some(a) = self.s.cat.arestas.values().find(|a| a.de == n || a.para == n) {
                    return regra(format!("a aresta {} usa esta tabela; apague a aresta primeiro", a.nome));
                }
                if let Some((c, _)) = self.s.cat.referencias(&t).iter().find(|(c, _)| self.s.ligacoes && c.id != t.id) {
                    return regra(format!("a tabela {} aponta para esta; apague-a primeiro", c.nome));
                }
                limpar.push(prefixo(1, t.id));
                limpar.extend(self.s.cat.indices_de(&t).map(|i| prefixo(4, i.id)));
                self.mudar_catalogo(|c| {
                    c.tabelas.remove(&n);
                    c.indices.retain(|_, i| i.tabela != n);
                })?;
            }
            ("índice", _, Some(i), _) => {
                limpar.push(prefixo(4, i.id));
                self.mudar_catalogo(|c| drop(c.indices.remove(&n)))?;
            }
            ("aresta", _, _, Some(a)) => {
                limpar.extend([prefixo(2, a.id), prefixo(3, a.id)]);
                self.mudar_catalogo(|c| drop(c.arestas.remove(&n)))?;
            }
            _ if se_existe => {}
            _ => return Err(Erro::Sql(format!("{tipo} {nome} não existe"))),
        }
        for p in limpar {
            for k in self.chaves(&p)? {
                self.tirar(&k)?;
            }
        }
        Ok(())
    }

    // ---------- linhas ----------

    fn chave_indice(i: &Indice, l: &Linha) -> Vec<u8> {
        let mut k = prefixo(4, i.id);
        campos_indice(i, &l.vals).iter().for_each(|v| v.chave(&mut k));
        l.id.chave_id(&mut k);
        k
    }

    /// Se a linha entra no índice; só muda em índice parcial.
    fn cabe(i: &Indice, l: &Arc<Linha>) -> Res<bool> {
        i.onde.as_ref().map_or(Ok(true), |(_, e)| Ok(atende(e, l)? == Some(true)))
    }

    /// Linha que tem estes valores em um índice único, já preparados por `campos_indice`.
    fn achar_unico(&self, t: &Tabela, i: &Indice, vals: &[Valor], exceto: Option<&Valor>) -> Res<Option<Valor>> {
        let mut p = prefixo(4, i.id);
        vals.iter().for_each(|v| v.chave(&mut p));
        let params = Params::default();
        let leitura = self.leitura(&params);
        let mut r = None;
        self.m.varrer::<Erro>(&self.s.raiz, &p, depois(&p).as_deref(), false, &mut |_, id| {
            let (id, _) = Valor::de_chave_id(id)?;
            if Some(&id) != exceto {
                // A chave arredonda números grandes; confere o valor de verdade.
                let o = leitura.linha(t, &id)?.ok_or_else(|| Erro::Corrompido(format!("índice {}", i.nome)))?;
                if campos_indice(i, &o.vals).iter().zip(vals).all(|(a, b)| a.ordem(b).is_eq()) {
                    r = Some(id);
                }
            }
            Ok(r.is_none())
        })?;
        Ok(r)
    }

    /// Outra linha com os mesmos valores em um índice único.
    fn rival(&self, t: &Tabela, i: &Indice, l: &Arc<Linha>) -> Res<Option<Valor>> {
        let meus = campos_indice(i, &l.vals);
        if !i.unico || meus.iter().any(Valor::nulo) || !Self::cabe(i, l)? {
            return Ok(None);
        }
        self.achar_unico(t, i, &meus, Some(&l.id))
    }

    fn indexar(&mut self, t: &Tabela, i: &Indice, l: &Arc<Linha>) -> Res<()> {
        if !Self::cabe(i, l)? {
            return Ok(());
        }
        if self.rival(t, i, l)?.is_some() {
            let v: Vec<_> = campos_indice(i, &l.vals).iter().map(Valor::texto).collect();
            return regra(format!("valor repetido em {} ({})", i.nome, v.join(", ")));
        }
        let mut id = vec![];
        l.id.chave_id(&mut id);
        self.por(&Self::chave_indice(i, l), &id)
    }

    /// Ajusta os tipos e confere NOT NULL e CHECK.
    fn validar(&self, t: &Tabela, id: &Valor, vals: Vec<Valor>) -> Res<Arc<Linha>> {
        let vals = vals.into_iter().zip(&t.colunas).map(|(v, c)| ajustar(c, &t.nome, v)).collect::<Res<Vec<_>>>()?;
        let l = Arc::new(Linha { id: id.clone(), vals });
        for (texto, e) in &t.checks {
            if atende(e, &l)? == Some(false) {
                return regra(format!("a linha não atende a CHECK ({texto}) de {}", t.nome));
            }
        }
        Ok(l)
    }

    // ---------- chaves estrangeiras ----------

    /// Para onde a chave aponta: a tabela, as colunas e o índice único delas (nenhum se for a chave da linha).
    fn alvo(&self, l: &Ligacao) -> Res<(Arc<Tabela>, Vec<usize>, Option<Arc<Indice>>)> {
        let t = self.s.cat.tabela(&l.tabela)?;
        let cols = match (&l.alvo[..], t.pk) {
            ([], Some(i)) => vec![i],
            ([], None) => t.chave.clone(),
            (a, _) => posicoes(&t.colunas, &Some(a.to_vec()), &t.nome)?,
        };
        if cols.len() == l.colunas.len() {
            if t.pk.is_some_and(|i| cols == [i]) {
                return Ok((t, cols, None));
            }
            let serve = |i: &&Arc<Indice>| {
                i.unico && i.onde.is_none() && i.campos.len() == cols.len() && i.campos.iter().all(|(c, p)| p.is_empty() && cols.contains(c))
            };
            let i = self.s.cat.indices_de(&t).find(serve).cloned();
            if i.is_some() {
                return Ok((t, cols, i));
            }
        }
        regra(format!("FOREIGN KEY precisa apontar para PRIMARY KEY ou UNIQUE de {}", t.nome))
    }

    fn tem_alvo(&self, t: &Tabela, cols: &[usize], ix: &Option<Arc<Indice>>, vals: &[Valor]) -> Res<bool> {
        let Some(ix) = ix else {
            return Ok(match Leitura::como_id(t, vals[0].clone()) {
                Some(id) => self.m.ler(&self.s.raiz, &chave_linha(t.id, &id))?.is_some(),
                None => false,
            });
        };
        let mut v = vec![];
        for ((c, _), sem) in ix.campos.iter().zip(&ix.sem_caixa) {
            let x = vals[cols.iter().position(|x| x == c).unwrap()].clone();
            let Ok(x) = x.para(t.colunas[*c].tipo) else { return Ok(false) };
            v.push(if *sem { x.sem_caixa() } else { x });
        }
        Ok(self.achar_unico(t, ix, &v, None)?.is_some())
    }

    /// Chave estrangeira desta linha que não tem correspondente.
    fn orfa(&self, t: &Tabela, l: &Linha) -> Res<Option<usize>> {
        for (n, g) in t.ligacoes.iter().enumerate() {
            let v: Vec<Valor> = g.colunas.iter().map(|i| l.vals[*i].clone()).collect();
            if v.iter().any(Valor::nulo) {
                continue;
            }
            let (alvo, cols, ix) = self.alvo(g)?;
            if !self.tem_alvo(&alvo, &cols, &ix, &v)? {
                return Ok(Some(n));
            }
        }
        Ok(None)
    }

    /// Linhas de `c` cuja chave estrangeira tem estes valores.
    fn filhas(&self, c: &Tabela, g: &Ligacao, mae: &Tabela, cols: &[usize], vals: &[Valor]) -> Res<Vec<Arc<Linha>>> {
        let mut onde: Option<Expr> = None;
        for ((col, v), m) in g.colunas.iter().zip(vals).zip(cols) {
            let nome = Expr::Nome(vec![Passo::Campo(c.colunas[*col].nome.clone())]);
            let v = Expr::Lit(v.clone());
            let v = if mae.colunas[*m].sem_caixa { Expr::SemCaixa(Box::new(v)) } else { v };
            let e = Expr::Bin(Op::Igual, Box::new(nome), Box::new(v));
            onde = Some(match onde {
                Some(o) => Expr::Bin(Op::E, Box::new(o), Box::new(e)),
                None => e,
            });
        }
        self.leitura(&Params::default()).achar(&c.nome, &onde)
    }

    /// Confere, no fim do comando, as chaves estrangeiras que ele pode ter quebrado.
    fn conferir(&mut self) -> Res<()> {
        let params = Params::default();
        for p in std::mem::take(&mut self.pendentes) {
            match p {
                Pendente::Filha(t, id) => {
                    let Some(l) = self.leitura(&params).linha(&t, &id)? else { continue };
                    if let Some(n) = self.orfa(&t, &l)? {
                        let g = &t.ligacoes[n];
                        let v: Vec<_> = g.colunas.iter().map(|i| l.vals[*i].texto()).collect();
                        return regra(format!("FOREIGN KEY: {} não tem {} ({})", g.tabela, v.join(", "), t.nome));
                    }
                }
                Pendente::Mae(t, vals) => {
                    for (c, g) in self.s.cat.referencias(&t) {
                        let (_, cols, ix) = self.alvo(&g)?;
                        let v: Vec<Valor> = cols.iter().map(|i| vals[*i].clone()).collect();
                        if v.iter().any(Valor::nulo) || self.tem_alvo(&t, &cols, &ix, &v)? {
                            continue;
                        }
                        if !self.filhas(&c, &g, &t, &cols, &v)?.is_empty() {
                            let v: Vec<_> = v.iter().map(Valor::texto).collect();
                            return regra(format!("FOREIGN KEY: {} ainda usa {} de {}", c.nome, v.join(", "), t.nome));
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn pende_filha(&mut self, t: &Arc<Tabela>, id: &Valor) {
        if self.s.ligacoes && !t.ligacoes.is_empty() {
            self.pendentes.push(Pendente::Filha(t.clone(), id.clone()));
        }
    }
    fn pende_mae(&mut self, t: &Arc<Tabela>, vals: &[Valor]) {
        if self.s.ligacoes && !self.s.cat.referencias(t).is_empty() {
            self.pendentes.push(Pendente::Mae(t.clone(), vals.to_vec()));
        }
    }

    // ---------- PRAGMA ----------

    fn pragma(&mut self, n: &str, v: Option<&str>) -> Res<Resultado> {
        let tabela = |cols: &[&str], linhas: Vec<Vec<Valor>>| {
            Ok(Resultado { colunas: cols.iter().map(|c| c.to_string()).collect(), linhas, ..Default::default() })
        };
        let texto = |t: &str| Valor::Texto(t.into());
        match n {
            "foreign_keys" => {
                let Some(v) = v else { return tabela(&["foreign_keys"], vec![vec![Valor::Int(self.s.ligacoes as i64)]]) };
                let liga = match v.to_lowercase().as_str() {
                    "on" | "1" | "true" | "yes" => true,
                    "off" | "0" | "false" | "no" => false,
                    _ => return Err(Erro::Sql("foreign_keys aceita ON ou OFF".into())),
                };
                if self.s.em_tx && liga != self.s.ligacoes {
                    return regra("foreign_keys não pode mudar dentro de uma transação");
                }
                self.s.ligacoes = liga;
                Ok(Resultado::default())
            }
            "foreign_key_check" => {
                let params = Params::default();
                let mut r = vec![];
                for t in self.s.cat.tabelas.values().filter(|t| v.map_or(true, |v| min(v) == min(&t.nome))) {
                    for l in if t.ligacoes.is_empty() { vec![] } else { self.leitura(&params).achar(&t.nome, &None)? } {
                        if let Some(g) = self.orfa(t, &l)? {
                            r.push(vec![texto(&t.nome), l.id.clone(), texto(&t.ligacoes[g].tabela), Valor::Int(g as i64)]);
                        }
                    }
                }
                tabela(&["table", "rowid", "parent", "fkid"], r)
            }
            "table_info" => {
                let Some(v) = v else { return Err(Erro::Sql("use PRAGMA table_info(tabela)".into())) };
                let Ok(t) = self.s.cat.tabela(v) else { return tabela(&["cid", "name", "type", "notnull", "dflt_value", "pk"], vec![]) };
                let pk = |i: usize| if t.pk == Some(i) { 1 } else { t.chave.iter().position(|c| *c == i).map_or(0, |p| p as i64 + 1) };
                let l = t.colunas.iter().enumerate().map(|(i, c)| {
                    let padrao = c.padrao.as_ref().map_or(Valor::Nulo, |p| texto(&p.0));
                    vec![Valor::Int(i as i64), texto(&c.nome), texto(c.tipo.nome()), Valor::Int(c.nao_nulo as i64), padrao, Valor::Int(pk(i))]
                });
                tabela(&["cid", "name", "type", "notnull", "dflt_value", "pk"], l.collect())
            }
            "table_list" => {
                let c = &self.s.cat;
                let t = c.tabelas.values().map(|t| (&t.nome, "table", t.colunas.len()));
                let a = c.arestas.values().map(|a| (&a.nome, "edge", a.colunas.len() + 2));
                tabela(&["name", "type", "ncol"], t.chain(a).map(|(n, t, c)| vec![texto(n), texto(t), Valor::Int(c as i64)]).collect())
            }
            "user_version" => tabela(&["user_version"], vec![vec![Valor::Int(self.s.cat.versao)]]),
            "integrity_check" | "quick_check" => {
                self.verificar()?;
                tabela(&[n], vec![vec![texto("ok")]])
            }
            // Ajustes de desempenho do SQLite que não mudam o resultado de nada aqui.
            "journal_mode" | "synchronous" | "busy_timeout" | "cache_size" | "temp_store" | "mmap_size" | "optimize" | "encoding" => {
                Ok(Resultado::default())
            }
            _ => Err(Erro::Sql(format!("PRAGMA {n} não existe"))),
        }
    }

    fn indices(&self, t: &Tabela) -> Vec<Arc<Indice>> {
        self.s.cat.indices_de(t).cloned().collect()
    }

    fn inserir(&mut self, tabela: &str, colunas: Option<Vec<String>>, origem: Origem, conflito: Conflito, params: &Params) -> Res<Resultado> {
        let (linhas, colunas) = {
            let l = self.leitura(params);
            match origem {
                Origem::Valores(v) => (v.iter().map(|v| v.iter().map(|e| l.valor(e)).collect()).collect::<Res<Vec<Vec<_>>>>()?, colunas),
                Origem::Consulta(q) => (l.consultar(&q)?.linhas, colunas),
                Origem::Padrao => (vec![vec![]], Some(vec![])),
            }
        };
        self.inserir_linhas(tabela, &colunas, linhas, &conflito, params)
    }

    fn inserir_linhas(&mut self, tabela: &str, colunas: &Option<Vec<String>>, linhas: Vec<Vec<Valor>>, conflito: &Conflito, params: &Params) -> Res<Resultado> {
        let mut r = Resultado::default();
        if self.s.cat.arestas.contains_key(&min(tabela)) {
            return regra(format!("{tabela} é uma aresta; use INSERT EDGE {tabela} FROM x TO y"));
        }
        let t = self.s.cat.tabela(tabela)?;
        let pos = posicoes(&t.colunas, colunas, &t.nome)?;
        // Em ON CONFLICT (...) DO UPDATE: o índice que diz qual é a linha em conflito.
        let alvo = match conflito {
            Conflito::Atualiza(cols, ..) => {
                let g = Ligacao { colunas: vec![0; cols.len()], tabela: min(&t.nome), alvo: cols.clone(), apagar: Acao::Impede };
                let Ok((_, _, i)) = self.alvo(&g) else { return Err(Erro::Sql("ON CONFLICT precisa das colunas de uma PRIMARY KEY ou UNIQUE".into())) };
                Some(i)
            }
            _ => None,
        };
        let padroes = t.colunas.iter().map(|c| self.padrao(c, params)).collect::<Res<Vec<_>>>()?;
        let indices = self.indices(&t);
        // Índice que não precisa conferir repetição fica para o fim: em ordem, entra mais rápido.
        let (adiados, na_hora): (Vec<_>, Vec<_>) = indices.iter().cloned().partition(|i| !i.unico && *conflito == Conflito::Erro && linhas.len() > 1);
        let mut chaves = vec![];
        let mut ultimo: Option<i64> = None;
        for dados in linhas {
            if dados.len() != pos.len() {
                return Err(Erro::Sql(format!("{} espera {} valores, mas recebeu {}", t.nome, pos.len(), dados.len())));
            }
            let mut vals = padroes.clone();
            for (p, v) in pos.iter().zip(dados) {
                vals[*p] = v;
            }
            let dados_sem_chave = t.pk.is_none_or(|i| vals[i].nulo());
            let id = match t.pk {
                Some(i) if !(vals[i].nulo() && t.colunas[i].tipo == Tipo::Int) => {
                    if vals[i].nulo() {
                        return regra(format!("{}.{} é a chave e não pode ser nulo", t.nome, t.colunas[i].nome));
                    }
                    ajustar(&t.colunas[i], &t.nome, vals[i].clone())?
                }
                _ => match ultimo.and_then(|u| u.checked_add(1)) {
                    Some(n) => Valor::Int(n),
                    None => self.proximo_id(&t)?,
                },
            };
            if let Some(i) = t.pk {
                vals[i] = id.clone();
            }
            let nova = self.validar(&t, &id, vals)?;
            let ja = self.m.ler(&self.s.raiz, &chave_linha(t.id, &nova.id))?.is_some();
            if let (Some(alvo), Conflito::Atualiza(_, mudancas, onde)) = (&alvo, conflito) {
                let rival = match alvo {
                    Some(i) => self.rival(&t, i, &nova)?,
                    None => ja.then(|| nova.id.clone()),
                };
                if let Some(id) = rival {
                    let l = self.leitura(params);
                    let velha = l.linha(&t, &id)?.ok_or_else(|| Erro::Corrompido(t.nome.clone()))?;
                    let fontes = l.fontes_de(&t.nome, true)?;
                    let env = vec![Some(velha.clone()), Some(nova.clone())];
                    if let Some(o) = onde {
                        if l.calcular_em(&l.ligar_em(&fontes, o)?, &fontes, &env)?.verdade() != Some(true) {
                            continue;
                        }
                    }
                    let m = Self::mudancas(&l, &t.nome, &t.colunas, mudancas, &fontes)?;
                    let v = Self::mudada(&l, &m, &fontes, &env, velha.vals.clone(), 0)?;
                    self.trocar_linhas(&t, vec![(velha, v)])?;
                    r.afetadas += 1;
                    continue;
                }
            }
            let mut rivais = vec![];
            if ja {
                if !matches!(conflito, Conflito::Ignora | Conflito::Troca) {
                    return regra(format!("a chave {} já existe em {}", nova.id.texto(), t.nome));
                }
                rivais.push(nova.id.clone());
            }
            if matches!(conflito, Conflito::Ignora | Conflito::Troca) {
                for i in &indices {
                    rivais.extend(self.rival(&t, i, &nova)?);
                }
            }
            if !rivais.is_empty() {
                if *conflito == Conflito::Ignora {
                    continue;
                }
                for id in rivais {
                    let l = self.leitura(params).linha(&t, &id)?;
                    if let Some(l) = l {
                        if id == nova.id {
                            self.desindexar(&t, &l)?; // a linha é trocada, e o que aponta para ela continua
                            self.pende_mae(&t, &l.vals);
                        } else {
                            self.apagar_linha(&t, &l, false)?;
                        }
                    }
                }
            }
            for i in &na_hora {
                self.indexar(&t, i, &nova)?;
            }
            for i in &adiados {
                if Self::cabe(i, &nova)? {
                    let mut id = vec![];
                    nova.id.chave_id(&mut id);
                    chaves.push((Self::chave_indice(i, &nova), id));
                }
            }
            let b = self.bytes(&nova.vals, t.pk);
            self.por(&chave_linha(t.id, &nova.id), &b)?;
            self.pende_filha(&t, &nova.id);
            r.afetadas += 1;
            // Depois do maior número vem sempre o seguinte; não é preciso procurar de novo.
            // Só quando nenhuma linha é ignorada ou apagada no caminho.
            ultimo = match (&nova.id, ultimo) {
                _ if *conflito != Conflito::Erro => None,
                (Valor::Int(n), Some(u)) => Some(u.max(*n)),
                (Valor::Int(n), None) if dados_sem_chave => Some(*n),
                _ => None,
            };
            r.ultimo_id = Some(nova.id.clone());
        }
        chaves.sort_unstable();
        for (k, id) in &chaves {
            self.por(k, id)?;
        }
        Ok(r)
    }

    fn proximo_id(&self, t: &Tabela) -> Res<Valor> {
        let p = prefixo(1, t.id);
        let mut ultimo = 0;
        self.m.varrer::<Erro>(&self.s.raiz, &p, depois(&p).as_deref(), true, &mut |k, _| {
            if let (Valor::Int(i), _) = Valor::de_chave_id(&k[5..])? {
                ultimo = i.max(0);
            }
            Ok(false)
        })?;
        ultimo.checked_add(1).map(Valor::Int).map_or_else(|| regra("acabaram os números para a chave"), Ok)
    }

    fn desindexar(&mut self, t: &Tabela, l: &Arc<Linha>) -> Res<()> {
        for i in self.indices(t) {
            if Self::cabe(&i, l)? {
                self.tirar(&Self::chave_indice(&i, l))?;
            }
        }
        Ok(())
    }

    /// Arestas ligadas à linha, como (aresta, chave de saída).
    fn ligadas(&self, t: &Tabela, id: &Valor) -> Res<Vec<(Arc<Aresta>, Vec<u8>)>> {
        let (n, mut v) = (min(&t.nome), vec![]);
        for a in self.s.cat.arestas.values() {
            if a.de == n {
                v.extend(self.chaves(&prefixo_ponta(a.id, true, id))?.into_iter().map(|k| (a.clone(), k)));
            }
            if a.para == n {
                for k in self.chaves(&prefixo_ponta(a.id, false, id))? {
                    let (de, para, n) = abrir_aresta(&k)?;
                    if a.de != a.para || de != para {
                        v.push((a.clone(), chave_aresta(a.id, true, &de, &para, n)));
                    }
                }
            }
        }
        Ok(v)
    }

    /// Apaga a linha e, por ON DELETE, o que depende dela.
    fn apagar_linha(&mut self, t: &Arc<Tabela>, l: &Arc<Linha>, soltar: bool) -> Res<()> {
        let mut fila = vec![(t.clone(), l.clone())];
        while let Some((t, l)) = fila.pop() {
            let ligadas = self.ligadas(&t, &l.id)?;
            if let (Some((a, _)), false) = (ligadas.first(), soltar) {
                return regra(format!(
                    "a linha {} de {} tem arestas ({}); use DETACH DELETE para apagar tudo junto",
                    l.id.texto(), t.nome, a.nome
                ));
            }
            if !self.tirar(&chave_linha(t.id, &l.id))? {
                continue; // já foi, por outro caminho
            }
            for (a, k) in ligadas {
                self.apagar_aresta(&a, &k)?;
            }
            self.desindexar(&t, &l)?;
            if !self.s.ligacoes {
                continue;
            }
            for (c, g) in self.s.cat.referencias(&t) {
                if g.apagar == Acao::Impede {
                    continue;
                }
                let (_, cols, _) = self.alvo(&g)?;
                let v: Vec<Valor> = cols.iter().map(|i| l.vals[*i].clone()).collect();
                if v.iter().any(Valor::nulo) {
                    continue;
                }
                let filhas = self.filhas(&c, &g, &t, &cols, &v)?;
                if g.apagar == Acao::Cascata {
                    fila.extend(filhas.into_iter().map(|f| (c.clone(), f)));
                } else {
                    let soltas = filhas.into_iter().map(|f| {
                        let mut v = f.vals.clone();
                        g.colunas.iter().for_each(|i| v[*i] = Valor::Nulo);
                        (f, v)
                    });
                    self.trocar_linhas(&c, soltas.collect())?;
                }
            }
            self.pende_mae(&t, &l.vals);
        }
        Ok(())
    }

    /// Prepara as mudanças de SET: coluna, caminho no documento e valor.
    fn mudancas(l: &Leitura, nome: &str, colunas: &[Coluna], m: &[(Vec<Passo>, Expr)], fontes: &Arc<Vec<Fonte>>) -> Res<Vec<Mudanca>> {
        let uma = |(c, e): &(Vec<Passo>, Expr)| {
            let Passo::Campo(n) = &c[0] else { unreachable!() };
            let Some(i) = colunas.iter().position(|c| min(&c.nome) == min(n)) else {
                return Err(Erro::Sql(format!("{nome} não tem a coluna {n} para mudar")));
            };
            if c.len() > 1 && colunas[i].tipo != Tipo::Doc {
                return regra(format!("{n} não é DOC e não tem campos"));
            }
            Ok((i, c[1..].to_vec(), l.ligar_em(fontes, e)?))
        };
        m.iter().map(uma).collect()
    }
    /// Valores da linha depois das mudanças, todas calculadas sobre os valores antigos.
    fn mudada(l: &Leitura, m: &[Mudanca], fontes: &Arc<Vec<Fonte>>, env: &Env, mut v: Vec<Valor>, base: usize) -> Res<Vec<Valor>> {
        for (i, p, e) in m {
            let x = l.calcular_em(e, fontes, env)?;
            v[base + i] = if p.is_empty() { x } else { mudar(std::mem::replace(&mut v[base + i], Valor::Nulo), p, x)? };
        }
        Ok(v)
    }

    fn atualizar(&mut self, nome: &str, m: Vec<(Vec<Passo>, Expr)>, onde: Option<Expr>, params: &Params) -> Res<u64> {
        let aresta = self.s.cat.arestas.get(&min(nome)).cloned();
        let colunas = match &aresta {
            Some(a) => a.colunas.clone(),
            None => self.s.cat.tabela(nome)?.colunas.clone(),
        };
        let prontas = {
            let l = self.leitura(params);
            let fontes = l.fontes_de(nome, false)?;
            let m = Self::mudancas(&l, nome, &colunas, &m, &fontes)?;
            let base = if aresta.is_some() { 2 } else { 0 };
            // Calcula tudo sobre os valores antigos antes de mudar qualquer linha.
            let mut v = vec![];
            for a in l.achar(nome, &onde)? {
                let novos = Self::mudada(&l, &m, &fontes, &vec![Some(a.clone())], a.vals.clone(), base)?;
                v.push((a, novos));
            }
            v
        };
        let n = prontas.len() as u64;
        if let Some(a) = aresta {
            for (l, v) in prontas {
                let Valor::Int(num) = l.id else { unreachable!() };
                let v = v[2..].iter().zip(&a.colunas).map(|(v, c)| ajustar(c, nome, v.clone())).collect::<Res<Vec<_>>>()?;
                self.por(&chave_aresta(a.id, true, &l.vals[0], &l.vals[1], num as u32), &self.bytes(&v, None))?;
            }
            return Ok(n);
        }
        let t = self.s.cat.tabela(nome)?;
        self.trocar_linhas(&t, prontas)?;
        Ok(n)
    }

    /// Troca os valores de várias linhas de uma vez.
    fn trocar_linhas(&mut self, t: &Arc<Tabela>, linhas: Vec<(Arc<Linha>, Vec<Valor>)>) -> Res<()> {
        let mut novas = vec![];
        for (l, vals) in linhas {
            let nova = self.validar(t, &l.id, vals)?;
            let id = t.pk.map_or(l.id.clone(), |i| nova.vals[i].clone());
            let nova = if id == l.id { nova } else { Arc::new(Linha { id, vals: nova.vals.clone() }) };
            novas.push((l, nova));
        }
        // Só mexe nos índices em que algo mudou. Tira tudo antes de pôr, para
        // `SET id = id + 1` não esbarrar nas vizinhas.
        let indices = self.indices(t);
        let mut mexer = vec![];
        for (l, nova) in &novas {
            for i in &indices {
                let (antes, agora) = (Self::cabe(i, l)?, Self::cabe(i, nova)?);
                let k = Self::chave_indice(i, l);
                if antes != agora || (agora && k != Self::chave_indice(i, nova)) || (agora && campos_indice(i, &l.vals) != campos_indice(i, &nova.vals)) {
                    if antes {
                        self.tirar(&k)?;
                    }
                    mexer.push((i.clone(), nova.clone()));
                }
            }
            if l.id != nova.id {
                if nova.id.nulo() {
                    return regra(format!("a chave de {} não pode ser nula", t.nome));
                }
                if let Some((a, _)) = self.ligadas(t, &l.id)?.first() {
                    return regra(format!("a linha {} tem arestas ({}); a chave não pode mudar", l.id.texto(), a.nome));
                }
                self.tirar(&chave_linha(t.id, &l.id))?;
            }
        }
        for (l, nova) in &novas {
            let k = chave_linha(t.id, &nova.id);
            if l.id != nova.id && self.m.ler(&self.s.raiz, &k)?.is_some() {
                return regra(format!("a chave {} já existe em {}", nova.id.texto(), t.nome));
            }
            let b = self.bytes(&nova.vals, t.pk);
            self.por(&k, &b)?;
        }
        for (i, l) in &mexer {
            self.indexar(t, i, l)?;
        }
        for (l, nova) in &novas {
            if t.ligacoes.iter().any(|g| g.colunas.iter().any(|i| l.vals[*i] != nova.vals[*i])) {
                self.pende_filha(t, &nova.id);
            }
            if l.id != nova.id || l.vals != nova.vals {
                self.pende_mae(t, &l.vals);
            }
        }
        Ok(())
    }

    // ---------- arestas ----------

    fn inserir_aresta(&mut self, a: &Aresta, de: Valor, para: Valor, colunas: &Option<Vec<String>>, valores: Vec<Valor>, params: &Params) -> Res<()> {
        let mut ids = vec![];
        for (v, nome) in [(de, &a.de), (para, &a.para)] {
            let t = self.s.cat.tabela(nome)?;
            let texto = v.texto();
            let id = Leitura::como_id(&t, v);
            let tem = match &id {
                Some(id) => self.m.ler(&self.s.raiz, &chave_linha(t.id, id))?.is_some(),
                None => false,
            };
            if !tem {
                return regra(format!("{} não tem a linha {texto}", t.nome));
            }
            ids.extend(id);
        }
        let (para, de) = (ids.pop().unwrap(), ids.pop().unwrap());
        let mut vals = a.colunas.iter().map(|c| self.padrao(c, params)).collect::<Res<Vec<_>>>()?;
        if !valores.is_empty() || colunas.is_some() {
            let pos = posicoes(&a.colunas, colunas, &a.nome)?;
            if pos.len() != valores.len() {
                return Err(Erro::Sql(format!("{} espera {} valores, mas recebeu {}", a.nome, pos.len(), valores.len())));
            }
            for (p, v) in pos.into_iter().zip(valores) {
                vals[p] = v;
            }
        }
        let vals = vals.into_iter().zip(&a.colunas).map(|(v, c)| ajustar(c, &a.nome, v)).collect::<Res<Vec<_>>>()?;
        let k = chave_aresta(a.id, true, &de, &para, 0);
        let mut n = 0;
        self.m.varrer::<Erro>(&self.s.raiz, &k[..k.len() - 4], depois(&k[..k.len() - 4]).as_deref(), true, &mut |k, _| {
            n = abrir_aresta(k)?.2 + 1;
            Ok(false)
        })?;
        self.por(&chave_aresta(a.id, true, &de, &para, n), &self.bytes(&vals, None))?;
        self.por(&chave_aresta(a.id, false, &de, &para, n), &[])
    }

    /// `k` é a chave no sentido de saída.
    fn apagar_aresta(&mut self, a: &Aresta, k: &[u8]) -> Res<bool> {
        let (de, para, n) = abrir_aresta(k)?;
        self.tirar(&chave_aresta(a.id, false, &de, &para, n))?;
        self.tirar(k)
    }

    // ---------- conferência ----------

    /// Lê tudo e confere índices e arestas contra as linhas.
    fn verificar(&self) -> Res<u64> {
        let n = self.m.verificar()?;
        let params = Params::default();
        let l = self.leitura(&params);
        let ruim = |m: String| Err(Erro::Corrompido(m));
        for t in self.s.cat.tabelas.values() {
            let linhas = l.achar(&t.nome, &None)?;
            for i in self.s.cat.indices_de(t) {
                let mut n = 0;
                for x in &linhas {
                    if !Self::cabe(i, x)? {
                        continue;
                    }
                    n += 1;
                    if self.m.ler(&self.s.raiz, &Self::chave_indice(i, x))?.is_none() {
                        return ruim(format!("índice {} sem a linha {}", i.nome, x.id.texto()));
                    }
                }
                if self.chaves(&prefixo(4, i.id))?.len() != n {
                    return ruim(format!("índice {} tem entradas sobrando", i.nome));
                }
            }
        }
        for a in self.s.cat.arestas.values() {
            let (de, para) = (self.s.cat.tabela(&a.de)?, self.s.cat.tabela(&a.para)?);
            let ida = self.chaves(&prefixo(2, a.id))?;
            if ida.len() != self.chaves(&prefixo(3, a.id))?.len() {
                return ruim(format!("aresta {} com sentidos diferentes", a.nome));
            }
            for k in ida {
                let (d, p, n) = abrir_aresta(&k)?;
                let volta = self.m.ler(&self.s.raiz, &chave_aresta(a.id, false, &d, &p, n))?.is_some();
                if !volta || l.linha(&de, &d)?.is_none() || l.linha(&para, &p)?.is_none() {
                    return ruim(format!("aresta {} de {} para {}", a.nome, d.texto(), p.texto()));
                }
            }
        }
        Ok(n)
    }

    /// Comandos que recriam a estrutura do banco.
    fn esquema(&self) -> Vec<String> {
        let aspas = |n: &str| {
            let simples = n.chars().all(|c| c.is_alphanumeric() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit());
            if simples { n.to_string() } else { format!("\"{}\"", n.replace('"', "\"\"")) }
        };
        let col = |c: &Coluna, pk: bool| {
            let mut s = format!("{} {}", aspas(&c.nome), c.tipo.nome());
            if pk {
                s += " PRIMARY KEY";
            }
            if c.nao_nulo {
                s += " NOT NULL";
            }
            if let Some((p, _)) = &c.padrao {
                s += &format!(" DEFAULT {p}");
            }
            if c.sem_caixa {
                s += " COLLATE NOCASE";
            }
            s
        };
        let mut v = vec![];
        for t in self.s.cat.tabelas.values() {
            let mut c: Vec<_> = t.colunas.iter().enumerate().map(|(i, c)| col(c, t.pk == Some(i))).collect();
            let nomes = |l: &[usize]| l.iter().map(|i| aspas(&t.colunas[*i].nome)).collect::<Vec<_>>().join(", ");
            if !t.chave.is_empty() {
                c.push(format!("PRIMARY KEY ({})", nomes(&t.chave)));
            }
            c.extend(t.checks.iter().map(|k| format!("CHECK ({})", k.0)));
            for g in &t.ligacoes {
                let alvo: Vec<_> = g.alvo.iter().map(|a| aspas(a)).collect();
                let alvo = if alvo.is_empty() { String::new() } else { format!(" ({})", alvo.join(", ")) };
                let apagar = match g.apagar {
                    Acao::Impede => "",
                    Acao::Cascata => " ON DELETE CASCADE",
                    Acao::Anula => " ON DELETE SET NULL",
                };
                let mae = self.s.cat.tabelas.get(&g.tabela).map_or(&g.tabela, |t| &t.nome);
                c.push(format!("FOREIGN KEY ({}) REFERENCES {}{alvo}{apagar}", nomes(&g.colunas), aspas(mae)));
            }
            v.push(format!("CREATE TABLE {} (\n  {}\n);", aspas(&t.nome), c.join(",\n  ")));
            for i in self.s.cat.indices_de(t) {
                let da_chave = !t.chave.is_empty() && i.unico && i.onde.is_none() && i.campos.len() == t.chave.len();
                if da_chave && i.campos.iter().zip(&t.chave).all(|((c, p), k)| p.is_empty() && c == k) {
                    continue; // já vem com PRIMARY KEY
                }
                let onde = i.onde.as_ref().map_or(String::new(), |o| format!(" WHERE {}", o.0));
                let campos: Vec<_> = i
                    .campos
                    .iter()
                    .map(|(c, p)| {
                        p.iter().fold(aspas(&t.colunas[*c].nome), |s, p| match p {
                            Passo::Campo(n) => format!("{s}.{}", aspas(n)),
                            Passo::Item(n) => format!("{s}[{n}]"),
                        })
                    })
                    .collect();
                let u = if i.unico { "UNIQUE " } else { "" };
                v.push(format!("CREATE {u}INDEX {} ON {} ({}){onde};", aspas(&i.nome), aspas(&t.nome), campos.join(", ")));
            }
        }
        for a in self.s.cat.arestas.values() {
            let c: Vec<_> = a.colunas.iter().map(|c| col(c, false)).collect();
            let c = if c.is_empty() { String::new() } else { format!(" ({})", c.join(", ")) };
            let t = |n: &String| aspas(self.s.cat.tabelas.get(n).map_or(n, |t| &t.nome));
            v.push(format!("CREATE EDGE {} FROM {} TO {}{c};", aspas(&a.nome), t(&a.de), t(&a.para)));
        }
        v
    }
}
