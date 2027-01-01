//! Onde os bytes ficam: arquivo do sistema ou memória.

use crate::erro::{Erro, Res};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub trait Armazem {
    fn tamanho(&mut self) -> io::Result<u64>;
    fn ler(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<()>;
    fn gravar(&mut self, pos: u64, dados: &[u8]) -> io::Result<()>;
    fn cortar(&mut self, tamanho: u64) -> io::Result<()>;
    fn sincronizar(&mut self) -> io::Result<()>;
}

pub struct Arquivo(File);

impl Arquivo {
    /// Abre ou cria, e trava o arquivo para este processo.
    pub fn abrir(caminho: &Path) -> Res<Self> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(caminho)
            .map_err(|e| Erro::Midia(format!("{}: {e}", caminho.display())))?;
        match f.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(Erro::EmUso(format!("{} já está aberto em outro programa ou conexão", caminho.display())))
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        #[cfg(unix)]
        if f.metadata()?.len() == 0 {
            // Garante que o nome do arquivo novo também sobreviva a um corte.
            let pasta = caminho.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            File::open(pasta)?.sync_all()?;
        }
        Ok(Self(f))
    }
}

impl Armazem for Arquivo {
    fn tamanho(&mut self) -> io::Result<u64> {
        Ok(self.0.metadata()?.len())
    }
    fn ler(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
        self.0.seek(SeekFrom::Start(pos))?;
        self.0.read_exact(buf)
    }
    fn gravar(&mut self, pos: u64, dados: &[u8]) -> io::Result<()> {
        self.0.seek(SeekFrom::Start(pos))?;
        self.0.write_all(dados)
    }
    fn cortar(&mut self, tamanho: u64) -> io::Result<()> {
        self.0.set_len(tamanho)
    }
    fn sincronizar(&mut self) -> io::Result<()> {
        self.0.sync_all()
    }
}

#[derive(Default)]
pub struct Memoria(Vec<u8>);

impl Armazem for Memoria {
    fn tamanho(&mut self) -> io::Result<u64> {
        Ok(self.0.len() as u64)
    }
    fn ler(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
        let p = pos as usize;
        let d = self.0.get(p..p + buf.len()).ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(d);
        Ok(())
    }
    fn gravar(&mut self, pos: u64, dados: &[u8]) -> io::Result<()> {
        let fim = pos as usize + dados.len();
        if self.0.len() < fim {
            self.0.resize(fim, 0);
        }
        self.0[pos as usize..fim].copy_from_slice(dados);
        Ok(())
    }
    fn cortar(&mut self, tamanho: u64) -> io::Result<()> {
        self.0.truncate(tamanho as usize);
        Ok(())
    }
    fn sincronizar(&mut self) -> io::Result<()> {
        Ok(())
    }
}
