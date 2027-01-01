//! Definições de tabelas, índices e arestas, guardadas no próprio banco.

use crate::erro::{Erro, Res};
use crate::motor::{Motor, Raiz};
use crate::consulta::ligar_linha;
use crate::sql::{Acao, Expr, Leitor, Passo};
use crate::valor::Tipo;
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct Coluna {
    pub nome: String,
    pub tipo: Tipo,
    pub nao_nulo: bool,
    /// Texto de DEFAULT e a expressão já lida.
    pub padrao: Option<(String, Expr)>,
    /// `COLLATE NOCASE`
    pub sem_caixa: bool,
}
/// Chave estrangeira. Guarda nomes, porque a outra tabela pode ser criada depois.
#[derive(Clone, Debug)]
pub struct Ligacao {
    pub colunas: Vec<usize>,
    pub tabela: String,
    pub alvo: Vec<String>,
    pub apagar: Acao,
}
#[derive(Clone, Debug)]
pub struct Tabela {
    pub id: u32,
    pub nome: String,
    pub colunas: Vec<Coluna>,
    /// Coluna que é a chave; sem ela, a linha recebe um número oculto (`rowid`).
    pub pk: Option<usize>,
    /// Colunas de uma PRIMARY KEY que não é a chave da linha: a composta e a NOCASE.
    pub chave: Vec<usize>,
    /// Condições CHECK: o texto e a expressão pronta.
    pub checks: Vec<(String, Expr)>,
    pub ligacoes: Vec<Ligacao>,
}
#[derive(Clone, Debug)]
pub struct Indice {
    pub id: u32,
    pub nome: String,
    pub tabela: String,
    pub campos: Vec<(usize, Vec<Passo>)>,
    /// Para cada campo, se a coluna é NOCASE.
    pub sem_caixa: Vec<bool>,
    pub unico: bool,
    /// Condição de índice parcial. Ele só serve para impedir repetição.
    pub onde: Option<(String, Expr)>,
}
#[derive(Clone, Debug)]
pub struct Aresta {
    pub id: u32,
    pub nome: String,
    pub de: String,
    pub para: String,
    pub colunas: Vec<Coluna>,
}

/// As chaves dos mapas são os nomes em minúsculas.
#[derive(Clone, Debug, Default)]
pub struct Catalogo {
    pub tabelas: BTreeMap<String, Arc<Tabela>>,
    pub indices: BTreeMap<String, Arc<Indice>>,
    pub arestas: BTreeMap<String, Arc<Aresta>>,
    pub proximo: u32,
    /// `PRAGMA user_version`, para o programa guardar a versão do esquema dele.
    pub versao: i64,
}

pub fn min(n: &str) -> String {
    n.to_lowercase()
}

pub fn ler_expr(t: &str) -> Res<Expr> {
    Leitor::novo(t)?.expr_inteira()
}

fn col_json(c: &Coluna) -> Json {
    let mut j = json!({"nome": c.nome, "tipo": c.tipo.nome(), "nao_nulo": c.nao_nulo, "padrao": c.padrao.as_ref().map(|p| &p.0)});
    if c.sem_caixa {
        j["sem_caixa"] = json!(true);
    }
    j
}
fn col_de(j: &Json) -> Option<Coluna> {
    Some(Coluna {
        nome: j["nome"].as_str()?.into(),
        tipo: Tipo::de_nome(j["tipo"].as_str()?)?,
        nao_nulo: j["nao_nulo"].as_bool()?,
        padrao: j["padrao"].as_str().map(|p| ler_expr(p).ok().map(|e| (p.to_string(), e))).map_or(Some(None), |p| p.map(Some))?,
        sem_caixa: j["sem_caixa"].as_bool().unwrap_or(false),
    })
}
fn cols_de(j: &Json) -> Option<Vec<Coluna>> {
    j.as_array()?.iter().map(col_de).collect()
}
/// Lista que pode faltar, porque os bancos da versão 0.1 não a tinham.
fn lista<X>(j: &Json, f: impl FnMut(&Json) -> Option<X>) -> Option<Vec<X>> {
    if j.is_null() { Some(vec![]) } else { j.as_array()?.iter().map(f).collect() }
}

impl Tabela {
    pub fn coluna(&self, n: &str) -> Option<usize> {
        self.colunas.iter().position(|c| min(&c.nome) == min(n))
    }
    /// Lê e prepara uma condição CHECK, que só pode usar a própria linha.
    pub fn por_check(&mut self, texto: String) -> Res<()> {
        let e = ligar_linha(self, ler_expr(&texto)?)?;
        self.checks.push((texto, e));
        Ok(())
    }
    pub fn tipo_id(&self) -> Tipo {
        self.pk.map_or(Tipo::Int, |i| self.colunas[i].tipo)
    }
}

impl Indice {
    pub fn novo(id: u32, nome: String, t: &Tabela, campos: Vec<(usize, Vec<Passo>)>, unico: bool, onde: Option<String>) -> Res<Indice> {
        if campos.is_empty() || campos.iter().any(|c| c.0 >= t.colunas.len()) {
            return Err(Erro::Corrompido(format!("índice {nome}")));
        }
        let onde = onde.map(|o| ler_expr(&o).and_then(|e| ligar_linha(t, e)).map(|e| (o, e))).transpose()?;
        let sem_caixa = campos.iter().map(|(c, p)| p.is_empty() && t.colunas[*c].sem_caixa).collect();
        Ok(Indice { id, nome, tabela: min(&t.nome), campos, sem_caixa, unico, onde })
    }
}

impl Catalogo {
    pub fn carregar(m: &Motor, raiz: &Raiz) -> Res<Catalogo> {
        let ruim = || Erro::Corrompido("catálogo".into());
        let Some(b) = m.ler(raiz, &[0])? else { return Ok(Catalogo { proximo: 1, ..Default::default() }) };
        let j: Json = serde_json::from_slice(&b).map_err(|_| ruim())?;
        Self::de(&j).ok_or_else(ruim)
    }

    fn de(j: &Json) -> Option<Catalogo> {
        let mut c = Catalogo { proximo: j["proximo"].as_u64()? as u32, ..Default::default() };
        let id = |x: &Json| x["id"].as_u64().map(|i| i as u32);
        let s = |x: &Json, k: &str| x[k].as_str().map(String::from);
        for t in j["tabelas"].as_array()? {
            let colunas = cols_de(&t["colunas"])?;
            // Um arquivo adulterado não pode apontar para uma coluna que não existe.
            let col = |j: &Json| j.as_u64().map(|i| i as usize).filter(|i| *i < colunas.len());
            let pk = if t["pk"].is_null() { None } else { Some(col(&t["pk"])?) };
            if pk.is_some_and(|i| !matches!(colunas[i].tipo, Tipo::Int | Tipo::Texto)) {
                return None;
            }
            let chave = lista(&t["chave"], col)?;
            let ligacoes = lista(&t["ligacoes"], |l| {
                Some(Ligacao {
                    colunas: lista(&l["colunas"], col)?,
                    tabela: s(l, "tabela")?,
                    alvo: lista(&l["alvo"], |a| a.as_str().map(Into::into))?,
                    apagar: match l["apagar"].as_str()? {
                        "cascata" => Acao::Cascata,
                        "anula" => Acao::Anula,
                        _ => Acao::Impede,
                    },
                })
            })?;
            let mut x = Tabela { id: id(t)?, nome: s(t, "nome")?, colunas, pk, chave, checks: vec![], ligacoes };
            for k in lista(&t["checks"], |k| k.as_str().map(String::from))? {
                x.por_check(k).ok()?;
            }
            let t = x;
            c.tabelas.insert(min(&t.nome), Arc::new(t));
        }
        for i in j["indices"].as_array()? {
            let mut campos = vec![];
            for f in i["campos"].as_array()? {
                let p = f["caminho"].as_array()?.iter().map(|p| match p {
                    Json::String(s) => Some(Passo::Campo(s.clone())),
                    p => p.as_u64().map(|n| Passo::Item(n as usize)),
                });
                campos.push((f["coluna"].as_u64()? as usize, p.collect::<Option<_>>()?));
            }
            let i = Indice::novo(id(i)?, s(i, "nome")?, c.tabelas.get(&s(i, "tabela")?)?, campos, i["unico"].as_bool()?, s(i, "onde")).ok()?;
            c.indices.insert(min(&i.nome), Arc::new(i));
        }
        for a in j["arestas"].as_array()? {
            let a = Aresta { id: id(a)?, nome: s(a, "nome")?, de: s(a, "de")?, para: s(a, "para")?, colunas: cols_de(&a["colunas"])? };
            if !c.tabelas.contains_key(&a.de) || !c.tabelas.contains_key(&a.para) {
                return None;
            }
            c.arestas.insert(min(&a.nome), Arc::new(a));
        }
        c.versao = j["versao"].as_i64().unwrap_or(0);
        let mut ids: Vec<u32> = c.tabelas.values().map(|t| t.id).chain(c.indices.values().map(|i| i.id)).chain(c.arestas.values().map(|a| a.id)).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        (ids.len() == n && ids.iter().all(|i| *i < c.proximo)).then_some(c)
    }

    pub fn bytes(&self) -> Vec<u8> {
        let passo = |p: &Passo| match p {
            Passo::Campo(c) => json!(c),
            Passo::Item(i) => json!(i),
        };
        json!({
            "proximo": self.proximo,
            "versao": self.versao,
            "tabelas": self.tabelas.values().map(|t| json!({
                "id": t.id, "nome": t.nome, "pk": t.pk, "colunas": t.colunas.iter().map(col_json).collect::<Vec<_>>(),
                "chave": t.chave, "checks": t.checks.iter().map(|c| &c.0).collect::<Vec<_>>(),
                "ligacoes": t.ligacoes.iter().map(|l| json!({
                    "colunas": l.colunas, "tabela": l.tabela, "alvo": l.alvo,
                    "apagar": match l.apagar { Acao::Cascata => "cascata", Acao::Anula => "anula", Acao::Impede => "impede" },
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "indices": self.indices.values().map(|i| json!({
                "id": i.id, "nome": i.nome, "tabela": i.tabela, "unico": i.unico, "onde": i.onde.as_ref().map(|o| &o.0),
                "campos": i.campos.iter().map(|(c, p)| json!({
                    "coluna": c, "caminho": p.iter().map(passo).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "arestas": self.arestas.values().map(|a| json!({
                "id": a.id, "nome": a.nome, "de": a.de, "para": a.para, "colunas": a.colunas.iter().map(col_json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
        .to_string()
        .into_bytes()
    }

    pub fn novo_id(&mut self) -> u32 {
        self.proximo += 1;
        self.proximo - 1
    }
    pub fn tabela(&self, n: &str) -> Res<Arc<Tabela>> {
        self.tabelas.get(&min(n)).cloned().ok_or_else(|| Erro::Sql(format!("a tabela {n} não existe")))
    }
    /// Chaves estrangeiras que apontam para esta tabela.
    pub fn referencias(&self, t: &Tabela) -> Vec<(Arc<Tabela>, Ligacao)> {
        let n = min(&t.nome);
        let ligs = |c: &Arc<Tabela>| c.ligacoes.iter().filter(|l| l.tabela == n).map(|l| (c.clone(), l.clone())).collect::<Vec<_>>();
        self.tabelas.values().flat_map(ligs).collect()
    }
    pub fn aresta(&self, n: &str) -> Res<Arc<Aresta>> {
        self.arestas.get(&min(n)).cloned().ok_or_else(|| Erro::Sql(format!("a aresta {n} não existe")))
    }
    pub fn indices_de<'a>(&'a self, t: &'a Tabela) -> impl Iterator<Item = &'a Arc<Indice>> {
        let n = min(&t.nome);
        self.indices.values().filter(move |i| i.tabela == n)
    }
}
