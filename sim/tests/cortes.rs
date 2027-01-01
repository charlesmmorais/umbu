//! Versão curta da bateria, para rodar a cada mudança.
use umbu_sim::motor::Fabrica;
use umbu_sim::motor_ekv::{corrigido, publicado};
use umbu_sim::motor_ref::{FabricaRef, Sabotagem::*};
use umbu_sim::motor_seq::FabricaSeq;
use umbu_sim::motor_umbu::FabricaUmbu;
use umbu_sim::prova::{aleatoria, exaustiva, um_aleatorio, Defeito};
use umbu_sim::{midia::Config, DISCO, CARTAO, CARTAO_MENTIROSO, FLASH, FLASH_INSTAVEL};

fn aprova(f: &dyn Fabrica, cfg: Config) {
    for r in [exaustiva(f, cfg, 1, 25, 1), aleatoria(f, cfg, 2, 150, 8)] {
        assert!(r.cortes > 0);
        assert!(r.aprovado(), "{}: {:?}", f.nome(), r.exemplos);
    }
}

fn reprova(f: &dyn Fabrica, cfg: Config) {
    let (a, b) = (exaustiva(f, cfg, 1, 25, 1), aleatoria(f, cfg, 2, 400, 10));
    assert!(!a.aprovado() || !b.aprovado(), "{}: o simulador não pegou", f.nome());
}

#[test]
fn referencia_resiste() {
    aprova(&FabricaRef(Nenhuma), FLASH);
    aprova(&FabricaRef(Nenhuma), FLASH_INSTAVEL);
    aprova(&FabricaRef(Nenhuma), CARTAO);
}

#[test]
fn sabotagens_sao_pegas() {
    reprova(&FabricaRef(SemCrc), FLASH);
    reprova(&FabricaRef(SemEstabilizar), FLASH_INSTAVEL);
    reprova(&FabricaRef(SemSync), CARTAO);
    reprova(&FabricaRef(SemBloco), CARTAO);
    reprova(&FabricaRef(Nenhuma), CARTAO_MENTIROSO);
}

#[test]
fn sequential_storage_resiste_com_uma_chave() {
    aprova(&FabricaSeq { forcar: false }, FLASH);
}

#[test]
fn ekv_corrigido_resiste() {
    aprova(&corrigido::FabricaEkv, FLASH);
}

/// Casos concretos dos defeitos do ekv 1.0.0 (docs/resultados.md).
/// Se uma versão nova passar aqui, a cópia corrigida pode ser aposentada.
#[test]
fn ekv_publicado_falha_e_corrigido_nao() {
    for (caso, defeito) in [(385, Defeito::Perda), (0, Defeito::NaoAbre), (1537, Defeito::NaoAbre)] {
        let (_, antes) = um_aleatorio(&publicado::FabricaEkv, FLASH, 2, caso, 10);
        assert_eq!(antes.expect("devia falhar").0, defeito);
        let (_, depois) = um_aleatorio(&corrigido::FabricaEkv, FLASH, 2, caso, 10);
        assert_eq!(depois, None);
    }
}

#[test]
fn motor_de_arquivo_resiste() {
    aprova(&FabricaUmbu { sem_sync: false, com_senha: false }, DISCO);
    aprova(&FabricaUmbu { sem_sync: false, com_senha: true }, DISCO);
    reprova(&FabricaUmbu { sem_sync: true, com_senha: false }, DISCO);
}
