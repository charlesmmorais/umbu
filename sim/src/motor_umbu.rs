//! Adaptador do motor de arquivo do Umbu, usado no desktop.

use crate::midia::SemEnergia;
use crate::motor::*;
use std::io;
use umbu::armazem::Armazem;
use umbu::motor::{Motor as Nucleo, Opcoes};

struct Adaptador {
    m: M,
    sem_sync: bool,
}
// O simulador usa cada banco em uma única thread; `Send` só é exigido pela DLL.
unsafe impl Send for Adaptador {}

fn io(r: Result<(), SemEnergia>) -> io::Result<()> {
    r.map_err(|_| io::Error::other("sem energia"))
}

impl Armazem for Adaptador {
    fn tamanho(&mut self) -> io::Result<u64> {
        Ok(self.m.borrow().ocupado().next_multiple_of(4096) as u64)
    }
    fn ler(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
        io(self.m.borrow_mut().ler(pos as usize, buf))
    }
    fn gravar(&mut self, pos: u64, dados: &[u8]) -> io::Result<()> {
        io(self.m.borrow_mut().gravar(pos as usize, dados))
    }
    fn cortar(&mut self, n: u64) -> io::Result<()> {
        let fim = self.m.borrow().ocupado();
        if fim > n as usize {
            io(self.m.borrow_mut().gravar(n as usize, &vec![0xFF; fim - n as usize]))?;
        }
        Ok(())
    }
    fn sincronizar(&mut self) -> io::Result<()> {
        if self.sem_sync {
            return Ok(());
        }
        io(self.m.borrow_mut().sincronizar())
    }
}

struct Umbu {
    n: Nucleo,
    m: M,
}

impl Motor for Umbu {
    fn aplicar(&mut self, tx: &Transacao) -> Result<(), Falha> {
        let mut r = self.n.raiz();
        for (k, v) in tx {
            match v {
                Some(v) => self.n.inserir(&mut r, k, v),
                None => self.n.remover(&mut r, k).map(|_| ()),
            }
            .map_err(|e| traduzir(&self.m, e))?;
        }
        self.n.confirmar(&r).map(|_| ()).map_err(|e| traduzir(&self.m, e))
    }
    fn ler_tudo(&mut self, _: &[Chave]) -> Result<Estado, Falha> {
        let mut s = Estado::new();
        self.n
            .varrer::<umbu::Erro>(&self.n.raiz(), &[], None, false, &mut |k, v| {
                s.insert(k.to_vec(), v.to_vec());
                Ok(true)
            })
            .map_err(|e| traduzir(&self.m, e))?;
        Ok(s)
    }
}

pub struct FabricaUmbu {
    pub sem_sync: bool,
    pub com_senha: bool,
}

impl FabricaUmbu {
    fn novo(&self, m: &M) -> Result<Nucleo, Falha> {
        // Custo mínimo na senha: aqui se testam os cortes, e o banco abre milhares de vezes.
        let o = Opcoes { senha: self.com_senha.then(|| "s".into()), custo: Some((8, 1)), ..Default::default() };
        let mut n = Nucleo::abrir_com(Box::new(Adaptador { m: m.clone(), sem_sync: self.sem_sync }), &o)
            .map_err(|e| traduzir(m, e))?;
        // Limite baixo, para a compactação acontecer várias vezes por caso.
        n.compactar_min = 80 * 1024;
        Ok(n)
    }
}

impl Fabrica for FabricaUmbu {
    fn nome(&self) -> String {
        match (self.sem_sync, self.com_senha) {
            (true, _) => "umbu sabotado: sem sincronizar",
            (_, true) => "umbu com senha",
            _ => "umbu",
        }
        .into()
    }
    fn formatar(&self, m: &M) -> Result<(), Falha> {
        self.novo(m).map(|_| ())
    }
    fn abrir(&self, m: &M) -> Result<Box<dyn Motor>, Falha> {
        Ok(Box::new(Umbu { n: self.novo(m)?, m: m.clone() }))
    }
}
