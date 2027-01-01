//! Mede só o banco, sem Python nem JSON. `cargo run --release -p umbu --example medir`
use std::time::Instant;
use umbu::{Banco, Params, Valor};
fn main() {
    let p = std::env::temp_dir().join("umbu-medir.umbu");
    let _ = std::fs::remove_file(&p);
    let mut b = Banco::abrir(&p).unwrap();
    b.script("CREATE TABLE t (id INT PRIMARY KEY, g INT, nome TEXT, v REAL); CREATE INDEX tg ON t (nome)").unwrap();
    let par = |v: Vec<Valor>| Params { lista: v, ..Default::default() };
    let t = Instant::now();
    let l: Vec<Params> = (0..50_000i64).map(|i| par(vec![Valor::Int(i), Valor::Int(i % 100), Valor::Texto(format!("nome {}", i * 7919 % 50_000)), Valor::Real(i as f64 * 0.5)])).collect();
    b.executar_varios("INSERT INTO t VALUES (?, ?, ?, ?)", &l).unwrap();
    println!("inserir 50000       {:?}", t.elapsed());
    let t = Instant::now();
    for i in 0..20_000i64 { b.executar("SELECT * FROM t WHERE id = ?", &par(vec![Valor::Int(i * 37 % 50_000)])).unwrap(); }
    println!("20000 pela chave    {:?}", t.elapsed());
    let t = Instant::now();
    for i in 0..5_000i64 { b.executar("SELECT * FROM t WHERE nome = ?", &par(vec![Valor::Texto(format!("nome {}", i * 7))])).unwrap(); }
    println!("5000 pelo indice    {:?}", t.elapsed());
    let t = Instant::now();
    for _ in 0..5 { b.executar("SELECT g, sum(v) FROM t GROUP BY g", &Params::default()).unwrap(); }
    println!("5 somas por grupo   {:?}", t.elapsed());
    drop(b);
    println!("arquivo             {} KB", std::fs::metadata(&p).unwrap().len() / 1024);
}
