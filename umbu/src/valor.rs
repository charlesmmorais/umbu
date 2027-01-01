//! Valores, e as duas formas de gravá-los: compacta, para linhas, e ordenada, para chaves.

use crate::erro::{Erro, Res};
use serde_json::{Map, Number, Value as Json};
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq)]
pub enum Valor {
    Nulo,
    Bool(bool),
    Int(i64),
    Real(f64),
    Texto(String),
    Blob(Vec<u8>),
    /// Objeto ou lista. Valores simples dentro de um documento viram os tipos acima.
    Doc(Json),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Bool,
    Int,
    Real,
    Texto,
    Blob,
    Doc,
}

impl Tipo {
    pub fn de_nome(n: &str) -> Option<Tipo> {
        Some(match n.to_ascii_uppercase().as_str() {
            "BOOL" | "BOOLEAN" => Tipo::Bool,
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" => Tipo::Int,
            "REAL" | "FLOAT" | "DOUBLE" => Tipo::Real,
            "TEXT" | "VARCHAR" | "CHAR" | "NVARCHAR" | "CLOB" | "DATE" | "TIME" | "DATETIME" | "TIMESTAMP" => Tipo::Texto,
            "BLOB" => Tipo::Blob,
            "DOC" | "JSON" => Tipo::Doc,
            _ => return None,
        })
    }
    pub fn nome(self) -> &'static str {
        match self {
            Tipo::Bool => "BOOL",
            Tipo::Int => "INT",
            Tipo::Real => "REAL",
            Tipo::Texto => "TEXT",
            Tipo::Blob => "BLOB",
            Tipo::Doc => "DOC",
        }
    }
}

const P63: f64 = 9_223_372_036_854_775_808.0;

impl Valor {
    pub fn nulo(&self) -> bool {
        matches!(self, Valor::Nulo)
    }

    pub fn tipo(&self) -> &'static str {
        match self {
            Valor::Nulo => "NULL",
            Valor::Bool(_) => "BOOL",
            Valor::Int(_) => "INT",
            Valor::Real(_) => "REAL",
            Valor::Texto(_) => "TEXT",
            Valor::Blob(_) => "BLOB",
            Valor::Doc(_) => "DOC",
        }
    }

    /// Converte para o tipo da coluna, só quando nada se perde.
    pub fn para(self, t: Tipo) -> Result<Valor, Valor> {
        Ok(match (t, self) {
            (_, Valor::Nulo) => Valor::Nulo,
            (Tipo::Bool, v @ Valor::Bool(_)) => v,
            (Tipo::Bool, Valor::Int(i @ (0 | 1))) => Valor::Bool(i == 1),
            (Tipo::Int, v @ Valor::Int(_)) => v,
            (Tipo::Int, Valor::Bool(b)) => Valor::Int(b as i64),
            (Tipo::Int, Valor::Real(r)) if r.fract() == 0.0 && (-P63..P63).contains(&r) => Valor::Int(r as i64),
            (Tipo::Real, v @ Valor::Real(_)) => v,
            (Tipo::Real, Valor::Int(i)) if i.unsigned_abs() <= 1 << 53 => Valor::Real(i as f64),
            (Tipo::Texto, v @ Valor::Texto(_)) => v,
            (Tipo::Texto, v @ (Valor::Int(_) | Valor::Real(_))) => Valor::Texto(v.texto()),
            // Texto só vira número se for a escrita normal dele: '5' sim, '05' e '5 ' não.
            (Tipo::Int, Valor::Texto(s)) => match s.parse::<i64>() {
                Ok(i) if i.to_string() == s => Valor::Int(i),
                _ => return Err(Valor::Texto(s)),
            },
            (Tipo::Real, Valor::Texto(s)) => match s.parse::<f64>() {
                Ok(r) if r.is_finite() && !s.starts_with(['+', '.']) => Valor::Real(r),
                _ => return Err(Valor::Texto(s)),
            },
            (Tipo::Blob, v @ Valor::Blob(_)) => v,
            (Tipo::Doc, v @ Valor::Doc(_)) => v,
            (Tipo::Doc, Valor::Texto(s)) => match serde_json::from_str(&s) {
                Ok(j @ (Json::Object(_) | Json::Array(_))) => Valor::Doc(j),
                _ => return Err(Valor::Texto(s)),
            },
            (_, v) => return Err(v),
        })
    }

    pub fn numero(&self) -> Option<f64> {
        match self {
            Valor::Bool(b) => Some(*b as i64 as f64),
            Valor::Int(i) => Some(*i as f64),
            Valor::Real(r) => Some(*r),
            _ => None,
        }
    }
    pub fn inteiro(&self) -> Option<i64> {
        match self.clone().para(Tipo::Int) {
            Ok(Valor::Int(i)) => Some(i),
            _ => None,
        }
    }

    /// Valor usado como condição. `None` é "desconhecido".
    pub fn verdade(&self) -> Option<bool> {
        match self {
            Valor::Nulo => None,
            v => Some(v.numero().is_some_and(|n| n != 0.0)),
        }
    }

    fn classe(&self) -> u8 {
        match self {
            Valor::Nulo => 1,
            Valor::Bool(_) | Valor::Int(_) | Valor::Real(_) => 2,
            Valor::Texto(_) => 3,
            Valor::Blob(_) => 4,
            Valor::Doc(_) => 5,
        }
    }

    /// Ajuste feito antes de comparar com uma coluna de número ou de texto, como no SQLite.
    pub fn comparar_como(self, t: Tipo) -> Valor {
        match (t, self) {
            (Tipo::Int | Tipo::Real, Valor::Texto(s)) => match (s.trim().parse::<i64>(), s.trim().parse::<f64>()) {
                (Ok(i), _) => Valor::Int(i),
                (_, Ok(r)) if r.is_finite() => Valor::Real(r),
                _ => Valor::Texto(s),
            },
            (Tipo::Texto, v @ (Valor::Int(_) | Valor::Real(_))) => Valor::Texto(v.texto()),
            (_, v) => v,
        }
    }

    pub fn sem_caixa(self) -> Valor {
        match self {
            Valor::Texto(t) => Valor::Texto(t.to_ascii_lowercase()),
            v => v,
        }
    }

    /// Ordem total: nulo, números, textos, binários, documentos.
    pub fn ordem(&self, o: &Valor) -> Ordering {
        let inteiro = |v: &Valor| match v {
            Valor::Int(i) => Some(*i),
            Valor::Bool(b) => Some(*b as i64),
            _ => None,
        };
        match (self, o) {
            (Valor::Texto(a), Valor::Texto(b)) => a.cmp(b),
            (Valor::Blob(a), Valor::Blob(b)) => a.cmp(b),
            (Valor::Doc(a), Valor::Doc(b)) if a == b => Ordering::Equal,
            (Valor::Doc(a), Valor::Doc(b)) => a.to_string().cmp(&b.to_string()),
            _ => match (inteiro(self), inteiro(o)) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => match (self.numero(), o.numero()) {
                    (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
                    _ => self.classe().cmp(&o.classe()),
                },
            },
        }
    }

    // ---------- chaves: a ordem dos bytes é a ordem dos valores ----------

    pub fn chave(&self, s: &mut Vec<u8>) {
        s.push(self.classe());
        match self {
            Valor::Nulo => {}
            Valor::Bool(_) | Valor::Int(_) | Valor::Real(_) => {
                let n = self.numero().unwrap() + 0.0; // -0 vira 0
                let b = n.to_bits();
                let b = if b >> 63 == 1 { !b } else { b ^ 1 << 63 };
                s.extend(b.to_be_bytes());
            }
            Valor::Texto(t) => escapar(t.as_bytes(), s),
            Valor::Blob(b) => escapar(b, s),
            Valor::Doc(j) => escapar(j.to_string().as_bytes(), s),
        }
    }

    /// Chave de linha. Inteiros usam todos os 64 bits, sem arredondar.
    /// Chave para DISTINCT, UNION e GROUP BY: 1, 1.0 e TRUE são o mesmo valor.
    pub fn chave_igual(&self, s: &mut Vec<u8>) {
        match self {
            Valor::Bool(b) => Valor::Int(*b as i64).chave_id(s),
            Valor::Real(r) if r.fract() == 0.0 && (-P63..P63).contains(r) => Valor::Int(*r as i64).chave_id(s),
            v => v.chave_id(s),
        }
    }
    pub fn chave_id(&self, s: &mut Vec<u8>) {
        match self {
            Valor::Int(i) => {
                s.push(6);
                s.extend((*i as u64 ^ 1 << 63).to_be_bytes());
            }
            v => v.chave(s),
        }
    }

    /// Lê uma chave de linha e devolve o valor e quantos bytes ela usa.
    pub fn de_chave_id(b: &[u8]) -> Res<(Valor, usize)> {
        let ruim = || Erro::Corrompido("chave de linha".into());
        match *b.first().ok_or_else(ruim)? {
            6 => {
                let n = u64::from_be_bytes(b.get(1..9).ok_or_else(ruim)?.try_into().unwrap());
                Ok((Valor::Int((n ^ 1 << 63) as i64), 9))
            }
            3 => {
                let (mut t, mut i) = (vec![], 1);
                loop {
                    match (*b.get(i).ok_or_else(ruim)?, b.get(i + 1)) {
                        (0, Some(0xFF)) => {
                            t.push(0);
                            i += 2;
                        }
                        (0, _) => break,
                        (c, _) => {
                            t.push(c);
                            i += 1;
                        }
                    }
                }
                Ok((Valor::Texto(String::from_utf8(t).map_err(|_| ruim())?), i + 1))
            }
            _ => Err(ruim()),
        }
    }

    // ---------- linhas ----------

    /// Como `gravar`, ocupando menos. Só para arquivos da versão 3 em diante.
    pub fn gravar_curto(&self, s: &mut Vec<u8>) {
        match self {
            Valor::Int(i) if i8::try_from(*i).is_err() => {
                if let Ok(p) = i16::try_from(*i) {
                    s.push(9);
                    s.extend(p.to_le_bytes());
                } else if let Ok(p) = i32::try_from(*i) {
                    s.push(10);
                    s.extend(p.to_le_bytes());
                } else {
                    self.gravar(s);
                }
            }
            Valor::Texto(t) if t.len() < 256 => {
                s.extend([11, t.len() as u8]);
                s.extend_from_slice(t.as_bytes());
            }
            v => v.gravar(s),
        }
    }
    /// Passa por um valor sem montá-lo.
    pub fn pular(b: &[u8], i: &mut usize) -> Res<()> {
        let ruim = || Erro::Corrompido("valor de linha".into());
        let n = match *b.get(*i).ok_or_else(ruim)? {
            0..=2 => 0,
            3 => 1,
            4 | 5 => 8,
            6..=8 => 4 + u32::from_le_bytes(b.get(*i + 1..*i + 5).ok_or_else(ruim)?.try_into().unwrap()) as usize,
            9 => 2,
            10 => 4,
            11 => 1 + *b.get(*i + 1).ok_or_else(ruim)? as usize,
            _ => return Err(ruim()),
        };
        *i += 1 + n;
        if *i > b.len() { Err(ruim()) } else { Ok(()) }
    }
    pub fn gravar(&self, s: &mut Vec<u8>) {
        let bytes = |t: u8, b: &[u8], s: &mut Vec<u8>| {
            s.push(t);
            s.extend((b.len() as u32).to_le_bytes());
            s.extend_from_slice(b);
        };
        match self {
            Valor::Nulo => s.push(0),
            Valor::Bool(b) => s.push(1 + *b as u8),
            Valor::Int(i) => match i8::try_from(*i) {
                Ok(p) => s.extend([3, p as u8]),
                Err(_) => {
                    s.push(4);
                    s.extend(i.to_le_bytes());
                }
            },
            Valor::Real(r) => {
                s.push(5);
                s.extend(r.to_le_bytes());
            }
            Valor::Texto(t) => bytes(6, t.as_bytes(), s),
            Valor::Blob(b) => bytes(7, b, s),
            Valor::Doc(j) => bytes(8, j.to_string().as_bytes(), s),
        }
    }

    pub fn ler(b: &[u8], i: &mut usize) -> Res<Valor> {
        let ruim = || Erro::Corrompido("valor de linha".into());
        let mut tomar = |n: usize| {
            let r = b.get(*i..i.checked_add(n)?);
            *i += n;
            r
        };
        let t = tomar(1).ok_or_else(ruim)?[0];
        Ok(match t {
            0 => Valor::Nulo,
            1 | 2 => Valor::Bool(t == 2),
            3 => Valor::Int(tomar(1).ok_or_else(ruim)?[0] as i8 as i64),
            4 => Valor::Int(i64::from_le_bytes(tomar(8).ok_or_else(ruim)?.try_into().unwrap())),
            5 => Valor::Real(f64::from_le_bytes(tomar(8).ok_or_else(ruim)?.try_into().unwrap())),
            6..=8 => {
                let n = u32::from_le_bytes(tomar(4).ok_or_else(ruim)?.try_into().unwrap());
                let d = tomar(n as usize).ok_or_else(ruim)?;
                match t {
                    7 => Valor::Blob(d.to_vec()),
                    6 => Valor::Texto(String::from_utf8(d.to_vec()).map_err(|_| ruim())?),
                    _ => Valor::Doc(serde_json::from_slice(d).map_err(|_| ruim())?),
                }
            }
            9 => Valor::Int(i16::from_le_bytes(tomar(2).ok_or_else(ruim)?.try_into().unwrap()) as i64),
            10 => Valor::Int(i32::from_le_bytes(tomar(4).ok_or_else(ruim)?.try_into().unwrap()) as i64),
            11 => {
                let n = tomar(1).ok_or_else(ruim)?[0];
                let d = tomar(n as usize).ok_or_else(ruim)?;
                Valor::Texto(std::str::from_utf8(d).map_err(|_| ruim())?.into())
            }
            _ => return Err(ruim()),
        })
    }

    // ---------- JSON ----------

    /// Número que não cabe em 64 bits vira REAL.
    pub fn de_json(j: Json) -> Valor {
        match j {
            Json::Null => Valor::Nulo,
            Json::Bool(b) => Valor::Bool(b),
            Json::Number(n) => n.as_i64().map(Valor::Int).unwrap_or_else(|| Valor::Real(n.as_f64().unwrap_or(0.0))),
            Json::String(s) => Valor::Texto(s),
            j => Valor::Doc(j),
        }
    }

    /// `{"$blob": "00ff"}` representa binário na entrada e na saída da DLL.
    pub fn para_json(&self) -> Json {
        match self {
            Valor::Nulo => Json::Null,
            Valor::Bool(b) => Json::Bool(*b),
            Valor::Int(i) => Json::from(*i),
            Valor::Real(r) => Number::from_f64(*r).map_or(Json::Null, Json::Number),
            Valor::Texto(t) => Json::String(t.clone()),
            Valor::Blob(b) => {
                let mut m = Map::new();
                m.insert("$blob".into(), Json::String(hex(b)));
                Json::Object(m)
            }
            Valor::Doc(j) => j.clone(),
        }
    }

    pub fn de_parametro(j: Json) -> Res<Valor> {
        if let Json::Object(m) = &j {
            if let (1, Some(Json::String(h))) = (m.len(), m.get("$blob")) {
                return de_hex(h).map(Valor::Blob).ok_or_else(|| Erro::Sql("binário inválido em $blob".into()));
            }
        }
        Ok(Valor::de_json(j))
    }

    /// Texto para mostrar na tela e para concatenar.
    pub fn texto(&self) -> String {
        match self {
            Valor::Nulo => "NULL".into(),
            Valor::Bool(b) => b.to_string(),
            Valor::Int(i) => i.to_string(),
            Valor::Real(r) if r.fract() == 0.0 && r.abs() < 1e15 => format!("{r:.1}"),
            Valor::Real(r) => r.to_string(),
            Valor::Texto(t) => t.clone(),
            Valor::Blob(b) => format!("x'{}'", hex(b)),
            Valor::Doc(j) => j.to_string(),
        }
    }
}

fn escapar(d: &[u8], s: &mut Vec<u8>) {
    for &b in d {
        s.push(b);
        if b == 0 {
            s.push(0xFF);
        }
    }
    s.push(0);
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
pub fn de_hex(h: &str) -> Option<Vec<u8>> {
    if h.len() % 2 != 0 || !h.is_ascii() {
        return None;
    }
    (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok()).collect()
}

/// Menor chave maior que todas as que começam com `p`.
pub fn depois(p: &[u8]) -> Option<Vec<u8>> {
    let mut v = p.to_vec();
    while let Some(u) = v.last_mut() {
        if *u < 0xFF {
            *u += 1;
            return Some(v);
        }
        v.pop();
    }
    None
}
