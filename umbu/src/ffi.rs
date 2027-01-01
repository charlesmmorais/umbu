//! Interface em C, para usar o Umbu de qualquer linguagem (`umbu.dll`).
//!
//! Textos são UTF-8 terminados em zero. Os que a DLL devolve precisam ser
//! soltos com `umbu_liberar`. O mesmo banco pode ser usado por várias threads;
//! os comandos entram em fila.

use crate::{Banco, Erro, Params, Res, Resultado, Valor};
use serde_json::{json, Value as Json};
use std::ffi::{c_char, c_int, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

pub struct Conexao(Mutex<Banco>);

fn texto(s: String) -> *mut c_char {
    CString::new(s.replace('\0', "\\u0000")).map_or(std::ptr::null_mut(), CString::into_raw)
}

unsafe fn ler<'a>(p: *const c_char) -> Res<&'a str> {
    if p.is_null() {
        return Err(Erro::Sql("texto nulo".into()));
    }
    CStr::from_ptr(p).to_str().map_err(|_| Erro::Sql("o texto não está em UTF-8".into()))
}

pub(crate) fn params_de(t: &str) -> Res<Params> {
    let j: Json = serde_json::from_str(t).map_err(|e| Erro::Sql(format!("parâmetros não são JSON válido: {e}")))?;
    let mut p = Params::default();
    match j {
        Json::Null => {}
        Json::Array(l) => p.lista = l.into_iter().map(Valor::de_parametro).collect::<Res<_>>()?,
        Json::Object(m) => {
            for (k, v) in m {
                p.nomes.insert(k, Valor::de_parametro(v)?);
            }
        }
        _ => return Err(Erro::Sql("os parâmetros são uma lista ou um objeto JSON".into())),
    }
    Ok(p)
}

fn sucesso(r: Resultado) -> Json {
    json!({
        "colunas": r.colunas,
        "linhas": r.linhas.iter().map(|l| l.iter().map(Valor::para_json).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "afetadas": r.afetadas,
        "ultimo_id": r.ultimo_id.map(|v| v.para_json()),
    })
}

fn falha(e: Erro) -> Json {
    let tipo = match &e {
        Erro::Midia(_) => "midia",
        Erro::Corrompido(_) => "corrompido",
        Erro::Sql(_) => "sql",
        Erro::Regra(_) => "regra",
        Erro::EmUso(_) => "em_uso",
    };
    json!({"erro": e.to_string(), "tipo": tipo})
}

fn proteger(f: impl FnOnce() -> Res<Json>) -> *mut c_char {
    let r = catch_unwind(AssertUnwindSafe(f));
    texto(r.unwrap_or_else(|_| Err(Erro::Midia("erro interno; feche e abra o banco de novo".into()))).unwrap_or_else(falha).to_string())
}

/// Abre ou cria o banco. `:memory:` cria um banco só na memória. Em caso de
/// falha devolve nulo e, se `erro` não for nulo, põe nele a mensagem.
///
/// # Safety
/// `caminho` é um texto válido; `erro` é nulo ou aponta para um ponteiro.
#[no_mangle]
pub unsafe extern "C" fn umbu_abrir(caminho: *const c_char, erro: *mut *mut c_char) -> *mut Conexao {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let c = ler(caminho)?;
        if c == ":memory:" { Banco::em_memoria() } else { Banco::abrir(c) }
    }));
    match r.unwrap_or_else(|_| Err(Erro::Midia("erro interno ao abrir".into()))) {
        Ok(b) => Box::into_raw(Box::new(Conexao(Mutex::new(b)))),
        Err(e) => {
            if !erro.is_null() {
                *erro = texto(falha(e).to_string());
            }
            std::ptr::null_mut()
        }
    }
}

/// Executa um comando. `params` é nulo, uma lista JSON (para `?`) ou um objeto
/// JSON (para `:nome`). Devolve sempre um objeto JSON: com `erro` e `tipo`, ou
/// com `colunas`, `linhas`, `afetadas` e `ultimo_id`.
///
/// # Safety
/// `c` veio de `umbu_abrir` e não foi fechado; os textos são válidos.
#[no_mangle]
pub unsafe extern "C" fn umbu_executar(c: *mut Conexao, sql: *const c_char, params: *const c_char) -> *mut c_char {
    proteger(|| {
        let c = c.as_ref().ok_or_else(|| Erro::Sql("banco fechado".into()))?;
        let p = if params.is_null() { Params::default() } else { params_de(ler(params)?)? };
        // Uma trava envenenada vem de um pânico, e o comando pode ter ficado pela metade.
        let mut b = c.0.lock().map_err(|_| Erro::Midia("erro interno anterior; feche e abra o banco de novo".into()))?;
        b.executar(ler(sql)?, &p).map(sucesso)
    })
}

/// Executa vários comandos separados por ponto e vírgula. Devolve o resultado do último.
///
/// # Safety
/// As mesmas regras de `umbu_executar`.
#[no_mangle]
pub unsafe extern "C" fn umbu_script(c: *mut Conexao, sql: *const c_char) -> *mut c_char {
    proteger(|| {
        let c = c.as_ref().ok_or_else(|| Erro::Sql("banco fechado".into()))?;
        let mut b = c.0.lock().map_err(|_| Erro::Midia("erro interno anterior; feche e abra o banco de novo".into()))?;
        b.script(ler(sql)?).map(|mut v| sucesso(v.pop().unwrap_or_default()))
    })
}

/// 1 se há uma transação aberta por BEGIN.
///
/// # Safety
/// `c` é nulo ou veio de `umbu_abrir` e não foi fechado.
#[no_mangle]
pub unsafe extern "C" fn umbu_em_transacao(c: *mut Conexao) -> c_int {
    c.as_ref().and_then(|c| c.0.lock().ok().map(|b| b.em_transacao() as c_int)).unwrap_or(0)
}

/// # Safety
/// `t` é nulo ou foi devolvido por esta DLL, e é solto uma única vez.
#[no_mangle]
pub unsafe extern "C" fn umbu_liberar(t: *mut c_char) {
    if !t.is_null() {
        drop(CString::from_raw(t));
    }
}

/// Fecha o banco. Uma transação aberta é desfeita.
///
/// # Safety
/// `c` é nulo ou veio de `umbu_abrir`, e é fechado uma única vez.
#[no_mangle]
pub unsafe extern "C" fn umbu_fechar(c: *mut Conexao) {
    if !c.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(c))));
    }
}

/// Versão da biblioteca. Não precisa ser liberada.
#[no_mangle]
pub extern "C" fn umbu_versao() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}
