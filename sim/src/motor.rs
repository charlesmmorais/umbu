//! Interface comum dos motores sob teste.

use crate::midia::Midia;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub type Chave = Vec<u8>;
pub type Estado = BTreeMap<Chave, Vec<u8>>;
/// `None` apaga a chave. Tudo ou nada.
pub type Transacao = BTreeMap<Chave, Option<Vec<u8>>>;
pub type M = Rc<RefCell<Midia>>;

#[derive(Debug)]
pub enum Falha {
    SemEnergia,
    Erro(String),
}

pub trait Motor {
    /// Só retorna `Ok` quando a transação está confirmada.
    fn aplicar(&mut self, tx: &Transacao) -> Result<(), Falha>;
    /// `universo` lista todas as chaves possíveis, para motores sem varredura.
    fn ler_tudo(&mut self, universo: &[Chave]) -> Result<Estado, Falha>;
}

pub trait Fabrica: Sync {
    fn nome(&self) -> String;
    /// Aceita várias chaves na mesma transação?
    fn multichave(&self) -> bool {
        true
    }
    fn formatar(&self, m: &M) -> Result<(), Falha>;
    fn abrir(&self, m: &M) -> Result<Box<dyn Motor>, Falha>;
}

/// Traduz o erro de um motor: se a mídia está desligada, foi o corte.
pub fn traduzir<E: std::fmt::Debug>(m: &M, e: E) -> Falha {
    if m.borrow().desligada {
        Falha::SemEnergia
    } else {
        Falha::Erro(format!("{e:?}"))
    }
}

/// Executa um futuro que nunca espera de verdade (a mídia é síncrona).
pub fn executar<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    for _ in 0..1000 {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
    panic!("laço: futuro não termina");
}
