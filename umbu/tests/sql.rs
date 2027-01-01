use umbu::{Banco, Erro, Params, Valor};

fn novo() -> Banco {
    let mut b = Banco::em_memoria().unwrap();
    b.script(
        "CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT NOT NULL, config DOC);
         CREATE TABLE motor (id INT PRIMARY KEY, nome TEXT);
         CREATE EDGE alimenta FROM sensor TO motor (vazao REAL);
         CREATE INDEX sensor_ativo ON sensor (config.ativo);
         INSERT INTO sensor VALUES (1, 'temperatura', {ativo: true, limite: 80, tags: ['a', 'b']});
         INSERT INTO sensor VALUES (2, 'pressão', {ativo: false, limite: 10});
         INSERT INTO sensor (id, nome) VALUES (3, 'Umidade');
         INSERT INTO motor VALUES (7, 'bomba'), (8, 'exaustor');
         INSERT EDGE alimenta FROM 1 TO 7 VALUES (2.5);
         INSERT EDGE alimenta FROM 2 TO 7 VALUES (1);
         INSERT EDGE alimenta FROM 1 TO 8;",
    )
    .unwrap();
    b
}

/// Resultado como texto: colunas separadas por `|`, linhas por `/`.
fn q(b: &mut Banco, sql: &str) -> String {
    qp(b, sql, vec![])
}
fn qp(b: &mut Banco, sql: &str, p: Vec<Valor>) -> String {
    match b.executar(sql, &Params::from(p)) {
        Ok(r) => r.linhas.iter().map(|l| l.iter().map(Valor::texto).collect::<Vec<_>>().join("|")).collect::<Vec<_>>().join("/"),
        Err(e) => format!("ERRO {e}"),
    }
}
fn falha(b: &mut Banco, sql: &str) -> String {
    b.executar(sql, &Params::default()).expect_err(sql).to_string()
}

#[test]
fn consulta_do_documento() {
    let mut b = novo();
    let c = "SELECT s.nome, s.config.limite, a.vazao, m.nome FROM (s:sensor)-[a:alimenta]->(m:motor) WHERE s.config.ativo = true";
    assert_eq!(q(&mut b, c), "temperatura|80|2.5|bomba/temperatura|80|NULL|exaustor");
    let n = b.historico(1).unwrap()[0].0;
    b.script("UPDATE sensor SET config.limite = 99 WHERE id = 1").unwrap();
    assert_eq!(q(&mut b, &format!("{c} AS OF COMMIT {n}")), "temperatura|80|2.5|bomba/temperatura|80|NULL|exaustor");
    assert!(q(&mut b, c).starts_with("temperatura|99"));
    assert_eq!(q(&mut b, "SELECT count(*) FROM sensor AS OF '2999-01-01'"), "3");
    assert!(falha(&mut b, "SELECT 1 FROM sensor AS OF COMMIT 9999").contains("não existe"));
    assert!(falha(&mut b, "SELECT 1 FROM sensor AS OF '1999-01-01 10:00'").contains("histórico"));
}

#[test]
fn documentos() {
    let mut b = novo();
    assert_eq!(q(&mut b, "SELECT config.tags[1], config.nada.fundo FROM sensor WHERE id = 1"), "b|NULL");
    assert_eq!(q(&mut b, "SELECT id FROM sensor WHERE config.limite > 20"), "1");
    b.script("UPDATE sensor SET config.local.sala = 'B2', config.tags[2] = 'c' WHERE id = 1; UPDATE sensor SET config.x = 1 WHERE id = 3").unwrap();
    assert_eq!(q(&mut b, "SELECT config FROM sensor WHERE id <> 2"), r#"{"ativo":true,"limite":80,"tags":["a","b","c"],"local":{"sala":"B2"}}/{"x":1}"#);
    assert_eq!(qp(&mut b, "SELECT {a: ?, 'b c': [1, null]}", vec![Valor::Int(5)]), r#"{"a":5,"b c":[1,null]}"#);
    assert!(falha(&mut b, "UPDATE sensor SET nome.x = 1").contains("não é DOC"));
    assert!(falha(&mut b, "INSERT INTO sensor VALUES (9, 'x', 'isto não é json')").contains("DOC"));
}

#[test]
fn grafos() {
    let mut b = Banco::em_memoria().unwrap();
    b.script(
        "CREATE TABLE no (id TEXT PRIMARY KEY); CREATE EDGE liga FROM no TO no;
         INSERT INTO no VALUES ('a'), ('b'), ('c'), ('d');
         INSERT EDGE liga FROM 'a' TO 'b'; INSERT EDGE liga FROM 'b' TO 'c'; INSERT EDGE liga FROM 'c' TO 'a';
         INSERT EDGE liga FROM 'c' TO 'd'; INSERT EDGE liga FROM 'd' TO 'd'; INSERT EDGE liga FROM 'a' TO 'b';",
    )
    .unwrap();
    assert_eq!(q(&mut b, "SELECT y.id FROM (x:no)-[:liga]->(y:no) WHERE x.id = 'a'"), "b/b");
    assert_eq!(q(&mut b, "SELECT DISTINCT y.id FROM (x)-[:liga]->{1,3}(y) WHERE x.id = 'a' ORDER BY 1"), "a/b/c/d");
    assert_eq!(q(&mut b, "SELECT x.id FROM (x)-[:liga]->(y) WHERE y.id = 'd' ORDER BY x.id"), "c/d");
    assert_eq!(q(&mut b, "SELECT x.id FROM (y)<-[:liga]-(x) WHERE y.id = 'd' ORDER BY x.id"), "c/d");
    assert_eq!(q(&mut b, "SELECT x.id, z.id FROM (x)-[:liga]->(y)-[:liga]->(z) WHERE z.id = 'a'"), "b|a");
    // O laço d->d não se repete no mesmo caminho.
    assert_eq!(q(&mut b, "SELECT count(*) FROM (x)-[:liga]->{1,50}(y) WHERE x.id = 'd'"), "1");
    assert!(falha(&mut b, "DELETE FROM no WHERE id = 'd'").contains("DETACH"));
    b.script("DETACH DELETE FROM no WHERE id = 'd'").unwrap();
    assert_eq!(q(&mut b, "SELECT origem, destino FROM liga"), "a|b/a|b/b|c/c|a");
    b.script("DELETE EDGE liga FROM 'a' TO 'b'").unwrap();
    assert_eq!(q(&mut b, "SELECT count(*) FROM liga"), "2");
    assert!(falha(&mut b, "INSERT EDGE liga FROM 'a' TO 'zzz'").contains("não tem a linha"));
    assert!(falha(&mut b, "DROP TABLE no").contains("aresta"));
    b.verificar().unwrap();
    b.script("DROP EDGE liga; DROP TABLE no").unwrap();
    assert_eq!(b.verificar().unwrap(), 1);
}

#[test]
fn arestas_como_tabela() {
    let mut b = novo();
    assert_eq!(q(&mut b, "SELECT destino, vazao FROM alimenta WHERE origem = 1"), "7|2.5/8|NULL");
    assert_eq!(q(&mut b, "SELECT origem, vazao FROM alimenta WHERE destino = 7"), "1|2.5/2|1.0");
    b.script("UPDATE alimenta SET vazao = vazao * 2 WHERE destino = 7; DELETE FROM alimenta WHERE vazao IS NULL").unwrap();
    assert_eq!(q(&mut b, "SELECT origem, destino, vazao FROM alimenta"), "1|7|5.0/2|7|2.0");
    b.verificar().unwrap();
}

#[test]
fn juncoes_e_grupos() {
    let mut b = Banco::em_memoria().unwrap();
    b.script(
        "CREATE TABLE orgao (id INTEGER PRIMARY KEY, sigla TEXT UNIQUE);
         CREATE TABLE contrato (id INTEGER PRIMARY KEY, orgao INT, valor REAL, obs VARCHAR(50));
         INSERT INTO orgao (sigla) VALUES ('AAA'), ('BBB'), ('CCC');
         INSERT INTO contrato (orgao, valor) VALUES (1, 10), (1, 30.5), (2, 5), (NULL, 1);",
    )
    .unwrap();
    assert_eq!(q(&mut b, "SELECT o.sigla, c.valor FROM contrato c JOIN orgao o ON o.id = c.orgao ORDER BY c.valor DESC"), "AAA|30.5/AAA|10.0/BBB|5.0");
    assert_eq!(
        q(&mut b, "SELECT o.sigla, count(c.id) AS n, sum(c.valor) total FROM orgao o LEFT JOIN contrato c ON c.orgao = o.id GROUP BY o.sigla ORDER BY n DESC, sigla"),
        "AAA|2|40.5/BBB|1|5.0/CCC|0|NULL"
    );
    assert_eq!(q(&mut b, "SELECT o.sigla FROM orgao o LEFT JOIN contrato c ON c.orgao = o.id WHERE c.id IS NULL"), "CCC");
    assert_eq!(q(&mut b, "SELECT orgao, count(*) n FROM contrato GROUP BY orgao HAVING n > 1"), "1|2");
    assert_eq!(q(&mut b, "SELECT max(valor) - min(valor), avg(valor), count(DISTINCT orgao) FROM contrato"), "29.5|11.625|2");
    assert_eq!(q(&mut b, "SELECT count(*), sum(valor) FROM contrato WHERE id > 99"), "0|NULL");
    assert_eq!(q(&mut b, "SELECT sigla FROM orgao WHERE id IN (SELECT orgao FROM contrato WHERE valor > 20)"), "AAA");
    assert_eq!(q(&mut b, "SELECT id FROM contrato WHERE valor = (SELECT max(valor) FROM contrato)"), "2");
    assert_eq!(q(&mut b, "SELECT t.s FROM (SELECT orgao, sum(valor) s FROM contrato GROUP BY orgao) t WHERE t.orgao = 1"), "40.5");
    assert_eq!(q(&mut b, "SELECT id FROM contrato ORDER BY id DESC LIMIT 2 OFFSET 1"), "3/2");
    assert_eq!(q(&mut b, "SELECT id FROM contrato ORDER BY orgao, valor DESC"), "4/2/1/3");
    assert_eq!(q(&mut b, "SELECT CASE WHEN valor > 9 THEN 'alto' ELSE 'baixo' END AS faixa, count(*) FROM contrato GROUP BY faixa ORDER BY 1"), "alto|2/baixo|2");
    assert!(falha(&mut b, "INSERT INTO orgao (sigla) VALUES ('AAA')").contains("repetido"));
    assert!(falha(&mut b, "SELECT id FROM contrato, orgao").contains("mais de uma"));
    b.script("INSERT OR IGNORE INTO orgao (sigla) VALUES ('AAA'), ('DDD'); INSERT OR REPLACE INTO orgao VALUES (1, 'ZZZ')").unwrap();
    assert_eq!(q(&mut b, "SELECT id, sigla FROM orgao"), "1|ZZZ/2|BBB/3|CCC/4|DDD");
    b.verificar().unwrap();
}

#[test]
fn tres_valores_e_funcoes() {
    let mut b = novo();
    assert_eq!(q(&mut b, "SELECT NULL = NULL, NOT NULL, NULL OR true, NULL AND false, 1 IN (2, NULL), 1 NOT IN (2)"), "NULL|NULL|true|false|NULL|true");
    assert_eq!(q(&mut b, "SELECT 7 / 2, 7 / 2.0, 1 / 0, 7 % 4, 2 + 3 * 4, -(-3), 'a' || 1, 9223372036854775807"), "3|3.5|NULL|3|14|3|a1|9223372036854775807");
    assert!(falha(&mut b, "SELECT 9223372036854775807 + 1").contains("não cabe"));
    assert_eq!(q(&mut b, "SELECT upper('ação'), length('ação'), substr('abcdef', 2, 3), substr('abcdef', -2), replace('a-b', '-', '+'), round(2.345, 1)"), "AÇÃO|4|bcd|ef|a+b|2.3");
    assert_eq!(q(&mut b, "SELECT nome FROM sensor WHERE nome LIKE '%UMI%' OR nome LIKE 'press_o'"), "pressão/Umidade");
    assert_eq!(q(&mut b, "SELECT id FROM sensor WHERE id BETWEEN 2 AND 9 AND id NOT BETWEEN 3 AND 4"), "2");
    assert_eq!(q(&mut b, "SELECT CAST('12' AS INT) + 1, CAST(2.9 AS INT), coalesce(NULL, 'x'), x'00ff'"), "13|2|x|x'00ff'");
    assert_eq!(q(&mut b, "SELECT 1 -- comentário\n WHERE 1 = 1 /* outro */"), "1");
    assert_eq!(q(&mut b, "SELECT 1 WHERE 1 = 2"), "");
    assert_eq!(q(&mut b, "SELECT 'it''s', \"nome\" FROM sensor LIMIT 1"), "it's|temperatura");
}

#[test]
fn transacoes() {
    let mut b = novo();
    b.script("BEGIN; INSERT INTO motor VALUES (9, 'x'); CREATE TABLE t (a INT); ROLLBACK").unwrap();
    assert_eq!(q(&mut b, "SELECT count(*) FROM motor"), "2");
    assert!(falha(&mut b, "SELECT * FROM t").contains("não existe"));
    b.script("BEGIN; INSERT INTO motor VALUES (9, 'x')").unwrap();
    // O comando que falha some sozinho; o resto da transação continua.
    assert!(falha(&mut b, "INSERT INTO motor VALUES (10, 'y'), (7, 'repetido')").contains("já existe"));
    assert_eq!(q(&mut b, "SELECT count(*) FROM motor"), "3");
    b.script("COMMIT").unwrap();
    assert_eq!(q(&mut b, "SELECT id FROM motor"), "7/8/9");
    assert!(falha(&mut b, "COMMIT").contains("não há transação"));
}

#[test]
fn regras() {
    let mut b = novo();
    assert!(falha(&mut b, "INSERT INTO sensor (id) VALUES (5)").contains("não pode ser nulo"));
    assert!(falha(&mut b, "INSERT INTO sensor VALUES ('x', 'y', NULL)").contains("não aceita TEXT"));
    assert!(falha(&mut b, "UPDATE sensor SET id = 50 WHERE id = 1").contains("arestas"));
    b.script("UPDATE motor SET id = id + 100 WHERE id = 99; CREATE TABLE p (id INT PRIMARY KEY, n INT UNIQUE); INSERT INTO p VALUES (1, 1), (2, 2), (3, 3)").unwrap();
    b.script("UPDATE p SET id = id + 1, n = n + 1").unwrap();
    assert_eq!(q(&mut b, "SELECT id, n FROM p WHERE n >= 3"), "3|3/4|4");
    assert!(falha(&mut b, "UPDATE p SET n = 7").contains("repetido"));
    assert_eq!(q(&mut b, "SELECT n FROM p"), "2/3/4");
    b.script("CREATE TABLE d (a INT, b TEXT DEFAULT 'oi', c DATETIME DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (a, b)); INSERT INTO d (a) VALUES (1)").unwrap();
    assert!(falha(&mut b, "INSERT INTO d (a) VALUES (1)").contains("repetido"));
    assert_eq!(q(&mut b, "SELECT a, b, length(c), rowid FROM d"), "1|oi|19|1");
    b.script("ALTER TABLE d ADD COLUMN e INT NOT NULL DEFAULT 5; ALTER TABLE d ADD f TEXT").unwrap();
    assert_eq!(q(&mut b, "SELECT e, f FROM d WHERE e = 5"), "5|NULL");
    b.verificar().unwrap();
}

#[test]
fn erros_ajudam() {
    let mut b = novo();
    assert!(falha(&mut b, "SELEC 1").contains("SELEC"));
    assert!(falha(&mut b, "SELECT nome\nFROM sensor WHERE").contains("linha 2"));
    assert!(falha(&mut b, "SELECT cor FROM sensor").contains("cor não existe"));
    assert!(falha(&mut b, "SELECT 1 FROM (s:sensor)-[alimenta]->(m)").contains("dois-pontos"));
    assert!(falha(&mut b, "CREATE TABLE x (a INT GENERATED ALWAYS AS (1))").contains("calculada"));
    assert!(matches!(b.executar("SELECT ?", &Params::default()), Err(Erro::Sql(m)) if m.contains("parâmetro 1")));
    // Entradas hostis não podem derrubar o programa.
    for s in ["(", "SELECT ((((", "'", "SELECT 'é", "x'", "SELECT 1e999", "{", "SELECT a[99999999999999999999]", "/*", "SELECT -", "é", "$", "SELECT 1;;;;"] {
        let _ = b.executar(s, &Params::default());
    }
    let _ = b.executar(&format!("SELECT {}1", "(".repeat(100_000)), &Params::default());
    let _ = b.executar(&format!("SELECT {}1", "-".repeat(100_001)), &Params::default());
    let _ = b.executar(&format!("SELECT {}1", "NOT ".repeat(100_000)), &Params::default());
}

#[test]
fn usa_os_indices() {
    let mut b = novo();
    let plano = |b: &mut Banco, s: &str| q(b, &format!("EXPLAIN {s}"));
    assert_eq!(plano(&mut b, "SELECT * FROM sensor WHERE id = 1"), "busca em sensor pela chave");
    assert_eq!(plano(&mut b, "SELECT * FROM sensor WHERE config.ativo = true"), "busca em sensor pelo índice sensor_ativo");
    assert_eq!(plano(&mut b, "SELECT * FROM sensor ORDER BY id DESC"), "lê sensor inteira");
    assert_eq!(plano(&mut b, "SELECT s.id FROM (s:sensor)-[:alimenta]->(m:motor) WHERE m.id = 7"), "busca em motor (m) pela chave/segue a aresta alimenta até sensor (s)");
}

/// Cada consulta dá o mesmo resultado com e sem índice.
#[test]
fn indice_nao_muda_resultado() {
    let (mut a, mut b) = (Banco::em_memoria().unwrap(), Banco::em_memoria().unwrap());
    let mut x = 99u64;
    let mut sorte = |n: u64| {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (x >> 33) % n
    };
    for b in [&mut a, &mut b] {
        b.script("CREATE TABLE t (id INT PRIMARY KEY, n INT, r REAL, s TEXT, d DOC)").unwrap();
    }
    b.script("CREATE INDEX i1 ON t (n); CREATE INDEX i2 ON t (s, n); CREATE INDEX i3 ON t (d.k); CREATE INDEX i4 ON t (r)").unwrap();
    for i in 0..1500u64 {
        let c = match sorte(10) {
            0 => format!("DELETE FROM t WHERE id = {}", sorte(300)),
            1 => format!("UPDATE t SET n = {}, d.k = {} WHERE s = 's{}'", sorte(20), sorte(5), sorte(8)),
            _ => {
                let n = if sorte(8) == 0 { "NULL".into() } else { (sorte(40) as i64 - 20).to_string() };
                let k = ["1", "1.5", "'a'", "null", "true"][sorte(5) as usize];
                format!("INSERT OR REPLACE INTO t VALUES ({}, {n}, {}.5, 's{}', {{k: {k}}})", sorte(300), sorte(30), sorte(8))
            }
        };
        a.script(&c).unwrap();
        b.script(&c).unwrap();
        if i % 5 == 0 {
            let (n, m, s) = (sorte(40) as i64 - 20, sorte(40) as i64 - 20, sorte(8));
            for w in [
                format!("n = {n}"), format!("n > {n}"), format!("n BETWEEN {n} AND {m}"), format!("n <= {n}.5"), format!("s = 's{s}' AND n = {n}"),
                format!("s = 's{s}' AND n < {n}"), format!("s IN ('s{s}', 's1') AND n IN ({n}, {m}, 3)"), "d.k = 1".into(), "d.k > 0".into(), "d.k = 'a'".into(),
                "n IS NULL".into(), format!("r >= {n}"), format!("id > {n} AND id < {m}0"), "n > 'a'".into(), format!("n = {n} OR s = 's{s}'"),
            ] {
                let c = format!("SELECT id, n, r, s, d FROM t WHERE {w} ORDER BY id");
                assert_eq!(q(&mut a, &c), q(&mut b, &c), "{w}");
            }
        }
    }
    a.verificar().unwrap();
    b.verificar().unwrap();
}

#[test]
fn arquivo_trava_e_reabre() {
    let p = std::env::temp_dir().join(format!("umbu-teste-{}.umbu", std::process::id()));
    let _ = std::fs::remove_file(&p);
    {
        let mut b = Banco::abrir(&p).unwrap();
        b.script("CREATE TABLE t (id INT PRIMARY KEY, x TEXT)").unwrap();
        for i in 0..700 {
            b.script(&format!("INSERT INTO t (x) VALUES ('linha {i}')")).unwrap();
        }
        // Outra conexão do mesmo programa enxerga o que foi confirmado.
        let mut c = Banco::abrir(&p).unwrap();
        assert_eq!(q(&mut c, "SELECT count(*) FROM t"), "700");
    }
    let antes = std::fs::metadata(&p).unwrap().len();
    {
        let mut b = Banco::abrir(&p).unwrap();
        assert!(b.avisos().is_empty(), "{:?}", b.avisos());
        assert_eq!(q(&mut b, "SELECT count(*), max(id) FROM t"), "700|700");
        assert_eq!(b.historico(5000).unwrap().len(), 701);
        b.script("COMPACT").unwrap();
        b.verificar().unwrap();
    }
    assert!(std::fs::metadata(&p).unwrap().len() < antes / 20);
    let mut b = Banco::abrir(&p).unwrap();
    assert_eq!(q(&mut b, "SELECT x FROM t WHERE id = 700"), "linha 699");
    drop(b);
    std::fs::write(&p, "isto é um arquivo qualquer, não um banco").unwrap();
    assert!(matches!(Banco::abrir(&p), Err(Erro::Corrompido(_))));
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "isto é um arquivo qualquer, não um banco");
    std::fs::remove_file(&p).unwrap();
}

/// A numeração automática continua do maior número, com ou sem linhas numeradas no meio.
#[test]
fn numeracao_no_lote() {
    let mut b = Banco::em_memoria().unwrap();
    b.script("CREATE TABLE t (id INT PRIMARY KEY, x TEXT UNIQUE); CREATE TABLE s (x TEXT)").unwrap();
    b.script("INSERT INTO t VALUES (NULL, 'a'), (10, 'b'), (NULL, 'c'), (5, 'd'), (NULL, 'e'), (-3, 'f'), (NULL, 'g')").unwrap();
    assert_eq!(q(&mut b, "SELECT id FROM t"), "-3/1/5/10/11/12/13");
    b.script("INSERT OR IGNORE INTO t (x) VALUES ('a'), ('h'), ('a'), ('i')").unwrap();
    assert_eq!(q(&mut b, "SELECT id FROM t WHERE x IN ('h', 'i')"), "14/15");
    b.script("INSERT INTO s VALUES ('1'), ('2'), ('3')").unwrap();
    assert_eq!(q(&mut b, "SELECT count(*) FROM s"), "3");
}
