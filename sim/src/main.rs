use umbu_sim::motor::Fabrica;
use umbu_sim::motor_ekv::{corrigido, publicado};
use umbu_sim::motor_ref::{FabricaRef, Sabotagem::*};
use umbu_sim::motor_seq::FabricaSeq;
use umbu_sim::motor_umbu::FabricaUmbu;
use umbu_sim::{prova, DISCO, DISCO_MENTIROSO, CARTAO, CARTAO_MENTIROSO, FLASH, FLASH_INSTAVEL};

fn main() {
    let completo = std::env::args().any(|a| a == "--completo");
    // (transações, variantes, casos aleatórios, cortes por caso)
    let (n_tx, var, casos, cortes) = if completo { (150, 6, 10_000, 10) } else { (150, 1, 500, 10) };
    // Argumento sem `--`: só as linhas cujo motor contém esse texto.
    let filtro = std::env::args().skip(1).find(|a| !a.starts_with("--"));
    std::panic::set_hook(Box::new(|_| {}));

    let provas: Vec<(Box<dyn Fabrica>, &str, _)> = vec![
        (Box::new(FabricaRef(Nenhuma)), "flash", FLASH),
        (Box::new(FabricaRef(Nenhuma)), "flash instável", FLASH_INSTAVEL),
        (Box::new(FabricaRef(Nenhuma)), "cartão", CARTAO),
        (Box::new(FabricaRef(SemCrc)), "flash", FLASH),
        (Box::new(FabricaRef(SemEstabilizar)), "flash instável", FLASH_INSTAVEL),
        (Box::new(FabricaRef(SemSync)), "cartão", CARTAO),
        (Box::new(FabricaRef(SemBloco)), "cartão", CARTAO),
        (Box::new(FabricaRef(Nenhuma)), "cartão que mente", CARTAO_MENTIROSO),
        (Box::new(FabricaUmbu { sem_sync: false, com_senha: false }), "disco", DISCO),
        (Box::new(FabricaUmbu { sem_sync: false, com_senha: true }), "disco", DISCO),
        (Box::new(FabricaUmbu { sem_sync: true, com_senha: false }), "disco", DISCO),
        (Box::new(FabricaUmbu { sem_sync: false, com_senha: false }), "disco que mente", DISCO_MENTIROSO),
        (Box::new(publicado::FabricaEkv), "flash", FLASH),
        (Box::new(corrigido::FabricaEkv), "flash", FLASH),
        (Box::new(corrigido::FabricaEkv), "flash instável", FLASH_INSTAVEL),
        (Box::new(FabricaSeq { forcar: false }), "flash", FLASH),
        (Box::new(FabricaSeq { forcar: false }), "flash instável", FLASH_INSTAVEL),
        (Box::new(FabricaSeq { forcar: true }), "flash", FLASH),
    ];
    println!("| Motor | Mídia | Cortes | Casos com defeito | Defeitos |\n| --- | --- | ---: | ---: | --- |");
    let mut notas = vec![];
    for (f, midia, cfg) in provas.iter().filter(|p| filtro.as_ref().map_or(true, |t| p.0.nome().contains(t.as_str()))) {
        let a = prova::exaustiva(&**f, *cfg, 1, n_tx, var);
        // Quem precisa falhar, ou já falha, não precisa de 100 mil cortes.
        let falha = f.nome().contains("sabotada")
            || midia.contains("mente")
            || matches!(f.nome().as_str(), "ekv 1.0.0" | "sequential-storage 8.0.2, várias chaves");
        let n = if falha { casos.min(1000) } else { casos };
        let b = prova::aleatoria(&**f, *cfg, 2, n, cortes);
        let mut soma = a.defeitos.clone();
        for (k, v) in &b.defeitos {
            *soma.entry(*k).or_default() += v;
        }
        let total: u64 = soma.values().sum();
        let lista: Vec<String> = soma.iter().map(|(k, v)| format!("{k:?}: {v}")).collect();
        println!(
            "| {} | {} | {} | {} de {} | {} |",
            f.nome(), midia, a.cortes + b.cortes, total, a.casos + b.casos,
            if lista.is_empty() { "nenhum".into() } else { lista.join(", ") }
        );
        for x in a.exemplos.values().chain(b.exemplos.values()) {
            notas.push(format!("- {} / {midia} / {:?}: {} ({})", f.nome(), x.defeito, x.detalhe, x.caso));
        }
    }
    println!("\nExemplos para reproduzir:\n{}", notas.join("\n"));
}
