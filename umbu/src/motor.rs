//! Motor de arquivo: árvore B+ que nunca altera dados no lugar.
//!
//! O arquivo tem dois blocos de cabeçalho e, depois deles, uma sequência de
//! commits. Cada commit é um registro único, com os nós novos da árvore e uma
//! verificação que cobre tudo, completado até o fim do bloco. Se a energia cai
//! no meio, a verificação falha e vale o commit anterior.

use crate::armazem::Armazem;
use crate::erro::{Erro, Res};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub type B = Arc<[u8]>;

const BLOCO: u64 = 4096;
const VERSAO: u32 = 1;
/// Tamanho a partir do qual um nó é dividido.
const NO_MAX: usize = 2048;
const CAB_COMMIT: usize = 96;
/// A cada tantos commits, o cabeçalho guarda onde está o último.
const DICA_A_CADA: u64 = 256;
const CACHE: usize = 8192;
/// Abaixo disto a compactação automática nunca acontece.
const COMPACTAR_MIN: u64 = 64 << 20;

#[derive(Clone, Debug)]
pub enum No {
    Folha(Vec<(B, B)>),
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

impl Cab {
    fn bytes(&self) -> Vec<u8> {
        let mut b = b"UMBU".to_vec();
        b.extend(VERSAO.to_le_bytes());
        for v in [self.id, self.serie, self.geracao, self.inicio, self.dica, self.compacto] {
            b.extend(v.to_le_bytes());
        }
        b.extend(crc32fast::hash(&b).to_le_bytes());
        b.resize(BLOCO as usize, 0);
        b
    }
    fn de(b: &[u8]) -> Res<Option<Cab>> {
        if &b[..4] != b"UMBU" || crc32fast::hash(&b[..56]) != u32_em(b, 56) {
            return Ok(None);
        }
        if u32_em(b, 4) != VERSAO {
            return Err(Erro::Midia(format!("formato {} não é aceito por esta versão do Umbu", u32_em(b, 4))));
        }
        let v = |i: usize| u64_em(b, 8 + 8 * i);
        Ok(Some(Cab { id: v(0), serie: v(1), geracao: v(2), inicio: v(3), dica: v(4), compacto: v(5) }))
    }
}

// ---------- nós ----------

fn tam_item(k: &[u8], extra: usize) -> usize {
    k.len() + extra + 8
}

impl No {
    fn tamanho(&self) -> usize {
        5 + match self {
            No::Folha(v) => v.iter().map(|(k, x)| tam_item(k, x.len())).sum::<usize>(),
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
            No::Folha(v) => v[0].0.clone(),
            No::Ramo(v) => v[0].0.clone(),
        }
    }
    fn cortar_em(&mut self, i: usize) -> No {
        match self {
            No::Folha(v) => No::Folha(v.split_off(i)),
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
                No::Folha(v) => tam_item(&v[i].0, v[i].1.len()),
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

    fn escrever(&self, s: &mut Vec<u8>) {
        s.push(matches!(self, No::Ramo(_)) as u8);
        s.extend((self.len() as u32).to_le_bytes());
        match self {
            No::Folha(v) => {
                for (k, x) in v {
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
        let ramo = *b.first()? == 1;
        let n = u32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as usize;
        let (mut f, mut r, mut i) = (vec![], vec![], 5);
        for _ in 0..n {
            let kl = u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize;
            let vl = u32::from_le_bytes(b.get(i + 4..i + 8)?.try_into().ok()?) as usize;
            i += 8;
            let k: B = b.get(i..i.checked_add(kl)?)?.into();
            i += kl;
            let v = b.get(i..i.checked_add(vl)?)?;
            i += vl;
            if ramo {
                r.push((k, Filho::Disco(u64::from_le_bytes(v.try_into().ok()?))));
            } else {
                f.push((k, v.into()));
            }
        }
        (n > 0 && i == b.len()).then(|| if ramo { No::Ramo(r) } else { No::Folha(f) })
    }
}

/// Posição do filho que pode conter `k`. A primeira chave vale como "menos infinito".
fn qual(v: &[(B, Filho)], k: &[u8]) -> usize {
    v.partition_point(|(c, _)| &**c <= k).saturating_sub(1)
}

/// Acumula o corpo de um commit e grava em pedaços.
struct Escritor {
    pos: u64,
    buf: Vec<u8>,
    /// Bytes do corpo já enviados para a mídia.
    enviados: u64,
    crc: crc32fast::Hasher,
}

impl Escritor {
    fn novo(pos: u64) -> Self {
        Self { pos, buf: vec![], enviados: 0, crc: crc32fast::Hasher::new() }
    }
    fn no(&mut self, arm: &mut dyn Armazem, n: &No) -> Res<u64> {
        let p = self.pos + CAB_COMMIT as u64 + self.enviados + self.buf.len() as u64;
        let i = self.buf.len();
        self.buf.extend([0; 8]);
        n.escrever(&mut self.buf);
        let (t, c) = ((self.buf.len() - i - 8) as u32, crc32fast::hash(&self.buf[i + 8..]));
        self.buf[i..i + 4].copy_from_slice(&t.to_le_bytes());
        self.buf[i + 4..i + 8].copy_from_slice(&c.to_le_bytes());
        if self.buf.len() >= 1 << 20 {
            self.crc.update(&self.buf);
            arm.gravar(self.pos + CAB_COMMIT as u64 + self.enviados, &self.buf)?;
            self.enviados += self.buf.len() as u64;
            self.buf.clear();
        }
        Ok(p)
    }
}

impl Motor {
    // ---------- abrir ----------

    pub fn abrir(mut arm: Box<dyn Armazem + Send>) -> Res<Motor> {
        let tam = arm.tamanho()?;
        let mut cabs = vec![];
        let mut inicio = vec![0; tam.min(2 * BLOCO) as usize];
        arm.ler(0, &mut inicio)?;
        for i in 0..tam.min(2 * BLOCO) / BLOCO {
            let b = &inicio[(i * BLOCO) as usize..((i + 1) * BLOCO) as usize];
            if let Some(c) = Cab::de(b)? {
                cabs.push((c.serie, i, c));
            }
        }
        let Some((_, bloco_cab, cab)) = cabs.into_iter().max_by_key(|c| c.0) else {
            // Vazio, ou criação interrompida antes do primeiro commit.
            let nosso = inicio.iter().all(|b| *b == 0) || inicio.starts_with(b"UMBU");
            if tam == 0 || (tam <= 2 * BLOCO && nosso) {
                return Self::criar(arm);
            }
            return Err(Erro::Corrompido("o arquivo não é um banco Umbu, ou os dois cabeçalhos estão danificados".into()));
        };
        let mut m = Motor {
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
        };
        m.recuperar(tam)?;
        // Um commit pode ter sido lido do cache do sistema sem estar na mídia.
        m.arm.get_mut().sincronizar()?;
        Ok(m)
    }

    fn criar(mut arm: Box<dyn Armazem + Send>) -> Res<Motor> {
        let semente = (agora_ms() as u64) ^ ((std::process::id() as u64) << 44) ^ (&arm as *const _ as u64);
        let cab = Cab { id: semente, serie: 1, geracao: 1, inicio: 2 * BLOCO, dica: 0, compacto: 0 };
        let mut b = cab.bytes();
        b.resize(2 * BLOCO as usize, 0);
        arm.gravar(0, &b)?;
        arm.sincronizar()?;
        Ok(Motor {
            arm: RefCell::new(arm),
            cache: Default::default(),
            fim: cab.inicio,
            cab,
            bloco_cab: 0,
            atual: None,
            quebrado: false,
            avisos: vec![],
            auto_compactar: true,
            compactar_min: COMPACTAR_MIN,
        })
    }

    /// Lê o cabeçalho do commit em `pos`. Com `corpo`, confere também o conteúdo.
    fn ler_commit(&self, pos: u64, tam: u64, corpo: bool) -> Res<Option<(Commit, u64)>> {
        if pos + CAB_COMMIT as u64 > tam {
            return Ok(None);
        }
        let mut b = [0; CAB_COMMIT];
        let mut arm = self.arm.borrow_mut();
        arm.ler(pos, &mut b)?;
        let v = |i: usize| u64_em(&b, 4 + 8 * i);
        if &b[..4] != b"CMIT" || crc32fast::hash(&b[..72]) != u32_em(&b, 72) {
            return Ok(None);
        }
        // id, geração, posição, número, anterior, raiz, horário e tamanho do corpo.
        let n = v(7);
        if v(0) != self.cab.id || v(1) != self.cab.geracao || v(2) != pos || n > tam - pos - CAB_COMMIT as u64 {
            return Ok(None);
        }
        if corpo {
            let (mut h, mut i) = (crc32fast::Hasher::new(), 0);
            let mut buf = vec![0; n.min(1 << 20) as usize];
            while i < n {
                let t = (n - i).min(1 << 20) as usize;
                arm.ler(pos + CAB_COMMIT as u64 + i, &mut buf[..t])?;
                h.update(&buf[..t]);
                i += t as u64;
            }
            if h.finalize() != u32_em(&b, 76) {
                return Ok(None);
            }
        }
        let c = Commit { pos, numero: v(3), anterior: v(4), raiz: v(5), horario: v(6) as i64 };
        Ok(Some((c, pos + no_bloco(CAB_COMMIT as u64 + n))))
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
        let arm = self.arm.get_mut();
        arm.gravar(outro * BLOCO, &cab.bytes())?;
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
        if p + 8 > self.fim {
            return Err(ruim());
        }
        let mut arm = self.arm.borrow_mut();
        let mut b = vec![0; (self.fim - p).min(NO_MAX as u64 + 8) as usize];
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
        No::de(d).ok_or_else(ruim)
    }

    pub fn ler(&self, raiz: &Raiz, k: &[u8]) -> Res<Option<B>> {
        let Some(f) = raiz else { return Ok(None) };
        let mut n = self.carregar(f)?;
        loop {
            n = match &*n {
                No::Folha(v) => {
                    return Ok(v.binary_search_by(|(c, _)| (**c).cmp(k)).ok().map(|i| v[i].1.clone()));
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
        f: &mut dyn FnMut(&B, &B) -> Result<bool, E>,
    ) -> Result<(), E> {
        if let Some(r) = raiz {
            self.varrer_no(r, de, ate, reverso, f)?;
        }
        Ok(())
    }

    fn varrer_no<E: From<Erro>>(
        &self,
        r: &Filho,
        de: &[u8],
        ate: Option<&[u8]>,
        reverso: bool,
        f: &mut dyn FnMut(&B, &B) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let n = self.carregar(r)?;
        match &*n {
            No::Folha(v) => {
                let a = v.partition_point(|(k, _)| &**k < de);
                let b = ate.map_or(v.len(), |x| v.partition_point(|(k, _)| &**k < x)).max(a);
                let mut passo = |(k, x): &(B, B)| f(k, x);
                if reverso {
                    for i in v[a..b].iter().rev() {
                        if !passo(i)? {
                            return Ok(false);
                        }
                    }
                } else {
                    for i in &v[a..b] {
                        if !passo(i)? {
                            return Ok(false);
                        }
                    }
                }
            }
            No::Ramo(v) => {
                let a = qual(v, de);
                let b = ate.map_or(v.len(), |x| v.partition_point(|(k, _)| &**k < x)).max(a + 1);
                for j in 0..b - a {
                    let i = if reverso { b - 1 - j } else { a + j };
                    if !self.varrer_no(&v[i].1, de, ate, reverso, f)? {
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
        let (k, v): (B, B) = (k.into(), v.into());
        let Some(r) = raiz.take() else {
            *raiz = Some(Filho::Mem(Arc::new(No::Folha(vec![(k, v)]))));
            return Ok(());
        };
        let mut partes = vec![];
        self.inserir_no(self.tomar(r)?, k, v, &mut partes)?;
        while partes.len() > 1 {
            let itens = partes.drain(..).map(|(k, n)| (k, Filho::Mem(Arc::new(n)))).collect();
            No::Ramo(itens).dividir(false, &mut partes);
        }
        *raiz = partes.pop().map(|(_, n)| Filho::Mem(Arc::new(n)));
        Ok(())
    }

    fn inserir_no(&self, mut no: No, k: B, v: B, saida: &mut Vec<(B, No)>) -> Res<()> {
        let fim = match &mut no {
            No::Folha(itens) => match itens.binary_search_by(|(c, _)| c.cmp(&k)) {
                Ok(i) => {
                    itens[i].1 = v;
                    false
                }
                Err(i) => {
                    itens.insert(i, (k, v));
                    i + 1 == itens.len()
                }
            },
            No::Ramo(itens) => {
                let i = qual(itens, &k);
                let filho = std::mem::replace(&mut itens[i].1, Filho::Disco(0));
                let mut partes = vec![];
                self.inserir_no(self.tomar(filho)?, k, v, &mut partes)?;
                let cresceu = partes.len() > 1;
                for (j, (pk, n)) in partes.into_iter().enumerate() {
                    let f = Filho::Mem(Arc::new(n));
                    if j == 0 {
                        itens[i].1 = f;
                    } else {
                        itens.insert(i + j, (pk, f));
                    }
                }
                cresceu && i + 2 == itens.len()
            }
        };
        no.dividir(fim, saida);
        Ok(())
    }

    /// Devolve `true` se a chave existia.
    pub fn remover(&self, raiz: &mut Raiz, k: &[u8]) -> Res<bool> {
        if self.ler(raiz, k)?.is_none() {
            return Ok(false);
        }
        let Some(r) = raiz.take() else { return Ok(false) };
        let no = self.tomar(r)?;
        let mut novo = self.remover_no(no, k)?;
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

    fn remover_no(&self, no: No, k: &[u8]) -> Res<Option<No>> {
        match no {
            No::Folha(mut v) => {
                v.retain(|(c, _)| &**c != k);
                Ok((!v.is_empty()).then_some(No::Folha(v)))
            }
            No::Ramo(mut v) => {
                let i = qual(&v, k);
                let filho = std::mem::replace(&mut v[i].1, Filho::Disco(0));
                match self.remover_no(self.tomar(filho)?, k)? {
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
            (No::Folha(x), No::Folha(y)) => No::Folha(x.iter().chain(y).cloned().collect()),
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

    /// Copia a árvore inteira para o escritor.
    fn copiar(&self, f: &Filho, e: &mut Escritor) -> Res<u64> {
        let Filho::Disco(p) = f else { unreachable!("compactação só depois do commit") };
        let mut n = self.ler_no(*p)?;
        if let No::Ramo(v) = &mut n {
            for (_, f) in v {
                *f = Filho::Disco(self.copiar(f, e)?);
            }
        }
        e.no(&mut **self.arm.borrow_mut(), &n)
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
        b.resize(CAB_COMMIT, 0);
        let total = no_bloco(CAB_COMMIT as u64 + corpo);
        let sobra = (total - CAB_COMMIT as u64 - corpo) as usize;
        e.buf.resize(e.buf.len() + sobra, 0);
        let arm = self.arm.get_mut();
        if e.enviados == 0 {
            b.append(&mut e.buf);
            arm.gravar(e.pos, &b)?;
        } else {
            arm.gravar(e.pos + CAB_COMMIT as u64 + e.enviados, &e.buf)?;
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
        self.quebrado = true;
        let mut e = Escritor::novo(self.fim);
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
        if (numero + 1) % DICA_A_CADA == 0 {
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
            let mut e = Escritor::novo(inicio);
            let p = match self.raiz() {
                Some(f) => self.copiar(&f, &mut e)?,
                None => 0,
            };
            let ger = self.cab.geracao + 1;
            let (c, fim) = self.fechar_commit(e, ger, atual.numero, atual.horario, 0, p)?;
            let pos = c.pos;
            self.gravar_cab(Cab { geracao: ger, inicio, dica: pos, compacto: fim - inicio, ..self.cab.clone() })?;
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
        let (mut n, mut ant): (u64, Option<B>) = (0, None);
        *self.cache.borrow_mut() = Default::default();
        self.varrer::<Erro>(&self.raiz(), &[], None, false, &mut |k, _| {
            if ant.as_ref().is_some_and(|a| a >= k) {
                return Err(Erro::Corrompido("chaves fora de ordem".into()));
            }
            ant = Some(k.clone());
            n += 1;
            Ok(true)
        })?;
        Ok(n)
    }
}

impl Drop for Motor {
    fn drop(&mut self) {
        if !self.quebrado {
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
