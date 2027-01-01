//! Adaptador do sequential-storage (mapa com busca linear, uma chave por vez).

use crate::midia::SemEnergia;
use crate::motor::*;
use embedded_storage_async::nor_flash::*;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{Key, MapConfig, MapStorage, SerializationError};

struct Adaptador(M);

impl NorFlashError for SemEnergia {
    fn kind(&self) -> NorFlashErrorKind {
        NorFlashErrorKind::Other
    }
}
impl ErrorType for Adaptador {
    type Error = SemEnergia;
}
impl ReadNorFlash for Adaptador {
    const READ_SIZE: usize = 4;
    async fn read(&mut self, o: u32, b: &mut [u8]) -> Result<(), SemEnergia> {
        self.0.borrow_mut().ler(o as usize, b)
    }
    fn capacity(&self) -> usize {
        self.0.borrow().cfg.tamanho
    }
}
impl NorFlash for Adaptador {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;
    async fn erase(&mut self, de: u32, ate: u32) -> Result<(), SemEnergia> {
        for p in (de..ate).step_by(4096) {
            self.0.borrow_mut().apagar(p as usize)?;
        }
        Ok(())
    }
    async fn write(&mut self, o: u32, b: &[u8]) -> Result<(), SemEnergia> {
        self.0.borrow_mut().gravar(o as usize, b)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct K(Chave);

impl Key for K {
    fn serialize_into(&self, b: &mut [u8]) -> Result<usize, SerializationError> {
        let n = self.0.len();
        if b.len() < n + 1 {
            return Err(SerializationError::BufferTooSmall);
        }
        b[0] = n as u8;
        b[1..=n].copy_from_slice(&self.0);
        Ok(n + 1)
    }
    fn deserialize_from(b: &[u8]) -> Result<(Self, usize), SerializationError> {
        let n = *b.first().ok_or(SerializationError::BufferTooSmall)? as usize;
        let k = b.get(1..=n).ok_or(SerializationError::BufferTooSmall)?;
        Ok((K(k.to_vec()), n + 1))
    }
}

type Mapa = MapStorage<K, Adaptador, Cache<Uncached, Uncached, Uncached, K>>;

struct Seq {
    mapa: Mapa,
    m: M,
}

fn mapa(m: &M) -> Mapa {
    let fim = m.borrow().cfg.tamanho as u32;
    MapStorage::new(Adaptador(m.clone()), MapConfig::new(0..fim), Cache::new_uncached())
}

impl Motor for Seq {
    // O primeiro byte do valor diz se a chave existe (1) ou foi apagada (0).
    fn aplicar(&mut self, tx: &Transacao) -> Result<(), Falha> {
        let mut buf = [0u8; 2048];
        for (k, v) in tx {
            let mut d = vec![v.is_some() as u8];
            d.extend(v.iter().flatten());
            executar(self.mapa.store_item(&mut buf, &K(k.clone()), &d.as_slice()))
                .map_err(|e| traduzir(&self.m, e))?;
        }
        Ok(())
    }

    fn ler_tudo(&mut self, universo: &[Chave]) -> Result<Estado, Falha> {
        let mut buf = [0u8; 2048];
        let mut s = Estado::new();
        for k in universo {
            let v: Option<&[u8]> = executar(self.mapa.fetch_item(&mut buf, &K(k.clone())))
                .map_err(|e| traduzir(&self.m, e))?;
            if let Some([1, v @ ..]) = v {
                s.insert(k.clone(), v.to_vec());
            }
        }
        Ok(s)
    }
}

/// Com `forcar`, grava transações de várias chaves uma a uma, só para mostrar
/// o que acontece sem transação de verdade.
pub struct FabricaSeq {
    pub forcar: bool,
}

impl Fabrica for FabricaSeq {
    fn nome(&self) -> String {
        let s = if self.forcar { ", várias chaves" } else { ", uma chave" };
        format!("sequential-storage 8.0.2{s}")
    }
    fn multichave(&self) -> bool {
        self.forcar
    }
    fn formatar(&self, m: &M) -> Result<(), Falha> {
        executar(mapa(m).erase_all()).map_err(|e| traduzir(m, e))
    }
    fn abrir(&self, m: &M) -> Result<Box<dyn Motor>, Falha> {
        Ok(Box::new(Seq { mapa: mapa(m), m: m.clone() }))
    }
}
