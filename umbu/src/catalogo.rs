//! Definições de tabelas, índices e arestas, guardadas no próprio banco.

use crate::erro::{Erro, Res};
use crate::motor::{Motor, Raiz};
use crate::sql::Passo;
use crate::valor::Tipo;
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct Coluna {
    pub nome: String,
    pub tipo: Tipo,
    pub nao_nulo: bool,
    pub padrao: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Tabela {
    pub id: u32,
    pub nome: String,
    pub colunas: Vec<Coluna>,
    /// Coluna que é a chave; sem ela, a linha recebe um número oculto (`rowid`).
    pub pk: Option<usize>,
}
#[derive(Clone, Debug)]
pub struct Indice {
    pub id: u32,
    pub nome: String,
    pub tabela: String,
    pub campos: Vec<(usize, Vec<Passo>)>,
    pub unico: bool,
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
}

pub fn min(n: &str) -> String {
    n.to_lowercase()
}

fn col_json(c: &Coluna) -> Json {
    json!({"nome": c.nome, "tipo": c.tipo.nome(), "nao_nulo": c.nao_nulo, "padrao": c.padrao})
}
fn col_de(j: &Json) -> Option<Coluna> {
    Some(Coluna {
        nome: j["nome"].as_str()?.into(),
        tipo: Tipo::de_nome(j["tipo"].as_str()?)?,
        nao_nulo: j["nao_nulo"].as_bool()?,
        padrao: j["padrao"].as_str().map(Into::into),
    })
}
fn cols_de(j: &Json) -> Option<Vec<Coluna>> {
    j.as_array()?.iter().map(col_de).collect()
}

impl Tabela {
    pub fn coluna(&self, n: &str) -> Option<usize> {
        self.colunas.iter().position(|c| min(&c.nome) == min(n))
    }
    pub fn tipo_id(&self) -> Tipo {
        self.pk.map_or(Tipo::Int, |i| self.colunas[i].tipo)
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
            let t = Tabela { id: id(t)?, nome: s(t, "nome")?, colunas: cols_de(&t["colunas"])?, pk: t["pk"].as_u64().map(|p| p as usize) };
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
            let i = Indice { id: id(i)?, nome: s(i, "nome")?, tabela: s(i, "tabela")?, campos, unico: i["unico"].as_bool()? };
            c.indices.insert(min(&i.nome), Arc::new(i));
        }
        for a in j["arestas"].as_array()? {
            let a = Aresta { id: id(a)?, nome: s(a, "nome")?, de: s(a, "de")?, para: s(a, "para")?, colunas: cols_de(&a["colunas"])? };
            c.arestas.insert(min(&a.nome), Arc::new(a));
        }
        Some(c)
    }

    pub fn bytes(&self) -> Vec<u8> {
        let passo = |p: &Passo| match p {
            Passo::Campo(c) => json!(c),
            Passo::Item(i) => json!(i),
        };
        json!({
            "proximo": self.proximo,
            "tabelas": self.tabelas.values().map(|t| json!({
                "id": t.id, "nome": t.nome, "pk": t.pk, "colunas": t.colunas.iter().map(col_json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "indices": self.indices.values().map(|i| json!({
                "id": i.id, "nome": i.nome, "tabela": i.tabela, "unico": i.unico,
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
    pub fn aresta(&self, n: &str) -> Res<Arc<Aresta>> {
        self.arestas.get(&min(n)).cloned().ok_or_else(|| Erro::Sql(format!("a aresta {n} não existe")))
    }
    pub fn indices_de<'a>(&'a self, t: &'a Tabela) -> impl Iterator<Item = &'a Arc<Indice>> {
        let n = min(&t.nome);
        self.indices.values().filter(move |i| i.tabela == n)
    }
}
