//! Arquivos danificados, adulterados e cifrados, e o formato da versão anterior.

use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use umbu::armazem::Armazem;
use umbu::motor::{Motor, Opcoes};
use umbu::{Banco, Erro, Params, SenhaCopia, Valor};

#[derive(Clone, Default)]
struct Bytes(Arc<Mutex<Vec<u8>>>);

impl Armazem for Bytes {
    fn tamanho(&mut self) -> io::Result<u64> {
        Ok(self.0.lock().unwrap().len() as u64)
    }
    fn ler(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
        let b = self.0.lock().unwrap();
        let p = pos as usize;
        buf.copy_from_slice(b.get(p..p + buf.len()).ok_or_else(|| io::Error::other("fora do arquivo"))?);
        Ok(())
    }
    fn gravar(&mut self, pos: u64, d: &[u8]) -> io::Result<()> {
        let mut b = self.0.lock().unwrap();
        let fim = pos as usize + d.len();
        if b.len() < fim {
            b.resize(fim, 0);
        }
        b[pos as usize..fim].copy_from_slice(d);
        Ok(())
    }
    fn cortar(&mut self, n: u64) -> io::Result<()> {
        self.0.lock().unwrap().truncate(n as usize);
        Ok(())
    }
    fn sincronizar(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// xorshift, para não depender de outra biblioteca.
struct Sorte(u64);
impl Sorte {
    fn ate(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) as usize % n
    }
}

const ESQUEMA: &str = "
CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT UNIQUE COLLATE NOCASE, config DOC, v REAL DEFAULT 1.5, CHECK (v < 100));
CREATE TABLE leitura (sensor INT NOT NULL REFERENCES sensor(id) ON DELETE CASCADE, quando TEXT, x INT, PRIMARY KEY (sensor, quando));
CREATE UNIQUE INDEX um ON leitura (x) WHERE x > 990;
CREATE INDEX ativo ON sensor (config.ativo);
CREATE EDGE liga FROM sensor TO sensor (peso INT);";

fn encher(b: &mut Banco) {
    b.script(ESQUEMA).unwrap();
    for i in 1..40 {
        let ativo = i % 2 == 0;
        b.script(&format!("INSERT INTO sensor (nome, config) VALUES ('sensor {i}', {{ativo: {ativo}, l: [1, {{a: {i}}}]}})")).unwrap();
        b.script(&format!("INSERT INTO leitura VALUES ({i}, 'a', {i}), ({i}, 'b', {})", 970 + i)).unwrap();
        if i > 1 {
            b.script(&format!("INSERT EDGE liga FROM {} TO {i} (peso) VALUES ({i})", i - 1)).unwrap();
        }
    }
}

fn motor(m: &Bytes, senha: Option<&str>) -> Result<Motor, Erro> {
    Motor::abrir_com(Box::new(m.clone()), &Opcoes { senha: senha.map(Into::into), custo: Some((8, 1)), ..Default::default() })
}

const USOS: [&str; 12] = [
    "CHECK",
    "SELECT * FROM sensor ORDER BY nome",
    "SELECT * FROM leitura l JOIN sensor s ON s.id = l.sensor",
    "SELECT * FROM liga",
    "SELECT b.nome FROM (a:sensor)-[:liga*1..3]->(b:sensor) WHERE a.id = 3",
    "SELECT nome, (SELECT max(x) FROM leitura WHERE sensor = s.id) FROM sensor s WHERE config.ativo = true",
    "SELECT count(*) FROM sensor AS OF COMMIT 30",
    "PRAGMA foreign_key_check",
    "UPDATE sensor SET v = v + 1",
    "INSERT INTO sensor (nome) VALUES ('novo')",
    "DETACH DELETE FROM sensor WHERE id < 10",
    "COMPACT",
];

fn usar(b: &mut Banco) {
    b.limite = Some(Duration::from_secs(2));
    for q in USOS {
        let _ = b.executar(q, &Params::default());
    }
    let _ = b.historico(1000);
    let _ = b.esquema();
}

fn u32_em(b: &[u8], i: usize) -> usize {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize
}
fn por_crc(b: &mut [u8], de: usize, ate: usize, onde: usize) {
    let c = crc32fast::hash(&b[de..ate]).to_le_bytes();
    b[onde..onde + 4].copy_from_slice(&c);
}

/// Posição de cada commit, e de cada nó, com o tamanho.
fn mapa(b: &[u8]) -> Vec<(usize, Vec<(usize, usize)>)> {
    let (mut v, mut p) = (vec![], 8192);
    while p + 128 <= b.len() && &b[p..p + 4] == b"CMIT" {
        let corpo = u64::from_le_bytes(b[p + 60..p + 68].try_into().unwrap()) as usize;
        let (mut nos, mut i) = (vec![], p + 128);
        while i + 8 <= p + 128 + corpo {
            nos.push((i + 8, u32_em(b, i)));
            i += 8 + u32_em(b, i);
        }
        v.push((p, nos));
        p += (128 + corpo).next_multiple_of(4096);
    }
    v
}

/// Quem adultera o arquivo pode refazer as somas de conferência. Nada do que ele
/// puser pode derrubar o programa nem prendê-lo.
#[test]
fn adulterado_com_soma_certa() {
    // Guarda onde foi o pânico; nos outros testes, mostra como sempre.
    static ONDE: Mutex<String> = Mutex::new(String::new());
    let normal = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        if std::thread::current().name() == Some("adulterado_com_soma_certa") && !i.to_string().contains("seguranca.rs") {
            *ONDE.lock().unwrap() = i.to_string();
        } else {
            normal(i);
        }
    }));
    let m = Bytes::default();
    encher(&mut Banco::com_motor(motor(&m, None).unwrap()).unwrap());
    let bom = m.0.lock().unwrap().clone();
    let commits = mapa(&bom);
    assert!(commits.len() > 100);
    let (mut abriu, mut recusou) = (0, 0);
    let casos = std::env::var("UMBU_CASOS").ok().and_then(|c| c.parse().ok()).unwrap_or(4000);
    for caso in 0..casos {
        let mut r = Sorte(caso * 7919 + 1);
        let mut b = bom.clone();
        for _ in 0..1 + r.ate(3) {
            // Os últimos commits são os que o banco lê.
            let (c, nos) = &commits[commits.len() - 1 - r.ate(1 + r.0 as usize % 60)];
            let fim = nos.last().map_or(c + 128, |n| n.0 + n.1);
            match r.ate(10) {
                0 => {
                    // Cabeçalho do arquivo.
                    let h = r.ate(2) * 4096;
                    let i = h + 8 + r.ate(192);
                    b[i] = r.ate(256) as u8;
                    por_crc(&mut b, h, h + 200, h + 200);
                }
                1 => b[c + 4 + r.ate(68)] = r.ate(256) as u8,
                _ => {
                    let (n, t) = nos[r.ate(nos.len())];
                    for _ in 0..1 + r.ate(4) {
                        let i = n + r.ate(t);
                        b[i] = [0, 1, 0x7F, 0xFF, b[i] ^ 1, b[i].wrapping_add(1), r.ate(256) as u8][r.ate(7)];
                    }
                    if r.ate(12) == 0 {
                        b[n - 8 + r.ate(4)] = r.ate(256) as u8; // tamanho do nó
                    }
                    let t = u32_em(&b, n - 8).min(fim - n);
                    por_crc(&mut b, n, n + t, n - 4);
                }
            }
            por_crc(&mut b, c + 128, fim, c + 76);
            por_crc(&mut b, *c, c + 72, c + 72);
        }
        let x = Bytes(Arc::new(Mutex::new(b)));
        let t = Instant::now();
        let ok = catch_unwind(AssertUnwindSafe(|| match motor(&x, None).and_then(Banco::com_motor) {
            Ok(mut b) => {
                usar(&mut b);
                true
            }
            Err(_) => false,
        }));
        match ok {
            Ok(true) => abriu += 1,
            Ok(false) => recusou += 1,
            Err(_) => panic!("caso {caso}: {}", ONDE.lock().unwrap()),
        }
        if t.elapsed() > Duration::from_secs(20) {
            panic!("caso {caso}: levou {:?}", t.elapsed());
        }
    }
    assert!(abriu > casos / 10 && recusou > 0, "{abriu} {recusou}");
}

/// Com senha, qualquer byte trocado aparece: ou dá erro, ou o banco volta a um
/// commit anterior íntegro. Dado errado, nunca.
#[test]
fn cifrado_acusa_adulteracao() {
    let m = Bytes::default();
    let mut estados = vec![];
    {
        let mut b = Banco::com_motor(motor(&m, Some("s")).unwrap()).unwrap();
        encher(&mut b);
        for n in 0..=b.commit() {
            if let Ok(r) = b.executar(&format!("SELECT * FROM sensor AS OF COMMIT {n}"), &Params::default()) {
                estados.push(r.linhas);
            }
        }
    }
    let bom = m.0.lock().unwrap().clone();
    assert!(!bom.windows(6).any(|w| w == b"sensor"));
    let (mut r, mut erros) = (Sorte(99), 0);
    for caso in 0..3000 {
        let mut b = bom.clone();
        // Metade no fim do arquivo, onde está a versão atual.
        let i = if caso % 4 < 2 { b.len() - 1 - r.ate(60 * 4096) } else { r.ate(b.len()) };
        b[i] ^= 1 << r.ate(8);
        if caso % 2 == 0 {
            // Com a soma refeita, para chegar à autenticação.
            for (c, nos) in mapa(&bom) {
                let fim = nos.last().map_or(c + 128, |n| n.0 + n.1);
                if (c..fim).contains(&i) {
                    nos.iter().for_each(|(n, t)| por_crc(&mut b, *n, n + t, n - 4));
                    por_crc(&mut b, c + 128, fim, c + 76);
                    por_crc(&mut b, c, c + 72, c + 72);
                }
            }
        }
        let lido = motor(&Bytes(Arc::new(Mutex::new(b))), Some("s")).and_then(Banco::com_motor);
        match lido.and_then(|mut b| b.executar("SELECT * FROM sensor", &Params::default())) {
            Ok(r) => assert!(estados.contains(&r.linhas), "byte {i}"),
            Err(_) => erros += 1,
        }
    }
    assert!(erros > 30, "só {erros} erros");
}

/// Trocar dois registros cifrados de lugar também é adulteração.
#[test]
fn cifrado_prende_cada_no_ao_lugar() {
    let m = Bytes::default();
    encher(&mut Banco::com_motor(motor(&m, Some("s")).unwrap()).unwrap());
    let mut b = m.0.lock().unwrap().clone();
    let (c, nos) = mapa(&b).pop().unwrap();
    let (_, antes) = mapa(&b).into_iter().rev().nth(3).unwrap();
    let (x, y) = (nos[nos.len() - 1], antes.iter().copied().find(|n| n.1 == nos[nos.len() - 1].1));
    let Some(y) = y else { return };
    let velho = b[y.0 - 8..y.0 + y.1].to_vec();
    b[x.0 - 8..x.0 + x.1].copy_from_slice(&velho);
    por_crc(&mut b, c + 128, x.0 + x.1, c + 76);
    let r = motor(&Bytes(Arc::new(Mutex::new(b))), Some("s")).and_then(Banco::com_motor);
    assert!(r.and_then(|mut b| b.verificar()).is_err());
}

fn pasta(nome: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("umbu-seg-{nome}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir(&p).unwrap();
    p
}
fn um(b: &mut Banco, q: &str) -> String {
    b.executar(q, &Params::default()).unwrap().linhas.iter().map(|l| l.iter().map(Valor::texto).collect::<Vec<_>>().join("|")).collect::<Vec<_>>().join("/")
}

#[test]
fn bancos_das_versoes_anteriores() {
    versao_velha("v1", include_bytes!("versao1.umbu"), 1);
    versao_velha("v2", include_bytes!("versao2.umbu"), 3);
}

fn versao_velha(nome: &str, bytes: &[u8], depois: u8) {
    let p = pasta(nome);
    let a = p.join("velho.umbu");
    std::fs::write(&a, bytes).unwrap();
    {
        let mut b = Banco::abrir(&a).unwrap();
        b.verificar().unwrap();
        assert_eq!(um(&mut b, "SELECT s.nome, a.peso, d.v FROM (s:sensor)-[a:liga]->(d:sensor)"), "sala|7|9.0");
        b.script("CREATE TABLE nova (x INT REFERENCES sensor(id)); INSERT INTO nova VALUES (1); COMPACT; INSERT INTO nova VALUES (2)").unwrap();
        b.copiar(&p.join("com senha.umbu"), SenhaCopia::Nova("s")).unwrap();
    }
    let mut b = Banco::abrir(&a).unwrap();
    assert_eq!(um(&mut b, "SELECT count(*), max(x) FROM nova"), "2|2");
    assert!(matches!(Banco::abrir(p.join("com senha.umbu")), Err(Erro::Senha(_))));
    drop(b);
    // Compactar leva o formato 2 ao 3.
    assert_eq!(std::fs::read(&a).unwrap()[4], depois);
    std::fs::remove_dir_all(&p).unwrap();
}

/// Uma troca de senha interrompida deixa a senha antiga ou a nova, nunca nenhuma.
#[test]
fn troca_de_senha_interrompida() {
    let m = Bytes::default();
    encher(&mut Banco::com_motor(motor(&m, Some("velha")).unwrap()).unwrap());
    let antes = m.0.lock().unwrap().clone();
    motor(&m, Some("velha")).unwrap().trocar_senha("nova").unwrap();
    let depois = m.0.lock().unwrap().clone();
    let blocos = [0..4096, 4096..8192];
    assert!(blocos.iter().all(|r| antes[r.clone()] != depois[r.clone()]));
    let abre = |b: &[u8], s: &str| motor(&Bytes(Arc::new(Mutex::new(b.to_vec()))), Some(s)).and_then(Banco::com_motor).and_then(|mut b| b.verificar());
    for (i, r) in blocos.iter().enumerate() {
        let mut b = antes.clone();
        b[r.clone()].copy_from_slice(&depois[r.clone()]);
        assert!(abre(&b, "velha").is_ok() && abre(&b, "nova").is_ok(), "{i}");
        b[r.start + 50] ^= 1; // bloco gravado pela metade
        assert!(abre(&b, "velha").is_ok());
    }
    assert!(abre(&depois, "velha").is_err() && abre(&depois, "nova").is_ok());
}

#[test]
fn documento_fundo_e_recusado() {
    let mut b = Banco::em_memoria().unwrap();
    b.script("CREATE TABLE t (d DOC)").unwrap();
    for n in [40, 120, 5000] {
        let d = format!("INSERT INTO t VALUES ({}{})", "[".repeat(n), "]".repeat(n));
        assert_eq!(b.script(&d).is_ok(), n <= 40, "{n}");
    }
    for _ in 0..30 {
        let _ = b.script("UPDATE t SET d = [[[[[[[[[[d]]]]]]]]]]");
    }
    b.verificar().unwrap();
    assert_eq!(um(&mut b, "SELECT count(*) FROM t WHERE d IS NOT NULL"), "1");
}
