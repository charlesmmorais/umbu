//! Repete um caso aleatório do ekv publicado e da cópia corrigida.
//! Uso: cargo run --release --example repetir -- <caso> <cortes>
use umbu_sim::motor_ekv::{corrigido, publicado};
use umbu_sim::{prova, FLASH};

fn main() {
    let a: Vec<u64> = std::env::args().skip(1).map(|x| x.parse().unwrap()).collect();
    let (caso, cortes) = (a[0], a[1] as u32);
    println!("publicado: {:?}", prova::um_aleatorio(&publicado::FabricaEkv, FLASH, 2, caso, cortes));
    println!("corrigido: {:?}", prova::um_aleatorio(&corrigido::FabricaEkv, FLASH, 2, caso, cortes));
}
