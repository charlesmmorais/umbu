//! Planeja e executa consultas: uma etapa por tabela ou salto, uma dentro da outra.

use crate::catalogo::{min, Aresta, Catalogo, Indice, Tabela};
use crate::erro::{Erro, Res};
use crate::expr::{calcular, de_data, seguir, Ctx, Env, Linha, Params, ID};
use crate::motor::{Motor, Raiz};
use crate::sql::*;
use crate::valor::{depois, Tipo, Valor};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

fn erro<X>(m: impl Into<String>) -> Res<X> {
    Err(Erro::Sql(m.into()))
}

#[derive(Clone)]
pub enum Fontes {
    Tabela(Arc<Tabela>),
    Aresta(Arc<Aresta>),
    Linhas(Arc<Vec<Arc<Linha>>>),
}

/// Tipo da coluna e se ela é NOCASE. Diz como comparar.
type Meta = (Option<Tipo>, bool);

#[derive(Clone)]
pub struct Fonte {
    apelido: String,
    colunas: Vec<String>,
    metas: Vec<Meta>,
    origem: Fontes,
    /// Colunas unidas por USING: sem o nome da tabela, vale a da esquerda.
    unidas: Vec<usize>,
    /// Só é vista com o nome, como `excluded.coluna`.
    so_com_nome: bool,
}

enum Acesso {
    Tudo,
    /// Chave igual a um dos valores.
    Id(Vec<Expr>),
    /// Chave entre os limites; `true` inclui a ponta.
    IdFaixa(Option<Expr>, Option<Expr>),
    /// Primeiros campos do índice iguais a estes valores.
    Indice(Arc<Indice>, Vec<Vec<Expr>>),
    IndiceFaixa(Arc<Indice>, Option<Expr>, Option<Expr>),
    /// Tabela em memória pela expressão interna, procurada pela externa.
    Hash(Expr, Expr, RefCell<Option<HashMap<Vec<u8>, Vec<Arc<Linha>>>>>),
    Ponta(Vec<Expr>, bool),
}

struct Salto {
    de: usize,
    aresta: Arc<Aresta>,
    slot_aresta: usize,
    vai: bool,
    min: u32,
    max: u32,
}

struct Etapa {
    slot: usize,
    salto: Option<Salto>,
    acesso: Acesso,
    /// Condições para aceitar a linha.
    filtros: Vec<Expr>,
    esquerda: bool,
    /// Condições de `WHERE` que valem depois de um `LEFT JOIN`.
    depois: Vec<Expr>,
    /// Colunas que a consulta usa; `None` é todas.
    so: Option<Vec<bool>>,
}

pub struct Plano {
    fontes: Arc<Vec<Fonte>>,
    etapas: Vec<Etapa>,
    /// Condições sem nenhuma coluna.
    gerais: Vec<Expr>,
    reverso: bool,
}

/// Tudo de que uma leitura precisa: o motor, uma versão do banco e os parâmetros.
pub struct Leitura<'a> {
    pub m: &'a Motor,
    pub raiz: Raiz,
    pub cat: Arc<Catalogo>,
    pub params: &'a Params,
    pub agora: i64,
    /// Consultas de fora, da mais externa para a mais próxima, com a linha atual de cada uma.
    pub pais: Vec<(Arc<Vec<Fonte>>, Env)>,
    /// Só descobre colunas e dependências, sem ler linhas.
    pub sonda: bool,
    /// Fontes de fora que foram usadas: nível e posição.
    pub usadas: RefCell<HashSet<(usize, usize)>>,
}

type Passa<'x> = dyn FnMut(&Env) -> Res<ControlFlow<()>> + 'x;

// ---------- chaves ----------

pub fn prefixo(tipo: u8, id: u32) -> Vec<u8> {
    let mut k = vec![tipo];
    k.extend(id.to_be_bytes());
    k
}
pub fn chave_linha(t: u32, id: &Valor) -> Vec<u8> {
    let mut k = prefixo(1, t);
    id.chave_id(&mut k);
    k
}
/// Chave de aresta; `vai` escolhe o sentido da busca.
pub fn prefixo_ponta(a: u32, vai: bool, id: &Valor) -> Vec<u8> {
    let mut k = prefixo(if vai { 2 } else { 3 }, a);
    id.chave_id(&mut k);
    k
}
pub fn chave_aresta(a: u32, vai: bool, de: &Valor, para: &Valor, n: u32) -> Vec<u8> {
    let mut k = prefixo_ponta(a, vai, if vai { de } else { para });
    (if vai { para } else { de }).chave_id(&mut k);
    k.extend(n.to_be_bytes());
    k
}
/// Separa a chave em origem, destino e número.
pub fn abrir_aresta(k: &[u8]) -> Res<(Valor, Valor, u32)> {
    let (a, i) = Valor::de_chave_id(&k[5..])?;
    let (b, j) = Valor::de_chave_id(&k[5 + i..])?;
    let n = k.get(5 + i + j..).and_then(|n| n.try_into().ok()).map(u32::from_be_bytes);
    let n = n.ok_or_else(|| Erro::Corrompido("chave de aresta".into()))?;
    Ok(if k[0] == 2 { (a, b, n) } else { (b, a, n) })
}

pub fn ler_vals(b: &[u8], n: usize) -> Res<Vec<Valor>> {
    let (mut v, mut i) = (Vec::with_capacity(n), 0);
    while i < b.len() && v.len() < n {
        v.push(Valor::ler(b, &mut i)?);
    }
    v.resize(n, Valor::Nulo);
    Ok(v)
}

/// Monta a linha de uma tabela. Colunas fora de `so` ficam nulas, sem gastar tempo.
fn abrir_linha(t: &Tabela, id: Valor, b: &[u8], so: Option<&[bool]>) -> Res<Arc<Linha>> {
    let n = t.colunas.len();
    let mut vals = match so {
        None => ler_vals(b, n)?,
        Some(so) => {
            let (mut v, mut i) = (Vec::with_capacity(n), 0);
            let ultima = so.iter().rposition(|s| *s).map_or(0, |u| u + 1);
            while i < b.len() && v.len() < ultima {
                if so[v.len()] {
                    v.push(Valor::ler(b, &mut i)?);
                } else {
                    Valor::pular(b, &mut i)?;
                    v.push(Valor::Nulo);
                }
            }
            v.resize(n, Valor::Nulo);
            v
        }
    };
    // A chave já está na chave da árvore; nos arquivos novos ela não se repete aqui.
    if let Some(i) = t.pk {
        vals[i] = id.clone();
    }
    Ok(Arc::new(Linha { id, vals }))
}

// ---------- árvore de expressões ----------

/// Aplica `f` a cada subexpressão direta.
fn filhos(e: &mut Expr, f: &mut dyn FnMut(&mut Expr) -> Res<()>) -> Res<()> {
    match e {
        Expr::Nao(a) | Expr::Menos(a) | Expr::EhNulo(a, _) | Expr::Converte(a, _) | Expr::EmConsulta(a, ..) => f(a),
        Expr::SemCaixa(a) | Expr::Ajusta(a, _) | Expr::Dependente(_, Uso::Em(a, _), _) => f(a),
        Expr::Bin(_, a, b) | Expr::Como(a, b, _) => {
            f(a)?;
            f(b)
        }
        Expr::Em(a, l, _) => {
            f(a)?;
            l.iter_mut().try_for_each(f)
        }
        Expr::Entre(a, b, c, _) => {
            f(a)?;
            f(b)?;
            f(c)
        }
        Expr::Caso(b, l, s) => {
            b.iter_mut().try_for_each(|x| f(x))?;
            for (x, y) in l {
                f(x)?;
                f(y)?;
            }
            s.iter_mut().try_for_each(|x| f(x))
        }
        Expr::Func(_, l, _) | Expr::Lista(l) => l.iter_mut().try_for_each(f),
        Expr::Objeto(l) => l.iter_mut().try_for_each(|(_, x)| f(x)),
        _ => Ok(()),
    }
}

fn refs(e: &Expr) -> HashSet<usize> {
    fn ir(e: &mut Expr, s: &mut HashSet<usize>) {
        if let Expr::Ref(f, ..) = e {
            s.insert(*f);
        }
        if let Expr::Dependente(_, _, f) = e {
            s.extend(f.iter().copied());
        }
        let _ = filhos(e, &mut |x| {
            ir(x, s);
            Ok(())
        });
    }
    let mut s = HashSet::new();
    ir(&mut e.clone(), &mut s);
    s
}

/// Junta em `usadas` as colunas de cada fonte que a expressão lê; `None` é todas.
fn colunas_de(e: &Expr, usadas: &mut Vec<Option<HashSet<usize>>>) {
    fn ir(e: &mut Expr, u: &mut Vec<Option<HashSet<usize>>>) {
        match e {
            Expr::Ref(s, c, _) => {
                if let Some(Some(x)) = u.get_mut(*s) {
                    x.insert(*c);
                }
            }
            Expr::Dependente(..) => u.iter_mut().for_each(|x| *x = None),
            _ => {}
        }
        let _ = filhos(e, &mut |x| {
            ir(x, u);
            Ok(())
        });
    }
    ir(&mut e.clone(), usadas)
}

// ---------- comparação ----------

/// Tipo e NOCASE da expressão; o segundo é `None` quando ela não é coluna.
fn meta(e: &Expr, fontes: &[Fonte]) -> (Option<Tipo>, Option<bool>) {
    match e {
        Expr::Ref(f, c, p) if p.is_empty() => match fontes.get(*f) {
            Some(x) if *c == ID => (if let Fontes::Tabela(t) = &x.origem { Some(t.tipo_id()) } else { None }, None),
            Some(x) => x.metas.get(*c).map_or((None, None), |m| (m.0, Some(m.1))),
            None => (None, None),
        },
        Expr::SemCaixa(a) => (meta(a, fontes).0, Some(true)),
        Expr::Converte(_, t) => (Some(*t), None),
        _ => (None, None),
    }
}
fn sem_caixa(e: &mut Expr) {
    match e {
        Expr::SemCaixa(_) => {}
        Expr::Lit(v) => *v = std::mem::replace(v, Valor::Nulo).sem_caixa(),
        _ => *e = Expr::SemCaixa(Box::new(std::mem::replace(e, Expr::ContaTudo))),
    }
}
fn com_caixa(e: &mut Expr) {
    if let Expr::SemCaixa(a) = e {
        *e = std::mem::replace(a, Expr::ContaTudo);
    }
}
fn ajusta(e: &mut Expr, t: Tipo) {
    match e {
        Expr::Lit(v) => *v = std::mem::replace(v, Valor::Nulo).comparar_como(t),
        _ => *e = Expr::Ajusta(Box::new(std::mem::replace(e, Expr::ContaTudo)), t),
    }
}
fn numero(t: Option<Tipo>) -> bool {
    matches!(t, Some(Tipo::Int | Tipo::Real))
}

/// Aplica às comparações as regras de tipo e de NOCASE das colunas, como no SQLite.
fn comparar(e: &mut Expr, fontes: &[Fonte]) {
    let igualar = |a: &mut Expr, outros: Vec<&mut Expr>| {
        let (ta, ca) = meta(a, fontes);
        let mut alguma = ca == Some(true);
        let mut lista = vec![];
        for b in outros {
            let (tb, cb) = meta(b, fontes);
            alguma |= matches!(b, Expr::SemCaixa(_)) || (ca.is_none() && cb == Some(true));
            if numero(ta) && !numero(tb) {
                ajusta(b, Tipo::Real);
            } else if ta == Some(Tipo::Texto) && tb.is_none() {
                ajusta(b, Tipo::Texto);
            }
            lista.push((b, tb));
        }
        if let [(_, tb)] = lista[..] {
            if numero(tb) && !numero(ta) {
                ajusta(a, Tipo::Real);
            } else if tb == Some(Tipo::Texto) && ta.is_none() {
                ajusta(a, Tipo::Texto);
            }
        }
        if alguma {
            sem_caixa(a);
            lista.into_iter().for_each(|b| sem_caixa(b.0));
        }
    };
    match e {
        Expr::Bin(Op::Igual | Op::Difere | Op::Menor | Op::MenorIgual | Op::Maior | Op::MaiorIgual, a, b) => igualar(a, vec![b]),
        Expr::Em(a, l, _) => igualar(a, l.iter_mut().collect()),
        Expr::Entre(a, x, y, _) => igualar(a, vec![x, y]),
        Expr::Caso(Some(b), l, _) => igualar(b, l.iter_mut().map(|x| &mut x.0).collect()),
        Expr::SemCaixa(_) => {}
        // Fora de comparação, COLLATE não muda o valor.
        e => drop(filhos(e, &mut |x| {
            com_caixa(x);
            Ok(())
        })),
    }
}

/// Liga uma expressão às colunas da própria linha; é o caso de CHECK e de índice parcial.
pub fn ligar_linha(t: &Tabela, mut e: Expr) -> Res<Expr> {
    fn ir(e: &mut Expr, f: &[Fonte]) -> Res<()> {
        match e {
            Expr::Nome(p) => {
                *e = resolver(p, f)?;
                return Ok(());
            }
            Expr::Param(_) | Expr::Consulta(_) | Expr::Existe(_) | Expr::EmConsulta(..) | Expr::ContaTudo => {
                return erro("esta condição não aceita parâmetro nem consulta");
            }
            e if eh_agregacao(e) => return erro("esta condição não aceita agregação"),
            _ => {}
        }
        filhos(e, &mut |x| ir(x, f))?;
        comparar(e, f);
        Ok(())
    }
    ir(&mut e, &[fonte_de(Arc::new(t.clone()), None)])?;
    com_caixa(&mut e);
    Ok(e)
}
/// Se a linha atende a uma expressão feita por `ligar_linha`; `None` é nulo.
pub fn atende(e: &Expr, l: &Arc<Linha>) -> Res<Option<bool>> {
    let c = Ctx { params: &Params::default(), agg: &[], agora: crate::motor::agora_ms(), sub: None };
    Ok(calcular(e, &vec![Some(l.clone())], &c)?.verdade())
}

fn fonte_de(t: Arc<Tabela>, apelido: Option<&String>) -> Fonte {
    Fonte {
        apelido: apelido.unwrap_or(&t.nome).clone(),
        colunas: t.colunas.iter().map(|c| c.nome.clone()).collect(),
        metas: t.colunas.iter().map(|c| (Some(c.tipo), c.sem_caixa)).collect(),
        origem: Fontes::Tabela(t),
        unidas: vec![],
        so_com_nome: false,
    }
}

fn resolver(p: &[Passo], fontes: &[Fonte]) -> Res<Expr> {
    let Passo::Campo(a) = &p[0] else { unreachable!() };
    let coluna = |f: &Fonte, n: &str| {
        let c = f.colunas.iter().position(|c| min(c) == min(n));
        c.or_else(|| (min(n) == "rowid" && !matches!(f.origem, Fontes::Linhas(_))).then_some(ID))
    };
    let mut achou: Option<Expr> = None;
    if let Some(Passo::Campo(b)) = p.get(1) {
        if let Some(i) = fontes.iter().position(|f| min(&f.apelido) == min(a)) {
            match coluna(&fontes[i], b) {
                Some(c) => return Ok(Expr::Ref(i, c, p[2..].to_vec())),
                None if !fontes.iter().any(|f| coluna(f, a).is_some()) => return erro(format!("{a} não tem a coluna {b}")),
                None => {}
            }
        }
    }
    for (i, f) in fontes.iter().enumerate() {
        if let Some(c) = coluna(f, a).filter(|c| !f.so_com_nome && !f.unidas.contains(c)) {
            if achou.is_some() {
                return erro(format!("a coluna {a} existe em mais de uma tabela; escreva tabela.{a}"));
            }
            achou = Some(Expr::Ref(i, c, p[1..].to_vec()));
        }
    }
    achou.map_or_else(|| erro(format!("a coluna {a} não existe")), Ok)
}


fn partes(e: Expr, v: &mut Vec<Expr>) {
    match e {
        Expr::Bin(Op::E, a, b) => {
            partes(*a, v);
            partes(*b, v);
        }
        Expr::Entre(a, x, y, false) => {
            v.push(Expr::Bin(Op::MaiorIgual, a.clone(), x));
            v.push(Expr::Bin(Op::MenorIgual, a, y));
        }
        e => v.push(e),
    }
}

const AGREGA: [&str; 7] = ["count", "sum", "avg", "min", "max", "total", "group_concat"];

fn eh_agregacao(e: &Expr) -> bool {
    match e {
        Expr::ContaTudo => true,
        Expr::Func(n, a, _) => AGREGA.contains(&n.as_str()) && a.len() == 1,
        _ => false,
    }
}

/// Troca cada agregação por uma referência e a guarda em `v`.
fn extrair(e: &mut Expr, v: &mut Vec<Expr>) -> Res<()> {
    if eh_agregacao(e) {
        let i = v.iter().position(|x| x == e).unwrap_or_else(|| {
            v.push(e.clone());
            v.len() - 1
        });
        *e = Expr::Agg(i);
        return Ok(());
    }
    filhos(e, &mut |x| extrair(x, v))
}

#[derive(Default)]
struct Acumula {
    n: i64,
    soma_i: Option<i64>,
    soma_r: f64,
    real: bool,
    valor: Option<Valor>,
    textos: Vec<String>,
    vistos: HashSet<Vec<u8>>,
}

impl Acumula {
    /// `true` se este é o novo menor ou maior valor.
    fn por(&mut self, f: &str, distinto: bool, v: Valor) -> Res<bool> {
        if v.nulo() {
            return Ok(false);
        }
        if distinto {
            let mut k = vec![];
            v.gravar(&mut k);
            if !self.vistos.insert(k) {
                return Ok(false);
            }
        }
        self.n += 1;
        match f {
            "sum" | "avg" | "total" => {
                let Some(x) = v.numero() else { return erro(format!("{f}() espera números, mas achou {}", v.tipo())) };
                self.soma_r += x;
                self.real |= matches!(v, Valor::Real(_));
                let atual = if self.n == 1 { Some(0) } else { self.soma_i };
                self.soma_i = atual.zip(v.inteiro()).and_then(|(a, b)| a.checked_add(b));
            }
            "min" | "max" => {
                let troca = self.valor.as_ref().map_or(true, |a| if f == "min" { v.ordem(a).is_lt() } else { v.ordem(a).is_gt() });
                if troca {
                    self.valor = Some(v);
                }
                return Ok(troca);
            }
            "group_concat" => self.textos.push(v.texto()),
            _ => {}
        }
        Ok(false)
    }
    fn fim(self, f: &str) -> Valor {
        match f {
            "count" => Valor::Int(self.n),
            "total" => Valor::Real(self.soma_r),
            _ if self.n == 0 => Valor::Nulo,
            "avg" => Valor::Real(self.soma_r / self.n as f64),
            "sum" => match self.soma_i {
                Some(i) if !self.real => Valor::Int(i),
                _ => Valor::Real(self.soma_r),
            },
            "group_concat" => Valor::Texto(self.textos.join(",")),
            _ => self.valor.unwrap_or(Valor::Nulo),
        }
    }
}

pub struct Saida {
    pub colunas: Vec<String>,
    metas: Vec<Meta>,
    pub linhas: Vec<Vec<Valor>>,
}

impl<'a> Leitura<'a> {
    pub fn nova(m: &'a Motor, raiz: Raiz, cat: Arc<Catalogo>, params: &'a Params, agora: i64) -> Self {
        Leitura { m, raiz, cat, params, agora, pais: vec![], sonda: false, usadas: Default::default() }
    }
    fn ctx<'b>(&'b self, agg: &'b [Valor], fontes: &'b Arc<Vec<Fonte>>) -> Ctx<'b> {
        Ctx { params: self.params, agg, agora: self.agora, sub: Some((self, fontes)) }
    }
    fn ctx_vazio(&self) -> Ctx<'_> {
        Ctx { params: self.params, agg: &[], agora: self.agora, sub: None }
    }
    pub fn valor(&self, e: &Expr) -> Res<Valor> {
        let mut e = e.clone();
        self.ligar(&mut e, &[])?;
        com_caixa(&mut e);
        calcular(&e, &vec![], &self.ctx_vazio())
    }

    // ---------- leitura de linhas ----------

    pub fn linha(&self, t: &Tabela, id: &Valor) -> Res<Option<Arc<Linha>>> {
        let b = self.m.ler(&self.raiz, &chave_linha(t.id, id))?;
        b.map(|b| abrir_linha(t, id.clone(), &b, None)).transpose()
    }
    fn linha_so(&self, t: &Tabela, id: Valor, so: Option<&[bool]>) -> Res<Option<Arc<Linha>>> {
        let b = self.m.ler(&self.raiz, &chave_linha(t.id, &id))?;
        b.map(|b| abrir_linha(t, id, &b, so)).transpose()
    }

    /// Ajusta o valor ao tipo da chave; `None` se nenhuma linha pode ter essa chave.
    pub fn como_id(t: &Tabela, v: Valor) -> Option<Valor> {
        if v.nulo() { None } else { v.para(t.tipo_id()).ok() }
    }

    fn linha_aresta(a: &Aresta, k: &[u8], props: &[u8]) -> Res<Arc<Linha>> {
        let (de, para, n) = abrir_aresta(k)?;
        let mut vals = vec![de, para];
        vals.extend(ler_vals(props, a.colunas.len())?);
        Ok(Arc::new(Linha { id: Valor::Int(n as i64), vals }))
    }

    /// Arestas que saem de `id` (`vai`) ou chegam nele.
    fn arestas(&self, a: &Aresta, vai: bool, id: &Valor) -> Res<Vec<Arc<Linha>>> {
        let p = prefixo_ponta(a.id, vai, id);
        let mut v = vec![];
        self.m.varrer::<Erro>(&self.raiz, &p, depois(&p).as_deref(), false, &mut |k, x| {
            v.push(if vai || a.colunas.is_empty() {
                Self::linha_aresta(a, k, x)?
            } else {
                // As propriedades ficam só no sentido de saída.
                let (d, q, n) = abrir_aresta(k)?;
                let c = chave_aresta(a.id, true, &d, &q, n);
                let x = self.m.ler(&self.raiz, &c)?.ok_or_else(|| Erro::Corrompido(format!("aresta {}", a.nome)))?;
                Self::linha_aresta(a, &c, &x)?
            });
            Ok(true)
        })?;
        Ok(v)
    }

    // ---------- nomes ----------

    fn fonte(&self, nome: &str, apelido: &Option<String>) -> Res<Fonte> {
        if let Some(t) = self.cat.tabelas.get(&min(nome)) {
            return Ok(fonte_de(t.clone(), apelido.as_ref().or(Some(&nome.to_string()))));
        }
        let Ok(a) = self.cat.aresta(nome) else { return erro(format!("a tabela {nome} não existe")) };
        Ok(self.fonte_aresta(a, apelido.clone().unwrap_or_else(|| nome.into())))
    }
    fn fonte_aresta(&self, a: Arc<Aresta>, apelido: String) -> Fonte {
        let ponta = |n: &String| (self.cat.tabelas.get(n).map(|t| t.tipo_id()), false);
        let metas = [ponta(&a.de), ponta(&a.para)].into_iter().chain(a.colunas.iter().map(|c| (Some(c.tipo), c.sem_caixa))).collect();
        Fonte { apelido, colunas: Self::cols_aresta(&a), metas, origem: Fontes::Aresta(a), unidas: vec![], so_com_nome: false }
    }
    fn cols_aresta(a: &Aresta) -> Vec<String> {
        ["origem".to_string(), "destino".to_string()].into_iter().chain(a.colunas.iter().map(|c| c.nome.clone())).collect()
    }

    /// Troca nomes por referências, parâmetros por valores, e resolve consultas internas.
    fn ligar(&self, e: &mut Expr, fontes: &[Fonte]) -> Res<()> {
        match e {
            Expr::Nome(p) => *e = self.nome(p, fontes)?,
            Expr::Param(_) => *e = Expr::Lit(calcular(e, &vec![], &self.ctx_vazio())?),
            Expr::Consulta(q) => *e = self.interna(q, Uso::Valor, fontes)?,
            Expr::Existe(q) => *e = self.interna(q, Uso::Existe, fontes)?,
            Expr::EmConsulta(a, q, nao) => {
                self.ligar(a, fontes)?;
                *e = self.interna(q, Uso::Em(a.clone(), *nao), fontes)?;
                if matches!(e, Expr::Em(..)) {
                    comparar(e, fontes);
                }
            }
            _ => {
                filhos(e, &mut |x| self.ligar(x, fontes))?;
                comparar(e, fontes);
            }
        }
        Ok(())
    }

    /// Procura o nome nesta consulta e, se não achar, nas de fora.
    fn nome(&self, p: &[Passo], fontes: &[Fonte]) -> Res<Expr> {
        let r = resolver(p, fontes);
        // `x.y` em que x é coluna daqui, mas não DOC, só pode ser a tabela x de fora.
        let campo = |f: usize, c: usize| !matches!(fontes[f].metas.get(c), Some((Some(t), _)) if *t != Tipo::Doc);
        let serve = match &r {
            Ok(Expr::Ref(f, c, resto)) => resto.is_empty() || campo(*f, *c),
            _ => false,
        };
        if serve {
            return r;
        }
        for (i, (f, env)) in self.pais.iter().enumerate().rev() {
            if let Ok(x @ Expr::Ref(..)) = resolver(p, f) {
                let Expr::Ref(slot, ..) = x else { unreachable!() };
                self.usadas.borrow_mut().insert((i, slot));
                let sem = meta(&x, f).1 == Some(true);
                let v = Expr::Lit(calcular(&x, env, &self.ctx_vazio())?);
                return Ok(if sem { Expr::SemCaixa(Box::new(v)) } else { v });
            }
        }
        r
    }

    fn filha(&self, fontes: Arc<Vec<Fonte>>, env: Env, sonda: bool) -> Leitura<'a> {
        let mut pais = self.pais.clone();
        pais.push((fontes, env));
        Leitura { pais, sonda, ..Leitura::nova(self.m, self.raiz.clone(), self.cat.clone(), self.params, self.agora) }
    }

    /// Consulta dentro de expressão. Se não depende da linha de fora, roda já, uma vez só.
    fn interna(&self, q: &Select, uso: Uso, fontes: &[Fonte]) -> Res<Expr> {
        let mut daqui = vec![];
        if self.sonda || !fontes.is_empty() {
            let s = self.filha(Arc::new(fontes.to_vec()), vec![None; fontes.len()], true);
            let n = s.consultar(q)?.colunas.len();
            if n != 1 && uso != Uso::Existe {
                return erro("a consulta entre parênteses precisa devolver uma coluna");
            }
            for (nivel, slot) in s.usadas.into_inner() {
                if nivel == self.pais.len() {
                    daqui.push(slot);
                } else {
                    self.usadas.borrow_mut().insert((nivel, slot));
                }
            }
        }
        if !daqui.is_empty() {
            return Ok(Expr::Dependente(Box::new(q.clone()), uso, daqui));
        }
        Ok(match uso {
            _ if self.sonda => match uso {
                Uso::Em(a, nao) => Expr::Em(a, vec![], nao),
                _ => Expr::Lit(Valor::Nulo),
            },
            Uso::Valor => Expr::Lit(self.um_valor(q)?),
            Uso::Existe => Expr::Lit(Valor::Bool(self.tem_linha(q)?)),
            Uso::Em(a, nao) => Expr::Em(a, self.uma_coluna(q)?.into_iter().map(Expr::Lit).collect(), nao),
        })
    }
    fn uma_coluna(&self, q: &Select) -> Res<Vec<Valor>> {
        let r = self.consultar(q)?;
        if r.colunas.len() != 1 {
            return erro("a consulta entre parênteses precisa devolver uma coluna");
        }
        Ok(r.linhas.into_iter().map(|mut l| l.remove(0)).collect())
    }
    fn um_valor(&self, q: &Select) -> Res<Valor> {
        Ok(self.uma_coluna(q)?.into_iter().next().unwrap_or(Valor::Nulo))
    }
    fn tem_linha(&self, q: &Select) -> Res<bool> {
        let mut q = q.clone();
        q.limite.get_or_insert(Expr::Lit(Valor::Int(1)));
        Ok(!self.consultar(&q)?.linhas.is_empty())
    }
    /// Valor de uma consulta interna para a linha de fora em `env`.
    pub fn dependente(&self, q: &Select, uso: &Uso, env: &Env, fontes: &Arc<Vec<Fonte>>, c: &Ctx) -> Res<Valor> {
        self.m.vigiar()?;
        let l = self.filha(fontes.clone(), env.clone(), false);
        match uso {
            Uso::Valor => l.um_valor(q),
            Uso::Existe => l.tem_linha(q).map(Valor::Bool),
            Uso::Em(a, nao) => {
                let mut e = Expr::Em(a.clone(), l.uma_coluna(q)?.into_iter().map(Expr::Lit).collect(), *nao);
                comparar(&mut e, fontes);
                calcular(&e, env, c)
            }
        }
    }

    /// Troca os nomes que não são coluna pelo que o apelido significa.
    fn trocar(&self, e: &mut Expr, fontes: &[Fonte], troca: &dyn Fn(&Expr) -> Expr) {
        if let Expr::Nome(p) = e {
            if resolver(p, fontes).is_err() {
                *e = troca(e);
            }
            return;
        }
        let _ = filhos(e, &mut |x| {
            self.trocar(x, fontes, troca);
            Ok(())
        });
    }

    // ---------- plano ----------

    fn planejar(&self, de: &[De], onde: &Option<Expr>) -> Res<Plano> {
        let mut fontes: Vec<Fonte> = vec![];
        // slot, salto, esquerda, condição de LEFT JOIN
        let mut passos: Vec<(usize, Option<Salto>, bool, Option<Expr>)> = vec![];
        let mut soltas = vec![];
        for d in de {
            match d {
                De::Tabela { nome, apelido, esquerda, on, usando } => {
                    let mut f = self.fonte(nome, apelido)?;
                    let mut on = on.clone();
                    for n in usando {
                        let Some(c) = f.colunas.iter().position(|c| min(c) == min(n)) else { return erro(format!("{nome} não tem a coluna {n}")) };
                        let antes = Box::new(resolver(&[Passo::Campo(n.clone())], &fontes)?);
                        let igual = Expr::Bin(Op::Igual, antes, Box::new(Expr::Ref(fontes.len(), c, vec![])));
                        on = Some(match on {
                            Some(o) => Expr::Bin(Op::E, Box::new(o), Box::new(igual)),
                            None => igual,
                        });
                        f.unidas.push(c);
                    }
                    fontes.push(f);
                    passos.push((fontes.len() - 1, None, *esquerda, if *esquerda { on.clone() } else { None }));
                    soltas.extend(on.filter(|_| !esquerda));
                }
                De::Consulta { q, apelido, esquerda, on } => {
                    let r = self.consultar(q)?;
                    let l = r.linhas.into_iter().map(|vals| Arc::new(Linha { id: Valor::Nulo, vals })).collect();
                    let origem = Fontes::Linhas(Arc::new(l));
                    fontes.push(Fonte { apelido: apelido.clone(), colunas: r.colunas, metas: r.metas, origem, unidas: vec![], so_com_nome: false });
                    passos.push((fontes.len() - 1, None, *esquerda, if *esquerda { on.clone() } else { None }));
                    soltas.extend(on.clone().filter(|_| !esquerda));
                }
                De::Caminho(inicio, setas) => self.caminho(inicio, setas, onde, &mut fontes, &mut passos)?,
            }
        }
        for (i, f) in fontes.iter().enumerate() {
            if fontes[..i].iter().any(|g| min(&g.apelido) == min(&f.apelido)) {
                return erro(format!("o nome {} aparece duas vezes; use apelidos diferentes", f.apelido));
            }
        }
        let mut livres = vec![];
        for mut e in soltas.into_iter().chain(onde.clone()) {
            self.ligar(&mut e, &fontes)?;
            partes(e, &mut livres);
        }
        let (gerais, mut livres): (Vec<_>, Vec<_>) = livres.into_iter().partition(|e| refs(e).is_empty());
        let mut prontos = HashSet::new();
        let mut etapas = vec![];
        for (slot, salto, esquerda, on) in passos {
            let antes = prontos.clone();
            prontos.insert(slot);
            if let Some(s) = &salto {
                prontos.insert(s.slot_aresta);
            }
            let (agora, resto): (Vec<_>, Vec<_>) = livres.into_iter().partition(|e| refs(e).is_subset(&prontos));
            livres = resto;
            let (filtros, depois) = match on {
                Some(mut e) => {
                    self.ligar(&mut e, &fontes)?;
                    let mut v = vec![];
                    partes(e, &mut v);
                    if v.iter().any(|e| !refs(e).is_subset(&prontos)) {
                        return erro("a condição ON usa uma tabela que só aparece depois");
                    }
                    (v, agora)
                }
                None => (agora, vec![]),
            };
            let acesso = if salto.is_some() { Acesso::Tudo } else { self.acesso(&fontes[slot], slot, &filtros, &antes) };
            etapas.push(Etapa { slot, salto, acesso, filtros, esquerda, depois, so: None });
        }
        Ok(Plano { fontes: Arc::new(fontes), etapas, gerais, reverso: false })
    }

    fn caminho(
        &self,
        inicio: &Ponta,
        setas: &[(Seta, Ponta)],
        onde: &Option<Expr>,
        fontes: &mut Vec<Fonte>,
        passos: &mut Vec<(usize, Option<Salto>, bool, Option<Expr>)>,
    ) -> Res<()> {
        // Cada ponta pode omitir a tabela, porque a aresta já diz qual é.
        let mut pontas = vec![inicio.clone()];
        let mut arestas = vec![];
        for (s, p) in setas {
            let a = self.cat.aresta(&s.aresta)?;
            let (de, para) = if s.vai { (&a.de, &a.para) } else { (&a.para, &a.de) };
            for (p, t) in [(pontas.last_mut().unwrap(), de), (&mut p.clone(), para)] {
                match &p.tabela {
                    Some(x) if min(x) != *t => {
                        return erro(format!("a aresta {} liga {} a {}, não {x}", a.nome, a.de, a.para));
                    }
                    _ => p.tabela = Some(t.clone()),
                }
            }
            if s.max > 1 && a.de != a.para {
                return erro(format!("para dar vários saltos, {} precisa ligar uma tabela a ela mesma", a.nome));
            }
            if s.max > 1 && s.nome.is_some() {
                return erro("aresta com vários saltos não pode ter nome, porque não é uma só");
            }
            pontas.push(Ponta { nome: p.nome.clone(), tabela: Some(para.clone()) });
            arestas.push(a);
        }
        let base = fontes.len();
        for (i, p) in pontas.iter().enumerate() {
            let Some(t) = &p.tabela else { return erro("informe a tabela, como em (s:sensor)") };
            let nome = p.nome.clone().unwrap_or_else(|| format!("#{}", base + i));
            let f = self.fonte(t, &Some(nome))?;
            if !matches!(f.origem, Fontes::Tabela(_)) {
                return erro(format!("{t} é uma aresta; entre parênteses vai uma tabela"));
            }
            fontes.push(f);
        }
        for (i, a) in arestas.iter().enumerate() {
            let nome = setas[i].0.nome.clone().unwrap_or_else(|| format!("#{}", base + pontas.len() + i));
            fontes.push(self.fonte_aresta(a.clone(), nome));
        }
        // Começa pela ponta que o WHERE já identifica, para não ler a tabela toda.
        let fim = pontas.len() - 1;
        let inverte = fim > 0 && {
            let mut v = vec![];
            if let Some(mut e) = onde.clone() {
                if self.ligar(&mut e, fontes).is_ok() {
                    partes(e, &mut v);
                }
            }
            let direto = |s: usize| !matches!(self.acesso(&fontes[s], s, &v, &HashSet::new()), Acesso::Tudo);
            !direto(base) && direto(base + fim)
        };
        let salto = |i: usize, de: usize, vai: bool| {
            Some(Salto { de, aresta: arestas[i].clone(), slot_aresta: base + pontas.len() + i, vai, min: setas[i].0.min, max: setas[i].0.max })
        };
        if inverte {
            passos.push((base + fim, None, false, None));
            for i in (0..fim).rev() {
                passos.push((base + i, salto(i, base + i + 1, !setas[i].0.vai), false, None));
            }
        } else {
            passos.push((base, None, false, None));
            for i in 0..fim {
                passos.push((base + i + 1, salto(i, base + i, setas[i].0.vai), false, None));
            }
        }
        Ok(())
    }

    /// Escolhe como achar as linhas: chave, índice, tabela em memória ou leitura completa.
    fn acesso(&self, f: &Fonte, slot: usize, conds: &[Expr], antes: &HashSet<usize>) -> Acesso {
        // Valores que a coluna precisa ter: `coluna = x` ou `coluna IN (...)`.
        // Em coluna NOCASE o índice guarda minúsculas, e só serve à comparação feita assim.
        let esta = |e: &Expr, col: usize, cam: &[Passo], sem: bool| {
            let e = match e {
                Expr::SemCaixa(e) if sem => e,
                e if !sem => e,
                _ => return false,
            };
            matches!(e, Expr::Ref(s, c, p) if *s == slot && *c == col && p == cam)
        };
        let iguais = |col: usize, cam: &[Passo], sem: bool| -> Option<Vec<Expr>> {
            let eh = |e: &Expr| esta(e, col, cam, sem);
            let fora = |e: &Expr| refs(e).is_subset(antes);
            conds.iter().find_map(|e| match e {
                Expr::Bin(Op::Igual, a, b) if eh(a) && fora(b) => Some(vec![(**b).clone()]),
                Expr::Bin(Op::Igual, a, b) if eh(b) && fora(a) => Some(vec![(**a).clone()]),
                Expr::Em(a, l, false) if eh(a) && l.iter().all(fora) => Some(l.clone()),
                _ => None,
            })
        };
        let faixa = |col: usize, cam: &[Passo], sem: bool| {
            let eh = |e: &Expr| esta(e, col, cam, sem);
            let fora = |e: &Expr| refs(e).is_subset(antes);
            let (mut de, mut ate) = (None, None);
            for e in conds {
                let Expr::Bin(op, a, b) = e else { continue };
                let (op, x) = if eh(a) && fora(b) {
                    (*op, b)
                } else if eh(b) && fora(a) {
                    let inv = match op {
                        Op::Menor => Op::Maior,
                        Op::MenorIgual => Op::MaiorIgual,
                        Op::Maior => Op::Menor,
                        Op::MaiorIgual => Op::MenorIgual,
                        _ => continue,
                    };
                    (inv, a)
                } else {
                    continue;
                };
                match op {
                    Op::Maior | Op::MaiorIgual => de = Some((**x).clone()),
                    Op::Menor | Op::MenorIgual => ate = Some((**x).clone()),
                    _ => {}
                }
            }
            (de.is_some() || ate.is_some()).then_some((de, ate))
        };
        match &f.origem {
            Fontes::Tabela(t) => {
                let pk = t.pk.unwrap_or(ID);
                if let Some(v) = iguais(pk, &[], false).or_else(|| iguais(ID, &[], false)) {
                    return Acesso::Id(v);
                }
                let mut melhor: Option<(Arc<Indice>, Vec<Vec<Expr>>)> = None;
                let uteis = || self.cat.indices_de(t).filter(|i| i.onde.is_none());
                for i in uteis() {
                    let v: Vec<_> = i.campos.iter().zip(&i.sem_caixa).map_while(|((c, p), s)| iguais(*c, p, *s)).collect();
                    if !v.is_empty() && melhor.as_ref().map_or(true, |m| v.len() > m.1.len()) {
                        melhor = Some((i.clone(), v));
                    }
                }
                if let Some((i, v)) = melhor {
                    return Acesso::Indice(i, v);
                }
                if let Some((a, b)) = faixa(pk, &[], false) {
                    return Acesso::IdFaixa(a, b);
                }
                for i in uteis() {
                    if let Some((a, b)) = faixa(i.campos[0].0, &i.campos[0].1, i.sem_caixa[0]) {
                        return Acesso::IndiceFaixa(i.clone(), a, b);
                    }
                }
            }
            Fontes::Aresta(_) => {
                for c in [0, 1] {
                    if let Some(v) = iguais(c, &[], false) {
                        return Acesso::Ponta(v, c == 0);
                    }
                }
            }
            Fontes::Linhas(_) => {}
        }
        let so = HashSet::from([slot]);
        for e in conds {
            if let Expr::Bin(Op::Igual, a, b) = e {
                let (ra, rb) = (refs(a), refs(b));
                if ra == so && !rb.is_empty() && rb.is_subset(antes) {
                    return Acesso::Hash((**a).clone(), (**b).clone(), RefCell::new(None));
                }
                if rb == so && !ra.is_empty() && ra.is_subset(antes) {
                    return Acesso::Hash((**b).clone(), (**a).clone(), RefCell::new(None));
                }
            }
        }
        Acesso::Tudo
    }

    fn explicar_plano(&self, p: &Plano) -> Vec<String> {
        let mut v = vec![];
        for e in &p.etapas {
            let f = &p.fontes[e.slot];
            let nome = match &f.origem {
                Fontes::Tabela(t) if t.nome == f.apelido => t.nome.clone(),
                Fontes::Tabela(t) => format!("{} ({})", t.nome, f.apelido),
                Fontes::Aresta(a) => format!("aresta {}", a.nome),
                Fontes::Linhas(_) => format!("consulta {}", f.apelido),
            };
            v.push(match (&e.salto, &e.acesso) {
                (Some(s), _) => {
                    let saltos = if s.max > 1 { format!(", de {} a {} saltos", s.min, s.max) } else { String::new() };
                    format!("segue a aresta {} até {nome}{saltos}", s.aresta.nome)
                }
                (_, Acesso::Tudo) => format!("lê {nome} inteira"),
                (_, Acesso::Id(_)) => format!("busca em {nome} pela chave"),
                (_, Acesso::IdFaixa(..)) => format!("lê uma faixa de {nome} pela chave"),
                (_, Acesso::Indice(i, _)) => format!("busca em {nome} pelo índice {}", i.nome),
                (_, Acesso::IndiceFaixa(i, ..)) => format!("lê uma faixa de {nome} pelo índice {}", i.nome),
                (_, Acesso::Hash(..)) => format!("lê {nome} inteira e junta pela igualdade, em memória"),
                (_, Acesso::Ponta(_, true)) => format!("busca em {nome} pela origem"),
                (_, Acesso::Ponta(_, false)) => format!("busca em {nome} pelo destino"),
            });
        }
        v
    }

    // ---------- execução ----------

    fn rodar(&self, p: &Plano, passa: &mut Passa) -> Res<()> {
        let c = self.ctx(&[], &p.fontes);
        let mut env: Env = vec![None; p.fontes.len()];
        for e in &p.gerais {
            if calcular(e, &env, &c)?.verdade() != Some(true) {
                return Ok(());
            }
        }
        self.etapa(p, 0, &mut env, &c, passa).map(|_| ())
    }

    fn aceita(l: &[Expr], env: &Env, c: &Ctx) -> Res<bool> {
        for e in l {
            if calcular(e, env, c)?.verdade() != Some(true) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn etapa(&self, p: &Plano, i: usize, env: &mut Env, c: &Ctx, passa: &mut Passa) -> Res<ControlFlow<()>> {
        let Some(e) = p.etapas.get(i) else { return passa(env) };
        let mut achou = false;
        let mut cada = |env: &mut Env, l: Arc<Linha>| -> Res<ControlFlow<()>> {
            self.m.vigiar()?;
            env[e.slot] = Some(l);
            if !Self::aceita(&e.filtros, env, c)? {
                return Ok(ControlFlow::Continue(()));
            }
            achou = true;
            if !Self::aceita(&e.depois, env, c)? {
                return Ok(ControlFlow::Continue(()));
            }
            self.etapa(p, i + 1, env, c, passa)
        };
        let r = match &e.salto {
            Some(s) => self.saltar(p, e, s, env, &mut cada)?,
            None => self.linhas(&p.fontes[e.slot], e, p.reverso && i == 0, env, c, &mut cada)?,
        };
        if r.is_break() {
            return Ok(r);
        }
        if e.esquerda && !achou {
            env[e.slot] = None;
            if Self::aceita(&e.depois, env, c)? {
                return self.etapa(p, i + 1, env, c, passa);
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    fn linhas(
        &self,
        f: &Fonte,
        e: &Etapa,
        reverso: bool,
        env: &mut Env,
        c: &Ctx,
        cada: &mut dyn FnMut(&mut Env, Arc<Linha>) -> Res<ControlFlow<()>>,
    ) -> Res<ControlFlow<()>> {
        let seguir = ControlFlow::Continue(());
        let avalia = |x: &Expr, env: &Env| calcular(x, env, c);
        let so = e.so.as_deref();
        if let Acesso::Hash(dentro, fora, mapa) = &e.acesso {
            if mapa.borrow().is_none() {
                let mut h: HashMap<Vec<u8>, Vec<Arc<Linha>>> = HashMap::new();
                let _ = self.todas(f, None, None, false, so, &mut |l| {
                    let mut so: Env = vec![None; env.len()];
                    so[e.slot] = Some(l.clone());
                    let v = calcular(dentro, &so, c)?;
                    if !v.nulo() {
                        let mut k = vec![];
                        v.chave(&mut k);
                        h.entry(k).or_default().push(l);
                    }
                    Ok(seguir)
                })?;
                *mapa.borrow_mut() = Some(h);
            }
            let v = avalia(fora, env)?;
            let mut k = vec![];
            v.chave(&mut k);
            let l = mapa.borrow().as_ref().and_then(|h| h.get(&k).cloned()).unwrap_or_default();
            for l in l {
                if cada(env, l)?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            return Ok(seguir);
        }
        match (&f.origem, &e.acesso) {
            (Fontes::Tabela(t), Acesso::Id(v)) => {
                let mut ids = vec![];
                for x in v {
                    ids.extend(Self::como_id(t, avalia(x, env)?));
                }
                ids.sort_by(Valor::ordem);
                ids.dedup();
                if reverso {
                    ids.reverse();
                }
                for id in ids {
                    if let Some(l) = self.linha_so(t, id, so)? {
                        if cada(env, l)?.is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
                Ok(seguir)
            }
            (Fontes::Tabela(t), Acesso::Indice(ix, campos)) => {
                let mut ps = vec![prefixo(4, ix.id)];
                for alternativas in campos {
                    let mut vs = vec![];
                    for x in alternativas {
                        let v = avalia(x, env)?;
                        if !v.nulo() {
                            let mut k = vec![];
                            v.chave(&mut k);
                            vs.push(k);
                        }
                    }
                    vs.sort();
                    vs.dedup();
                    ps = ps.iter().flat_map(|p| vs.iter().map(move |v| [&p[..], v].concat())).collect();
                }
                for p in ps {
                    if self.por_indice(t, &p, depois(&p), so, &mut |l| cada(env, l))?.is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                Ok(seguir)
            }
            (Fontes::Tabela(t), Acesso::IndiceFaixa(ix, a, b)) => {
                let p = prefixo(4, ix.id);
                let ponta = |x: &Option<Expr>| -> Res<Option<Option<Vec<u8>>>> {
                    let Some(x) = x else { return Ok(Some(None)) };
                    let v = avalia(x, env)?;
                    let mut k = p.clone();
                    v.chave(&mut k);
                    Ok((!v.nulo()).then_some(Some(k)))
                };
                let (Some(a), Some(b)) = (ponta(a)?, ponta(b)?) else { return Ok(seguir) };
                // A chave do índice arredonda números; por isso as pontas entram e o filtro decide.
                let de = a.unwrap_or_else(|| [&p[..], &[2]].concat());
                let ate = b.map_or_else(|| depois(&p), |b| depois(&b));
                self.por_indice(t, &de, ate, so, &mut |l| cada(env, l))
            }
            (Fontes::Aresta(a), Acesso::Ponta(v, vai)) => {
                let t = self.cat.tabela(if *vai { &a.de } else { &a.para })?;
                let mut ids = vec![];
                for x in v {
                    ids.extend(Self::como_id(&t, avalia(x, env)?));
                }
                ids.sort_by(Valor::ordem);
                ids.dedup();
                for id in ids {
                    for l in self.arestas(a, *vai, &id)? {
                        if cada(env, l)?.is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
                Ok(seguir)
            }
            (Fontes::Tabela(t), Acesso::IdFaixa(a, b)) => {
                let ponta = |x: &Option<Expr>| -> Res<Result<Option<Valor>, ()>> {
                    let Some(x) = x else { return Ok(Ok(None)) };
                    let v = avalia(x, env)?;
                    Ok(if v.nulo() { Err(()) } else { Ok(Some(v)) })
                };
                let (Ok(a), Ok(b)) = (ponta(a)?, ponta(b)?) else { return Ok(seguir) };
                // Limite de outro tipo (como 2.5 em chave INT): lê tudo e deixa o filtro decidir.
                let conv = |v: Option<Valor>| v.and_then(|v| Self::como_id(t, v));
                let (a, b) = (conv(a), conv(b));
                self.todas(f, a, b, reverso, so, &mut |l| cada(env, l))
            }
            _ => self.todas(f, None, None, reverso, so, &mut |l| cada(env, l)),
        }
    }

    fn por_indice(
        &self,
        t: &Tabela,
        de: &[u8],
        ate: Option<Vec<u8>>,
        so: Option<&[bool]>,
        cada: &mut dyn FnMut(Arc<Linha>) -> Res<ControlFlow<()>>,
    ) -> Res<ControlFlow<()>> {
        let mut r = ControlFlow::Continue(());
        self.m.varrer::<Erro>(&self.raiz, de, ate.as_deref(), false, &mut |_, id| {
            let (id, _) = Valor::de_chave_id(id)?;
            let l = self.linha_so(t, id, so)?.ok_or_else(|| Erro::Corrompido(format!("índice de {}", t.nome)))?;
            r = cada(l)?;
            Ok(r.is_continue())
        })?;
        Ok(r)
    }

    fn todas(
        &self,
        f: &Fonte,
        de: Option<Valor>,
        ate: Option<Valor>,
        reverso: bool,
        so: Option<&[bool]>,
        cada: &mut dyn FnMut(Arc<Linha>) -> Res<ControlFlow<()>>,
    ) -> Res<ControlFlow<()>> {
        let mut r = ControlFlow::Continue(());
        let (tipo, id) = match &f.origem {
            Fontes::Linhas(l) => {
                for l in l.iter() {
                    if cada(l.clone())?.is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                return Ok(r);
            }
            Fontes::Tabela(t) => (1, t.id),
            Fontes::Aresta(a) => (2, a.id),
        };
        let p = prefixo(tipo, id);
        let a = de.map_or_else(|| p.clone(), |v| chave_linha(id, &v));
        let b = ate.map_or_else(|| depois(&p), |v| depois(&chave_linha(id, &v)));
        self.m.varrer::<Erro>(&self.raiz, &a, b.as_deref(), reverso, &mut |k, x| {
            let l = match &f.origem {
                Fontes::Aresta(a) => Self::linha_aresta(a, k, x)?,
                Fontes::Tabela(t) => abrir_linha(t, Valor::de_chave_id(&k[5..])?.0, x, so)?,
                Fontes::Linhas(_) => unreachable!(),
            };
            r = cada(l)?;
            Ok(r.is_continue())
        })?;
        Ok(r)
    }

    /// Segue arestas a partir da linha já encontrada. Com vários saltos, percorre
    /// cada caminho sem repetir aresta.
    fn saltar(
        &self,
        p: &Plano,
        e: &Etapa,
        s: &Salto,
        env: &mut Env,
        cada: &mut dyn FnMut(&mut Env, Arc<Linha>) -> Res<ControlFlow<()>>,
    ) -> Res<ControlFlow<()>> {
        let Fontes::Tabela(t) = &p.fontes[e.slot].origem else { unreachable!() };
        let Some(inicio) = env[s.de].clone() else { return Ok(ControlFlow::Continue(())) };
        let outro = |l: &Linha| l.vals[s.vai as usize].clone();
        let mut pilha = vec![self.arestas(&s.aresta, s.vai, &inicio.id)?.into_iter()];
        let mut caminho: Vec<Arc<Linha>> = vec![];
        while let Some(topo) = pilha.last_mut() {
            let Some(a) = topo.next() else {
                pilha.pop();
                caminho.pop();
                continue;
            };
            let chave = |l: &Linha| (l.vals[0].clone(), l.vals[1].clone(), l.id.clone());
            if caminho.iter().any(|c| chave(c) == chave(&a)) {
                continue;
            }
            let id = outro(&a);
            let n = pilha.len() as u32;
            if n >= s.min {
                let l = self.linha(t, &id)?.ok_or_else(|| Erro::Corrompido(format!("aresta {} sem linha", s.aresta.nome)))?;
                env[s.slot_aresta] = Some(a.clone());
                if cada(env, l)?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            if n < s.max {
                pilha.push(self.arestas(&s.aresta, s.vai, &id)?.into_iter());
                caminho.push(a);
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    // ---------- SELECT ----------

    /// Linhas de uma tabela ou aresta que atendem à condição.
    pub fn achar(&self, nome: &str, onde: &Option<Expr>) -> Res<Vec<Arc<Linha>>> {
        let de = [De::Tabela { nome: nome.into(), apelido: None, esquerda: false, on: None, usando: vec![] }];
        let p = self.planejar(&de, onde)?;
        let mut v = vec![];
        self.rodar(&p, &mut |env| {
            v.extend(env[0].clone());
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(v)
    }
    /// Fontes para calcular sobre uma linha e, em `ON CONFLICT`, sobre a que seria inserida.
    pub fn fontes_de(&self, nome: &str, excluida: bool) -> Res<Arc<Vec<Fonte>>> {
        let f = self.fonte(nome, &None)?;
        let e = excluida.then(|| Fonte { apelido: "excluded".into(), so_com_nome: true, ..f.clone() });
        Ok(Arc::new([f].into_iter().chain(e).collect()))
    }
    pub fn ligar_em(&self, fontes: &Arc<Vec<Fonte>>, e: &Expr) -> Res<Expr> {
        let mut e = e.clone();
        self.ligar(&mut e, fontes)?;
        com_caixa(&mut e);
        Ok(e)
    }
    pub fn calcular_em(&self, e: &Expr, fontes: &Arc<Vec<Fonte>>, env: &Env) -> Res<Valor> {
        calcular(e, env, &self.ctx(&[], fontes))
    }

    /// A mesma leitura, mas na versão pedida por `AS OF`.
    fn no_passado(&self, a: &AsOf) -> Res<Leitura<'a>> {
        let c = match a {
            AsOf::Commit(e) => {
                let Some(n) = self.valor(e)?.inteiro() else { return erro("AS OF COMMIT espera um número") };
                self.m.commit_numero(n.max(0) as u64)?
            }
            AsOf::Horario(e) => {
                let v = self.valor(e)?;
                let Some(ms) = de_data(&v.texto()) else { return erro("AS OF espera uma data como '2027-01-01 08:00', em UTC") };
                self.m.commit_em(ms)?
            }
        };
        let Some(c) = c else { return erro("essa versão não existe ou já saiu do histórico") };
        let raiz = self.m.raiz_de(&c);
        let cat = Arc::new(Catalogo::carregar(self.m, &raiz)?);
        let (pais, usadas) = (self.pais.clone(), RefCell::new(self.usadas.borrow().clone()));
        Ok(Leitura { pais, usadas, sonda: self.sonda, ..Leitura::nova(self.m, raiz, cat, self.params, self.agora) })
    }

    pub fn consultar(&self, q: &Select) -> Res<Saida> {
        let mut s = match &q.as_of {
            Some(a) => {
                let l = self.no_passado(a)?;
                let s = l.select(q, false)?;
                self.usadas.borrow_mut().extend(l.usadas.into_inner());
                s
            }
            None => self.select(q, false)?,
        };
        for (tudo, q) in &q.uniao {
            let o = self.consultar(q)?;
            if o.colunas.len() != s.colunas.len() {
                return erro("as consultas ligadas por UNION precisam ter o mesmo número de colunas");
            }
            s.linhas.extend(o.linhas);
            if !tudo {
                let mut vistas = HashSet::new();
                s.linhas.retain(|l| vistas.insert(chave_de(l, &s.metas)));
            }
        }
        Ok(s)
    }
    pub fn explicar(&self, q: &Select) -> Res<Saida> {
        self.select(q, true)
    }

    fn select(&self, q: &Select, so_plano: bool) -> Res<Saida> {
        let mut plano = self.planejar(&q.de, &q.onde)?;
        let fontes = plano.fontes.clone();
        // Apelidos do SELECT valem em GROUP BY, HAVING e ORDER BY.
        let troca = |e: &Expr| -> Expr {
            if let Expr::Nome(p) = e {
                if let [Passo::Campo(n)] = &p[..] {
                    for i in &q.itens {
                        if let Item::Expr(x, Some(a), _) = i {
                            if min(a) == min(n) {
                                return x.clone();
                            }
                        }
                    }
                }
            }
            e.clone()
        };
        let (mut colunas, mut itens) = (vec![], vec![]);
        for i in &q.itens {
            match i {
                Item::Tudo(a) => {
                    let mut algum = false;
                    for (s, f) in fontes.iter().enumerate() {
                        let pedida = match a {
                            Some(a) => min(a) == min(&f.apelido),
                            None => !(f.apelido.starts_with('#') && matches!(f.origem, Fontes::Aresta(_))),
                        };
                        if pedida {
                            algum = true;
                            for (c, n) in f.colunas.iter().enumerate() {
                                colunas.push(n.clone());
                                itens.push(Expr::Ref(s, c, vec![]));
                            }
                        }
                    }
                    if !algum {
                        return erro(a.as_ref().map_or("SELECT * precisa de FROM".into(), |a| format!("{a} não está no FROM")));
                    }
                }
                Item::Expr(e, a, texto) => {
                    let mut x = e.clone();
                    self.ligar(&mut x, &fontes)?;
                    colunas.push(match (a, e) {
                        (Some(a), _) => a.clone(),
                        (None, Expr::Nome(p)) => match p.last() {
                            Some(Passo::Campo(c)) => c.clone(),
                            _ => texto.clone(),
                        },
                        _ => texto.clone(),
                    });
                    itens.push(x);
                }
            }
        }
        itens.iter_mut().for_each(com_caixa);
        let metas: Vec<Meta> = itens.iter().map(|e| meta(e, &fontes)).map(|(t, s)| (t, s == Some(true))).collect();
        // GROUP BY 2 e ORDER BY 2 são a segunda coluna do resultado.
        let posicao = |e: &Expr| -> Res<Option<Expr>> {
            let Expr::Lit(Valor::Int(n)) = e else { return Ok(None) };
            match usize::try_from(*n - 1).ok().and_then(|i| itens.get(i)) {
                Some(x) => Ok(Some(x.clone())),
                None => erro(format!("o resultado não tem a coluna {n}")),
            }
        };
        let por_caixa = |mut e: Expr| {
            if meta(&e, &fontes).1 == Some(true) {
                sem_caixa(&mut e);
            }
            e
        };
        let prepara = |e: &Expr| -> Res<Expr> {
            if let Some(x) = posicao(e)? {
                return Ok(x);
            }
            let mut x = e.clone();
            if self.ligar(&mut x, &fontes).is_err() {
                x = troca(e);
                self.trocar(&mut x, &fontes, &troca);
                self.ligar(&mut x, &fontes)?;
            }
            Ok(x)
        };
        let grupo = q.grupo.iter().map(|e| prepara(e).map(por_caixa)).collect::<Res<Vec<_>>>()?;
        // Em ORDER BY, o apelido vem antes da coluna de mesmo nome.
        let mut ordem = vec![];
        for (e, d) in &q.ordem {
            // O apelido pode estar dentro de COLLATE ou de uma conta.
            let x = match (posicao(e)?, e) {
                (Some(x), _) => x,
                (_, Expr::SemCaixa(a)) => {
                    let mut x = Expr::SemCaixa(Box::new(troca(a)));
                    self.ligar(&mut x, &fontes)?;
                    x
                }
                _ => {
                    let mut x = troca(e);
                    if self.ligar(&mut x, &fontes).is_err() {
                        x = prepara(e)?;
                    }
                    x
                }
            };
            ordem.push((por_caixa(x), *d));
        }
        let mut tendo = q.tendo.as_ref().map(prepara).transpose()?;
        let mut aggs = vec![];
        for e in itens.iter_mut().chain(ordem.iter_mut().map(|o| &mut o.0)).chain(&mut tendo) {
            extrair(e, &mut aggs)?;
        }
        let agrega = !aggs.is_empty() || !grupo.is_empty();
        if tendo.is_some() && !agrega {
            return erro("HAVING precisa de GROUP BY ou de uma agregação");
        }
        if self.sonda {
            return Ok(Saida { colunas, metas, linhas: vec![] });
        }
        // Só monta as colunas usadas. Consulta interna pode usar qualquer uma.
        let mut usadas: Vec<Option<HashSet<usize>>> = vec![Some(HashSet::new()); fontes.len()];
        for e in itens.iter().chain(&grupo).chain(ordem.iter().map(|o| &o.0)).chain(&tendo).chain(&aggs) {
            colunas_de(e, &mut usadas);
        }
        plano.etapas.iter().flat_map(|e| e.filtros.iter().chain(&e.depois)).for_each(|e| colunas_de(e, &mut usadas));
        for e in &mut plano.etapas {
            if let (Fontes::Tabela(t), Some(u)) = (&fontes[e.slot].origem, &usadas[e.slot]) {
                e.so = Some((0..t.colunas.len()).map(|i| u.contains(&i)).collect());
            }
        }
        let n = |e: &Option<Expr>, nome: &str| -> Res<Option<usize>> {
            let Some(e) = e else { return Ok(None) };
            match self.valor(e)?.inteiro() {
                Some(n) => Ok(Some(usize::try_from(n).unwrap_or(if n < 0 && nome == "LIMIT" { usize::MAX } else { 0 }))),
                None => erro(format!("{nome} espera um número inteiro")),
            }
        };
        let (limite, pula) = (n(&q.limite, "LIMIT")?.unwrap_or(usize::MAX), n(&q.pula, "OFFSET")?.unwrap_or(0));
        let quero = limite.saturating_add(pula);

        // A leitura pela chave já sai em ordem: dispensa ordenar e permite parar cedo.
        if let (Some(e), [(Expr::Ref(s, c, p), desce)], false) = (plano.etapas.first(), &ordem[..], agrega) {
            let chave = match &fontes[*s].origem {
                Fontes::Tabela(t) => *c == ID || Some(*c) == t.pk,
                _ => false,
            };
            if e.slot == *s && chave && p.is_empty() && matches!(e.acesso, Acesso::Tudo | Acesso::Id(_) | Acesso::IdFaixa(..)) {
                plano.reverso = *desce;
                ordem.clear();
            }
        }
        if so_plano {
            let mut v = self.explicar_plano(&plano);
            if agrega {
                v.push("agrupa em memória".into());
            }
            if !ordem.is_empty() {
                v.push("ordena em memória".into());
            }
            return Ok(Saida { colunas: vec!["plano".into()], metas: vec![(None, false)], linhas: v.into_iter().map(|t| vec![Valor::Texto(t)]).collect() });
        }

        let mut linhas: Vec<(Vec<Valor>, Vec<Valor>)> = vec![];
        let compara = |a: &(Vec<Valor>, Vec<Valor>), b: &(Vec<Valor>, Vec<Valor>)| {
            for (i, (_, desce)) in ordem.iter().enumerate() {
                let o = a.1[i].ordem(&b.1[i]);
                if o.is_ne() {
                    return if *desce { o.reverse() } else { o };
                }
            }
            std::cmp::Ordering::Equal
        };
        let mut vistas = HashSet::new();
        let mut por = |env: &Env, agg: &[Valor]| -> Res<ControlFlow<()>> {
            let c = self.ctx(agg, &fontes);
            if let Some(t) = &tendo {
                if calcular(t, env, &c)?.verdade() != Some(true) {
                    return Ok(ControlFlow::Continue(()));
                }
            }
            if quero == 0 {
                return Ok(ControlFlow::Break(()));
            }
            let l = itens.iter().map(|e| calcular(e, env, &c)).collect::<Res<Vec<_>>>()?;
            if q.distinto {
                if !vistas.insert(chave_de(&l, &metas)) {
                    return Ok(ControlFlow::Continue(()));
                }
            }
            let o = ordem.iter().map(|(e, _)| calcular(e, env, &c)).collect::<Res<Vec<_>>>()?;
            linhas.push((l, o));
            if ordem.is_empty() {
                return Ok(if linhas.len() >= quero { ControlFlow::Break(()) } else { ControlFlow::Continue(()) });
            }
            if quero < 100_000 && linhas.len() >= 2 * quero + 1000 {
                linhas.sort_by(compara);
                linhas.truncate(quero);
            }
            Ok(ControlFlow::Continue(()))
        };
        if agrega {
            self.agrupar(&plano, &grupo, &aggs, &mut por)?;
        } else if plano.etapas.is_empty() {
            let sim = Self::aceita(&plano.gerais, &vec![], &self.ctx(&[], &fontes))?;
            if sim {
                let _ = por(&vec![], &[])?;
            }
        } else {
            self.rodar(&plano, &mut |env| por(env, &[]))?;
        }
        if !ordem.is_empty() {
            linhas.sort_by(compara);
        }
        drop(vistas);
        Ok(Saida { colunas, metas, linhas: linhas.into_iter().skip(pula).take(limite).map(|l| l.0).collect() })
    }

    fn agrupar(&self, p: &Plano, grupo: &[Expr], aggs: &[Expr], por: &mut dyn FnMut(&Env, &[Valor]) -> Res<ControlFlow<()>>) -> Res<()> {
        let novo = || aggs.iter().map(|_| Acumula::default()).collect::<Vec<_>>();
        let c = self.ctx(&[], &p.fontes);
        // Com um único MIN ou MAX, as outras colunas vêm da linha desse valor, como no SQLite.
        let extremo = matches!(aggs, [Expr::Func(f, ..)] if f == "min" || f == "max");
        let mut ordem: Vec<(Env, Vec<Acumula>)> = vec![];
        let mut onde: HashMap<Vec<u8>, usize> = HashMap::new();
        if grupo.is_empty() {
            ordem.push((vec![None; p.fontes.len()], novo()));
            onde.insert(vec![], 0);
        }
        let mut cada = |env: &Env| -> Res<ControlFlow<()>> {
            let mut k = vec![];
            for g in grupo {
                calcular(g, env, &c)?.chave_igual(&mut k);
            }
            let i = *onde.entry(k).or_insert_with(|| {
                ordem.push((env.clone(), novo()));
                ordem.len() - 1
            });
            if grupo.is_empty() && ordem[0].0.iter().all(Option::is_none) {
                ordem[0].0 = env.clone();
            }
            let mut troca = false;
            for (a, e) in ordem[i].1.iter_mut().zip(aggs) {
                match e {
                    Expr::ContaTudo => a.n += 1,
                    Expr::Func(f, x, d) => troca |= a.por(f, *d, calcular(&x[0], env, &c)?)?,
                    _ => unreachable!(),
                }
            }
            if extremo && troca {
                ordem[i].0 = env.clone();
            }
            Ok(ControlFlow::Continue(()))
        };
        if p.etapas.is_empty() {
            let _ = cada(&vec![])?;
        } else {
            self.rodar(p, &mut cada)?;
        }
        for (env, a) in ordem {
            let vals: Vec<Valor> = a
                .into_iter()
                .zip(aggs)
                .map(|(a, e)| if let Expr::Func(f, ..) = e { a.fim(f) } else { Valor::Int(a.n) })
                .collect();
            if por(&env, &vals)?.is_break() {
                break;
            }
        }
        Ok(())
    }
}

/// Valores indexados de uma linha.
pub fn campos_indice(i: &Indice, vals: &[Valor]) -> Vec<Valor> {
    let campo = |((c, p), sem): (&(usize, Vec<Passo>), &bool)| {
        let v = seguir(&vals[*c], p);
        if *sem { v.sem_caixa() } else { v }
    };
    i.campos.iter().zip(&i.sem_caixa).map(campo).collect()
}

/// Identifica uma linha de resultado em DISTINCT e UNION.
fn chave_de(l: &[Valor], metas: &[Meta]) -> Vec<u8> {
    let mut k = vec![];
    for (v, m) in l.iter().zip(metas) {
        if m.1 { v.clone().sem_caixa() } else { v.clone() }.chave_igual(&mut k);
    }
    k
}

