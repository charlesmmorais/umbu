//! Mídia simulada: flash NOR ou cartão com cache, com cortes de energia.
//!
//! Cada gravação, apagamento ou sincronização conta como uma operação.
//! O corte acontece *durante* a operação marcada e a deixa pela metade.

use crate::sorte::Sorte;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tipo {
    /// Gravação direta; só muda bits de 1 para 0; apaga por página.
    Flash,
    /// Aceita regravação, mas guarda em cache até sincronizar.
    /// O corte pode estragar o bloco inteiro e gravar fora de ordem.
    Cartao,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub tipo: Tipo,
    pub tamanho: usize,
    pub pagina: usize,
    pub bloco: usize,
    /// A região atingida pelo corte pode ser lida de um jeito em um boot e de
    /// outro no seguinte.
    pub instavel: bool,
    /// A sincronização responde "pronto" sem gravar.
    pub mente: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SemEnergia;

/// Limite de acessos entre dois boots; acima disso o motor está em laço.
const LIMITE: u64 = 20_000_000;

#[derive(Clone)]
pub struct Midia {
    pub cfg: Config,
    /// O que sobrevive ao corte.
    dura: Vec<u8>,
    /// O que o programa enxerga (só difere de `dura` no cartão).
    vista: Vec<u8>,
    pendentes: Vec<(usize, Vec<u8>)>,
    /// Byte -> valor alternativo, lido nos boots ruins.
    instaveis: BTreeMap<usize, u8>,
    boot_ruim: bool,
    pub ops: u64,
    acessos: u64,
    pub corte: Option<u64>,
    pub desligada: bool,
    sorte: Sorte,
}

impl Midia {
    pub fn nova(cfg: Config, semente: u64) -> Self {
        assert!(cfg.tamanho % cfg.pagina == 0 && cfg.pagina % cfg.bloco == 0);
        Self {
            cfg,
            dura: vec![0xFF; cfg.tamanho],
            vista: vec![0xFF; cfg.tamanho],
            pendentes: vec![],
            instaveis: BTreeMap::new(),
            boot_ruim: false,
            ops: 0,
            acessos: 0,
            corte: None,
            desligada: false,
            sorte: Sorte::nova(semente),
        }
    }

    pub fn semear(&mut self, semente: u64) {
        self.sorte = Sorte::nova(semente);
    }

    pub fn sortear(&mut self) -> u64 {
        self.sorte.u64()
    }

    /// Liga de novo depois de um corte (ou reinicia, se não houve corte).
    pub fn religar(&mut self) {
        if !self.desligada {
            self.perder_cache(None);
        }
        self.desligada = false;
        self.corte = None;
        self.acessos = 0;
        self.boot_ruim = self.cfg.instavel && self.sorte.chance(50);
        self.vista.copy_from_slice(&self.dura);
    }

    fn acesso(&mut self) -> Result<(), SemEnergia> {
        if self.desligada {
            return Err(SemEnergia);
        }
        self.acessos += 1;
        assert!(self.acessos < LIMITE, "laço: acessos demais em um boot");
        Ok(())
    }

    /// Devolve `true` se o corte acontece nesta operação.
    fn operacao(&mut self) -> Result<bool, SemEnergia> {
        self.acesso()?;
        self.ops += 1;
        Ok(self.corte == Some(self.ops))
    }

    /// Até onde há algo gravado, para simular o tamanho de um arquivo.
    pub fn ocupado(&self) -> usize {
        self.vista.iter().rposition(|b| *b != 0xFF).map_or(0, |i| i + 1)
    }

    pub fn ler(&mut self, pos: usize, buf: &mut [u8]) -> Result<(), SemEnergia> {
        self.acesso()?;
        buf.copy_from_slice(&self.vista[pos..pos + buf.len()]);
        if self.boot_ruim {
            for (&p, &v) in self.instaveis.range(pos..pos + buf.len()) {
                buf[p - pos] = v;
            }
        }
        Ok(())
    }

    pub fn gravar(&mut self, pos: usize, dados: &[u8]) -> Result<(), SemEnergia> {
        assert!(pos + dados.len() <= self.cfg.tamanho, "gravação fora da mídia");
        let corta = self.operacao()?;
        match self.cfg.tipo {
            Tipo::Flash => {
                // Sobre uma região instável, o programa não tem como saber que errou.
                let confere = !self.cfg.instavel;
                for (i, &d) in dados.iter().enumerate().filter(|_| confere) {
                    assert!(self.vista[pos + i] & d == d, "flash: bit 0 virando 1 sem apagar");
                }
                if corta {
                    self.gravar_pela_metade(pos, dados);
                    self.desligada = true;
                    return Err(SemEnergia);
                }
                for (i, &d) in dados.iter().enumerate() {
                    self.programar(pos + i, d);
                }
            }
            Tipo::Cartao => {
                self.pendentes.push((pos, dados.to_vec()));
                if corta {
                    self.desligada = true;
                    self.perder_cache(Some(self.pendentes.len() - 1));
                    return Err(SemEnergia);
                }
                self.vista[pos..pos + dados.len()].copy_from_slice(dados);
            }
        }
        Ok(())
    }

    fn programar(&mut self, p: usize, d: u8) {
        self.dura[p] &= d;
        self.vista[p] = self.dura[p];
        if let Some(a) = self.instaveis.get_mut(&p) {
            *a &= d;
        }
    }

    fn gravar_pela_metade(&mut self, pos: usize, dados: &[u8]) {
        let n = dados.len();
        // Um quarto dos cortes cai no último instante: tudo gravado, nada confirmado.
        let k = if self.sorte.chance(25) { n } else { self.sorte.ate(n + 1) };
        let antes: Vec<u8> = self.dura[pos..pos + n].to_vec();
        for i in 0..k {
            self.programar(pos + i, dados[i]);
        }
        for i in k..(k + 4).min(n) {
            let parcial = dados[i] | self.sorte.u64() as u8;
            self.programar(pos + i, parcial);
        }
        if self.cfg.instavel {
            for i in k.saturating_sub(4)..(k + 4).min(n) {
                // Bits recém-programados podem voltar a ser lidos como 1.
                let alt = self.dura[pos + i] | (self.sorte.u64() as u8 & antes[i]);
                self.instaveis.insert(pos + i, alt);
            }
        }
    }

    /// Apaga uma página inteira (flash).
    pub fn apagar(&mut self, pos: usize) -> Result<(), SemEnergia> {
        let pg = self.cfg.pagina;
        assert!(pos % pg == 0 && pos < self.cfg.tamanho, "apagamento desalinhado");
        let corta = self.operacao()?;
        if corta {
            match self.sorte.ate(3) {
                0 => {} // mal começou
                1 => {
                    for p in pos..pos + pg {
                        self.dura[p] |= self.sorte.u64() as u8;
                    }
                }
                _ => {
                    // Parece limpa, mas pode não estar.
                    let antes = self.dura[pos..pos + pg].to_vec();
                    self.dura[pos..pos + pg].fill(0xFF);
                    self.limpar_instaveis(pos, pg);
                    if self.cfg.instavel {
                        for (i, a) in antes.iter().enumerate() {
                            let alt = a | self.sorte.u64() as u8 | self.sorte.u64() as u8;
                            self.instaveis.insert(pos + i, alt);
                        }
                    }
                }
            }
            self.desligada = true;
            return Err(SemEnergia);
        }
        self.dura[pos..pos + pg].fill(0xFF);
        self.vista[pos..pos + pg].fill(0xFF);
        self.limpar_instaveis(pos, pg);
        Ok(())
    }

    fn limpar_instaveis(&mut self, pos: usize, n: usize) {
        let ps: Vec<usize> = self.instaveis.range(pos..pos + n).map(|x| *x.0).collect();
        for p in ps {
            self.instaveis.remove(&p);
        }
    }

    pub fn sincronizar(&mut self) -> Result<(), SemEnergia> {
        let corta = self.operacao()?;
        if corta {
            self.desligada = true;
            self.perder_cache(None);
            return Err(SemEnergia);
        }
        if !self.cfg.mente {
            for (p, d) in std::mem::take(&mut self.pendentes) {
                self.dura[p..p + d.len()].copy_from_slice(&d);
            }
        }
        Ok(())
    }

    /// Corte com cache: cada bloco pendente pode ou não ter chegado à mídia,
    /// e o bloco que estava sendo gravado sai estragado por inteiro.
    fn perder_cache(&mut self, atual: Option<usize>) {
        let b = self.cfg.bloco;
        let pend = std::mem::take(&mut self.pendentes);
        if pend.is_empty() {
            return;
        }
        let vitima = atual.unwrap_or_else(|| self.sorte.ate(pend.len()));
        let n_blocos = pend[vitima].1.len().div_ceil(b).max(1);
        let bloco_vitima = pend[vitima].0 / b + self.sorte.ate(n_blocos);
        for (p, d) in &pend {
            let mut i = 0;
            while i < d.len() {
                let fim = ((p + i) / b + 1) * b - p;
                let fim = fim.min(d.len());
                if self.sorte.chance(50) {
                    self.dura[p + i..p + fim].copy_from_slice(&d[i..fim]);
                }
                i = fim;
            }
        }
        if self.sorte.chance(70) {
            for p in bloco_vitima * b..((bloco_vitima + 1) * b).min(self.cfg.tamanho) {
                self.dura[p] = self.sorte.u64() as u8;
            }
        }
    }
}
