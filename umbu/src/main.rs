//! Terminal do Umbu.

use serde_json::{json, Map, Value as Json};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::time::Instant;
use umbu::{Banco, Erro, Opcoes, Params, Resultado, SenhaCopia, Valor};

const USO: &str = "\
Umbu: banco de dados embarcado com SQL, documentos e grafos

Uso:
  umbu banco.umbu                 abre o terminal
  umbu banco.umbu \"SELECT ...\"    executa e sai
  umbu banco.umbu < comandos.sql  executa um arquivo

Opções:
  --senha        pede a senha do banco; em um banco novo, cria com senha
  --so-leitura   abre sem permitir mudanças
  --json         resultado em JSON, uma linha por registro
  --csv          resultado em CSV
  --versao       mostra a versão
  --ajuda        mostra este texto

Em programas, a senha pode vir da variável de ambiente UMBU_SENHA. Ela não é
aceita como argumento, porque ficaria visível na lista de processos.";

const AJUDA: &str = "\
Termine cada comando com ponto e vírgula.

  .tabelas                      tabelas, arestas e número de registros
  .esquema                      comandos que criam a estrutura
  .historico                    últimos commits, para usar com AS OF COMMIT
  .verificar                    confere o arquivo inteiro
  .compactar                    devolve espaço ao disco e descarta o histórico
  .copiar copia.umbu            cópia de segurança, com a mesma senha
  .copiar copia.umbu com-senha  cópia com senha nova
  .copiar copia.umbu sem-senha  cópia sem senha
  .senha                        troca a senha
  .modo tabela|json|csv         forma do resultado
  .ler comandos.sql             executa um arquivo
  .importar dados.csv tabela    carrega um CSV com cabeçalho
  .sair                         fecha o banco

Exemplo:
  CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT, config DOC);
  INSERT INTO sensor (nome, config) VALUES ('sala', {ativo: true});
  SELECT nome FROM sensor WHERE config.ativo = true;";

#[derive(Clone, Copy, PartialEq)]
enum Modo {
    Tabela,
    Json,
    Csv,
}

fn curto(v: &Valor) -> String {
    let t = v.texto().replace(['\n', '\r', '\t'], " ");
    if t.chars().count() > 60 { t.chars().take(59).collect::<String>() + "…" } else { t }
}

fn campo_csv(v: &Valor) -> String {
    let t = if v.nulo() { String::new() } else { v.texto() };
    if t.contains([',', '"', '\n', '\r', ';']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t }
}

fn mostrar(r: &Resultado, modo: Modo, s: &mut dyn Write) -> io::Result<()> {
    if r.colunas.is_empty() {
        return Ok(());
    }
    match modo {
        Modo::Json => {
            for l in &r.linhas {
                let m: Map<String, Json> = r.colunas.iter().cloned().zip(l.iter().map(Valor::para_json)).collect();
                writeln!(s, "{}", Json::Object(m))?;
            }
        }
        Modo::Csv => {
            let cab: Vec<_> = r.colunas.iter().map(|c| campo_csv(&Valor::Texto(c.clone()))).collect();
            writeln!(s, "{}", cab.join(","))?;
            for l in &r.linhas {
                writeln!(s, "{}", l.iter().map(campo_csv).collect::<Vec<_>>().join(","))?;
            }
        }
        Modo::Tabela => {
            let linhas: Vec<Vec<String>> = r.linhas.iter().map(|l| l.iter().map(curto).collect()).collect();
            let larg = |t: &str| t.chars().count();
            let mut w: Vec<usize> = r.colunas.iter().map(|c| larg(c)).collect();
            for l in &linhas {
                for (w, t) in w.iter_mut().zip(l) {
                    *w = (*w).max(larg(t));
                }
            }
            let linha = |s: &mut dyn Write, c: &[String], num: &[bool]| {
                let v: Vec<String> = c
                    .iter()
                    .zip(&w)
                    .zip(num)
                    .map(|((t, w), n)| {
                        let sobra = " ".repeat(w - larg(t));
                        if *n { sobra + t } else { format!("{t}{sobra}") }
                    })
                    .collect();
                writeln!(s, "{}", v.join("  ").trim_end())
            };
            linha(s, &r.colunas, &vec![false; w.len()])?;
            writeln!(s, "{}", w.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("  "))?;
            for (l, v) in linhas.iter().zip(&r.linhas) {
                let num: Vec<bool> = v.iter().map(|v| matches!(v, Valor::Int(_) | Valor::Real(_))).collect();
                linha(s, l, &num)?;
            }
        }
    }
    Ok(())
}

/// Lê CSV com aspas. O separador é o que mais aparece no cabeçalho: vírgula, ponto e vírgula ou tab.
fn ler_csv(t: &str) -> Vec<Vec<String>> {
    let t = t.trim_start_matches('\u{feff}');
    let cab = t.lines().next().unwrap_or("");
    let sep = [',', ';', '\t'].into_iter().max_by_key(|s| cab.matches(*s).count()).unwrap();
    let (mut v, mut l, mut c, mut aspas) = (vec![], vec![], String::new(), false);
    let mut it = t.chars().peekable();
    while let Some(x) = it.next() {
        match x {
            '"' if aspas && it.peek() == Some(&'"') => {
                it.next();
                c.push('"');
            }
            '"' if aspas || c.is_empty() => aspas = !aspas,
            x if x == sep && !aspas => l.push(std::mem::take(&mut c)),
            '\r' if !aspas && it.peek() == Some(&'\n') => {}
            '\n' if !aspas => {
                l.push(std::mem::take(&mut c));
                v.push(std::mem::take(&mut l));
            }
            x => c.push(x),
        }
    }
    if !c.is_empty() || !l.is_empty() {
        l.push(c);
        v.push(l);
    }
    v.retain(|l| l.len() > 1 || !l[0].is_empty());
    v
}

fn aspas(n: &str) -> String {
    format!("\"{}\"", n.replace('"', "\"\""))
}

fn importar(b: &mut Banco, arquivo: &str, tabela: &str) -> Result<usize, String> {
    let bytes = std::fs::read(arquivo).map_err(|e| format!("{arquivo}: {e}"))?;
    let t = String::from_utf8(bytes).map_err(|_| format!("{arquivo} não está em UTF-8; no Excel, salve como \"CSV UTF-8\""))?;
    let mut l = ler_csv(&t).into_iter();
    let cab = l.next().ok_or("o arquivo está vazio")?;
    let linhas: Vec<_> = l.collect();
    if let Some(i) = linhas.iter().position(|l| l.len() != cab.len()) {
        return Err(format!("o registro {} tem {} campos, mas o cabeçalho tem {}", i + 1, linhas[i].len(), cab.len()));
    }
    let existente = b.catalogo().map_err(|e| e.to_string())?.tabelas.get(&tabela.to_lowercase()).cloned();
    // Número com zero à esquerda é código (CEP, CPF), não número.
    let codigo = |s: &str| s.len() > 1 && s.trim_start_matches('-').starts_with('0') && !s.contains('.');
    let tipos: Vec<&str> = match &existente {
        Some(t) => cab
            .iter()
            .map(|c| t.coluna(c.trim()).map(|i| t.colunas[i].tipo.nome()).ok_or(format!("{tabela} não tem a coluna {c}")))
            .collect::<Result<_, _>>()?,
        None => (0..cab.len())
            .map(|i| {
                let cheios: Vec<&str> = linhas.iter().map(|l| l[i].trim()).filter(|s| !s.is_empty()).collect();
                if cheios.is_empty() || cheios.iter().any(|s| codigo(s)) {
                    "TEXT"
                } else if cheios.iter().all(|s| s.parse::<i64>().is_ok()) {
                    "INT"
                } else if cheios.iter().all(|s| s.parse::<f64>().is_ok_and(f64::is_finite)) {
                    "REAL"
                } else {
                    "TEXT"
                }
            })
            .collect(),
    };
    let p = Params::default();
    b.executar("BEGIN", &p).map_err(|e| e.to_string())?;
    let r = (|| {
        if existente.is_none() {
            let c: Vec<_> = cab.iter().zip(&tipos).map(|(c, t)| format!("{} {t}", aspas(c.trim()))).collect();
            b.executar(&format!("CREATE TABLE {} ({})", aspas(tabela), c.join(", ")), &p)?;
        }
        let cols: Vec<_> = cab.iter().map(|c| aspas(c.trim())).collect();
        let sql = format!("INSERT INTO {} ({}) VALUES ({})", aspas(tabela), cols.join(", "), vec!["?"; cols.len()].join(", "));
        for l in &linhas {
            let v = l.iter().zip(&tipos).map(|(s, t)| match *t {
                _ if s.trim().is_empty() => Valor::Nulo,
                "INT" => s.trim().parse().map(Valor::Int).unwrap_or_else(|_| Valor::Texto(s.clone())),
                "REAL" => s.trim().parse().map(Valor::Real).unwrap_or_else(|_| Valor::Texto(s.clone())),
                "BOOL" => match s.trim().to_lowercase().as_str() {
                    "1" | "true" | "sim" => Valor::Bool(true),
                    "0" | "false" | "não" | "nao" => Valor::Bool(false),
                    _ => Valor::Texto(s.clone()),
                },
                _ => Valor::Texto(s.clone()),
            });
            b.executar(&sql, &v.collect::<Vec<_>>().into())?;
        }
        b.executar("COMMIT", &p)
    })();
    r.map(|_| linhas.len()).map_err(|e| {
        let _ = b.executar("ROLLBACK", &p);
        e.to_string()
    })
}

fn pedir(texto: &str) -> Result<String, String> {
    rpassword::prompt_password(texto).map_err(|e| format!("não foi possível ler a senha: {e}"))
}
fn senha_nova() -> Result<String, String> {
    if let Ok(s) = std::env::var("UMBU_SENHA_NOVA") {
        return Ok(s);
    }
    let a = pedir("Senha nova: ")?;
    if a != pedir("Repita a senha: ")? {
        return Err("as senhas não são iguais".into());
    }
    Ok(a)
}

struct Terminal {
    b: Banco,
    modo: Modo,
    interativo: bool,
}

impl Terminal {
    /// Executa os comandos de `sql` e mostra cada resultado. Para no primeiro erro.
    fn sql(&mut self, sql: &str) -> Result<(), String> {
        let mut l = umbu::sql::Leitor::novo(sql).map_err(|e| e.to_string())?;
        while let Some(c) = l.comando().map_err(|e| e.to_string())? {
            let t = Instant::now();
            let r = self.b.comando(c, &Params::default()).map_err(|e| e.to_string())?;
            let s = &mut io::stdout().lock();
            // Saída fechada (como em `| more` interrompido) não é erro do banco.
            let _ = mostrar(&r, self.modo, s);
            if self.interativo {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let n = if r.colunas.is_empty() { r.afetadas } else { r.linhas.len() as u64 };
                let que = if r.colunas.is_empty() { "alterado" } else { "registro" };
                let _ = writeln!(s, "({n} {que}{}, {ms:.1} ms)\n", if n == 1 { "" } else { "s" });
            }
        }
        Ok(())
    }

    /// Devolve `false` para sair.
    fn ponto(&mut self, l: &str) -> Result<bool, String> {
        let p: Vec<&str> = l.split_whitespace().collect();
        match p[0] {
            ".sair" | ".quit" | ".exit" => return Ok(false),
            ".ajuda" | ".help" => println!("{AJUDA}"),
            ".tabelas" | ".tables" => {
                let c = self.b.catalogo().map_err(|e| e.to_string())?;
                let nomes = c.tabelas.values().map(|t| (&t.nome, "tabela")).chain(c.arestas.values().map(|a| (&a.nome, "aresta")));
                let mut r = Resultado { colunas: ["nome", "tipo", "registros"].map(String::from).to_vec(), ..Default::default() };
                for (n, t) in nomes {
                    let q = self.b.executar(&format!("SELECT count(*) FROM {}", aspas(n)), &Params::default()).map_err(|e| e.to_string())?;
                    r.linhas.push(vec![Valor::Texto(n.clone()), Valor::Texto(t.into()), q.linhas[0][0].clone()]);
                }
                let _ = mostrar(&r, self.modo, &mut io::stdout().lock());
            }
            ".esquema" | ".schema" => self.b.esquema().map_err(|e| e.to_string())?.iter().for_each(|l| println!("{l}")),
            ".historico" | ".histórico" => {
                let h = self.b.historico(20).map_err(|e| e.to_string())?;
                let linhas = h.into_iter().map(|(n, d)| vec![Valor::Int(n as i64), Valor::Texto(d)]).collect();
                let r = Resultado { colunas: vec!["commit".into(), "data (UTC)".into()], linhas, ..Default::default() };
                let _ = mostrar(&r, self.modo, &mut io::stdout().lock());
            }
            ".verificar" => self.sql("CHECK")?,
            ".compactar" => self.sql("COMPACT")?,
            ".copiar" | ".backup" => {
                let resto = l[p[0].len()..].trim();
                let (destino, tipo) = match resto.rsplit_once(char::is_whitespace) {
                    Some((d, m @ ("com-senha" | "sem-senha"))) => (d, m),
                    _ => (resto, ""),
                };
                let destino = destino.trim().trim_matches('"');
                if destino.is_empty() {
                    return Err("use .copiar arquivo.umbu".into());
                }
                let nova = if tipo == "com-senha" { senha_nova()? } else { String::new() };
                let senha = match tipo {
                    "com-senha" => SenhaCopia::Nova(&nova),
                    "sem-senha" => SenhaCopia::Nenhuma,
                    _ => SenhaCopia::Mesma,
                };
                self.b.copiar(destino.as_ref(), senha).map_err(|e| e.to_string())?;
                println!("cópia gravada em {destino}");
            }
            ".senha" => {
                if !self.b.tem_senha() {
                    return Err("este banco não tem senha; use .copiar novo.umbu com-senha".into());
                }
                self.b.trocar_senha(&senha_nova()?).map_err(|e| e.to_string())?;
                println!("senha trocada");
            }
            ".modo" | ".mode" => {
                self.modo = match p.get(1) {
                    Some(&"tabela") => Modo::Tabela,
                    Some(&"json") => Modo::Json,
                    Some(&"csv") => Modo::Csv,
                    _ => return Err("use .modo tabela, .modo json ou .modo csv".into()),
                }
            }
            ".ler" | ".read" => {
                let a = l[p[0].len()..].trim().trim_matches('"');
                let t = std::fs::read_to_string(a).map_err(|e| format!("{a}: {e}"))?;
                self.sql(&t)?;
            }
            ".importar" | ".import" => {
                let resto = l[p[0].len()..].trim();
                let Some((a, t)) = resto.rsplit_once(char::is_whitespace) else { return Err("use .importar arquivo.csv tabela".into()) };
                let n = importar(&mut self.b, a.trim().trim_matches('"'), t)?;
                println!("{n} registros importados para {t}");
            }
            x => return Err(format!("{x} não existe; veja .ajuda")),
        }
        Ok(true)
    }

    fn conversar(&mut self) {
        println!("Umbu {}. Digite .ajuda para ajuda e .sair para sair.\n", env!("CARGO_PKG_VERSION"));
        let (mut junto, entrada) = (String::new(), io::stdin());
        loop {
            print!("{}", if junto.is_empty() { "umbu> " } else { " ...> " });
            let _ = io::stdout().flush();
            let mut l = String::new();
            match entrada.lock().read_line(&mut l) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    eprintln!("erro: {e}");
                    continue;
                }
            }
            if junto.is_empty() {
                let t = l.trim();
                if t.is_empty() {
                    continue;
                }
                if t.starts_with('.') {
                    match self.ponto(t) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(e) => eprintln!("erro: {e}\n"),
                    }
                    continue;
                }
            }
            junto.push_str(&l);
            if junto.trim_end().ends_with(';') {
                if let Err(e) = self.sql(&std::mem::take(&mut junto)) {
                    eprintln!("erro: {e}\n");
                }
            }
        }
        if self.b.em_transacao() {
            println!("A transação aberta foi desfeita.");
        }
    }
}

fn main() -> ExitCode {
    let (mut modo, mut soltos) = (Modo::Tabela, vec![]);
    let (mut o, mut com_senha) = (Opcoes { senha: std::env::var("UMBU_SENHA").ok(), ..Default::default() }, false);
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--json" => modo = Modo::Json,
            "--csv" => modo = Modo::Csv,
            "--senha" => com_senha = true,
            "--so-leitura" => o.so_leitura = true,
            "--versao" | "--version" | "-V" => {
                println!("umbu {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--ajuda" | "--help" | "-h" | "/?" => {
                println!("{USO}");
                return ExitCode::SUCCESS;
            }
            x if x.starts_with("--") && soltos.is_empty() => {
                eprintln!("erro: a opção {} não existe; veja --ajuda", x.split('=').next().unwrap());
                return ExitCode::FAILURE;
            }
            _ => soltos.push(a),
        }
    }
    let Some(arquivo) = soltos.first().cloned() else {
        println!("{USO}");
        if cfg!(windows) && io::stdin().is_terminal() {
            // Aberto com dois cliques: a janela sumiria antes da leitura.
            print!("\nNome do banco para abrir ou criar (Enter para sair): ");
            let _ = io::stdout().flush();
            let mut l = String::new();
            let _ = io::stdin().read_line(&mut l);
            if !l.trim().is_empty() {
                let n = l.trim().trim_matches('"');
                let n = if n.contains('.') { n.to_string() } else { format!("{n}.umbu") };
                return rodar(&n, modo, &[], o, com_senha);
            }
        }
        return ExitCode::SUCCESS;
    };
    rodar(&arquivo, modo, &soltos[1..], o, com_senha)
}

fn abrir(arquivo: &str, mut o: Opcoes, com_senha: bool) -> Result<Banco, String> {
    if arquivo == ":memory:" {
        return Banco::em_memoria().map_err(|e| e.to_string());
    }
    if com_senha && o.senha.is_none() {
        let novo = std::fs::metadata(arquivo).map_or(true, |m| m.len() == 0);
        o.senha = Some(if novo { senha_nova()? } else { pedir("Senha: ")? });
    }
    match Banco::abrir_com(arquivo, &o) {
        Err(Erro::Senha(_)) if o.senha.is_none() && io::stdin().is_terminal() => {
            o.senha = Some(pedir("Senha: ")?);
            Banco::abrir_com(arquivo, &o)
        }
        r => r,
    }
    .map_err(|e| e.to_string())
}

fn rodar(arquivo: &str, modo: Modo, comandos: &[String], o: Opcoes, com_senha: bool) -> ExitCode {
    let b = match abrir(arquivo, o, com_senha) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("erro: {e}");
            return ExitCode::FAILURE;
        }
    };
    for a in b.avisos() {
        eprintln!("aviso: {a}");
    }
    let interativo = comandos.is_empty() && io::stdin().is_terminal();
    let mut t = Terminal { b, modo, interativo };
    if interativo {
        t.conversar();
        return ExitCode::SUCCESS;
    }
    let r = if comandos.is_empty() {
        let mut s = vec![];
        io::stdin().read_to_end(&mut s).map_err(|e| e.to_string()).and_then(|_| {
            t.sql(&String::from_utf8(s).map_err(|_| "a entrada não está em UTF-8".to_string())?)
        })
    } else {
        comandos.iter().try_for_each(|c| if c.trim_start().starts_with('.') { t.ponto(c.trim()).map(|_| ()) } else { t.sql(c) })
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if modo == Modo::Json {
                println!("{}", json!({"erro": e}));
            }
            eprintln!("erro: {e}");
            ExitCode::FAILURE
        }
    }
}
