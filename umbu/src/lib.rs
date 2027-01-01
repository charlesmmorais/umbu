//! Umbu: banco de dados embarcado com SQL, documentos e grafos.

pub mod armazem;
mod banco;
pub mod catalogo;
mod cofre;
mod consulta;
pub mod erro;
mod expr;
pub mod ffi;
pub mod motor;
pub mod sql;
pub mod valor;

pub use banco::{Banco, Opcoes, Resultado, SenhaCopia};
pub use erro::{Erro, Res};
pub use expr::Params;
pub use valor::Valor;
