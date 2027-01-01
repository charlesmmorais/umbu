//! Cálculo de expressões.

use crate::consulta::{Fonte, Leitura};
use crate::erro::{Erro, Res};
use crate::sql::{Expr, Op, Passo};
use crate::valor::{hex, Tipo, Valor};
use serde_json::{Map, Value as Json};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// Coluna fictícia que devolve a chave da linha.
pub const ID: usize = usize::MAX;

#[derive(Clone, Debug)]
pub struct Linha {
    pub id: Valor,
    pub vals: Vec<Valor>,
}
pub type Env = Vec<Option<Arc<Linha>>>;

#[derive(Clone, Debug, Default)]
pub struct Params {
    pub lista: Vec<Valor>,
    pub nomes: HashMap<String, Valor>,
}

impl From<Vec<Valor>> for Params {
    fn from(lista: Vec<Valor>) -> Self {
        Params { lista, ..Default::default() }
    }
}

pub struct Ctx<'a> {
    pub params: &'a Params,
    pub agg: &'a [Valor],
    pub agora: i64,
    /// Para consultas internas que dependem da linha.
    pub sub: Option<(&'a Leitura<'a>, &'a Arc<Vec<Fonte>>)>,
}

fn erro<X>(m: impl Into<String>) -> Res<X> {
    Err(Erro::Sql(m.into()))
}

/// Segue o caminho dentro de um documento. Campo ausente vale nulo.
pub fn seguir(v: &Valor, p: &[Passo]) -> Valor {
    if p.is_empty() {
        return v.clone();
    }
    let Valor::Doc(mut j) = Valor::clone_doc(v) else { return Valor::Nulo };
    for x in p {
        let f = match (x, &mut j) {
            (Passo::Campo(c), Json::Object(m)) => m.get_mut(c.as_str()).map(Json::take),
            (Passo::Item(i), Json::Array(a)) => a.get_mut(*i).map(Json::take),
            _ => None,
        };
        match f {
            Some(f) => j = f,
            None => return Valor::Nulo,
        }
    }
    Valor::de_json(j)
}

impl Valor {
    fn clone_doc(v: &Valor) -> Valor {
        if let Valor::Doc(_) = v { v.clone() } else { Valor::Nulo }
    }
}

/// Muda um campo do documento, criando os objetos que faltam no caminho.
pub fn mudar(v: Valor, p: &[Passo], novo: Valor) -> Res<Valor> {
    let mut j = match v {
        Valor::Doc(j) => j,
        Valor::Nulo => Json::Object(Map::new()),
        _ => return Err(Erro::Regra("só colunas DOC têm campos".into())),
    };
    let mut aqui = &mut j;
    for x in p {
        if aqui.is_null() {
            *aqui = Json::Object(Map::new());
        }
        aqui = match (x, aqui) {
            (Passo::Campo(c), Json::Object(m)) => m.entry(c.clone()).or_insert(Json::Null),
            (Passo::Item(i), Json::Array(a)) if *i <= a.len() => {
                if *i == a.len() {
                    a.push(Json::Null);
                }
                &mut a[*i]
            }
            _ => return Err(Erro::Regra("o caminho não existe no documento".into())),
        };
    }
    *aqui = no_doc(novo)?;
    Ok(Valor::Doc(j))
}

fn no_doc(v: Valor) -> Res<Json> {
    match v {
        Valor::Blob(_) => Err(Erro::Regra("documento não guarda BLOB; use uma coluna BLOB".into())),
        v => Ok(v.para_json()),
    }
}

pub fn logico(b: Option<bool>) -> Valor {
    b.map_or(Valor::Nulo, Valor::Bool)
}

fn comparavel(a: &Valor, b: &Valor) -> Option<Ordering> {
    if a.nulo() || b.nulo() { None } else { Some(a.ordem(b)) }
}

fn conta(op: Op, a: Valor, b: Valor) -> Res<Valor> {
    if a.nulo() || b.nulo() {
        return Ok(Valor::Nulo);
    }
    let (Some(x), Some(y)) = (a.numero(), b.numero()) else {
        return erro(format!("não dá para calcular com {} e {}", a.tipo(), b.tipo()));
    };
    let ints = match (&a, &b) {
        (Valor::Real(_), _) | (_, Valor::Real(_)) => None,
        _ => a.inteiro().zip(b.inteiro()),
    };
    if let Some((i, j)) = ints {
        if j == 0 && matches!(op, Op::Divide | Op::Resto) {
            return Ok(Valor::Nulo);
        }
        let r = match op {
            Op::Soma => i.checked_add(j),
            Op::Subtrai => i.checked_sub(j),
            Op::Multiplica => i.checked_mul(j),
            Op::Divide => i.checked_div(j),
            _ => i.checked_rem(j),
        };
        return r.map(Valor::Int).map_or_else(|| erro("o resultado não cabe em INT"), Ok);
    }
    let r = match op {
        Op::Soma => x + y,
        Op::Subtrai => x - y,
        Op::Multiplica => x * y,
        Op::Divide => x / y,
        _ => x % y,
    };
    // Divisão por zero dá nulo, como no SQLite.
    Ok(if r.is_finite() { Valor::Real(r) } else { Valor::Nulo })
}

/// `%` vale qualquer trecho e `_` um caractere. Não distingue maiúsculas.
fn parece(texto: &str, padrao: &str) -> bool {
    let (t, p): (Vec<char>, Vec<char>) = (texto.to_lowercase().chars().collect(), padrao.to_lowercase().chars().collect());
    let (mut i, mut j, mut volta) = (0, 0, None);
    while i < t.len() {
        if j < p.len() && p[j] == '%' {
            volta = Some((i, j));
            j += 1;
        } else if j < p.len() && (p[j] == '_' || p[j] == t[i]) {
            i += 1;
            j += 1;
        } else if let Some((a, b)) = volta {
            volta = Some((a + 1, b));
            i = a + 1;
            j = b + 1;
        } else {
            return false;
        }
    }
    p[j..].iter().all(|c| *c == '%')
}

/// Instante em UTC como `AAAA-MM-DD HH:MM:SS`.
pub fn data(ms: i64) -> String {
    let s = ms.div_euclid(1000);
    let (d, r) = (s.div_euclid(86400), s.rem_euclid(86400));
    let z = d + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (dia, mes) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let ano = yoe + era * 400 + (mes <= 2) as i64;
    format!("{ano:04}-{mes:02}-{dia:02} {:02}:{:02}:{:02}", r / 3600, r / 60 % 60, r % 60)
}

/// Lê `AAAA-MM-DD[ HH:MM[:SS]]`, em UTC, e devolve milissegundos.
pub fn de_data(t: &str) -> Option<i64> {
    let t = t.trim().trim_end_matches('Z');
    let (d, h) = t.split_once([' ', 'T']).unwrap_or((t, "00:00"));
    let n = |s: &str| s.parse::<i64>().ok().filter(|n| *n >= 0);
    let mut p = d.splitn(3, '-').map(n);
    let (a, m, d) = (p.next()??, p.next()??, p.next()??);
    let mut p = h.splitn(3, ':');
    let (hh, mm) = (n(p.next()?)?, n(p.next()?)?);
    let ss = p.next().map_or(Some(0.0), |s| s.parse::<f64>().ok())?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || !(0.0..60.0).contains(&ss) {
        return None;
    }
    let y = a - (m <= 2) as i64;
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let dias = y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some((dias * 86400 + hh * 3600 + mm * 60) * 1000 + (ss * 1000.0) as i64)
}

pub fn calcular(e: &Expr, env: &Env, c: &Ctx) -> Res<Valor> {
    let v = |e: &Expr| calcular(e, env, c);
    Ok(match e {
        Expr::Lit(x) => x.clone(),
        Expr::Param(Ok(i)) => match c.params.lista.get(*i) {
            Some(x) => x.clone(),
            None => return erro(format!("falta o valor do parâmetro {}", i + 1)),
        },
        Expr::Param(Err(n)) => match c.params.nomes.get(n) {
            Some(x) => x.clone(),
            None => return erro(format!("falta o valor do parâmetro :{n}")),
        },
        Expr::Ref(f, col, p) => match env.get(*f) {
            Some(Some(l)) if *col == ID => l.id.clone(),
            Some(Some(l)) => l.vals.get(*col).map_or(Valor::Nulo, |x| seguir(x, p)),
            _ => Valor::Nulo,
        },
        Expr::Nao(a) => logico(v(a)?.verdade().map(|b| !b)),
        Expr::Menos(a) => conta(Op::Subtrai, Valor::Int(0), v(a)?)?,
        Expr::Bin(Op::E, a, b) => {
            let x = v(a)?.verdade();
            if x == Some(false) {
                return Ok(Valor::Bool(false));
            }
            match (x, v(b)?.verdade()) {
                (_, Some(false)) => Valor::Bool(false),
                (Some(true), Some(true)) => Valor::Bool(true),
                _ => Valor::Nulo,
            }
        }
        Expr::Bin(Op::Ou, a, b) => {
            let x = v(a)?.verdade();
            if x == Some(true) {
                return Ok(Valor::Bool(true));
            }
            match (x, v(b)?.verdade()) {
                (_, Some(true)) => Valor::Bool(true),
                (Some(false), Some(false)) => Valor::Bool(false),
                _ => Valor::Nulo,
            }
        }
        Expr::Bin(Op::Junta, a, b) => {
            let (a, b) = (v(a)?, v(b)?);
            if a.nulo() || b.nulo() { Valor::Nulo } else { Valor::Texto(a.texto() + &b.texto()) }
        }
        Expr::Bin(op @ (Op::Soma | Op::Subtrai | Op::Multiplica | Op::Divide | Op::Resto), a, b) => conta(*op, v(a)?, v(b)?)?,
        Expr::Bin(op, a, b) => logico(comparavel(&v(a)?, &v(b)?).map(|o| match op {
            Op::Igual => o.is_eq(),
            Op::Difere => o.is_ne(),
            Op::Menor => o.is_lt(),
            Op::MenorIgual => o.is_le(),
            Op::Maior => o.is_gt(),
            _ => o.is_ge(),
        })),
        Expr::EhNulo(a, nao) => Valor::Bool(v(a)?.nulo() != *nao),
        Expr::Como(a, p, nao) => match (v(a)?, v(p)?) {
            (Valor::Nulo, _) | (_, Valor::Nulo) => Valor::Nulo,
            (a, p) => Valor::Bool(parece(&a.texto(), &p.texto()) != *nao),
        },
        Expr::Em(a, l, nao) => {
            let a = v(a)?;
            let mut r = Some(false);
            for x in l {
                match comparavel(&a, &v(x)?) {
                    Some(Ordering::Equal) => {
                        r = Some(true);
                        break;
                    }
                    None => r = None,
                    _ => {}
                }
            }
            logico(r.map(|b| b != *nao))
        }
        Expr::Entre(a, x, y, nao) => {
            let a = v(a)?;
            let (x, y) = (comparavel(&a, &v(x)?).map(|o| o.is_ge()), comparavel(&a, &v(y)?).map(|o| o.is_le()));
            let r = match (x, y) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            logico(r.map(|b| b != *nao))
        }
        Expr::Caso(base, casos, senao) => {
            let b = base.as_ref().map(|b| v(b)).transpose()?;
            for (quando, entao) in casos {
                let q = v(quando)?;
                let sim = match &b {
                    Some(b) => comparavel(b, &q) == Some(Ordering::Equal),
                    None => q.verdade() == Some(true),
                };
                if sim {
                    return v(entao);
                }
            }
            senao.as_ref().map_or(Ok(Valor::Nulo), |s| v(s))?
        }
        Expr::Converte(a, t) => converter(v(a)?, *t)?,
        Expr::Objeto(l) => {
            let mut m = Map::new();
            for (k, x) in l {
                m.insert(k.clone(), no_doc(v(x)?)?);
            }
            Valor::Doc(Json::Object(m))
        }
        Expr::Lista(l) => Valor::Doc(Json::Array(l.iter().map(|x| no_doc(v(x)?)).collect::<Res<_>>()?)),
        Expr::Agg(i) => c.agg[*i].clone(),
        Expr::Func(n, a, _) => {
            let a = a.iter().map(v).collect::<Res<Vec<_>>>()?;
            funcao(n, a, c)?
        }
        Expr::SemCaixa(a) => v(a)?.sem_caixa(),
        Expr::Ajusta(a, t) => v(a)?.comparar_como(*t),
        Expr::Dependente(q, uso, _) => match c.sub {
            Some((l, f)) => l.dependente(q, uso, env, f, c)?,
            None => return erro("consulta interna não é aceita aqui"),
        },
        Expr::ContaTudo => return erro("COUNT não pode ser usado aqui"),
        Expr::Nome(_) | Expr::Consulta(_) | Expr::Existe(_) | Expr::EmConsulta(..) => return erro("nome ou consulta não é aceito aqui"),
    })
}

fn converter(v: Valor, t: Tipo) -> Res<Valor> {
    let v = match v.para(t) {
        Ok(v) => return Ok(v),
        Err(v) => v,
    };
    Ok(match (t, &v) {
        (Tipo::Texto, v) => Valor::Texto(v.texto()),
        (Tipo::Int, Valor::Real(r)) if r.abs() < 9e18 => Valor::Int(r.trunc() as i64),
        (Tipo::Int, Valor::Texto(s)) if s.trim().parse::<i64>().is_ok() => Valor::Int(s.trim().parse().unwrap()),
        (Tipo::Real, Valor::Int(i)) => Valor::Real(*i as f64),
        (Tipo::Real, Valor::Texto(s)) if s.trim().parse::<f64>().is_ok_and(f64::is_finite) => Valor::Real(s.trim().parse().unwrap()),
        (Tipo::Blob, Valor::Texto(s)) => Valor::Blob(s.clone().into_bytes()),
        _ => return erro(format!("não dá para converter {} para {}", v.tipo(), t.nome())),
    })
}

fn funcao(n: &str, mut a: Vec<Valor>, c: &Ctx) -> Res<Valor> {
    let quer = |min: usize, max: usize| {
        if (min..=max).contains(&a.len()) { Ok(()) } else { erro(format!("número errado de argumentos em {n}()")) }
    };
    let texto = |v: &Valor| v.texto();
    Ok(match n {
        "agora" | "now" | "datetime" if a.is_empty() || a == [Valor::Texto("now".into())] => Valor::Texto(data(c.agora)),
        "date" if a == [Valor::Texto("now".into())] => Valor::Texto(data(c.agora)[..10].into()),
        "coalesce" | "ifnull" => a.into_iter().find(|v| !v.nulo()).unwrap_or(Valor::Nulo),
        "nullif" => {
            quer(2, 2)?;
            if comparavel(&a[0], &a[1]) == Some(Ordering::Equal) { Valor::Nulo } else { a.swap_remove(0) }
        }
        "typeof" => {
            quer(1, 1)?;
            Valor::Texto(a[0].tipo().to_lowercase())
        }
        "min" | "max" if a.len() > 1 => {
            if a.iter().any(Valor::nulo) {
                return Ok(Valor::Nulo);
            }
            let f = if n == "min" { a.into_iter().min_by(Valor::ordem) } else { a.into_iter().max_by(Valor::ordem) };
            f.unwrap()
        }
        "count" | "sum" | "avg" | "min" | "max" | "total" | "group_concat" => return erro(format!("{n}() não pode ser usado aqui")),
        "lower" | "upper" | "length" | "trim" | "ltrim" | "rtrim" | "abs" | "hex" | "json" | "keys" => {
            quer(1, 1)?;
            let v = a.swap_remove(0);
            if v.nulo() {
                return Ok(v);
            }
            match n {
                "lower" => Valor::Texto(texto(&v).to_lowercase()),
                "upper" => Valor::Texto(texto(&v).to_uppercase()),
                "trim" => Valor::Texto(texto(&v).trim().into()),
                "ltrim" => Valor::Texto(texto(&v).trim_start().into()),
                "rtrim" => Valor::Texto(texto(&v).trim_end().into()),
                "hex" => Valor::Texto(match &v {
                    Valor::Blob(b) => hex(b),
                    v => hex(v.texto().as_bytes()),
                }),
                "json" => match v.para(Tipo::Doc) {
                    Ok(v) => v,
                    Err(_) => return erro("json() espera um objeto ou uma lista"),
                },
                "keys" => match v {
                    Valor::Doc(Json::Object(m)) => Valor::Doc(Json::Array(m.keys().cloned().map(Json::String).collect())),
                    _ => Valor::Nulo,
                },
                "abs" => match v {
                    Valor::Int(i) => i.checked_abs().map(Valor::Int).map_or_else(|| erro("o resultado não cabe em INT"), Ok)?,
                    v => v.numero().map_or_else(|| erro("abs() espera um número"), |r| Ok(Valor::Real(r.abs())))?,
                },
                _ => Valor::Int(match &v {
                    Valor::Blob(b) => b.len(),
                    Valor::Doc(Json::Array(l)) => l.len(),
                    Valor::Doc(Json::Object(m)) => m.len(),
                    v => v.texto().chars().count(),
                } as i64),
            }
        }
        "round" => {
            quer(1, 2)?;
            let casas = a.get(1).map_or(Some(0), Valor::inteiro).unwrap_or(0).clamp(0, 15);
            match a[0].numero() {
                None if a[0].nulo() => Valor::Nulo,
                None => return erro("round() espera um número"),
                Some(r) => Valor::Real(format!("{r:.0$}", casas as usize).parse().unwrap_or(r)),
            }
        }
        "replace" => {
            quer(3, 3)?;
            if a.iter().any(Valor::nulo) {
                return Ok(Valor::Nulo);
            }
            let (t, x, y) = (texto(&a[0]), texto(&a[1]), texto(&a[2]));
            Valor::Texto(if x.is_empty() { t } else { t.replace(&x, &y) })
        }
        "substr" | "substring" => {
            quer(2, 3)?;
            if a.iter().any(Valor::nulo) {
                return Ok(Valor::Nulo);
            }
            let t: Vec<char> = texto(&a[0]).chars().collect();
            let (Some(i), Some(n)) = (a[1].inteiro(), a.get(2).map_or(Some(i64::MAX), Valor::inteiro)) else {
                return erro("substr() espera números inteiros");
            };
            let tam = t.len() as i64;
            let ini = if i > 0 { i - 1 } else if i < 0 { (tam + i).max(0) } else { 0 }.min(tam);
            let fim = ini.saturating_add(n.max(0)).min(tam);
            Valor::Texto(t[ini as usize..fim as usize].iter().collect())
        }
        _ => return erro(format!("a função {n}() não existe")),
    })
}
