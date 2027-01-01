//! Interface em C, para usar o Umbu de qualquer linguagem (`umbu.dll`).
//!
//! Textos são UTF-8 terminados em zero. Os que a DLL devolve precisam ser
//! soltos com `umbu_liberar`. Uma conexão pode ser usada por várias threads, e os
//! comandos dela entram em fila. Um arquivo aceita várias conexões no mesmo programa.

use crate::{Banco, Erro, Opcoes, Params, Res, Resultado, SenhaCopia, Valor};
use serde_json::{json, Value as Json};
use std::ffi::{c_char, c_int, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub struct Conexao {
    b: Mutex<Banco>,
    parar: Arc<AtomicBool>,
}

impl Conexao {
    unsafe fn de<'a>(c: *mut Conexao) -> Res<MutexGuard<'a, Banco>> {
        let c = c.as_ref().ok_or_else(|| Erro::Sql("banco fechado".into()))?;
        // Uma trava envenenada vem de um erro interno, e o comando pode ter ficado pela metade.
        c.b.lock().map_err(|_| Erro::Midia("erro interno anterior; feche e abra o banco de novo".into()))
    }
}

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
    params_json(serde_json::from_str(t).map_err(|e| Erro::Sql(format!("parâmetros não são JSON válido: {e}")))?)
}
fn params_json(j: Json) -> Res<Params> {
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

/// Escreve a resposta direto no texto, sem montar antes uma árvore JSON.
fn sucesso(r: Resultado) -> String {
    let mut b = b"{\"colunas\":".to_vec();
    let json = |b: &mut Vec<u8>, v: &dyn Fn(&mut Vec<u8>) -> serde_json::Result<()>| v(b).expect("texto em memória");
    json(&mut b, &|b| serde_json::to_writer(b, &r.colunas));
    let valor = |b: &mut Vec<u8>, v: &Valor| match v {
        Valor::Int(i) => json(b, &|b| serde_json::to_writer(b, i)),
        Valor::Texto(t) => json(b, &|b| serde_json::to_writer(b, t)),
        Valor::Doc(j) => json(b, &|b| serde_json::to_writer(b, j)),
        v => json(b, &|b| serde_json::to_writer(b, &v.para_json())),
    };
    b.extend(b",\"linhas\":[");
    for (i, l) in r.linhas.iter().enumerate() {
        b.extend(if i == 0 { &b"["[..] } else { b",[" });
        for (j, v) in l.iter().enumerate() {
            if j > 0 {
                b.push(b',');
            }
            valor(&mut b, v);
        }
        b.push(b']');
    }
    b.extend(format!("],\"afetadas\":{},\"ultimo_id\":", r.afetadas).bytes());
    valor(&mut b, r.ultimo_id.as_ref().unwrap_or(&Valor::Nulo));
    b.push(b'}');
    String::from_utf8(b).expect("JSON é UTF-8")
}

fn falha(e: Erro) -> Json {
    let tipo = match &e {
        Erro::Midia(_) => "midia",
        Erro::Corrompido(_) => "corrompido",
        Erro::Sql(_) => "sql",
        Erro::Regra(_) => "regra",
        Erro::EmUso(_) => "em_uso",
        Erro::Senha(_) => "senha",
        Erro::Interrompido(_) => "interrompido",
    };
    json!({"erro": e.to_string(), "tipo": tipo})
}

fn proteger(f: impl FnOnce() -> Res<String>) -> *mut c_char {
    let r = catch_unwind(AssertUnwindSafe(f));
    texto(r.unwrap_or_else(|_| Err(Erro::Midia("erro interno; feche e abra o banco de novo".into()))).unwrap_or_else(|e| falha(e).to_string()))
}

fn opcoes_de(t: &str) -> Res<Opcoes> {
    let ruim = |k: &str| Erro::Sql(format!("opção inválida: {k}"));
    let j: Json = serde_json::from_str(t).map_err(|_| Erro::Sql("as opções não são JSON válido".into()))?;
    let mut o = Opcoes::default();
    for (k, v) in j.as_object().ok_or_else(|| ruim("esperava um objeto JSON"))? {
        let ms = || v.as_u64().map(Duration::from_millis).ok_or_else(|| ruim(k));
        match k.as_str() {
            _ if v.is_null() => {}
            "senha" => o.senha = Some(v.as_str().ok_or_else(|| ruim(k))?.into()),
            "so_leitura" => o.so_leitura = v.as_bool().ok_or_else(|| ruim(k))?,
            "espera_ms" => o.espera = ms()?,
            "limite_ms" => o.limite = Some(ms()?),
            _ => return Err(ruim(k)),
        }
    }
    Ok(o)
}

/// Abre ou cria o banco. `:memory:` cria um banco só na memória. Em caso de
/// falha devolve nulo e, se `erro` não for nulo, põe nele a mensagem.
///
/// # Safety
/// `caminho` é um texto válido; `erro` é nulo ou aponta para um ponteiro.
#[no_mangle]
pub unsafe extern "C" fn umbu_abrir(caminho: *const c_char, erro: *mut *mut c_char) -> *mut Conexao {
    umbu_abrir_com(caminho, std::ptr::null(), erro)
}

/// Como `umbu_abrir`, com opções em um objeto JSON: `senha`, `so_leitura`,
/// `espera_ms` (por outra conexão) e `limite_ms` (de cada comando).
///
/// # Safety
/// As mesmas regras de `umbu_abrir`; `opcoes` é nulo ou um texto válido.
#[no_mangle]
pub unsafe extern "C" fn umbu_abrir_com(caminho: *const c_char, opcoes: *const c_char, erro: *mut *mut c_char) -> *mut Conexao {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let o = if opcoes.is_null() { Opcoes::default() } else { opcoes_de(ler(opcoes)?)? };
        let c = ler(caminho)?;
        if c != ":memory:" {
            return Banco::abrir_com(c, &o);
        }
        if o.senha.is_some() {
            return Err(Erro::Senha("banco em memória não aceita senha".into()));
        }
        let mut b = Banco::em_memoria()?;
        b.limite = o.limite;
        Ok(b)
    }));
    match r.unwrap_or_else(|_| Err(Erro::Midia("erro interno ao abrir".into()))) {
        Ok(b) => Box::into_raw(Box::new(Conexao { parar: b.cancelador(), b: Mutex::new(b) })),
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
        let p = if params.is_null() { Params::default() } else { params_de(ler(params)?)? };
        Conexao::de(c)?.executar(ler(sql)?, &p).map(sucesso)
    })
}

/// Executa o mesmo comando para cada item de `lista`, uma lista JSON de
/// parâmetros. Ou valem todos ou nenhum.
///
/// # Safety
/// As mesmas regras de `umbu_executar`.
#[no_mangle]
pub unsafe extern "C" fn umbu_executar_varios(c: *mut Conexao, sql: *const c_char, lista: *const c_char) -> *mut c_char {
    proteger(|| {
        let j: Json = serde_json::from_str(ler(lista)?).map_err(|e| Erro::Sql(format!("parâmetros não são JSON válido: {e}")))?;
        let Json::Array(l) = j else { return Err(Erro::Sql("esperava uma lista de parâmetros".into())) };
        let l = l.into_iter().map(params_json).collect::<Res<Vec<_>>>()?;
        Conexao::de(c)?.executar_varios(ler(sql)?, &l).map(sucesso)
    })
}

/// Executa vários comandos separados por ponto e vírgula. Devolve o resultado do último.
///
/// # Safety
/// As mesmas regras de `umbu_executar`.
#[no_mangle]
pub unsafe extern "C" fn umbu_script(c: *mut Conexao, sql: *const c_char) -> *mut c_char {
    proteger(|| Conexao::de(c)?.script(ler(sql)?).map(|mut v| sucesso(v.pop().unwrap_or_default())))
}

/// Grava em `destino`, que não pode existir, uma cópia da última versão
/// confirmada. `opcoes` nulo mantém a senha; `{"senha": "x"}` troca a da cópia e
/// `{"senha": null}` faz uma cópia sem senha.
///
/// # Safety
/// As mesmas regras de `umbu_executar`; `opcoes` é nulo ou um texto válido.
#[no_mangle]
pub unsafe extern "C" fn umbu_copiar(c: *mut Conexao, destino: *const c_char, opcoes: *const c_char) -> *mut c_char {
    proteger(|| {
        let j: Json = if opcoes.is_null() { json!({}) } else { serde_json::from_str(ler(opcoes)?).unwrap_or_default() };
        let senha = match (j.as_object(), j.get("senha")) {
            (Some(m), None) if m.is_empty() => SenhaCopia::Mesma,
            (Some(_), Some(Json::String(s))) => SenhaCopia::Nova(s),
            (Some(_), Some(Json::Null)) => SenhaCopia::Nenhuma,
            _ => return Err(Erro::Sql("as opções da cópia são inválidas".into())),
        };
        Conexao::de(c)?.copiar(ler(destino)?.as_ref(), senha).map(|_| sucesso(Resultado::default()))
    })
}

/// Troca a senha de um banco que já tem senha.
///
/// # Safety
/// As mesmas regras de `umbu_executar`.
#[no_mangle]
pub unsafe extern "C" fn umbu_trocar_senha(c: *mut Conexao, nova: *const c_char) -> *mut c_char {
    proteger(|| Conexao::de(c)?.trocar_senha(ler(nova)?).map(|_| sucesso(Resultado::default())))
}

/// Cancela o comando em curso nesta conexão. É a única função feita para ser
/// chamada de outra thread enquanto um comando roda.
///
/// # Safety
/// `c` é nulo ou veio de `umbu_abrir` e não foi fechado.
#[no_mangle]
pub unsafe extern "C" fn umbu_cancelar(c: *mut Conexao) {
    if let Some(c) = c.as_ref() {
        c.parar.store(true, Ordering::Relaxed);
    }
}

/// 1 se há uma transação aberta por BEGIN.
///
/// # Safety
/// `c` é nulo ou veio de `umbu_abrir` e não foi fechado.
#[no_mangle]
pub unsafe extern "C" fn umbu_em_transacao(c: *mut Conexao) -> c_int {
    c.as_ref().and_then(|c| c.b.lock().ok().map(|b| b.em_transacao() as c_int)).unwrap_or(0)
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
