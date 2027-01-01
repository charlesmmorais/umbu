//! Simulador de queda de energia do Umbu.

pub mod midia;
pub mod motor;
pub mod motor_ekv;
pub mod motor_ref;
pub mod motor_seq;
pub mod prova;
pub mod sorte;

use midia::{Config, Tipo};

pub const FLASH: Config = Config {
    tipo: Tipo::Flash,
    tamanho: 32 * 4096,
    pagina: 4096,
    bloco: 256,
    instavel: false,
    mente: false,
};
pub const FLASH_INSTAVEL: Config = Config { instavel: true, ..FLASH };
pub const CARTAO: Config = Config { tipo: Tipo::Cartao, bloco: 512, ..FLASH };
pub const CARTAO_MENTIROSO: Config = Config { mente: true, ..CARTAO };
