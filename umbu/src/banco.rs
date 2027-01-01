//! O banco visto por quem usa: executa comandos e cuida das transações.

use crate::armazem::{Armazem, Arquivo, Memoria};
use crate::catalogo::{min, Aresta, Catalogo, Coluna, Indice, Tabela};
use crate::consulta::*;
use crate::erro::{Erro, Res};
use crate::expr::{data, mudar, Linha, Params};
use crate::motor::{agora_ms, Motor, Raiz};
use crate::sql::*;
use crate::valor::{depois, Tipo, Valor};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resultado {
    pub colunas: Vec<String>,
    pub linhas: Vec<Vec<Valor>>,
    /// Linhas ou arestas criadas, mudadas ou apagadas.
    pub afetadas: u64,
    /// Chave da última linha inserida por este comando.
    pub ultimo_id: Option<Valor>,
}

pub struct Banco {
    m: Motor,
    /// Versão em que os comandos trabalham; difere da confirmada dentro de BEGIN.
    raiz: Raiz,
    cat: Arc<Catalogo>,
    em_tx: bool,
}

fn regra<X>(m: impl Into<String>) -> Res<X> {
    Err(Erro::Regra(m.into()))
}

fn coluna(d: &DefColuna) -> Coluna {
    Coluna { nome: d.nome.clone(), tipo: d.tipo, nao_nulo: d.nao_nulo, padrao: d.padrao.clone() }
}

fn ajustar(c: &Coluna, onde: &str, v: Valor) -> Res<Valor> {
    let v = v.para(c.tipo).or_else(|v| {
        let t: String = v.texto().chars().take(40).collect();
        regra(format!("{onde}.{} é {} e não aceita {} ({t})", c.nome, c.tipo.nome(), v.tipo()))
    })?;
    if v.nulo() && c.nao_nulo {
        return regra(format!("{onde}.{} não pode ser nulo", c.nome));
    }
    Ok(v)
}

fn repetidas(c: &[Coluna]) -> Res<()> {
    for (i, a) in c.iter().enumerate() {
        if c[..i].iter().any(|b| min(&b.nome) == min(&a.nome)) {
            return regra(format!("a coluna {} aparece duas vezes", a.nome));
        }
    }
    Ok(())
}

fn bytes(v: &[Valor]) -> Vec<u8> {
    let mut b = vec![];
    v.iter().for_each(|v| v.gravar(&mut b));
    b
}

/// Ordem das colunas informadas: para cada valor, a posição na definição.
fn posicoes(cols: &[Coluna], dadas: &Option<Vec<String>>, nome: &str) -> Res<Vec<usize>> {
    let Some(d) = dadas else { return Ok((0..cols.len()).collect()) };
    let mut v = vec![];
    for n in d {
        let Some(i) = cols.iter().position(|c| min(&c.nome) == min(n)) else {
            return Err(Erro::Sql(format!("{nome} não tem a coluna {n}")));
        };
        if v.contains(&i) {
            return Err(Erro::Sql(format!("a coluna {n} aparece duas vezes")));
        }
        v.push(i);
    }
    Ok(v)
}

impl Banco {
    pub fn abrir(caminho: impl AsRef<Path>) -> Res<Banco> {
        Self::com(Box::new(Arquivo::abrir(caminho.as_ref())?))
    }
    pub fn em_memoria() -> Res<Banco> {
        Self::com(Box::new(Memoria::default()))
    }
    pub fn com(arm: Box<dyn Armazem + Send>) -> Res<Banco> {
        let m = Motor::abrir(arm)?;
        let raiz = m.raiz();
        let cat = Arc::new(Catalogo::carregar(&m, &raiz)?);
        Ok(Banco { m, raiz, cat, em_tx: false })
    }

    /// Avisos de dano encontrados ao abrir.
    pub fn avisos(&self) -> &[String] {
        &self.m.avisos
    }
    pub fn motor(&self) -> &Motor {
        &self.m
    }
    pub fn catalogo(&self) -> &Catalogo {
        &self.cat
    }
    pub fn em_transacao(&self) -> bool {
        self.em_tx
    }

    fn leitura<'a>(&'a self, params: &'a Params) -> Leitura<'a> {
        Leitura { m: &self.m, raiz: self.raiz.clone(), cat: self.cat.clone(), params, agora: agora_ms() }
    }

    /// Executa um único comando.
    pub fn executar(&mut self, sql: &str, params: &Params) -> Res<Resultado> {
        let mut l = Leitor::novo(sql)?;
        let Some(c) = l.comando()? else { return Ok(Resultado::default()) };
        if l.comando()?.is_some() {
            return Err(Erro::Sql("há mais de um comando; execute um por vez ou use o script".into()));
        }
        self.comando(c, params)
    }

    /// Executa vários comandos separados por `;` e devolve o resultado de cada um.
    pub fn script(&mut self, sql: &str) -> Res<Vec<Resultado>> {
        let mut l = Leitor::novo(sql)?;
        let mut v = vec![];
        while let Some(c) = l.comando()? {
            v.push(self.comando(c, &Params::default())?);
        }
        Ok(v)
    }

    pub fn comando(&mut self, c: Cmd, params: &Params) -> Res<Resultado> {
        match c {
            Cmd::Consultar(q) => {
                let r = self.leitura(params).consultar(&q)?;
                Ok(Resultado { colunas: r.colunas, linhas: r.linhas, ..Default::default() })
            }
            Cmd::Explicar(c) => match *c {
                Cmd::Consultar(q) => {
                    let r = self.leitura(params).explicar(&q)?;
                    Ok(Resultado { colunas: r.colunas, linhas: r.linhas, ..Default::default() })
                }
                _ => Err(Erro::Sql("EXPLAIN só aceita SELECT".into())),
            },
            Cmd::Comecar => {
                if self.em_tx {
                    return regra("já existe uma transação aberta");
                }
                self.em_tx = true;
                Ok(Resultado::default())
            }
            Cmd::Confirmar => {
                if !self.em_tx {
                    return regra("não há transação aberta");
                }
                self.em_tx = false;
                self.confirmar()?;
                Ok(Resultado::default())
            }
            Cmd::Desfazer => {
                if !self.em_tx {
                    return regra("não há transação aberta");
                }
                self.em_tx = false;
                self.voltar()?;
                Ok(Resultado::default())
            }
            Cmd::Compactar => {
                if self.em_tx {
                    return regra("COMPACT não pode rodar dentro de uma transação");
                }
                self.m.compactar()?;
                self.raiz = self.m.raiz();
                Ok(Resultado::default())
            }
            Cmd::AutoCompactar(liga) => {
                self.m.auto_compactar = liga;
                Ok(Resultado::default())
            }
            Cmd::Verificar => {
                let n = self.verificar()?;
                Ok(Resultado {
                    colunas: vec!["resultado".into()],
                    linhas: vec![vec![Valor::Texto(format!("íntegro: {n} registros conferidos"))]],
                    ..Default::default()
                })
            }
            c => {
                // Cada comando vale por inteiro ou não vale.
                let (raiz, cat) = (self.raiz.clone(), self.cat.clone());
                match self.alterar(c, params) {
                    Ok(r) => {
                        if !self.em_tx {
                            self.confirmar()?;
                        }
                        Ok(r)
                    }
                    Err(e) => {
                        (self.raiz, self.cat) = (raiz, cat);
                        Err(e)
                    }
                }
            }
        }
    }

    fn voltar(&mut self) -> Res<()> {
        self.raiz = self.m.raiz();
        self.cat = Arc::new(Catalogo::carregar(&self.m, &self.raiz)?);
        Ok(())
    }
    fn confirmar(&mut self) -> Res<()> {
        let r = self.m.confirmar(&self.raiz);
        match r {
            Ok(_) => {
                self.raiz = self.m.raiz();
                Ok(())
            }
            Err(e) => {
                self.voltar()?;
                Err(e)
            }
        }
    }

    fn por(&mut self, k: &[u8], v: &[u8]) -> Res<()> {
        self.m.inserir(&mut self.raiz, k, v)
    }
    fn tirar(&mut self, k: &[u8]) -> Res<bool> {
        self.m.remover(&mut self.raiz, k)
    }
    fn chaves(&self, p: &[u8]) -> Res<Vec<Vec<u8>>> {
        let mut v = vec![];
        self.m.varrer::<Erro>(&self.raiz, p, depois(p).as_deref(), false, &mut |k, _| {
            v.push(k.to_vec());
            Ok(true)
        })?;
        Ok(v)
    }
    fn mudar_catalogo(&mut self, f: impl FnOnce(&mut Catalogo)) -> Res<()> {
        let mut c = (*self.cat).clone();
        f(&mut c);
        self.por(&[0], &c.bytes())?;
        self.cat = Arc::new(c);
        Ok(())
    }

    // ---------- alterações ----------

    fn alterar(&mut self, c: Cmd, params: &Params) -> Res<Resultado> {
        let mut r = Resultado::default();
        match c {
            Cmd::CriarTabela { nome, se_nao, colunas, unicos } => self.criar_tabela(nome, se_nao, colunas, unicos, params)?,
            Cmd::CriarIndice { nome, tabela, se_nao, unico, campos } => {
                if self.ja_existe(&nome, se_nao)? {
                    return Ok(r);
                }
                self.criar_indice(nome, &tabela, unico, &campos)?;
            }
            Cmd::CriarAresta { nome, se_nao, de, para, colunas } => {
                if self.ja_existe(&nome, se_nao)? {
                    return Ok(r);
                }
                if colunas.iter().any(|c| c.pk || c.unico) {
                    return regra("propriedade de aresta não aceita PRIMARY KEY nem UNIQUE");
                }
                let (de, para) = (min(&self.cat.tabela(&de)?.nome), min(&self.cat.tabela(&para)?.nome));
                let colunas: Vec<_> = colunas.iter().map(coluna).collect();
                repetidas(&colunas)?;
                if let Some(c) = colunas.iter().find(|c| ["origem", "destino"].contains(&min(&c.nome).as_str())) {
                    return regra(format!("{} é um nome reservado em arestas", c.nome));
                }
                self.padroes(&nome, &colunas, params)?;
                self.mudar_catalogo(|c| {
                    let a = Aresta { id: c.novo_id(), nome: nome.clone(), de, para, colunas };
                    c.arestas.insert(min(&nome), Arc::new(a));
                })?;
            }
            Cmd::Remover { tipo, nome, se_existe } => self.remover_definicao(tipo, &nome, se_existe)?,
            Cmd::NovaColuna { tabela, coluna: d } => {
                let t = self.cat.tabela(&tabela)?;
                if d.pk || d.unico {
                    return regra("a coluna nova não pode ser PRIMARY KEY nem UNIQUE; crie um índice depois");
                }
                let mut nova = (*t).clone();
                nova.colunas.push(coluna(&d));
                repetidas(&nova.colunas)?;
                self.padroes(&t.nome, &nova.colunas, params)?;
                let velhas = self.leitura(params).achar(&t.nome, &None)?;
                let padrao = self.padrao(nova.colunas.last().unwrap(), params)?;
                if padrao.nulo() && d.nao_nulo && !velhas.is_empty() {
                    return regra(format!("a tabela já tem linhas; {} NOT NULL precisa de DEFAULT", d.nome));
                }
                self.mudar_catalogo(|c| {
                    c.tabelas.insert(min(&t.nome), Arc::new(nova));
                })?;
                if !padrao.nulo() {
                    for l in velhas {
                        let mut v = l.vals.clone();
                        v.push(padrao.clone());
                        self.por(&chave_linha(t.id, &l.id), &bytes(&v))?;
                    }
                }
            }
            Cmd::Inserir { tabela, colunas, origem, conflito } => return self.inserir(&tabela, colunas, origem, conflito, params),
            Cmd::InserirAresta { aresta, de, para, colunas, valores } => {
                let a = self.cat.aresta(&aresta)?;
                let l = self.leitura(params);
                let (de, para) = (l.valor(&de)?, l.valor(&para)?);
                let valores = valores.iter().map(|e| l.valor(e)).collect::<Res<Vec<_>>>()?;
                self.inserir_aresta(&a, de, para, &colunas, valores, params)?;
                r.afetadas = 1;
            }
            Cmd::ApagarAresta { aresta, de, para } => {
                let a = self.cat.aresta(&aresta)?;
                let l = self.leitura(params);
                let (de, para) = (l.valor(&de)?, l.valor(&para)?);
                let ids = (Leitura::como_id(&*self.cat.tabela(&a.de)?, de), Leitura::como_id(&*self.cat.tabela(&a.para)?, para));
                if let (Some(de), Some(para)) = ids {
                    let k = chave_aresta(a.id, true, &de, &para, 0);
                    for k in self.chaves(&k[..k.len() - 4])? {
                        r.afetadas += self.apagar_aresta(&a, &k)? as u64;
                    }
                }
            }
            Cmd::Atualizar { tabela, mudancas, onde } => r.afetadas = self.atualizar(&tabela, mudancas, onde, params)?,
            Cmd::Apagar { tabela, onde, soltar } => {
                let achadas = self.leitura(params).achar(&tabela, &onde)?;
                r.afetadas = achadas.len() as u64;
                if let Some(a) = self.cat.arestas.get(&min(&tabela)).cloned() {
                    for l in achadas {
                        let Valor::Int(n) = l.id else { unreachable!() };
                        self.apagar_aresta(&a, &chave_aresta(a.id, true, &l.vals[0], &l.vals[1], n as u32))?;
                    }
                    return Ok(r);
                }
                let t = self.cat.tabela(&tabela)?;
                for l in achadas {
                    self.apagar_linha(&t, &l, soltar)?;
                }
            }
            _ => unreachable!("comando tratado antes"),
        }
        Ok(r)
    }

    /// Tabelas, arestas e índices dividem os mesmos nomes.
    fn ja_existe(&self, nome: &str, se_nao: bool) -> Res<bool> {
        let n = min(nome);
        let tem = self.cat.tabelas.contains_key(&n) || self.cat.arestas.contains_key(&n) || self.cat.indices.contains_key(&n);
        if tem && !se_nao {
            return regra(format!("{nome} já existe"));
        }
        Ok(tem)
    }

    fn padrao(&self, c: &Coluna, params: &Params) -> Res<Valor> {
        match &c.padrao {
            Some(p) => self.leitura(params).valor(&Leitor::novo(p)?.expr()?),
            None => Ok(Valor::Nulo),
        }
    }
    /// Confere os valores de DEFAULT já na criação.
    fn padroes(&self, nome: &str, cols: &[Coluna], params: &Params) -> Res<()> {
        for c in cols.iter().filter(|c| c.padrao.is_some()) {
            ajustar(c, nome, self.padrao(c, params)?)?;
        }
        Ok(())
    }

    fn criar_tabela(&mut self, nome: String, se_nao: bool, defs: Vec<DefColuna>, unicos: Vec<Vec<String>>, params: &Params) -> Res<()> {
        if self.ja_existe(&nome, se_nao)? {
            return Ok(());
        }
        let colunas: Vec<_> = defs.iter().map(coluna).collect();
        repetidas(&colunas)?;
        self.padroes(&nome, &colunas, params)?;
        let pks: Vec<usize> = (0..defs.len()).filter(|i| defs[*i].pk).collect();
        if pks.len() > 1 {
            return regra("só uma coluna pode ter PRIMARY KEY; para chave composta, use PRIMARY KEY (a, b)");
        }
        let pk = pks.first().copied();
        if let Some(i) = pk {
            if !matches!(defs[i].tipo, Tipo::Int | Tipo::Texto) {
                return regra("PRIMARY KEY precisa ser INT ou TEXT");
            }
        }
        self.mudar_catalogo(|c| {
            let t = Tabela { id: c.novo_id(), nome: nome.clone(), colunas, pk };
            c.tabelas.insert(min(&nome), Arc::new(t));
        })?;
        let um = defs.iter().filter(|d| d.unico && !d.pk).map(|d| vec![d.nome.clone()]);
        for cols in um.chain(unicos).collect::<Vec<_>>() {
            let base = format!("{nome}_{}_unico", cols.join("_"));
            let campos: Vec<_> = cols.into_iter().map(|c| vec![Passo::Campo(c)]).collect();
            self.ja_existe(&base, false)?;
            self.criar_indice(base, &nome, true, &campos)?;
        }
        Ok(())
    }

    fn criar_indice(&mut self, nome: String, tabela: &str, unico: bool, campos: &[Vec<Passo>]) -> Res<()> {
        let t = self.cat.tabela(tabela)?;
        let mut v = vec![];
        for c in campos {
            let Passo::Campo(n) = &c[0] else { unreachable!() };
            // Aceita também tabela.coluna.
            let (n, resto) = match &c[1..] {
                [Passo::Campo(m), r @ ..] if t.coluna(n).is_none() && min(n) == min(&t.nome) => (m, r),
                r => (n, r),
            };
            let Some(i) = t.coluna(n) else { return Err(Erro::Sql(format!("{} não tem a coluna {n}", t.nome))) };
            if !resto.is_empty() && t.colunas[i].tipo != Tipo::Doc {
                return regra(format!("{n} não é DOC e não tem campos"));
            }
            v.push((i, resto.to_vec()));
        }
        let i = Indice { id: self.cat.proximo, nome: nome.clone(), tabela: min(&t.nome), campos: v, unico };
        self.mudar_catalogo(|c| {
            c.novo_id();
            c.indices.insert(min(&nome), Arc::new(i.clone()));
        })?;
        let p = Params::default();
        for l in self.leitura(&p).achar(&t.nome, &None)? {
            self.indexar(&t, &i, &l)?;
        }
        Ok(())
    }

    fn remover_definicao(&mut self, tipo: &str, nome: &str, se_existe: bool) -> Res<()> {
        let n = min(nome);
        let (ti, ix, ar) = (self.cat.tabelas.get(&n).cloned(), self.cat.indices.get(&n).cloned(), self.cat.arestas.get(&n).cloned());
        let mut limpar = vec![];
        match (tipo, ti, ix, ar) {
            ("tabela", Some(t), ..) => {
                if let Some(a) = self.cat.arestas.values().find(|a| a.de == n || a.para == n) {
                    return regra(format!("a aresta {} usa esta tabela; apague a aresta primeiro", a.nome));
                }
                limpar.push(prefixo(1, t.id));
                limpar.extend(self.cat.indices_de(&t).map(|i| prefixo(4, i.id)));
                self.mudar_catalogo(|c| {
                    c.tabelas.remove(&n);
                    c.indices.retain(|_, i| i.tabela != n);
                })?;
            }
            ("índice", _, Some(i), _) => {
                limpar.push(prefixo(4, i.id));
                self.mudar_catalogo(|c| drop(c.indices.remove(&n)))?;
            }
            ("aresta", _, _, Some(a)) => {
                limpar.extend([prefixo(2, a.id), prefixo(3, a.id)]);
                self.mudar_catalogo(|c| drop(c.arestas.remove(&n)))?;
            }
            _ if se_existe => {}
            _ => return Err(Erro::Sql(format!("{tipo} {nome} não existe"))),
        }
        for p in limpar {
            for k in self.chaves(&p)? {
                self.tirar(&k)?;
            }
        }
        Ok(())
    }

    // ---------- linhas ----------

    fn chave_indice(i: &Indice, l: &Linha) -> (Vec<u8>, Vec<u8>, bool) {
        let vals = campos_indice(i, &l.vals);
        let mut k = prefixo(4, i.id);
        vals.iter().for_each(|v| v.chave(&mut k));
        let (p, mut id) = (k.clone(), vec![]);
        l.id.chave_id(&mut id);
        k.extend(&id);
        (k, p, vals.iter().any(Valor::nulo))
    }

    /// Outra linha com os mesmos valores em um índice único.
    fn rival(&self, t: &Tabela, i: &Indice, l: &Linha) -> Res<Option<Valor>> {
        let (_, p, tem_nulo) = Self::chave_indice(i, l);
        if !i.unico || tem_nulo {
            return Ok(None);
        }
        let meus = campos_indice(i, &l.vals);
        let params = Params::default();
        let leitura = self.leitura(&params);
        let mut r = None;
        self.m.varrer::<Erro>(&self.raiz, &p, depois(&p).as_deref(), false, &mut |_, id| {
            let (id, _) = Valor::de_chave_id(id)?;
            if id != l.id {
                // A chave arredonda números grandes; confere o valor de verdade.
                let o = leitura.linha(t, &id)?.ok_or_else(|| Erro::Corrompido(format!("índice {}", i.nome)))?;
                if campos_indice(i, &o.vals).iter().zip(&meus).all(|(a, b)| a.ordem(b).is_eq()) {
                    r = Some(id);
                }
            }
            Ok(r.is_none())
        })?;
        Ok(r)
    }

    fn indexar(&mut self, t: &Tabela, i: &Indice, l: &Linha) -> Res<()> {
        if self.rival(t, i, l)?.is_some() {
            let v: Vec<_> = campos_indice(i, &l.vals).iter().map(Valor::texto).collect();
            return regra(format!("valor repetido em {} ({})", i.nome, v.join(", ")));
        }
        let (k, ..) = Self::chave_indice(i, l);
        let mut id = vec![];
        l.id.chave_id(&mut id);
        self.por(&k, &id)
    }

    fn indices(&self, t: &Tabela) -> Vec<Arc<Indice>> {
        self.cat.indices_de(t).cloned().collect()
    }

    fn inserir(&mut self, tabela: &str, colunas: Option<Vec<String>>, origem: Origem, conflito: Conflito, params: &Params) -> Res<Resultado> {
        let mut r = Resultado::default();
        if self.cat.arestas.contains_key(&min(tabela)) {
            return regra(format!("{tabela} é uma aresta; use INSERT EDGE {tabela} FROM x TO y"));
        }
        let t = self.cat.tabela(tabela)?;
        let pos = posicoes(&t.colunas, &colunas, &t.nome)?;
        let linhas = {
            let l = self.leitura(params);
            match origem {
                Origem::Valores(v) => v.iter().map(|v| v.iter().map(|e| l.valor(e)).collect()).collect::<Res<Vec<Vec<_>>>>()?,
                Origem::Consulta(q) => l.consultar(&q)?.linhas,
            }
        };
        let padroes = t.colunas.iter().map(|c| self.padrao(c, params)).collect::<Res<Vec<_>>>()?;
        let indices = self.indices(&t);
        for dados in linhas {
            if dados.len() != pos.len() {
                return Err(Erro::Sql(format!("{} espera {} valores, mas recebeu {}", t.nome, pos.len(), dados.len())));
            }
            let mut vals = padroes.clone();
            for (p, v) in pos.iter().zip(dados) {
                vals[*p] = v;
            }
            let id = match t.pk {
                Some(i) if !(vals[i].nulo() && t.colunas[i].tipo == Tipo::Int) => {
                    if vals[i].nulo() {
                        return regra(format!("{}.{} é a chave e não pode ser nulo", t.nome, t.colunas[i].nome));
                    }
                    ajustar(&t.colunas[i], &t.nome, vals[i].clone())?
                }
                _ => self.proximo_id(&t)?,
            };
            if let Some(i) = t.pk {
                vals[i] = id.clone();
            }
            let vals = vals.into_iter().zip(&t.colunas).map(|(v, c)| ajustar(c, &t.nome, v)).collect::<Res<Vec<_>>>()?;
            let nova = Linha { id, vals };
            let mut rivais = vec![];
            if self.m.ler(&self.raiz, &chave_linha(t.id, &nova.id))?.is_some() {
                if conflito == Conflito::Erro {
                    return regra(format!("a chave {} já existe em {}", nova.id.texto(), t.nome));
                }
                rivais.push(nova.id.clone());
            }
            if conflito != Conflito::Erro {
                for i in &indices {
                    rivais.extend(self.rival(&t, i, &nova)?);
                }
            }
            if !rivais.is_empty() {
                if conflito == Conflito::Ignora {
                    continue;
                }
                for id in rivais {
                    let l = self.leitura(params).linha(&t, &id)?;
                    if let Some(l) = l {
                        if id == nova.id {
                            self.desindexar(&t, &l)?; // a linha é trocada, e as arestas continuam
                        } else {
                            self.apagar_linha(&t, &l, false)?;
                        }
                    }
                }
            }
            for i in &indices {
                self.indexar(&t, i, &nova)?;
            }
            self.por(&chave_linha(t.id, &nova.id), &bytes(&nova.vals))?;
            r.afetadas += 1;
            r.ultimo_id = Some(nova.id);
        }
        Ok(r)
    }

    fn proximo_id(&self, t: &Tabela) -> Res<Valor> {
        let p = prefixo(1, t.id);
        let mut ultimo = 0;
        self.m.varrer::<Erro>(&self.raiz, &p, depois(&p).as_deref(), true, &mut |k, _| {
            if let (Valor::Int(i), _) = Valor::de_chave_id(&k[5..])? {
                ultimo = i.max(0);
            }
            Ok(false)
        })?;
        ultimo.checked_add(1).map(Valor::Int).map_or_else(|| regra("acabaram os números para a chave"), Ok)
    }

    fn desindexar(&mut self, t: &Tabela, l: &Linha) -> Res<()> {
        for i in self.indices(t) {
            self.tirar(&Self::chave_indice(&i, l).0)?;
        }
        Ok(())
    }

    /// Arestas ligadas à linha, como (aresta, chave de saída).
    fn ligadas(&self, t: &Tabela, id: &Valor) -> Res<Vec<(Arc<Aresta>, Vec<u8>)>> {
        let (n, mut v) = (min(&t.nome), vec![]);
        for a in self.cat.arestas.values() {
            if a.de == n {
                v.extend(self.chaves(&prefixo_ponta(a.id, true, id))?.into_iter().map(|k| (a.clone(), k)));
            }
            if a.para == n {
                for k in self.chaves(&prefixo_ponta(a.id, false, id))? {
                    let (de, para, n) = abrir_aresta(&k)?;
                    if a.de != a.para || de != para {
                        v.push((a.clone(), chave_aresta(a.id, true, &de, &para, n)));
                    }
                }
            }
        }
        Ok(v)
    }

    fn apagar_linha(&mut self, t: &Tabela, l: &Linha, soltar: bool) -> Res<()> {
        let ligadas = self.ligadas(t, &l.id)?;
        if let (Some((a, _)), false) = (ligadas.first(), soltar) {
            return regra(format!(
                "a linha {} de {} tem arestas ({}); use DETACH DELETE para apagar tudo junto",
                l.id.texto(), t.nome, a.nome
            ));
        }
        for (a, k) in ligadas {
            self.apagar_aresta(&a, &k)?;
        }
        self.desindexar(t, l)?;
        self.tirar(&chave_linha(t.id, &l.id))?;
        Ok(())
    }

    fn atualizar(&mut self, nome: &str, mudancas: Vec<(Vec<Passo>, Expr)>, onde: Option<Expr>, params: &Params) -> Res<u64> {
        let aresta = self.cat.arestas.get(&min(nome)).cloned();
        let colunas = match &aresta {
            Some(a) => a.colunas.clone(),
            None => self.cat.tabela(nome)?.colunas.clone(),
        };
        let (achadas, prontas) = {
            let l = self.leitura(params);
            let mut m = vec![];
            for (c, e) in mudancas {
                let Passo::Campo(n) = &c[0] else { unreachable!() };
                let Some(i) = colunas.iter().position(|c| min(&c.nome) == min(n)) else {
                    return Err(Erro::Sql(format!("{nome} não tem a coluna {n} para mudar")));
                };
                if c.len() > 1 && colunas[i].tipo != Tipo::Doc {
                    return regra(format!("{n} não é DOC e não tem campos"));
                }
                m.push((i, c[1..].to_vec(), l.ligar_em(nome, &e)?));
            }
            let achadas = l.achar(nome, &onde)?;
            // Calcula tudo sobre os valores antigos antes de mudar qualquer linha.
            let base = if aresta.is_some() { 2 } else { 0 };
            let mut novas = vec![];
            for a in &achadas {
                let mut v = a.vals.clone();
                for (i, p, e) in &m {
                    let x = l.calcular_em(e, a)?;
                    let x = if p.is_empty() { x } else { mudar(std::mem::replace(&mut v[base + i], Valor::Nulo), p, x)? };
                    v[base + i] = ajustar(&colunas[*i], nome, x)?;
                }
                novas.push(v);
            }
            (achadas, novas)
        };
        let n = achadas.len() as u64;
        if let Some(a) = aresta {
            for (l, v) in achadas.iter().zip(prontas) {
                let Valor::Int(num) = l.id else { unreachable!() };
                self.por(&chave_aresta(a.id, true, &l.vals[0], &l.vals[1], num as u32), &bytes(&v[2..]))?;
            }
            return Ok(n);
        }
        let t = self.cat.tabela(nome)?;
        // Tira todas antes de pôr, para `SET id = id + 1` não esbarrar nas vizinhas.
        for l in &achadas {
            self.desindexar(&t, l)?;
        }
        let mut novas = vec![];
        for (l, vals) in achadas.iter().zip(prontas) {
            let id = t.pk.map_or(l.id.clone(), |i| vals[i].clone());
            if id != l.id {
                if id.nulo() {
                    return regra(format!("a chave de {} não pode ser nula", t.nome));
                }
                if let Some((a, _)) = self.ligadas(&t, &l.id)?.first() {
                    return regra(format!("a linha {} tem arestas ({}); a chave não pode mudar", l.id.texto(), a.nome));
                }
                self.tirar(&chave_linha(t.id, &l.id))?;
            }
            novas.push((l.id.clone(), Linha { id, vals }));
        }
        let indices = self.indices(&t);
        for (antiga, l) in &novas {
            let k = chave_linha(t.id, &l.id);
            if *antiga != l.id && self.m.ler(&self.raiz, &k)?.is_some() {
                return regra(format!("a chave {} já existe em {}", l.id.texto(), t.nome));
            }
            self.por(&k, &bytes(&l.vals))?;
        }
        for (_, l) in &novas {
            for i in &indices {
                self.indexar(&t, i, l)?;
            }
        }
        Ok(n)
    }

    // ---------- arestas ----------

    fn inserir_aresta(&mut self, a: &Aresta, de: Valor, para: Valor, colunas: &Option<Vec<String>>, valores: Vec<Valor>, params: &Params) -> Res<()> {
        let mut ids = vec![];
        for (v, nome) in [(de, &a.de), (para, &a.para)] {
            let t = self.cat.tabela(nome)?;
            let texto = v.texto();
            let id = Leitura::como_id(&t, v);
            let tem = match &id {
                Some(id) => self.m.ler(&self.raiz, &chave_linha(t.id, id))?.is_some(),
                None => false,
            };
            if !tem {
                return regra(format!("{} não tem a linha {texto}", t.nome));
            }
            ids.extend(id);
        }
        let (para, de) = (ids.pop().unwrap(), ids.pop().unwrap());
        let mut vals = a.colunas.iter().map(|c| self.padrao(c, params)).collect::<Res<Vec<_>>>()?;
        if !valores.is_empty() || colunas.is_some() {
            let pos = posicoes(&a.colunas, colunas, &a.nome)?;
            if pos.len() != valores.len() {
                return Err(Erro::Sql(format!("{} espera {} valores, mas recebeu {}", a.nome, pos.len(), valores.len())));
            }
            for (p, v) in pos.into_iter().zip(valores) {
                vals[p] = v;
            }
        }
        let vals = vals.into_iter().zip(&a.colunas).map(|(v, c)| ajustar(c, &a.nome, v)).collect::<Res<Vec<_>>>()?;
        let k = chave_aresta(a.id, true, &de, &para, 0);
        let mut n = 0;
        self.m.varrer::<Erro>(&self.raiz, &k[..k.len() - 4], depois(&k[..k.len() - 4]).as_deref(), true, &mut |k, _| {
            n = abrir_aresta(k)?.2 + 1;
            Ok(false)
        })?;
        self.por(&chave_aresta(a.id, true, &de, &para, n), &bytes(&vals))?;
        self.por(&chave_aresta(a.id, false, &de, &para, n), &[])
    }

    /// `k` é a chave no sentido de saída.
    fn apagar_aresta(&mut self, a: &Aresta, k: &[u8]) -> Res<bool> {
        let (de, para, n) = abrir_aresta(k)?;
        self.tirar(&chave_aresta(a.id, false, &de, &para, n))?;
        self.tirar(k)
    }

    // ---------- conferência ----------

    /// Lê tudo e confere índices e arestas contra as linhas.
    pub fn verificar(&self) -> Res<u64> {
        let n = self.m.verificar()?;
        let params = Params::default();
        let l = self.leitura(&params);
        let ruim = |m: String| Err(Erro::Corrompido(m));
        for t in self.cat.tabelas.values() {
            let linhas = l.achar(&t.nome, &None)?;
            for i in self.cat.indices_de(t) {
                for x in &linhas {
                    if self.m.ler(&self.raiz, &Self::chave_indice(i, x).0)?.is_none() {
                        return ruim(format!("índice {} sem a linha {}", i.nome, x.id.texto()));
                    }
                }
                if self.chaves(&prefixo(4, i.id))?.len() != linhas.len() {
                    return ruim(format!("índice {} tem entradas sobrando", i.nome));
                }
            }
        }
        for a in self.cat.arestas.values() {
            let (de, para) = (self.cat.tabela(&a.de)?, self.cat.tabela(&a.para)?);
            let ida = self.chaves(&prefixo(2, a.id))?;
            if ida.len() != self.chaves(&prefixo(3, a.id))?.len() {
                return ruim(format!("aresta {} com sentidos diferentes", a.nome));
            }
            for k in ida {
                let (d, p, n) = abrir_aresta(&k)?;
                let volta = self.m.ler(&self.raiz, &chave_aresta(a.id, false, &d, &p, n))?.is_some();
                if !volta || l.linha(&de, &d)?.is_none() || l.linha(&para, &p)?.is_none() {
                    return ruim(format!("aresta {} de {} para {}", a.nome, d.texto(), p.texto()));
                }
            }
        }
        Ok(n)
    }

    /// Commits recentes: número e data em UTC.
    pub fn historico(&self, max: usize) -> Res<Vec<(u64, String)>> {
        Ok(self.m.historico(max)?.into_iter().map(|c| (c.numero, data(c.horario))).collect())
    }

    /// Comandos que recriam a estrutura do banco.
    pub fn esquema(&self) -> Vec<String> {
        let aspas = |n: &str| {
            let simples = n.chars().all(|c| c.is_alphanumeric() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit());
            if simples { n.to_string() } else { format!("\"{}\"", n.replace('"', "\"\"")) }
        };
        let col = |c: &Coluna, pk: bool| {
            let mut s = format!("{} {}", aspas(&c.nome), c.tipo.nome());
            if pk {
                s += " PRIMARY KEY";
            }
            if c.nao_nulo {
                s += " NOT NULL";
            }
            if let Some(p) = &c.padrao {
                s += &format!(" DEFAULT {p}");
            }
            s
        };
        let mut v = vec![];
        for t in self.cat.tabelas.values() {
            let c: Vec<_> = t.colunas.iter().enumerate().map(|(i, c)| col(c, t.pk == Some(i))).collect();
            v.push(format!("CREATE TABLE {} (\n  {}\n);", aspas(&t.nome), c.join(",\n  ")));
            for i in self.cat.indices_de(t) {
                let campos: Vec<_> = i
                    .campos
                    .iter()
                    .map(|(c, p)| {
                        p.iter().fold(aspas(&t.colunas[*c].nome), |s, p| match p {
                            Passo::Campo(n) => format!("{s}.{}", aspas(n)),
                            Passo::Item(n) => format!("{s}[{n}]"),
                        })
                    })
                    .collect();
                let u = if i.unico { "UNIQUE " } else { "" };
                v.push(format!("CREATE {u}INDEX {} ON {} ({});", aspas(&i.nome), aspas(&t.nome), campos.join(", ")));
            }
        }
        for a in self.cat.arestas.values() {
            let c: Vec<_> = a.colunas.iter().map(|c| col(c, false)).collect();
            let c = if c.is_empty() { String::new() } else { format!(" ({})", c.join(", ")) };
            let t = |n: &String| aspas(self.cat.tabelas.get(n).map_or(n, |t| &t.nome));
            v.push(format!("CREATE EDGE {} FROM {} TO {}{c};", aspas(&a.nome), t(&a.de), t(&a.para)));
        }
        v
    }
}
