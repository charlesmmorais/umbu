//! Motor de arquivo: árvore B+ que nunca altera dados no lugar.
//!
//! O arquivo tem dois blocos de cabeçalho e, depois deles, uma sequência de
//! commits. Cada commit é um registro único, com os nós novos da árvore e uma
//! verificação que cobre tudo, completado até o fim do bloco. Se a energia cai
//! no meio, a verificação falha e vale o commit anterior.

use crate::armazem::Armazem;
use crate::banco::SenhaCopia;
use crate::cofre::{sortear, Cofre, Fechadura, CUSTO, EXTRA};
use crate::erro::{Erro, Res};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub type B = Arc<[u8]>;

const BLOCO: u64 = 4096;
/// A versão 1 é a do Umbu 0.1, sem criptografia; a 2 é a do 0.2; a 3 grava nós e
/// valores compactos. As antigas ainda são lidas e gravadas. Compactar leva da 2 à 3.
const VERSAO: u32 = 3;
/// Tamanho a partir do qual um nó é dividido.
const NO_MAX: usize = 2048;
/// Parte usada do cabeçalho de commit, antes da autenticação.
const CAB_USADO: usize = 80;
/// Árvore de verdade tem menos de 10 níveis; mais que isto é arquivo adulterado.
const NIVEIS: u32 = 40;
/// A cada tantos commits, o cabeçalho guarda onde está o último.
const DICA_A_CADA: u64 = 256;
const CACHE: usize = 8192;
/// Abaixo disto a compactação automática nunca acontece.
const COMPACTAR_MIN: u64 = 64 << 20;

/// Chaves e valores em um bloco só de memória, para copiar e ler o nó sem
/// reservar memória a cada item.
#[derive(Clone, Debug, Default)]
pub struct Folha {
    d: Vec<u8>,
    /// Onde começa cada chave e onde ela termina e começa o valor.
    itens: Vec<(u32, u32)>,
}

impl Folha {
    fn len(&self) -> usize {
        self.itens.len()
    }
    fn fim(&self, i: usize) -> usize {
        self.itens.get(i + 1).map_or(self.d.len(), |x| x.0 as usize)
    }
    fn k(&self, i: usize) -> &[u8] {
        &self.d[self.itens[i].0 as usize..self.itens[i].1 as usize]
    }
    fn v(&self, i: usize) -> &[u8] {
        &self.d[self.itens[i].1 as usize..self.fim(i)]
    }
    fn tam(&self, i: usize) -> usize {
        self.fim(i) - self.itens[i].0 as usize + 8
    }
    /// Quantas chaves são menores que `k`.
    fn antes_de(&self, k: &[u8]) -> usize {
        self.itens.partition_point(|(a, b)| &self.d[*a as usize..*b as usize] < k)
    }
    fn achar(&self, k: &[u8]) -> Result<usize, usize> {
        let i = self.antes_de(k);
        if i < self.len() && self.k(i) == k { Ok(i) } else { Err(i) }
    }
    fn andar(&mut self, de: usize, quanto: i64) {
        for (a, b) in &mut self.itens[de..] {
            *a = (*a as i64 + quanto) as u32;
            *b = (*b as i64 + quanto) as u32;
        }
    }
    fn tirar(&mut self, i: usize) {
        let (a, b) = (self.itens[i].0 as usize, self.fim(i));
        self.d.drain(a..b);
        self.itens.remove(i);
        self.andar(i, -((b - a) as i64));
    }
    fn por(&mut self, i: usize, k: &[u8], v: &[u8]) {
        let a = self.itens.get(i).map_or(self.d.len(), |x| x.0 as usize);
        let t = k.len() + v.len();
        if a == self.d.len() {
            self.d.extend_from_slice(k);
            self.d.extend_from_slice(v);
        } else {
            // Abre espaço com uma cópia só; `splice` iria byte a byte.
            let n = self.d.len();
            self.d.resize(n + t, 0);
            self.d.copy_within(a..n, a + t);
            self.d[a..a + k.len()].copy_from_slice(k);
            self.d[a + k.len()..a + t].copy_from_slice(v);
        }
        self.itens.insert(i, (a as u32, (a + k.len()) as u32));
        self.andar(i + 1, t as i64);
    }
    fn cortar_em(&mut self, i: usize) -> Folha {
        let a = self.itens[i].0;
        let mut r = Folha { d: self.d.split_off(a as usize), itens: self.itens.split_off(i) };
        r.andar(0, -(a as i64));
        r
    }
    fn juntar(&mut self, o: &Folha) {
        let (n, t) = (self.len(), self.d.len());
        self.d.extend_from_slice(&o.d);
        self.itens.extend_from_slice(&o.itens);
        self.andar(n, t as i64);
    }
}

/// Valor achado na árvore, ainda dentro do nó.
pub struct Achado(Arc<No>, usize);
impl std::ops::Deref for Achado {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        let No::Folha(f) = &*self.0 else { unreachable!() };
        f.v(self.1)
    }
}

fn por_num(mut n: u64, s: &mut Vec<u8>) {
    while n >= 128 {
        s.push(n as u8 | 128);
        n >>= 7;
    }
    s.push(n as u8);
}
fn ler_num(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut n = 0u64;
    for bits in (0..64).step_by(7) {
        let x = *b.get(*i)?;
        *i += 1;
        n |= ((x & 127) as u64) << bits;
        if x < 128 {
            return Some(n);
        }
    }
    None
}
fn comum(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

#[derive(Clone, Debug)]
pub enum No {
    Folha(Folha),
    Ramo(Vec<(B, Filho)>),
}

#[derive(Clone, Debug)]
pub enum Filho {
    Disco(u64),
    Mem(Arc<No>),
}

/// Uma versão do banco. Copiar é barato.
pub type Raiz = Option<Filho>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub numero: u64,
    /// Milissegundos desde 1970, em UTC.
    pub horario: i64,
    pos: u64,
    raiz: u64,
    anterior: u64,
}

#[derive(Clone, Debug)]
struct Cab {
    id: u64,
    serie: u64,
    geracao: u64,
    inicio: u64,
    /// Último commit que se sabe sincronizado; 0 se nenhum.
    dica: u64,
    /// Tamanho da área logo após a última compactação.
    compacto: u64,
    versao: u32,
    fechadura: Option<Fechadura>,
}

#[derive(Default)]
struct Cache {
    novo: HashMap<u64, Arc<No>>,
    velho: HashMap<u64, Arc<No>>,
}

impl Cache {
    fn pegar(&mut self, p: u64) -> Option<Arc<No>> {
        if let Some(n) = self.novo.get(&p) {
            return Some(n.clone());
        }
        let n = self.velho.remove(&p)?;
        self.por(p, n.clone());
        Some(n)
    }
    fn por(&mut self, p: u64, n: Arc<No>) {
        if self.novo.len() >= CACHE / 2 {
            self.velho = std::mem::take(&mut self.novo);
        }
        self.novo.insert(p, n);
    }
}

pub struct Motor {
    arm: RefCell<Box<dyn Armazem + Send>>,
    cache: RefCell<Cache>,
    cab: Cab,
    /// Bloco (0 ou 1) onde está o cabeçalho em uso.
    bloco_cab: u64,
    fim: u64,
    atual: Option<Commit>,
    quebrado: bool,
    pub avisos: Vec<String>,
    pub auto_compactar: bool,
    pub compactar_min: u64,
    cofre: Option<Arc<Cofre>>,
    so_leitura: bool,
    /// Commits desde a última dica.
    sem_dica: u64,
    /// Limite de tempo do comando em curso.
    pub prazo: Cell<Option<Instant>>,
    /// Ligado por outra thread para cancelar o comando em curso.
    pub parar: Arc<AtomicBool>,
    passos: Cell<u32>,
}

#[derive(Clone, Default)]
pub struct Opcoes {
    pub senha: Option<String>,
    pub so_leitura: bool,
    /// Custo da senha em um banco novo. Existe para os testes, que abrem milhares de bancos.
    pub custo: Option<(u32, u32)>,
}

fn u32_em(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_em(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn no_bloco(n: u64) -> u64 {
    n.next_multiple_of(BLOCO)
}
pub fn agora_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

const CAB_FIXO: usize = 60 + Fechadura::TAMANHO;

impl Cab {
    /// Bytes do cabeçalho de cada commit.
    fn commit(&self) -> usize {
        if self.versao == 1 { 96 } else { 128 }
    }

    fn bytes(&self, cofre: &Option<Arc<Cofre>>) -> Res<Vec<u8>> {
        let mut b = b"UMBU".to_vec();
        b.extend(self.versao.to_le_bytes());
        for v in [self.id, self.serie, self.geracao, self.inicio, self.dica, self.compacto] {
            b.extend(v.to_le_bytes());
        }
        if self.versao > 1 {
            b.extend((self.fechadura.is_some() as u32).to_le_bytes());
            b.extend(self.fechadura.as_ref().map(Fechadura::bytes).unwrap_or_default());
            b.resize(CAB_FIXO, 0);
            b.extend(selo(cofre, &b)?);
        }
        b.extend(crc32fast::hash(&b).to_le_bytes());
        b.resize(BLOCO as usize, 0);
        Ok(b)
    }

    /// Ainda sem conferir a autenticação, que depende da senha.
    fn de(b: &[u8]) -> Res<Option<Cab>> {
        let versao = u32_em(b, 4);
        let fim = if versao == 1 { 56 } else { CAB_FIXO + EXTRA };
        if &b[..4] != b"UMBU" || (versao <= VERSAO && crc32fast::hash(&b[..fim]) != u32_em(b, fim)) {
            return Ok(None);
        }
        if !(1..=VERSAO).contains(&versao) {
            return Err(Erro::Midia(format!("o arquivo usa o formato {versao}, de uma versão mais nova do Umbu")));
        }
        let v = |i: usize| u64_em(b, 8 + 8 * i);
        let fechadura = (versao > 1 && u32_em(b, 56) == 1).then(|| Fechadura::de(&b[60..CAB_FIXO]));
        let c = Cab { id: v(0), serie: v(1), geracao: v(2), inicio: v(3), dica: v(4), compacto: v(5), versao, fechadura };
        // Posições impossíveis só aparecem em arquivo adulterado.
        let certo = |p: u64| p % BLOCO == 0 && (2 * BLOCO..1 << 62).contains(&p);
        Ok((certo(c.inicio) && (c.dica == 0 || (certo(c.dica) && c.dica >= c.inicio)) && c.serie.max(c.geracao).max(c.compacto) < 1 << 60).then_some(c))
    }
}

/// Autenticação de um cabeçalho que fica às claras.
fn selo(cofre: &Option<Arc<Cofre>>, b: &[u8]) -> Res<Vec<u8>> {
    cofre.as_ref().map_or(Ok(vec![0; EXTRA]), |c| c.fechar(b, &[]))
}
fn contexto(id: u64, pos: u64) -> [u8; 16] {
    let mut c = [0; 16];
    c[..8].copy_from_slice(&id.to_le_bytes());
    c[8..].copy_from_slice(&pos.to_le_bytes());
    c
}

// ---------- nós ----------

fn tam_item(k: &[u8], extra: usize) -> usize {
    k.len() + extra + 8
}

impl No {
    fn tamanho(&self) -> usize {
        5 + match self {
            No::Folha(v) => v.d.len() + 8 * v.len(),
            No::Ramo(v) => v.iter().map(|(k, _)| tam_item(k, 8)).sum::<usize>(),
        }
    }
    fn len(&self) -> usize {
        match self {
            No::Folha(v) => v.len(),
            No::Ramo(v) => v.len(),
        }
    }
    fn primeira(&self) -> B {
        match self {
            No::Folha(v) => v.k(0).into(),
            No::Ramo(v) => v[0].0.clone(),
        }
    }
    fn cortar_em(&mut self, i: usize) -> No {
        match self {
            No::Folha(v) => No::Folha(v.cortar_em(i)),
            No::Ramo(v) => No::Ramo(v.split_off(i)),
        }
    }
    /// Divide enquanto passar do limite. `no_fim`: a inserção foi na última
    /// posição, caso comum de chaves crescentes; então a esquerda fica cheia.
    fn dividir(mut self, no_fim: bool, saida: &mut Vec<(B, No)>) {
        let n = self.len();
        if self.tamanho() <= NO_MAX || n < 2 {
            saida.push((self.primeira(), self));
            return;
        }
        let corte = if no_fim {
            n - 1
        } else {
            let tam = |i: usize| match &self {
                No::Folha(v) => v.tam(i),
                No::Ramo(v) => tam_item(&v[i].0, 8),
            };
            let (meta, mut soma, mut i) = (self.tamanho() / 2, 0, 0);
            while i < n - 1 && soma + tam(i) <= meta {
                soma += tam(i);
                i += 1;
            }
            i.max(1)
        };
        let dir = self.cortar_em(corte);
        self.dividir(false, saida);
        dir.dividir(false, saida);
    }

    /// Formato da versão 3: o começo comum das chaves vai uma vez só, e os tamanhos
    /// ocupam o mínimo.
    fn escrever_curto(&self, s: &mut Vec<u8>) {
        s.push(2 + matches!(self, No::Ramo(_)) as u8);
        por_num(self.len() as u64, s);
        let chave = |i: usize| match self {
            No::Folha(v) => v.k(i),
            No::Ramo(v) => &v[i].0,
        };
        // A primeira chave de um ramo pode estar fora de ordem; por isso compara todas.
        let p = (1..self.len()).fold(if self.len() > 1 { chave(0).len() } else { 0 }, |p, i| p.min(comum(chave(0), chave(i))));
        por_num(p as u64, s);
        s.extend_from_slice(&chave(0)[..p]);
        for i in 0..self.len() {
            let k = &chave(i)[p..];
            por_num(k.len() as u64, s);
            match self {
                No::Folha(v) => {
                    por_num(v.v(i).len() as u64, s);
                    s.extend_from_slice(k);
                    s.extend_from_slice(v.v(i));
                }
                No::Ramo(v) => {
                    let Filho::Disco(f) = v[i].1 else { unreachable!("filho ainda na memória") };
                    s.extend_from_slice(k);
                    por_num(f, s);
                }
            }
        }
    }

    fn de_curto(b: &[u8]) -> Option<No> {
        let (ramo, mut i) = (b[0] == 3, 1);
        let num = |i: &mut usize| ler_num(b, i).and_then(|n| usize::try_from(n).ok());
        let fatia = |i: &mut usize, n: usize| {
            let r = b.get(*i..i.checked_add(n)?);
            *i += n;
            r
        };
        let (n, p) = (num(&mut i)?, num(&mut i)?);
        let p = fatia(&mut i, p)?;
        // Cada item ocupa ao menos um byte, e o começo comum de um nó de verdade é
        // pequeno: um arquivo adulterado não pode fazer poucos bytes virarem gigabytes.
        if n > b.len() || n.checked_mul(p.len())? > 1 << 20 || u32::try_from(b.len()).is_err() {
            return None;
        }
        let (mut f, mut r) = (Folha::default(), vec![]);
        if !ramo {
            f.d.reserve(b.len() + n * p.len());
            f.itens.reserve(n);
        }
        for _ in 0..n {
            let kl = num(&mut i)?;
            if ramo {
                let k = fatia(&mut i, kl)?;
                r.push(([p, k].concat().into(), Filho::Disco(ler_num(b, &mut i)?)));
            } else {
                let vl = num(&mut i)?;
                let kv = fatia(&mut i, kl.checked_add(vl)?)?;
                let a = f.d.len();
                f.d.extend_from_slice(p);
                f.d.extend_from_slice(kv);
                f.itens.push((a as u32, (a + p.len() + kl) as u32));
            }
        }
        Self::conferido(if ramo { No::Ramo(r) } else { No::Folha(f) }, i == b.len())
    }

    /// Só aceita nó com itens e em ordem. A primeira chave de um ramo não conta:
    /// vale como "menos infinito".
    fn conferido(no: No, inteiro: bool) -> Option<No> {
        let crescente = match &no {
            No::Folha(f) => (1..f.len()).all(|i| f.k(i - 1) < f.k(i)),
            No::Ramo(r) => r.get(1..).unwrap_or(&[]).windows(2).all(|p| p[0].0 < p[1].0),
        };
        (no.len() > 0 && inteiro && crescente).then_some(no)
    }

    fn escrever(&self, s: &mut Vec<u8>) {
        s.push(matches!(self, No::Ramo(_)) as u8);
        s.extend((self.len() as u32).to_le_bytes());
        match self {
            No::Folha(v) => {
                for (k, x) in (0..v.len()).map(|i| (v.k(i), v.v(i))) {
                    s.extend((k.len() as u32).to_le_bytes());
                    s.extend((x.len() as u32).to_le_bytes());
                    s.extend_from_slice(k);
                    s.extend_from_slice(x);
                }
            }
            No::Ramo(v) => {
                for (k, f) in v {
                    let Filho::Disco(p) = f else { unreachable!("filho ainda na memória") };
                    s.extend((k.len() as u32).to_le_bytes());
                    s.extend(8u32.to_le_bytes());
                    s.extend_from_slice(k);
                    s.extend(p.to_le_bytes());
                }
            }
        }
    }

    fn de(b: &[u8]) -> Option<No> {
        let ramo = match *b.first()? {
            2 | 3 => return Self::de_curto(b),
            t => t == 1,
        };
        u32::try_from(b.len()).ok()?;
        let n = u32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as usize;
        let (mut f, mut r, mut i) = (Folha::default(), vec![], 5);
        for _ in 0..n {
            let kl = u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize;
            let vl = u32::from_le_bytes(b.get(i + 4..i + 8)?.try_into().ok()?) as usize;
            i += 8;
            let k = b.get(i..i.checked_add(kl)?)?;
            i += kl;
            let v = b.get(i..i.checked_add(vl)?)?;
            i += vl;
            if ramo {
                r.push((k.into(), Filho::Disco(u64::from_le_bytes(v.try_into().ok()?))));
            } else {
                f.por(f.len(), k, v);
            }
        }
        Self::conferido(if ramo { No::Ramo(r) } else { No::Folha(f) }, i == b.len())
    }

    /// Se todas as chaves estão entre `lo` (inclusive) e `hi` (exclusive). Assim um
    /// arquivo adulterado não consegue usar o mesmo nó em dois lugares, o que faria a
    /// leitura crescer sem limite. A primeira chave de um ramo não conta: vale como
    /// "menos infinito".
    fn cabe_em(&self, (lo, hi): Faixa) -> bool {
        let certo = |a: Option<&[u8]>, b: Option<&[u8]>| a.is_none_or(|a| a >= lo) && b.is_none_or(|b| hi.is_none_or(|h| b < h));
        match self {
            No::Folha(v) => certo(Some(v.k(0)), Some(v.k(v.len() - 1))),
            No::Ramo(v) => certo(v.get(1).map(|x| &*x.0), v.get(1..).and_then(|v| v.last()).map(|x| &*x.0)),
        }
    }
}

/// Chaves possíveis em uma parte da árvore.
type Faixa<'x> = (&'x [u8], Option<&'x [u8]>);

/// A parte da faixa que toca ao filho `i`.
fn faixa_do<'x>(v: &'x [(B, Filho)], i: usize, (lo, hi): Faixa<'x>) -> Faixa<'x> {
    (if i == 0 { lo } else { &v[i].0 }, v.get(i + 1).map_or(hi, |x| Some(&x.0)))
}

/// Posição do filho que pode conter `k`. A primeira chave vale como "menos infinito".
fn qual(v: &[(B, Filho)], k: &[u8]) -> usize {
    v.partition_point(|(c, _)| &**c <= k).saturating_sub(1)
}

/// Acumula o corpo de um commit e grava em pedaços.
struct Escritor {
    pos: u64,
    /// Tamanho do cabeçalho de commit.
    cab: u64,
    id: u64,
    /// Grava nós no formato da versão 3.
    curto: bool,
    cofre: Option<Arc<Cofre>>,
    buf: Vec<u8>,
    /// Bytes do corpo já enviados para a mídia.
    enviados: u64,
    crc: crc32fast::Hasher,
}

impl Escritor {
    fn novo(m: &Motor, pos: u64) -> Self {
        let cofre = m.cofre.clone();
        Self { pos, cab: m.cab.commit() as u64, id: m.cab.id, curto: m.curto(), cofre, buf: vec![], enviados: 0, crc: crc32fast::Hasher::new() }
    }
    fn no(&mut self, arm: &mut dyn Armazem, n: &No) -> Res<u64> {
        let p = self.pos + self.cab + self.enviados + self.buf.len() as u64;
        let mut d = vec![];
        if self.curto { n.escrever_curto(&mut d) } else { n.escrever(&mut d) }
        if let Some(c) = &self.cofre {
            d = c.fechar(&contexto(self.id, p), &d)?;
        }
        let t = u32::try_from(d.len()).map_err(|_| Erro::Regra("o valor é grande demais; o limite é 1 GB".into()))?;
        self.buf.extend(t.to_le_bytes());
        self.buf.extend(crc32fast::hash(&d).to_le_bytes());
        self.buf.extend(d);
        if self.buf.len() >= 1 << 20 {
            self.crc.update(&self.buf);
            arm.gravar(self.pos + self.cab + self.enviados, &self.buf)?;
            self.enviados += self.buf.len() as u64;
            self.buf.clear();
        }
        Ok(p)
    }
}

impl Motor {
    // ---------- abrir ----------

    pub fn abrir(arm: Box<dyn Armazem + Send>) -> Res<Motor> {
        Self::abrir_com(arm, &Opcoes::default())
    }

    pub fn abrir_com(mut arm: Box<dyn Armazem + Send>, o: &Opcoes) -> Res<Motor> {
        let tam = arm.tamanho()?;
        let mut cabs = vec![];
        let mut inicio = vec![0; tam.min(2 * BLOCO) as usize];
        arm.ler(0, &mut inicio)?;
        for i in 0..tam.min(2 * BLOCO) / BLOCO {
            let b = inicio[(i * BLOCO) as usize..((i + 1) * BLOCO) as usize].to_vec();
            if let Some(c) = Cab::de(&b)? {
                cabs.push((c, i, b));
            }
        }
        if cabs.is_empty() {
            // Vazio, ou criação interrompida antes do primeiro commit.
            let nosso = inicio.iter().all(|b| *b == 0) || inicio.starts_with(b"UMBU");
            if !o.so_leitura && (tam == 0 || (tam <= 2 * BLOCO && nosso)) {
                return Self::criar(arm, o.senha.as_deref().map(|s| (s, o.custo.unwrap_or(CUSTO))));
            }
            return Err(Erro::Corrompido("o arquivo não é um banco Umbu, ou os dois cabeçalhos estão danificados".into()));
        }
        cabs.sort_by_key(|c| std::cmp::Reverse(c.0.serie));
        let mut ultimo_erro = None;
        let mut errada = None;
        for (cab, bloco_cab, b) in cabs {
            let cofre = match (&cab.fechadura, &o.senha) {
                (None, None) => None,
                (None, Some(_)) => {
                    return Err(Erro::Senha("este banco não tem senha; abra sem senha e use a cópia com senha para protegê-lo".into()))
                }
                (Some(_), None) => return Err(Erro::Senha("este banco é protegido por senha".into())),
                // A senha já não serviu nesta mesma fechadura.
                (Some(f), Some(_)) if errada.as_ref() == Some(f) => continue,
                (Some(f), Some(s)) => match f.abrir(s) {
                    Ok(c) => Some(Arc::new(c)),
                    // O outro cabeçalho pode ter a senha anterior a uma troca interrompida.
                    Err(e) => {
                        errada = Some(f.clone());
                        ultimo_erro = Some(e);
                        continue;
                    }
                },
            };
            if let Some(c) = &cofre {
                if c.abrir(&b[..CAB_FIXO], &b[CAB_FIXO..CAB_FIXO + EXTRA]).is_none() {
                    return Err(Erro::Corrompido("o cabeçalho foi adulterado".into()));
                }
            }
            let mut m = Self::montar(arm, cab, bloco_cab, cofre, o.so_leitura);
            m.recuperar(tam)?;
            if !o.so_leitura {
                // Um commit pode ter sido lido do cache do sistema sem estar na mídia.
                m.arm.get_mut().sincronizar()?;
            }
            return Ok(m);
        }
        Err(ultimo_erro.unwrap())
    }

    fn montar(arm: Box<dyn Armazem + Send>, cab: Cab, bloco_cab: u64, cofre: Option<Arc<Cofre>>, so_leitura: bool) -> Motor {
        Motor {
            arm: RefCell::new(arm),
            cache: Default::default(),
            fim: cab.inicio,
            cab,
            bloco_cab,
            atual: None,
            quebrado: false,
            avisos: vec![],
            auto_compactar: true,
            compactar_min: COMPACTAR_MIN,
            cofre,
            so_leitura,
            sem_dica: 0,
            prazo: Cell::new(None),
            parar: Default::default(),
            passos: Cell::new(0),
        }
    }

    fn criar(arm: Box<dyn Armazem + Send>, senha: Option<(&str, (u32, u32))>) -> Res<Motor> {
        let (fechadura, cofre) = match senha {
            Some((s, custo)) => Fechadura::nova(s, custo).map(|(f, c)| (Some(f), Some(Arc::new(c))))?,
            None => (None, None),
        };
        Self::criar_com(arm, fechadura, cofre)
    }

    fn criar_com(mut arm: Box<dyn Armazem + Send>, fechadura: Option<Fechadura>, cofre: Option<Arc<Cofre>>) -> Res<Motor> {
        let id = u64::from_le_bytes(sortear()?);
        let cab = Cab { id, serie: 1, geracao: 1, inicio: 2 * BLOCO, dica: 0, compacto: 0, versao: VERSAO, fechadura };
        let mut b = cab.bytes(&cofre)?;
        b.resize(2 * BLOCO as usize, 0);
        arm.gravar(0, &b)?;
        arm.sincronizar()?;
        Ok(Self::montar(arm, cab, 0, cofre, false))
    }

    /// Lê o cabeçalho do commit em `pos`. Com `corpo`, confere também o conteúdo.
    fn ler_commit(&self, pos: u64, tam: u64, corpo: bool) -> Res<Option<(Commit, u64)>> {
        let cab = self.cab.commit() as u64;
        if pos + cab > tam {
            return Ok(None);
        }
        let mut b = vec![0; cab as usize];
        let mut arm = self.arm.borrow_mut();
        arm.ler(pos, &mut b)?;
        let v = |i: usize| u64_em(&b, 4 + 8 * i);
        if &b[..4] != b"CMIT" || crc32fast::hash(&b[..72]) != u32_em(&b, 72) {
            return Ok(None);
        }
        // id, geração, posição, número, anterior, raiz, horário e tamanho do corpo.
        let n = v(7);
        if v(0) != self.cab.id || v(1) != self.cab.geracao || v(2) != pos || n > tam - pos - cab {
            return Ok(None);
        }
        if corpo {
            let (mut h, mut i) = (crc32fast::Hasher::new(), 0);
            let mut buf = vec![0; n.min(1 << 20) as usize];
            while i < n {
                let t = (n - i).min(1 << 20) as usize;
                arm.ler(pos + cab + i, &mut buf[..t])?;
                h.update(&buf[..t]);
                i += t as u64;
            }
            if h.finalize() != u32_em(&b, 76) {
                return Ok(None);
            }
        }
        if let Some(c) = &self.cofre {
            if c.abrir(&b[..CAB_USADO], &b[CAB_USADO..CAB_USADO + EXTRA]).is_none() {
                return Err(Erro::Corrompido(format!("o commit {} foi adulterado", v(3))));
            }
        }
        let c = Commit { pos, numero: v(3), anterior: v(4), raiz: v(5), horario: v(6) as i64 };
        let fim = pos + no_bloco(cab + n);
        let certo = (c.raiz == 0 || c.raiz < fim) && c.anterior < pos && c.numero < 1 << 62;
        Ok(certo.then_some((c, fim)))
    }

    fn recuperar(&mut self, tam: u64) -> Res<()> {
        let mut pos = self.cab.inicio;
        if self.cab.dica != 0 {
            match self.ler_commit(self.cab.dica, tam, false)? {
                Some((c, prox)) => {
                    self.atual = Some(c);
                    pos = prox;
                }
                None => self.avisos.push("o último commit registrado está danificado; refazendo a partir do início".into()),
            }
        }
        while let Some((c, prox)) = self.ler_commit(pos, tam, true)? {
            let esperado = self.atual.as_ref().map_or(0, |a| a.pos);
            let segue = self.atual.as_ref().map_or(true, |a| c.numero == a.numero + 1);
            if c.anterior != esperado || !segue {
                break;
            }
            self.atual = Some(c);
            pos = prox;
        }
        self.fim = pos;
        // Um commit íntegro adiante só existe se algum confirmado se perdeu no meio.
        let ultimo = self.atual.as_ref().map_or(0, |a| a.numero);
        let mut p = pos + BLOCO;
        while p < tam.min(pos + (4096 * BLOCO)) {
            if let Some((c, _)) = self.ler_commit(p, tam, true)? {
                if c.numero > ultimo + 1 {
                    self.avisos.push(format!("houve perda: o commit {} existe, mas o {} está danificado", c.numero, ultimo + 1));
                    break;
                }
            }
            p += BLOCO;
        }
        Ok(())
    }

    fn gravar_cab(&mut self, mut cab: Cab) -> Res<()> {
        cab.serie = self.cab.serie + 1;
        let outro = 1 - self.bloco_cab;
        let b = cab.bytes(&self.cofre)?;
        let arm = self.arm.get_mut();
        arm.gravar(outro * BLOCO, &b)?;
        arm.sincronizar()?;
        (self.cab, self.bloco_cab) = (cab, outro);
        Ok(())
    }

    // ---------- leitura ----------

    pub fn raiz(&self) -> Raiz {
        self.atual.as_ref().filter(|c| c.raiz != 0).map(|c| Filho::Disco(c.raiz))
    }
    pub fn commit_atual(&self) -> Option<&Commit> {
        self.atual.as_ref()
    }
    pub fn tamanho(&self) -> u64 {
        self.fim
    }

    fn carregar(&self, f: &Filho) -> Res<Arc<No>> {
        let p = match f {
            Filho::Mem(n) => return Ok(n.clone()),
            Filho::Disco(p) => *p,
        };
        if let Some(n) = self.cache.borrow_mut().pegar(p) {
            return Ok(n);
        }
        let n = Arc::new(self.ler_no(p)?);
        self.cache.borrow_mut().por(p, n.clone());
        Ok(n)
    }

    fn ler_no(&self, p: u64) -> Res<No> {
        let ruim = || Erro::Corrompido(format!("nó na posição {p}"));
        if p < 2 * BLOCO || p + 8 > self.fim {
            return Err(ruim());
        }
        let mut arm = self.arm.borrow_mut();
        let mut b = vec![0; (self.fim - p).min((NO_MAX + 8 + EXTRA) as u64) as usize];
        arm.ler(p, &mut b)?;
        let (t, c) = (u32_em(&b, 0) as usize, u32_em(&b, 4));
        if t as u64 > self.fim - p - 8 {
            return Err(ruim());
        }
        if t + 8 > b.len() {
            let i = b.len();
            b.resize(t + 8, 0);
            arm.ler(p + i as u64, &mut b[i..])?;
        }
        let d = &b[8..t + 8];
        if crc32fast::hash(d) != c {
            return Err(ruim());
        }
        let n = match &self.cofre {
            Some(c) => No::de(&c.abrir(&contexto(self.cab.id, p), d).ok_or_else(ruim)?),
            None => No::de(d),
        };
        let n = n.ok_or_else(ruim)?;
        // Um nó é gravado depois dos filhos. Isso impede que um arquivo adulterado crie um ciclo.
        if let No::Ramo(v) = &n {
            if v.iter().any(|(_, f)| matches!(f, Filho::Disco(q) if *q >= p)) {
                return Err(ruim());
            }
        }
        Ok(n)
    }

    fn nivel(n: u32) -> Res<u32> {
        if n > NIVEIS { Err(Erro::Corrompido("árvore funda demais".into())) } else { Ok(n + 1) }
    }

    /// Confere, de tempos em tempos, se o comando deve parar.
    pub fn vigiar(&self) -> Res<()> {
        let n = self.passos.get().wrapping_add(1);
        self.passos.set(n);
        if n % 64 != 0 {
            return Ok(());
        }
        if self.parar.swap(false, Ordering::Relaxed) {
            return Err(Erro::Interrompido("o comando foi cancelado".into()));
        }
        if self.prazo.get().is_some_and(|p| Instant::now() > p) {
            return Err(Erro::Interrompido("o comando passou do tempo permitido".into()));
        }
        Ok(())
    }

    /// Se o arquivo aceita os nós e os valores compactos.
    pub fn curto(&self) -> bool {
        self.cab.versao > 2
    }

    pub fn ler(&self, raiz: &Raiz, k: &[u8]) -> Res<Option<Achado>> {
        let Some(f) = raiz else { return Ok(None) };
        let mut n = self.carregar(f)?;
        loop {
            n = match &*n {
                No::Folha(v) => {
                    let i = v.achar(k).ok();
                    return Ok(i.map(|i| Achado(n.clone(), i)));
                }
                No::Ramo(v) => self.carregar(&v[qual(v, k)].1)?,
            };
        }
    }

    /// Percorre as chaves de `de` (inclusive) a `ate` (exclusive), em ordem ou ao
    /// contrário. Para quando `f` devolve `false`.
    pub fn varrer<E: From<Erro>>(
        &self,
        raiz: &Raiz,
        de: &[u8],
        ate: Option<&[u8]>,
        reverso: bool,
        f: &mut dyn FnMut(&[u8], &[u8]) -> Result<bool, E>,
    ) -> Result<(), E> {
        if let Some(r) = raiz {
            self.varrer_no(r, de, ate, reverso, f, (&[], None), 0)?;
        }
        Ok(())
    }

    fn varrer_no<E: From<Erro>>(
        &self,
        r: &Filho,
        de: &[u8],
        ate: Option<&[u8]>,
        reverso: bool,
        f: &mut dyn FnMut(&[u8], &[u8]) -> Result<bool, E>,
        faixa: Faixa,
        nivel: u32,
    ) -> Result<bool, E> {
        self.vigiar()?;
        let nivel = Self::nivel(nivel)?;
        let n = self.carregar(r)?;
        if !n.cabe_em(faixa) {
            return Err(Erro::Corrompido("nó fora do lugar".into()).into());
        }
        match &*n {
            No::Folha(v) => {
                let a = v.antes_de(de);
                let b = ate.map_or(v.len(), |x| v.antes_de(x)).max(a);
                for j in 0..b - a {
                    let i = if reverso { b - 1 - j } else { a + j };
                    if !f(v.k(i), v.v(i))? {
                        return Ok(false);
                    }
                }
            }
            No::Ramo(v) => {
                let a = qual(v, de);
                let b = ate.map_or(v.len(), |x| v.partition_point(|(k, _)| &**k < x)).max(a + 1);
                for j in 0..b - a {
                    let i = if reverso { b - 1 - j } else { a + j };
                    if !self.varrer_no(&v[i].1, de, ate, reverso, f, faixa_do(v, i, faixa), nivel)? {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    // ---------- alteração, ainda só na memória ----------

    fn tomar(&self, f: Filho) -> Res<No> {
        let n = match f {
            Filho::Mem(n) => n,
            f => self.carregar(&f)?,
        };
        Ok(Arc::try_unwrap(n).unwrap_or_else(|n| (*n).clone()))
    }

    /// Em caso de erro, `raiz` fica inválida: quem chama volta para a cópia que tinha.
    pub fn inserir(&self, raiz: &mut Raiz, k: &[u8], v: &[u8]) -> Res<()> {
        // As posições dentro de um nó têm 32 bits.
        if k.len() + v.len() > 1 << 30 {
            return Err(Erro::Regra("o valor é grande demais; o limite é 1 GB".into()));
        }
        let Some(r) = raiz.take() else {
            let mut f = Folha::default();
            f.por(0, k, v);
            *raiz = Some(Filho::Mem(Arc::new(No::Folha(f))));
            return Ok(());
        };
        let mut partes = vec![];
        self.inserir_no(self.tomar(r)?, k, v, &mut partes, 0)?;
        while partes.len() > 1 {
            let itens = partes.drain(..).map(|(k, n)| (k, Filho::Mem(Arc::new(n)))).collect();
            No::Ramo(itens).dividir(false, &mut partes);
        }
        *raiz = partes.pop().map(|(_, n)| Filho::Mem(Arc::new(n)));
        Ok(())
    }

    fn inserir_no(&self, mut no: No, k: &[u8], v: &[u8], saida: &mut Vec<(B, No)>, nivel: u32) -> Res<()> {
        let nivel = Self::nivel(nivel)?;
        // `None`: o nó continua no limite, e a primeira chave de uma parte só não é usada.
        let fim = match &mut no {
            No::Folha(f) => {
                let (i, ja) = match f.achar(k) {
                    Ok(i) => {
                        f.tirar(i);
                        (i, true)
                    }
                    Err(i) => (i, false),
                };
                f.por(i, k, v);
                (f.d.len() + 8 * f.len() + 5 > NO_MAX).then_some(!ja && i + 1 == f.len())
            }
            No::Ramo(itens) => {
                let i = qual(itens, k);
                let filho = std::mem::replace(&mut itens[i].1, Filho::Disco(0));
                let mut partes = vec![];
                self.inserir_no(self.tomar(filho)?, k, v, &mut partes, nivel)?;
                let cresceu = partes.len() > 1;
                for (j, (pk, n)) in partes.into_iter().enumerate() {
                    let f = Filho::Mem(Arc::new(n));
                    if j == 0 {
                        itens[i].1 = f;
                    } else {
                        itens.insert(i + j, (pk, f));
                    }
                }
                cresceu.then_some(i + 2 == itens.len())
            }
        };
        match fim {
            Some(no_fim) => no.dividir(no_fim, saida),
            None => saida.push((B::default(), no)),
        }
        Ok(())
    }

    /// Devolve `true` se a chave existia.
    pub fn remover(&self, raiz: &mut Raiz, k: &[u8]) -> Res<bool> {
        if self.ler(raiz, k)?.is_none() {
            return Ok(false);
        }
        let Some(r) = raiz.take() else { return Ok(false) };
        let no = self.tomar(r)?;
        let mut novo = self.remover_no(no, k, 0)?;
        // Ramo com um só filho não serve para nada.
        loop {
            novo = match novo {
                Some(No::Ramo(mut v)) if v.len() == 1 => Some(self.tomar(v.pop().unwrap().1)?),
                outro => break novo = outro,
            };
        }
        *raiz = novo.map(|n| Filho::Mem(Arc::new(n)));
        Ok(true)
    }

    fn remover_no(&self, no: No, k: &[u8], nivel: u32) -> Res<Option<No>> {
        let nivel = Self::nivel(nivel)?;
        match no {
            No::Folha(mut v) => {
                if let Ok(i) = v.achar(k) {
                    v.tirar(i);
                }
                Ok((v.len() > 0).then_some(No::Folha(v)))
            }
            No::Ramo(mut v) => {
                let i = qual(&v, k);
                let filho = std::mem::replace(&mut v[i].1, Filho::Disco(0));
                match self.remover_no(self.tomar(filho)?, k, nivel)? {
                    None => {
                        v.remove(i);
                    }
                    Some(n) => {
                        let magro = n.tamanho() < NO_MAX / 4;
                        v[i].1 = Filho::Mem(Arc::new(n));
                        if magro && v.len() > 1 {
                            let j = if i + 1 < v.len() { i } else { i - 1 };
                            self.juntar(&mut v, j)?;
                        }
                    }
                }
                Ok((!v.is_empty()).then_some(No::Ramo(v)))
            }
        }
    }

    /// Junta os filhos `i` e `i + 1`, se couberem em um nó.
    fn juntar(&self, v: &mut Vec<(B, Filho)>, i: usize) -> Res<()> {
        let (a, b) = (self.carregar(&v[i].1)?, self.carregar(&v[i + 1].1)?);
        if a.tamanho() + b.tamanho() > NO_MAX {
            return Ok(());
        }
        let n = match (&*a, &*b) {
            (No::Folha(x), No::Folha(y)) => {
                let mut z = x.clone();
                z.juntar(y);
                No::Folha(z)
            }
            (No::Ramo(x), No::Ramo(y)) => {
                let mut z = x.clone();
                z.extend(y.iter().cloned());
                // A primeira chave da direita valia "menos infinito"; agora precisa ser real.
                z[x.len()].0 = v[i + 1].0.clone();
                No::Ramo(z)
            }
            _ => return Ok(()),
        };
        v[i].1 = Filho::Mem(Arc::new(n));
        v.remove(i + 1);
        Ok(())
    }

    // ---------- commit ----------

    fn gravar_sujos(&self, f: &Filho, e: &mut Escritor, novos: &mut Vec<(u64, Arc<No>)>) -> Res<u64> {
        let n = match f {
            Filho::Disco(p) => return Ok(*p),
            Filho::Mem(n) => n,
        };
        let n = match &**n {
            No::Folha(_) => n.clone(),
            No::Ramo(v) => {
                let mut r = Vec::with_capacity(v.len());
                for (k, f) in v {
                    r.push((k.clone(), Filho::Disco(self.gravar_sujos(f, e, novos)?)));
                }
                Arc::new(No::Ramo(r))
            }
        };
        let p = e.no(&mut **self.arm.borrow_mut(), &n)?;
        if novos.len() < CACHE / 4 {
            novos.push((p, n));
        }
        Ok(p)
    }

    /// Copia a árvore inteira para o escritor, que pode ser de outro banco.
    fn copiar(&self, f: &Filho, e: &mut Escritor, para: &RefCell<Box<dyn Armazem + Send>>, faixa: Faixa, nivel: u32) -> Res<u64> {
        let Filho::Disco(p) = f else { unreachable!("cópia só do que já foi confirmado") };
        let nivel = Self::nivel(nivel)?;
        let mut n = self.ler_no(*p)?;
        if !n.cabe_em(faixa) {
            return Err(Erro::Corrompido("nó fora do lugar".into()));
        }
        if let No::Ramo(v) = &mut n {
            for i in 0..v.len() {
                v[i].1 = Filho::Disco(self.copiar(&v[i].1, e, para, faixa_do(v, i, faixa), nivel)?);
            }
        }
        e.no(&mut **para.borrow_mut(), &n)
    }

    /// Grava a versão confirmada em um banco novo, com senha própria ou sem senha.
    /// O histórico não vai junto.
    pub fn copiar_para(&self, arm: Box<dyn Armazem + Send>, senha: &SenhaCopia) -> Res<()> {
        let mut d = match (senha, &self.cab.fechadura, &self.cofre) {
            (SenhaCopia::Nova(s), ..) => Motor::criar(arm, Some((s, CUSTO)))?,
            // A mesma chave, com outro identificador: a senha atual abre a cópia.
            (SenhaCopia::Mesma, Some(f), Some(c)) => Motor::criar_com(arm, Some(f.clone()), Some(c.clone()))?,
            _ => Motor::criar(arm, None)?,
        };
        let Some(c) = &self.atual else { return Ok(()) };
        let mut e = Escritor::novo(&d, d.fim);
        let raiz = match self.raiz() {
            Some(f) => self.copiar(&f, &mut e, &d.arm, (&[], None), 0)?,
            None => 0,
        };
        let (c, fim) = d.fechar_commit(e, d.cab.geracao, c.numero, c.horario, 0, raiz)?;
        let (dica, compacto) = (c.pos, fim - d.cab.inicio);
        (d.atual, d.fim) = (Some(c), fim);
        d.gravar_cab(Cab { dica, compacto, ..d.cab.clone() })
    }

    /// Troca a senha sem regravar os dados.
    pub fn trocar_senha(&mut self, nova: &str) -> Res<()> {
        let Some(c) = &self.cofre else {
            return Err(Erro::Senha("este banco não tem senha; faça uma cópia com senha".into()));
        };
        if self.so_leitura {
            return Err(Erro::Regra("o banco foi aberto só para leitura".into()));
        }
        let fechadura = Some(Fechadura::trocar(c, nova)?);
        // Duas vezes, para a senha antiga não sobrar no outro bloco.
        for _ in 0..2 {
            self.gravar_cab(Cab { fechadura: fechadura.clone(), ..self.cab.clone() })?;
        }
        Ok(())
    }
    /// Número do último commit; zero no banco vazio.
    pub fn numero(&self) -> u64 {
        self.atual.as_ref().map_or(0, |c| c.numero)
    }
    pub fn so_leitura(&self) -> bool {
        self.so_leitura
    }

    fn fechar_commit(&mut self, mut e: Escritor, geracao: u64, numero: u64, horario: i64, anterior: u64, raiz: u64) -> Res<(Commit, u64)> {
        e.crc.update(&e.buf);
        let corpo = e.enviados + e.buf.len() as u64;
        let mut b = b"CMIT".to_vec();
        for v in [self.cab.id, geracao, e.pos, numero, anterior, raiz, horario as u64, corpo] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 4]);
        let c = crc32fast::hash(&b[..72]);
        b.extend(c.to_le_bytes());
        b.extend(e.crc.finalize().to_le_bytes());
        b.extend(if self.cab.versao > 1 { selo(&self.cofre, &b)? } else { vec![] });
        b.resize(e.cab as usize, 0);
        let total = no_bloco(e.cab + corpo);
        let sobra = (total - e.cab - corpo) as usize;
        e.buf.resize(e.buf.len() + sobra, 0);
        let arm = self.arm.get_mut();
        if e.enviados == 0 {
            b.append(&mut e.buf);
            arm.gravar(e.pos, &b)?;
        } else {
            arm.gravar(e.pos + e.cab + e.enviados, &e.buf)?;
            arm.gravar(e.pos, &b)?;
        }
        arm.sincronizar()?;
        Ok((Commit { numero, horario, pos: e.pos, raiz, anterior }, e.pos + total))
    }

    /// Grava a versão `raiz` e devolve o número do commit. Ao voltar com `Ok`, os
    /// dados estão na mídia.
    pub fn confirmar(&mut self, raiz: &Raiz) -> Res<u64> {
        if self.quebrado {
            return Err(Erro::Midia("uma gravação anterior falhou; feche e abra o banco de novo".into()));
        }
        let numero = self.atual.as_ref().map_or(0, |c| c.numero);
        let igual = match (raiz, self.raiz()) {
            (None, None) => true,
            (Some(Filho::Disco(a)), Some(Filho::Disco(b))) => *a == b,
            _ => false,
        };
        if igual {
            return Ok(numero);
        }
        if self.so_leitura {
            return Err(Erro::Regra("o banco foi aberto só para leitura".into()));
        }
        self.quebrado = true;
        let mut e = Escritor::novo(self, self.fim);
        let mut novos = vec![];
        let p = match raiz {
            Some(f) => self.gravar_sujos(f, &mut e, &mut novos)?,
            None => 0,
        };
        // O relógio pode voltar; a data dos commits, não.
        let horario = agora_ms().max(self.atual.as_ref().map_or(0, |c| c.horario));
        let anterior = self.atual.as_ref().map_or(0, |c| c.pos);
        let (c, fim) = self.fechar_commit(e, self.cab.geracao, numero + 1, horario, anterior, p)?;
        (self.atual, self.fim) = (Some(c), fim);
        for (p, n) in novos {
            self.cache.borrow_mut().por(p, n);
        }
        self.sem_dica += 1;
        if self.sem_dica >= DICA_A_CADA {
            self.guardar_dica()?;
        }
        self.quebrado = false;
        if self.auto_compactar && self.fim - self.cab.inicio > self.compactar_min.max(4 * self.cab.compacto) {
            self.compactar()?;
        }
        Ok(numero + 1)
    }

    fn guardar_dica(&mut self) -> Res<()> {
        let dica = self.atual.as_ref().map_or(0, |c| c.pos);
        self.sem_dica = 0;
        if dica == self.cab.dica {
            return Ok(());
        }
        self.gravar_cab(Cab { dica, ..self.cab.clone() })
    }

    /// Regrava só os dados vivos e devolve espaço ao sistema. Descarta o histórico.
    pub fn compactar(&mut self) -> Res<()> {
        if self.quebrado {
            return Err(Erro::Midia("uma gravação anterior falhou; feche e abra o banco de novo".into()));
        }
        if self.so_leitura {
            return Err(Erro::Regra("o banco foi aberto só para leitura".into()));
        }
        let Some(atual) = self.atual.clone() else { return Ok(()) };
        if atual.anterior == 0 && atual.pos == 2 * BLOCO {
            return Ok(());
        }
        self.quebrado = true;
        // Primeiro para o fim do arquivo; depois de volta ao começo, se couber.
        for volta in [false, true] {
            if volta && self.fim - self.cab.inicio > self.cab.inicio - 2 * BLOCO {
                break;
            }
            let inicio = if volta { 2 * BLOCO } else { self.fim };
            let mut e = Escritor::novo(self, inicio);
            // A versão 1 tem outro cabeçalho de commit e fica como está.
            let versao = if self.cab.versao == 2 { 3 } else { self.cab.versao };
            e.curto = versao > 2;
            let p = match self.raiz() {
                Some(f) => self.copiar(&f, &mut e, &self.arm, (&[], None), 0)?,
                None => 0,
            };
            let ger = self.cab.geracao + 1;
            let (c, fim) = self.fechar_commit(e, ger, atual.numero, atual.horario, 0, p)?;
            let pos = c.pos;
            self.gravar_cab(Cab { geracao: ger, inicio, dica: pos, compacto: fim - inicio, versao, ..self.cab.clone() })?;
            (self.atual, self.fim) = (Some(c), fim);
            *self.cache.borrow_mut() = Default::default();
        }
        let fim = self.fim;
        self.arm.get_mut().cortar(fim)?;
        self.arm.get_mut().sincronizar()?;
        self.quebrado = false;
        Ok(())
    }

    /// Commit de número `n`, se ainda estiver no histórico.
    pub fn commit_numero(&self, n: u64) -> Res<Option<Commit>> {
        self.procurar(|c| c.numero <= n).map(|c| c.filter(|c| c.numero == n))
    }
    /// Último commit até o instante dado, em milissegundos UTC.
    pub fn commit_em(&self, ms: i64) -> Res<Option<Commit>> {
        self.procurar(|c| c.horario <= ms)
    }
    fn procurar(&self, serve: impl Fn(&Commit) -> bool) -> Res<Option<Commit>> {
        let mut c = self.atual.clone();
        while let Some(x) = c {
            if serve(&x) {
                return Ok(Some(x));
            }
            if x.anterior == 0 {
                break;
            }
            let lido = self.ler_commit(x.anterior, self.fim, false)?;
            c = Some(lido.ok_or_else(|| Erro::Corrompido(format!("histórico antes do commit {}", x.numero)))?.0);
        }
        Ok(None)
    }
    pub fn raiz_de(&self, c: &Commit) -> Raiz {
        (c.raiz != 0).then_some(Filho::Disco(c.raiz))
    }
    /// Commits do mais novo para o mais antigo.
    pub fn historico(&self, max: usize) -> Res<Vec<Commit>> {
        let v = RefCell::new(vec![]);
        self.procurar(|c| {
            v.borrow_mut().push(c.clone());
            v.borrow().len() >= max
        })?;
        Ok(v.into_inner())
    }

    /// Lê todos os nós e confere a ordem das chaves. Devolve quantas chaves há.
    pub fn verificar(&self) -> Res<u64> {
        let (mut n, mut ant): (u64, Option<Vec<u8>>) = (0, None);
        // Lê do disco, não do que já estava na memória.
        *self.cache.borrow_mut() = Default::default();
        self.varrer::<Erro>(&self.raiz(), &[], None, false, &mut |k, _| {
            if ant.as_ref().is_some_and(|a| &a[..] >= k) {
                return Err(Erro::Corrompido("chaves fora de ordem".into()));
            }
            ant = Some(k.to_vec());
            n += 1;
            Ok(true)
        })?;
        Ok(n)
    }
}

impl Drop for Motor {
    fn drop(&mut self) {
        // Poucos commits são relidos rápido na abertura; não vale uma gravação a mais.
        if !self.quebrado && !self.so_leitura && self.sem_dica > 32 {
            let _ = self.guardar_dica();
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::armazem::Memoria;
    use std::collections::BTreeMap;

    /// Milhares de operações ao acaso, comparadas com um mapa comum.
    #[test]
    fn igual_a_um_mapa() {
        let mut m = Motor::abrir(Box::new(Memoria::default())).unwrap();
        let (mut mapa, mut x) = (BTreeMap::new(), 7u64);
        let mut sorte = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut r = m.raiz();
        for i in 0..40_000u64 {
            let k = format!("{:05}", sorte(3000)).into_bytes();
            let apaga = if i % 10_000 < 5_000 { 30 } else { 70 };
            if sorte(100) < apaga {
                assert_eq!(m.remover(&mut r, &k).unwrap(), mapa.remove(&k).is_some());
            } else {
                let n = if sorte(200) == 0 { 9000 } else { sorte(80) };
                let v = vec![i as u8; n as usize];
                m.inserir(&mut r, &k, &v).unwrap();
                mapa.insert(k, v);
            }
            if i % 97 == 0 {
                m.confirmar(&r).unwrap();
                r = m.raiz();
            }
            if i % 9_001 == 0 {
                m.confirmar(&r).unwrap();
                m.compactar().unwrap();
                r = m.raiz();
            }
            if i % 1_500 == 0 {
                let (a, b) = (format!("{:05}", sorte(3000)).into_bytes(), format!("{:05}", sorte(3000)).into_bytes());
                for rev in [false, true] {
                    let mut lido = vec![];
                    m.varrer::<Erro>(&r, &a, Some(&b), rev, &mut |k, v| {
                        lido.push((k.to_vec(), v.to_vec()));
                        Ok(true)
                    })
                    .unwrap();
                    let mut certo: Vec<_> = mapa.iter().filter(|(k, _)| **k >= a && **k < b).map(|(k, v)| (k.clone(), v.clone())).collect();
                    if rev {
                        certo.reverse();
                    }
                    assert_eq!(lido, certo);
                }
            }
        }
        m.confirmar(&r).unwrap();
        assert_eq!(m.verificar().unwrap(), mapa.len() as u64);
    }
}
