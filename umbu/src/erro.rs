use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Erro {
    /// Falha do sistema ao ler ou gravar.
    Midia(String),
    /// Dado danificado no arquivo.
    Corrompido(String),
    /// Erro de sintaxe ou de nome no comando.
    Sql(String),
    /// Regra do esquema violada: tipo, unicidade, nulo, aresta pendente.
    Regra(String),
    /// O arquivo está aberto em outro lugar.
    EmUso(String),
    /// Senha errada, ausente ou desnecessária.
    Senha(String),
    /// O comando passou do tempo permitido ou foi cancelado.
    Interrompido(String),
}

pub type Res<T> = Result<T, Erro>;

impl fmt::Display for Erro {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Erro::Midia(m) => write!(f, "falha de leitura ou gravação: {m}"),
            Erro::Corrompido(m) => write!(f, "dado corrompido: {m}"),
            Erro::Sql(m) | Erro::Regra(m) | Erro::EmUso(m) | Erro::Senha(m) | Erro::Interrompido(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for Erro {}
impl From<std::io::Error> for Erro {
    fn from(e: std::io::Error) -> Self {
        Erro::Midia(e.to_string())
    }
}
