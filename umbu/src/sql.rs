//! Da linguagem para a árvore de sintaxe.

use crate::erro::{Erro, Res};
use crate::valor::{de_hex, Tipo, Valor};

#[derive(Clone, Debug, PartialEq)]
pub enum Passo {
    Campo(String),
    Item(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Ou,
    E,
    Igual,
    Difere,
    Menor,
    MenorIgual,
    Maior,
    MaiorIgual,
    Soma,
    Subtrai,
    Multiplica,
    Divide,
    Resto,
    Junta,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(Valor),
    /// Posição (a partir de 0) ou nome.
    Param(Result<usize, String>),
    /// Nome com pontos, ainda sem saber o que é tabela, coluna ou campo.
    Nome(Vec<Passo>),
    /// Fonte, coluna e caminho no documento.
    Ref(usize, usize, Vec<Passo>),
    Nao(Box<Expr>),
    Menos(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    EhNulo(Box<Expr>, bool),
    Como(Box<Expr>, Box<Expr>, bool),
    Em(Box<Expr>, Vec<Expr>, bool),
    EmConsulta(Box<Expr>, Box<Select>, bool),
    Entre(Box<Expr>, Box<Expr>, Box<Expr>, bool),
    Caso(Option<Box<Expr>>, Vec<(Expr, Expr)>, Option<Box<Expr>>),
    Func(String, Vec<Expr>, bool),
    ContaTudo,
    /// Resultado de agregação já calculado.
    Agg(usize),
    Converte(Box<Expr>, Tipo),
    Objeto(Vec<(String, Expr)>),
    Lista(Vec<Expr>),
    Consulta(Box<Select>),
    Existe(Box<Select>),
    /// Consulta interna que depende da linha de fora, e as fontes que ela usa.
    Dependente(Box<Select>, Uso, Vec<usize>),
    /// Texto sem distinguir maiúsculas de A a Z (`COLLATE NOCASE`).
    SemCaixa(Box<Expr>),
    /// Ajusta o valor ao tipo da coluna com que ele é comparado.
    Ajusta(Box<Expr>, Tipo),
}

/// Para que serve o resultado de uma consulta interna.
#[derive(Clone, Debug, PartialEq)]
pub enum Uso {
    Valor,
    Existe,
    Em(Box<Expr>, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Tudo(Option<String>),
    Expr(Expr, Option<String>, String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ponta {
    pub nome: Option<String>,
    pub tabela: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seta {
    pub nome: Option<String>,
    pub aresta: String,
    /// `true` para `-[]->`, `false` para `<-[]-`.
    pub vai: bool,
    pub min: u32,
    pub max: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum De {
    Tabela { nome: String, apelido: Option<String>, esquerda: bool, on: Option<Expr>, usando: Vec<String> },
    Consulta { q: Box<Select>, apelido: String, esquerda: bool, on: Option<Expr> },
    Caminho(Ponta, Vec<(Seta, Ponta)>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum AsOf {
    Commit(Expr),
    Horario(Expr),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Select {
    pub distinto: bool,
    pub itens: Vec<Item>,
    pub de: Vec<De>,
    pub onde: Option<Expr>,
    pub grupo: Vec<Expr>,
    pub tendo: Option<Expr>,
    pub ordem: Vec<(Expr, bool)>,
    pub limite: Option<Expr>,
    pub pula: Option<Expr>,
    pub as_of: Option<AsOf>,
    /// Consultas ligadas por UNION; `true` em UNION ALL.
    pub uniao: Vec<(bool, Select)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DefColuna {
    pub nome: String,
    pub tipo: Tipo,
    pub pk: bool,
    pub nao_nulo: bool,
    pub unico: bool,
    /// Texto da expressão em `DEFAULT`.
    pub padrao: Option<String>,
    pub sem_caixa: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acao {
    Impede,
    Cascata,
    Anula,
}

/// Chave estrangeira. Sem `alvo`, aponta para a chave da outra tabela.
#[derive(Clone, Debug, PartialEq)]
pub struct DefLigacao {
    pub colunas: Vec<String>,
    pub tabela: String,
    pub alvo: Vec<String>,
    pub apagar: Acao,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct DefTabela {
    pub nome: String,
    pub se_nao: bool,
    pub colunas: Vec<DefColuna>,
    pub unicos: Vec<Vec<String>>,
    pub chave: Vec<String>,
    /// Texto de cada condição CHECK.
    pub checks: Vec<String>,
    pub ligacoes: Vec<DefLigacao>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conflito {
    Erro,
    Troca,
    Ignora,
    /// `ON CONFLICT (...) DO UPDATE SET ... WHERE ...`
    Atualiza(Vec<String>, Vec<(Vec<Passo>, Expr)>, Option<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Origem {
    Valores(Vec<Vec<Expr>>),
    Consulta(Box<Select>),
    Padrao,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    CriarTabela(DefTabela),
    CriarIndice { nome: String, tabela: String, se_nao: bool, unico: bool, campos: Vec<Vec<Passo>>, onde: Option<String> },
    CriarAresta { nome: String, se_nao: bool, de: String, para: String, colunas: Vec<DefColuna> },
    Remover { tipo: &'static str, nome: String, se_existe: bool },
    NovaColuna { tabela: String, coluna: DefColuna, checks: Vec<String>, ligacoes: Vec<DefLigacao> },
    Inserir { tabela: String, colunas: Option<Vec<String>>, origem: Origem, conflito: Conflito },
    InserirAresta { aresta: String, de: Expr, para: Expr, colunas: Option<Vec<String>>, valores: Vec<Expr> },
    Atualizar { tabela: String, mudancas: Vec<(Vec<Passo>, Expr)>, onde: Option<Expr> },
    Apagar { tabela: String, onde: Option<Expr>, soltar: bool },
    ApagarAresta { aresta: String, de: Expr, para: Expr },
    Consultar(Select),
    Explicar(Box<Cmd>),
    /// `true` já reserva a vez de gravar.
    Comecar(bool),
    Confirmar,
    Desfazer,
    Compactar,
    Verificar,
    AutoCompactar(bool),
    Pragma(String, Option<String>),
}

// ---------- palavras ----------

#[derive(Clone, Debug, PartialEq)]
enum T {
    /// Nome; `true` se veio entre aspas.
    Id(String, bool),
    Texto(String),
    Int(i64),
    Real(f64),
    Blob(Vec<u8>),
    S(&'static str),
    Fim,
}

fn erro<X>(m: impl Into<String>) -> Res<X> {
    Err(Erro::Sql(m.into()))
}

fn palavras(s: &str) -> Res<Vec<(T, usize)>> {
    const S: [&str; 27] = [
        "<=", ">=", "<>", "!=", "==", "||", "(", ")", "[", "]", "{", "}", ",", ";", ":", ".", "?", "=", "<", ">", "+", "-", "*",
        "/", "%", "$", "@",
    ];
    let b = s.as_bytes();
    let (mut v, mut i) = (vec![], 0);
    'fora: while i < b.len() {
        let (c, ini) = (b[i], i);
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if s[i..].starts_with("--") {
            i = s[i..].find('\n').map_or(b.len(), |n| i + n);
            continue;
        }
        if s[i..].starts_with("/*") {
            match s[i + 2..].find("*/") {
                Some(n) => i += n + 4,
                None => return erro("comentário /* sem fim"),
            }
            continue;
        }
        if c == 0xEF && s[i..].starts_with('\u{feff}') {
            i += 3;
            continue;
        }
        if (c | 32) == b'x' && b.get(i + 1) == Some(&b'\'') {
            let fim = s[i + 2..].find('\'').ok_or_else(|| Erro::Sql("binário sem aspas no fim".into()))?;
            let h = de_hex(&s[i + 2..i + 2 + fim]).ok_or_else(|| Erro::Sql("binário inválido".into()))?;
            v.push((T::Blob(h), ini));
            i += fim + 3;
            continue;
        }
        if c == b'\'' || c == b'"' || c == b'`' {
            let mut t = String::new();
            i += 1;
            loop {
                let Some(n) = s[i..].find(c as char) else {
                    return erro("texto sem aspas no fim");
                };
                t.push_str(&s[i..i + n]);
                i += n + 1;
                if b.get(i) != Some(&c) {
                    break;
                }
                t.push(c as char);
                i += 1;
            }
            v.push((if c == b'\'' { T::Texto(t) } else { T::Id(t, true) }, ini));
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let mut real = false;
            if b.get(i) == Some(&b'.') && b.get(i + 1).map_or(true, |d| !d.is_ascii_alphabetic()) {
                real = true;
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if b.get(i).is_some_and(|e| (e | 32) == b'e') {
                let j = i + 1 + matches!(b.get(i + 1), Some(b'+' | b'-')) as usize;
                if b.get(j).is_some_and(|d| d.is_ascii_digit()) {
                    real = true;
                    i = j;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let t = &s[ini..i];
            let n = if real { None } else { t.parse().ok() };
            v.push((n.map(T::Int).unwrap_or_else(|| T::Real(t.parse().unwrap_or(0.0))), ini));
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        if ch.is_alphabetic() || ch == '_' {
            let n = s[i..].find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len() - i);
            v.push((T::Id(s[i..i + n].into(), false), ini));
            i += n;
            continue;
        }
        for x in S {
            if s[i..].starts_with(x) {
                v.push((T::S(x), ini));
                i += x.len();
                continue 'fora;
            }
        }
        return erro(format!("caractere inesperado: {ch}"));
    }
    v.push((T::Fim, s.len()));
    Ok(v)
}

// ---------- gramática ----------

pub struct Leitor<'a> {
    fonte: &'a str,
    t: Vec<(T, usize)>,
    i: usize,
    params: usize,
    fundo: u32,
    /// Consultas nomeadas em WITH.
    nomeadas: Vec<(String, Select)>,
}

/// Não podem ser nome de tabela, coluna ou apelido sem aspas.
const RESERVADAS: [&str; 51] = [
    "SELECT", "FROM", "WHERE", "GROUP", "HAVING", "ORDER", "LIMIT", "OFFSET", "AS", "ON", "JOIN", "LEFT", "INNER", "CROSS", "AND",
    "OR", "NOT", "NULL", "IS", "IN", "LIKE", "BETWEEN", "CASE", "WHEN", "THEN", "ELSE", "END", "INSERT", "UPDATE", "DELETE",
    "SET", "VALUES", "INTO", "CREATE", "DROP", "TABLE", "UNION", "DISTINCT", "TRUE", "FALSE", "PRIMARY", "DEFAULT", "UNIQUE",
    "RIGHT", "FULL", "BY", "EXISTS", "USING", "COLLATE", "REFERENCES", "CONSTRAINT",
];

impl<'a> Leitor<'a> {
    pub fn novo(fonte: &'a str) -> Res<Self> {
        Ok(Self { fonte, t: palavras(fonte)?, i: 0, params: 0, fundo: 0, nomeadas: vec![] })
    }

    fn ver(&self) -> &T {
        &self.t[self.i].0
    }
    fn ver_em(&self, n: usize) -> &T {
        &self.t[(self.i + n).min(self.t.len() - 1)].0
    }
    fn prox(&mut self) -> T {
        let t = self.t[self.i].0.clone();
        if self.i + 1 < self.t.len() {
            self.i += 1;
        }
        t
    }
    fn eh(t: &T, p: &str) -> bool {
        matches!(t, T::Id(x, false) if x.eq_ignore_ascii_case(p))
    }
    fn se(&mut self, p: &str) -> bool {
        let sim = Self::eh(self.ver(), p);
        self.i += sim as usize;
        sim
    }
    fn se_s(&mut self, s: &str) -> bool {
        let sim = matches!(self.ver(), T::S(x) if *x == s);
        self.i += sim as usize;
        sim
    }
    fn aqui(&self) -> String {
        let p = self.t[self.i].1;
        let linha = self.fonte[..p].matches('\n').count() + 1;
        let perto: String = self.fonte[p..].chars().take(20).collect::<String>().replace(['\n', '\r'], " ");
        if perto.trim().is_empty() {
            format!("no fim do comando (linha {linha})")
        } else {
            format!("perto de \"{}\" (linha {linha})", perto.trim())
        }
    }
    fn falha<X>(&self, m: &str) -> Res<X> {
        erro(format!("{m}, {}", self.aqui()))
    }
    fn exige(&mut self, p: &str) -> Res<()> {
        if self.se(p) {
            return Ok(());
        }
        self.falha(&format!("esperava {p}"))
    }
    fn exige_s(&mut self, s: &str) -> Res<()> {
        if self.se_s(s) {
            return Ok(());
        }
        self.falha(&format!("esperava \"{s}\""))
    }
    fn nome(&mut self) -> Res<String> {
        match self.ver() {
            T::Id(n, aspas) if *aspas || !RESERVADAS.iter().any(|r| r.eq_ignore_ascii_case(n)) => {
                let n = n.clone();
                self.i += 1;
                Ok(n)
            }
            _ => self.falha("esperava um nome"),
        }
    }
    fn lista<X>(&mut self, mut f: impl FnMut(&mut Self) -> Res<X>) -> Res<Vec<X>> {
        let mut v = vec![f(self)?];
        while self.se_s(",") {
            v.push(f(self)?);
        }
        Ok(v)
    }
    fn entre_par<X>(&mut self, f: impl FnMut(&mut Self) -> Res<X>) -> Res<Vec<X>> {
        self.exige_s("(")?;
        let v = self.lista(f)?;
        self.exige_s(")")?;
        Ok(v)
    }

    /// Próximo comando, ou `None` no fim do texto.
    pub fn comando(&mut self) -> Res<Option<Cmd>> {
        while self.se_s(";") {}
        if *self.ver() == T::Fim {
            return Ok(None);
        }
        self.params = 0;
        self.fundo = 0;
        self.nomeadas.clear();
        let c = self.cmd()?;
        if !self.se_s(";") && *self.ver() != T::Fim {
            return self.falha("não entendi o resto do comando");
        }
        Ok(Some(c))
    }

    fn cmd(&mut self) -> Res<Cmd> {
        if Self::eh(self.ver(), "SELECT") || Self::eh(self.ver(), "WITH") {
            return Ok(Cmd::Consultar(self.select()?));
        }
        if self.se("PRAGMA") {
            let n = self.nome()?.to_lowercase();
            let valor = |s: &mut Self| match s.prox() {
                T::Id(v, _) | T::Texto(v) => Ok(v),
                T::Int(i) => Ok(i.to_string()),
                _ => erro("valor inválido em PRAGMA"),
            };
            let v = if self.se_s("=") {
                Some(valor(self)?)
            } else if self.se_s("(") {
                let v = valor(self)?;
                self.exige_s(")")?;
                Some(v)
            } else {
                None
            };
            return Ok(Cmd::Pragma(n, v));
        }
        if self.se("EXPLAIN") {
            if self.se("QUERY") {
                self.exige("PLAN")?;
            }
            return Ok(Cmd::Explicar(Box::new(self.cmd()?)));
        }
        if self.se("CREATE") {
            return self.criar();
        }
        if self.se("DROP") {
            let tipo = if self.se("TABLE") {
                "tabela"
            } else if self.se("INDEX") {
                "índice"
            } else {
                self.exige("EDGE")?;
                "aresta"
            };
            let se_existe = self.se("IF") && { self.exige("EXISTS")?; true };
            return Ok(Cmd::Remover { tipo, nome: self.nome()?, se_existe });
        }
        if self.se("ALTER") {
            self.exige("TABLE")?;
            let tabela = self.nome()?;
            self.exige("ADD")?;
            self.se("COLUMN");
            let mut d = DefTabela::default();
            self.def_coluna(&mut d)?;
            return Ok(Cmd::NovaColuna { tabela, coluna: d.colunas.remove(0), checks: d.checks, ligacoes: d.ligacoes });
        }
        if self.se("INSERT") || Self::eh(self.ver(), "REPLACE") {
            return self.inserir();
        }
        if self.se("UPDATE") {
            let tabela = self.nome()?;
            self.exige("SET")?;
            let mudancas = self.mudancas()?;
            return Ok(Cmd::Atualizar { tabela, mudancas, onde: self.onde()? });
        }
        let soltar = self.se("DETACH");
        if self.se("DELETE") {
            if !soltar && self.se("EDGE") {
                let aresta = self.nome()?;
                self.exige("FROM")?;
                let de = self.expr()?;
                self.exige("TO")?;
                return Ok(Cmd::ApagarAresta { aresta, de, para: self.expr()? });
            }
            self.exige("FROM")?;
            return Ok(Cmd::Apagar { tabela: self.nome()?, onde: self.onde()?, soltar });
        }
        for (p, c) in [("BEGIN", Cmd::Comecar(false)), ("COMMIT", Cmd::Confirmar), ("END", Cmd::Confirmar), ("ROLLBACK", Cmd::Desfazer)] {
            if self.se(p) {
                let ja = self.se("IMMEDIATE") || self.se("EXCLUSIVE");
                self.se("DEFERRED");
                self.se("TRANSACTION");
                return Ok(if p == "BEGIN" { Cmd::Comecar(ja) } else { c });
            }
        }
        if self.se("COMPACT") || self.se("VACUUM") {
            return Ok(Cmd::Compactar);
        }
        if self.se("CHECK") {
            return Ok(Cmd::Verificar);
        }
        if self.se("SET") {
            self.exige("AUTO_COMPACT")?;
            self.se_s("=");
            let liga = self.se("ON");
            if !liga {
                self.exige("OFF")?;
            }
            return Ok(Cmd::AutoCompactar(liga));
        }
        self.falha("comando desconhecido")
    }

    fn se_nao_existe(&mut self) -> Res<bool> {
        Ok(self.se("IF") && { self.exige("NOT")?; self.exige("EXISTS")?; true })
    }

    fn criar(&mut self) -> Res<Cmd> {
        let unico = self.se("UNIQUE");
        if self.se("INDEX") {
            let se_nao = self.se_nao_existe()?;
            let nome = self.nome()?;
            self.exige("ON")?;
            let tabela = self.nome()?;
            let campos = self.entre_par(|s| {
                let c = s.caminho()?;
                let _ = s.se("ASC") || s.se("DESC");
                Ok(c)
            })?;
            let onde = if self.se("WHERE") { Some(self.texto_de(|s| s.expr())?) } else { None };
            return Ok(Cmd::CriarIndice { nome, tabela, se_nao, unico, campos, onde });
        }
        if unico {
            return self.falha("esperava INDEX");
        }
        if self.se("EDGE") {
            let se_nao = self.se_nao_existe()?;
            let nome = self.nome()?;
            self.exige("FROM")?;
            let de = self.nome()?;
            self.exige("TO")?;
            let para = self.nome()?;
            let tem = matches!(self.ver(), T::S("("));
            let mut d = DefTabela::default();
            if tem {
                self.entre_par(|s| s.def_coluna(&mut d))?;
            }
            if !d.checks.is_empty() || !d.ligacoes.is_empty() {
                return self.falha("propriedade de aresta não aceita CHECK nem REFERENCES");
            }
            return Ok(Cmd::CriarAresta { nome, se_nao, de, para, colunas: d.colunas });
        }
        for p in ["VIEW", "TRIGGER", "TEMP", "TEMPORARY", "VIRTUAL"] {
            if Self::eh(self.ver(), p) {
                return self.falha(&format!("CREATE {p} ainda não é aceito"));
            }
        }
        self.exige("TABLE")?;
        let se_nao = self.se_nao_existe()?;
        let nome = self.nome()?;
        let mut d = DefTabela { nome, se_nao, ..Default::default() };
        self.exige_s("(")?;
        loop {
            if self.se("CONSTRAINT") {
                self.nome()?;
            }
            if self.se("PRIMARY") {
                self.exige("KEY")?;
                d.chave = self.entre_par(|s| s.nome())?;
            } else if self.se("UNIQUE") {
                let c = self.entre_par(|s| s.nome())?;
                d.unicos.push(c);
            } else if self.se("FOREIGN") {
                self.exige("KEY")?;
                let c = self.entre_par(|s| s.nome())?;
                self.exige("REFERENCES")?;
                let l = self.ligacao(c)?;
                d.ligacoes.push(l);
            } else if Self::eh(self.ver(), "CHECK") && matches!(self.ver_em(1), T::S("(")) {
                self.check(&mut d)?;
            } else {
                self.def_coluna(&mut d)?;
            }
            if !self.se_s(",") {
                break;
            }
        }
        self.exige_s(")")?;
        if self.se("WITHOUT") {
            self.nome()?; // ROWID: aqui não muda nada
        }
        self.se("STRICT");
        if let [um] = &d.chave[..] {
            match d.colunas.iter_mut().find(|c| c.nome.eq_ignore_ascii_case(um)) {
                Some(c) => c.pk = true,
                None => return erro(format!("coluna {um} não existe")),
            }
            d.chave.clear();
        }
        Ok(Cmd::CriarTabela(d))
    }

    /// Uma expressão sozinha, sem nada depois.
    pub fn expr_inteira(&mut self) -> Res<Expr> {
        let e = self.expr()?;
        if *self.ver() != T::Fim { self.falha("não esperava") } else { Ok(e) }
    }

    /// Lê com `f` e devolve o texto original do trecho.
    fn texto_de<X>(&mut self, f: impl FnOnce(&mut Self) -> Res<X>) -> Res<String> {
        let a = self.t[self.i].1;
        f(self)?;
        Ok(self.fonte[a..self.t[self.i].1].trim().to_string())
    }
    fn check(&mut self, d: &mut DefTabela) -> Res<()> {
        self.exige("CHECK")?;
        self.exige_s("(")?;
        d.checks.push(self.texto_de(|s| s.expr())?);
        self.exige_s(")")
    }
    fn ligacao(&mut self, colunas: Vec<String>) -> Res<DefLigacao> {
        let tabela = self.nome()?;
        let alvo = if matches!(self.ver(), T::S("(")) { self.entre_par(|s| s.nome())? } else { vec![] };
        let mut l = DefLigacao { colunas, tabela, alvo, apagar: Acao::Impede };
        loop {
            if self.se("ON") {
                let apaga = self.se("DELETE");
                if !apaga {
                    self.exige("UPDATE")?;
                }
                let acao = if self.se("CASCADE") {
                    Acao::Cascata
                } else if self.se("RESTRICT") {
                    Acao::Impede
                } else if self.se("NO") {
                    self.exige("ACTION")?;
                    Acao::Impede
                } else {
                    self.exige("SET")?;
                    self.exige("NULL")?;
                    Acao::Anula
                };
                if apaga {
                    l.apagar = acao;
                } else if acao != Acao::Impede {
                    return self.falha("ON UPDATE só aceita RESTRICT ou NO ACTION");
                }
            } else if self.se("DEFERRABLE") {
                return self.falha("DEFERRABLE ainda não é aceito");
            } else {
                return Ok(l);
            }
        }
    }

    fn def_coluna(&mut self, t: &mut DefTabela) -> Res<()> {
        let nome = self.nome()?;
        let T::Id(n, _) = self.ver().clone() else { return self.falha("esperava o tipo da coluna") };
        let Some(tipo) = Tipo::de_nome(&n) else {
            return self.falha("tipo desconhecido; use INT, REAL, TEXT, BOOL, BLOB ou DOC");
        };
        self.i += 1;
        if Self::eh(self.ver(), "PRECISION") {
            self.i += 1;
        }
        if self.se_s("(") {
            while !self.se_s(")") {
                if self.prox() == T::Fim {
                    return self.falha("esperava \")\"");
                }
            }
        }
        let mut d = DefColuna { nome, tipo, pk: false, nao_nulo: false, unico: false, padrao: None, sem_caixa: false };
        loop {
            if self.se("CONSTRAINT") {
                self.nome()?;
            }
            if self.se("PRIMARY") {
                self.exige("KEY")?;
                let _ = self.se("ASC") || self.se("DESC");
                self.se("AUTOINCREMENT");
                d.pk = true;
            } else if self.se("NOT") {
                self.exige("NULL")?;
                d.nao_nulo = true;
            } else if self.se("NULL") {
            } else if self.se("UNIQUE") {
                d.unico = true;
            } else if self.se("DEFAULT") {
                d.padrao = Some(self.texto_de(|s| s.sinal())?);
            } else if self.se("REFERENCES") {
                let l = self.ligacao(vec![d.nome.clone()])?;
                t.ligacoes.push(l);
            } else if Self::eh(self.ver(), "CHECK") {
                self.check(t)?;
            } else if self.se("COLLATE") {
                let c = self.nome()?;
                match c.to_uppercase().as_str() {
                    "NOCASE" => d.sem_caixa = true,
                    "BINARY" => {}
                    _ => return self.falha("só COLLATE NOCASE é aceito"),
                }
                if d.sem_caixa && d.tipo != Tipo::Texto {
                    return self.falha("COLLATE NOCASE só vale para TEXT");
                }
            } else if Self::eh(self.ver(), "GENERATED") || Self::eh(self.ver(), "AS") {
                return self.falha("coluna calculada ainda não é aceita");
            } else {
                t.colunas.push(d);
                return Ok(());
            }
        }
    }

    fn inserir(&mut self) -> Res<Cmd> {
        let mut conflito = Conflito::Erro;
        if self.se("REPLACE") {
            conflito = Conflito::Troca;
        } else if self.se("OR") {
            conflito = if self.se("IGNORE") { Conflito::Ignora } else { self.exige("REPLACE")?; Conflito::Troca };
        }
        if self.se("EDGE") {
            let aresta = self.nome()?;
            self.exige("FROM")?;
            let de = self.expr()?;
            self.exige("TO")?;
            let para = self.expr()?;
            let tem = matches!(self.ver(), T::S("("));
            let colunas = if tem { Some(self.entre_par(|s| s.nome())?) } else { None };
            let valores = if self.se("VALUES") { self.entre_par(|s| s.expr())? } else { vec![] };
            return Ok(Cmd::InserirAresta { aresta, de, para, colunas, valores });
        }
        self.exige("INTO")?;
        let tabela = self.nome()?;
        let tem = matches!(self.ver(), T::S("("));
        let colunas = if tem { Some(self.entre_par(|s| s.nome())?) } else { None };
        let origem = if self.se("VALUES") {
            Origem::Valores(self.lista(|s| s.entre_par(|s| s.expr()))?)
        } else if Self::eh(self.ver(), "SELECT") || Self::eh(self.ver(), "WITH") {
            Origem::Consulta(Box::new(self.select()?))
        } else if self.se("DEFAULT") {
            self.exige("VALUES")?;
            Origem::Padrao
        } else {
            return self.falha("esperava VALUES ou SELECT");
        };
        if self.se("ON") {
            self.exige("CONFLICT")?;
            let tem = matches!(self.ver(), T::S("("));
            let alvo = if tem { self.entre_par(|s| s.nome())? } else { vec![] };
            self.exige("DO")?;
            conflito = if self.se("NOTHING") {
                Conflito::Ignora
            } else {
                self.exige("UPDATE")?;
                self.exige("SET")?;
                if alvo.is_empty() {
                    return self.falha("DO UPDATE precisa das colunas, como em ON CONFLICT (id)");
                }
                Conflito::Atualiza(alvo, self.mudancas()?, self.onde()?)
            };
        }
        if Self::eh(self.ver(), "RETURNING") {
            return self.falha("RETURNING ainda não é aceito");
        }
        Ok(Cmd::Inserir { tabela, colunas, origem, conflito })
    }

    fn mudancas(&mut self) -> Res<Vec<(Vec<Passo>, Expr)>> {
        self.lista(|s| {
            let c = s.caminho()?;
            s.exige_s("=")?;
            Ok((c, s.expr()?))
        })
    }

    fn onde(&mut self) -> Res<Option<Expr>> {
        if self.se("WHERE") { self.expr().map(Some) } else { Ok(None) }
    }

    fn caminho(&mut self) -> Res<Vec<Passo>> {
        let mut v = vec![Passo::Campo(self.nome()?)];
        self.passos(&mut v)?;
        Ok(v)
    }
    /// `.campo` e `[n]`, depois de um nome.
    fn passos(&mut self, v: &mut Vec<Passo>) -> Res<()> {
        loop {
            if matches!((self.ver(), self.ver_em(1)), (T::S("."), T::Id(..))) {
                self.i += 1;
                if let T::Id(n, _) = self.prox() {
                    v.push(Passo::Campo(n));
                }
            } else if let (T::S("["), T::Int(n), T::S("]")) = (self.ver(), self.ver_em(1), self.ver_em(2)) {
                v.push(Passo::Item(*n as usize));
                self.i += 3;
            } else {
                return Ok(());
            }
        }
    }

    // ---------- SELECT ----------

    pub fn select(&mut self) -> Res<Select> {
        self.descer()?;
        let antes = self.nomeadas.len();
        if self.se("WITH") {
            if Self::eh(self.ver(), "RECURSIVE") {
                return self.falha("WITH RECURSIVE ainda não é aceito; para árvores, use arestas");
            }
            loop {
                let n = self.nome()?;
                let cols = if matches!(self.ver(), T::S("(")) { self.entre_par(|s| s.nome())? } else { vec![] };
                self.exige("AS")?;
                self.exige_s("(")?;
                let mut q = self.select()?;
                self.exige_s(")")?;
                if !cols.is_empty() {
                    if q.itens.len() != cols.len() || q.itens.iter().any(|i| matches!(i, Item::Tudo(_))) {
                        return self.falha("o número de colunas de WITH não confere");
                    }
                    for (i, c) in q.itens.iter_mut().zip(cols) {
                        if let Item::Expr(_, a, _) = i {
                            *a = Some(c);
                        }
                    }
                }
                self.nomeadas.push((n.to_lowercase(), q));
                if !self.se_s(",") {
                    break;
                }
            }
        }
        let mut q = self.nucleo()?;
        while self.se("UNION") {
            let tudo = self.se("ALL");
            let o = self.nucleo()?;
            q.uniao.push((tudo, o));
        }
        for p in ["INTERSECT", "EXCEPT"] {
            if Self::eh(self.ver(), p) {
                return self.falha(&format!("{p} ainda não é aceito"));
            }
        }
        if !q.uniao.is_empty() {
            // ORDER BY e LIMIT valem para o conjunto todo.
            let de = De::Consulta { q: Box::new(q), apelido: "#uniao".into(), esquerda: false, on: None };
            q = Select { itens: vec![Item::Tudo(None)], de: vec![de], ..Default::default() };
        }
        self.fim_select(&mut q)?;
        self.nomeadas.truncate(antes);
        self.fundo -= 1;
        Ok(q)
    }

    /// De SELECT até HAVING.
    fn nucleo(&mut self) -> Res<Select> {
        self.exige("SELECT")?;
        let mut q = Select { distinto: self.se("DISTINCT"), ..Default::default() };
        self.se("ALL");
        q.itens = self.lista(|s| s.item())?;
        if self.se("FROM") {
            self.fontes(&mut q)?;
        }
        q.onde = match (q.onde.take(), self.onde()?) {
            (Some(a), Some(b)) => Some(Expr::Bin(Op::E, Box::new(a), Box::new(b))),
            (a, b) => a.or(b),
        };
        if self.se("GROUP") {
            self.exige("BY")?;
            q.grupo = self.lista(|s| s.expr())?;
        }
        if self.se("HAVING") {
            q.tendo = Some(self.expr()?);
        }
        Ok(q)
    }

    fn fim_select(&mut self, q: &mut Select) -> Res<()> {
        if self.se("ORDER") {
            self.exige("BY")?;
            q.ordem = self.lista(|s| {
                let e = s.expr()?;
                let desce = s.se("DESC");
                if !desce {
                    s.se("ASC");
                }
                Ok((e, desce))
            })?;
        }
        if self.se("LIMIT") {
            q.limite = Some(self.expr()?);
            if self.se_s(",") {
                q.pula = q.limite.replace(self.expr()?);
            }
        }
        if self.se("OFFSET") {
            q.pula = Some(self.expr()?);
        }
        if Self::eh(self.ver(), "AS") && Self::eh(self.ver_em(1), "OF") {
            self.i += 2;
            q.as_of = Some(if self.se("COMMIT") {
                AsOf::Commit(self.primario()?)
            } else {
                self.se("TIMESTAMP");
                AsOf::Horario(self.primario()?)
            });
        }
        Ok(())
    }

    fn item(&mut self) -> Res<Item> {
        if self.se_s("*") {
            return Ok(Item::Tudo(None));
        }
        if let (T::Id(n, _), T::S("."), T::S("*")) = (self.ver().clone(), self.ver_em(1), self.ver_em(2)) {
            self.i += 3;
            return Ok(Item::Tudo(Some(n)));
        }
        let a = self.t[self.i].1;
        let e = self.expr()?;
        let texto = self.fonte[a..self.t[self.i].1].trim().to_string();
        Ok(Item::Expr(e, self.apelido()?, texto))
    }

    fn apelido(&mut self) -> Res<Option<String>> {
        if Self::eh(self.ver(), "AS") && Self::eh(self.ver_em(1), "OF") {
            return Ok(None);
        }
        if self.se("AS") {
            return self.nome().map(Some);
        }
        match self.ver() {
            T::Id(n, aspas) if *aspas || !RESERVADAS.iter().any(|r| r.eq_ignore_ascii_case(n)) => self.nome().map(Some),
            _ => Ok(None),
        }
    }

    fn fontes(&mut self, q: &mut Select) -> Res<()> {
        let f = self.fonte(false, false)?;
        q.de.push(f);
        loop {
            if self.se_s(",") {
                let f = self.fonte(false, false)?;
                q.de.push(f);
                continue;
            }
            for p in ["RIGHT", "FULL", "NATURAL"] {
                if Self::eh(self.ver(), p) {
                    return self.falha(&format!("{p} JOIN ainda não é aceito"));
                }
            }
            let cruz = self.se("CROSS");
            let esq = !cruz && self.se("LEFT");
            let junta = esq || cruz || self.se("INNER");
            if esq {
                self.se("OUTER");
            }
            if self.se("JOIN") {
                let f = self.fonte(esq, !cruz)?;
                q.de.push(f);
            } else if junta {
                return self.falha("esperava JOIN");
            } else {
                return Ok(());
            }
        }
    }

    fn fonte(&mut self, esquerda: bool, com_on: bool) -> Res<De> {
        if self.se_s("(") {
            if Self::eh(self.ver(), "SELECT") || Self::eh(self.ver(), "WITH") {
                let q = Box::new(self.select()?);
                self.exige_s(")")?;
                let Some(apelido) = self.apelido()? else { return self.falha("a consulta entre parênteses precisa de um nome") };
                let on = self.on(esquerda, com_on)?;
                return Ok(De::Consulta { q, apelido, esquerda, on });
            }
            self.i -= 1;
            if esquerda || com_on {
                return self.falha("caminho de grafo não pode vir depois de JOIN; separe por vírgula");
            }
            return self.grafo();
        }
        let nome = self.nome()?;
        let apelido = self.apelido()?;
        let nomeada = self.nomeadas.iter().rev().find(|(n, _)| *n == nome.to_lowercase()).map(|n| n.1.clone());
        let usando = if com_on && nomeada.is_none() && self.se("USING") { self.entre_par(|s| s.nome())? } else { vec![] };
        let on = self.on(esquerda && usando.is_empty(), com_on)?;
        if let Some(q) = nomeada {
            return Ok(De::Consulta { q: Box::new(q), apelido: apelido.unwrap_or(nome), esquerda, on });
        }
        Ok(De::Tabela { nome, apelido, esquerda, on, usando })
    }
    fn on(&mut self, esquerda: bool, pode: bool) -> Res<Option<Expr>> {
        if pode && self.se("ON") {
            return self.expr().map(Some);
        }
        if esquerda {
            return self.falha("LEFT JOIN precisa de ON");
        }
        Ok(None)
    }

    fn ponta(&mut self) -> Res<Ponta> {
        self.exige_s("(")?;
        let nome = if matches!(self.ver(), T::Id(..)) { Some(self.nome()?) } else { None };
        let tabela = if self.se_s(":") { Some(self.nome()?) } else { None };
        self.exige_s(")")?;
        Ok(Ponta { nome, tabela })
    }

    fn grafo(&mut self) -> Res<De> {
        let inicio = self.ponta()?;
        let mut passos = vec![];
        loop {
            let vai = if self.se_s("-") {
                true
            } else if self.se_s("<") {
                self.exige_s("-")?;
                false
            } else {
                break;
            };
            self.exige_s("[")?;
            let nome = if matches!(self.ver(), T::Id(..)) { Some(self.nome()?) } else { None };
            if !self.se_s(":") {
                return self.falha("o tipo da aresta vem depois de dois-pontos, como em -[:alimenta]->");
            }
            let aresta = self.nome()?;
            self.exige_s("]")?;
            self.exige_s("-")?;
            if vai {
                self.exige_s(">")?;
            }
            let (mut min, mut max) = (1, 1);
            if self.se_s("{") {
                let n = |s: &mut Self| match s.prox() {
                    T::Int(n @ 1..=100) => Ok(n as u32),
                    _ => erro("o número de saltos vai de 1 a 100, como em {1,3}"),
                };
                min = n(self)?;
                max = if self.se_s(",") { n(self)? } else { min };
                self.exige_s("}")?;
                if max < min {
                    return self.falha("o máximo de saltos é menor que o mínimo");
                }
            }
            passos.push((Seta { nome, aresta, vai, min, max }, self.ponta()?));
        }
        Ok(De::Caminho(inicio, passos))
    }

    // ---------- expressões ----------

    fn descer(&mut self) -> Res<()> {
        self.fundo += 1;
        if self.fundo > 60 {
            return erro("expressão aninhada demais");
        }
        Ok(())
    }

    pub fn expr(&mut self) -> Res<Expr> {
        self.descer()?;
        let e = self.ou();
        self.fundo -= 1;
        e
    }
    fn bin(op: Op, a: Expr, b: Expr) -> Expr {
        Expr::Bin(op, Box::new(a), Box::new(b))
    }
    fn ou(&mut self) -> Res<Expr> {
        let mut a = self.e()?;
        while self.se("OR") {
            a = Self::bin(Op::Ou, a, self.e()?);
        }
        Ok(a)
    }
    fn e(&mut self) -> Res<Expr> {
        let mut a = self.nao()?;
        while self.se("AND") {
            a = Self::bin(Op::E, a, self.nao()?);
        }
        Ok(a)
    }
    fn nao(&mut self) -> Res<Expr> {
        if self.se("NOT") {
            self.descer()?;
            let e = self.nao()?;
            self.fundo -= 1;
            return Ok(Expr::Nao(Box::new(e)));
        }
        self.compara()
    }
    fn compara(&mut self) -> Res<Expr> {
        let mut a = self.soma()?;
        loop {
            let op = match self.ver() {
                T::S("=" | "==") => Op::Igual,
                T::S("<>" | "!=") => Op::Difere,
                T::S("<") => Op::Menor,
                T::S("<=") => Op::MenorIgual,
                T::S(">") => Op::Maior,
                T::S(">=") => Op::MaiorIgual,
                _ => {
                    if self.se("IS") {
                        let n = self.se("NOT");
                        self.exige("NULL")?;
                        a = Expr::EhNulo(Box::new(a), n);
                        continue;
                    }
                    let n = Self::eh(self.ver(), "NOT")
                        && ["IN", "LIKE", "BETWEEN"].iter().any(|p| Self::eh(self.ver_em(1), p));
                    self.i += n as usize;
                    if self.se("LIKE") {
                        a = Expr::Como(Box::new(a), Box::new(self.soma()?), n);
                    } else if self.se("BETWEEN") {
                        let x = self.soma()?;
                        self.exige("AND")?;
                        a = Expr::Entre(Box::new(a), Box::new(x), Box::new(self.soma()?), n);
                    } else if self.se("IN") {
                        self.exige_s("(")?;
                        a = if Self::eh(self.ver(), "SELECT") || Self::eh(self.ver(), "WITH") {
                            Expr::EmConsulta(Box::new(a), Box::new(self.select()?), n)
                        } else if matches!(self.ver(), T::S(")")) {
                            Expr::Em(Box::new(a), vec![], n)
                        } else {
                            Expr::Em(Box::new(a), self.lista(|s| s.expr())?, n)
                        };
                        self.exige_s(")")?;
                    } else {
                        return Ok(a);
                    }
                    continue;
                }
            };
            self.i += 1;
            a = Self::bin(op, a, self.soma()?);
        }
    }
    fn soma(&mut self) -> Res<Expr> {
        let mut a = self.produto()?;
        loop {
            let op = match self.ver() {
                T::S("+") => Op::Soma,
                T::S("-") => Op::Subtrai,
                T::S("||") => Op::Junta,
                _ => return Ok(a),
            };
            self.i += 1;
            a = Self::bin(op, a, self.produto()?);
        }
    }
    fn produto(&mut self) -> Res<Expr> {
        let mut a = self.sinal()?;
        loop {
            let op = match self.ver() {
                T::S("*") => Op::Multiplica,
                T::S("/") => Op::Divide,
                T::S("%") => Op::Resto,
                _ => return Ok(a),
            };
            self.i += 1;
            a = Self::bin(op, a, self.sinal()?);
        }
    }
    fn sinal(&mut self) -> Res<Expr> {
        if self.se_s("-") {
            self.descer()?;
            let e = self.sinal()?;
            self.fundo -= 1;
            return Ok(match e {
                Expr::Lit(Valor::Int(i)) => Expr::Lit(Valor::Int(-i)),
                Expr::Lit(Valor::Real(r)) if r == 9223372036854775808.0 => Expr::Lit(Valor::Int(i64::MIN)),
                Expr::Lit(Valor::Real(r)) => Expr::Lit(Valor::Real(-r)),
                e => Expr::Menos(Box::new(e)),
            });
        }
        self.se_s("+");
        let mut e = self.primario()?;
        while self.se("COLLATE") {
            match self.nome()?.to_uppercase().as_str() {
                "NOCASE" => e = Expr::SemCaixa(Box::new(e)),
                "BINARY" => {}
                _ => return self.falha("só COLLATE NOCASE é aceito"),
            }
        }
        Ok(e)
    }

    fn primario(&mut self) -> Res<Expr> {
        let inicio = self.i;
        Ok(match self.prox() {
            T::Int(i) => Expr::Lit(Valor::Int(i)),
            T::Real(r) => Expr::Lit(Valor::Real(r)),
            T::Texto(t) => Expr::Lit(Valor::Texto(t)),
            T::Blob(b) => Expr::Lit(Valor::Blob(b)),
            T::S("-") => {
                self.i = inicio;
                self.sinal()?
            }
            T::S("?") => {
                if let T::Int(n @ 1..) = *self.ver() {
                    if self.t[self.i].1 == self.t[inicio].1 + 1 {
                        self.i += 1;
                        return Ok(Expr::Param(Ok(n as usize - 1)));
                    }
                }
                self.params += 1;
                Expr::Param(Ok(self.params - 1))
            }
            T::S(":" | "$" | "@") => match self.prox() {
                T::Id(n, _) => Expr::Param(Err(n)),
                _ => return self.falha("esperava o nome do parâmetro"),
            },
            T::S("(") => {
                let e = if Self::eh(self.ver(), "SELECT") || Self::eh(self.ver(), "WITH") {
                    Expr::Consulta(Box::new(self.select()?))
                } else {
                    self.expr()?
                };
                self.exige_s(")")?;
                e
            }
            T::S("[") => {
                let v = if matches!(self.ver(), T::S("]")) { vec![] } else { self.lista(|s| s.expr())? };
                self.exige_s("]")?;
                Expr::Lista(v)
            }
            T::S("{") => {
                let v = if matches!(self.ver(), T::S("}")) {
                    vec![]
                } else {
                    self.lista(|s| {
                        let k = match s.prox() {
                            T::Id(k, _) | T::Texto(k) => k,
                            _ => return s.falha("esperava o nome do campo"),
                        };
                        s.exige_s(":")?;
                        Ok((k, s.expr()?))
                    })?
                };
                self.exige_s("}")?;
                Expr::Objeto(v)
            }
            T::Id(n, false) if n.eq_ignore_ascii_case("NULL") => Expr::Lit(Valor::Nulo),
            T::Id(n, false) if n.eq_ignore_ascii_case("TRUE") => Expr::Lit(Valor::Bool(true)),
            T::Id(n, false) if n.eq_ignore_ascii_case("FALSE") => Expr::Lit(Valor::Bool(false)),
            T::Id(n, false) if n.eq_ignore_ascii_case("CURRENT_TIMESTAMP") => Expr::Func("agora".into(), vec![], false),
            T::Id(n, false) if n.eq_ignore_ascii_case("CASE") => {
                let base = if Self::eh(self.ver(), "WHEN") { None } else { Some(Box::new(self.expr()?)) };
                let mut v = vec![];
                while self.se("WHEN") {
                    let a = self.expr()?;
                    self.exige("THEN")?;
                    v.push((a, self.expr()?));
                }
                if v.is_empty() {
                    return self.falha("esperava WHEN");
                }
                let senao = if self.se("ELSE") { Some(Box::new(self.expr()?)) } else { None };
                self.exige("END")?;
                Expr::Caso(base, v, senao)
            }
            T::Id(n, false) if n.eq_ignore_ascii_case("CAST") => {
                self.exige_s("(")?;
                let e = self.expr()?;
                self.exige("AS")?;
                let T::Id(t, _) = self.prox() else { return self.falha("esperava um tipo") };
                let Some(t) = Tipo::de_nome(&t) else { return self.falha("tipo desconhecido") };
                self.exige_s(")")?;
                Expr::Converte(Box::new(e), t)
            }
            T::Id(n, false) if matches!(self.ver(), T::S("(")) && !["IN", "AND", "OR", "NOT"].contains(&n.to_ascii_uppercase().as_str()) => {
                self.i += 1;
                if n.eq_ignore_ascii_case("EXISTS") {
                    let q = self.select()?;
                    self.exige_s(")")?;
                    return Ok(Expr::Existe(Box::new(q)));
                }
                let n = n.to_ascii_lowercase();
                if self.se_s("*") {
                    self.exige_s(")")?;
                    if n != "count" {
                        return self.falha("só COUNT aceita *");
                    }
                    return Ok(Expr::ContaTudo);
                }
                let dist = self.se("DISTINCT");
                let v = if matches!(self.ver(), T::S(")")) { vec![] } else { self.lista(|s| s.expr())? };
                self.exige_s(")")?;
                if Self::eh(self.ver(), "OVER") {
                    return self.falha("função de janela ainda não é aceita");
                }
                Expr::Func(n, v, dist)
            }
            T::Id(..) => {
                self.i = inicio;
                Expr::Nome(self.caminho()?)
            }
            _ => {
                self.i = inicio;
                return self.falha("esperava uma expressão");
            }
        })
    }
}
