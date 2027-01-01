//! Programa mínimo para medir quanto cada motor ocupa em um ESP32-C3 (RISC-V).
//! Não roda em placa: os acessos à flash são leituras e escritas em endereços
//! fictícios, só para o compilador não eliminar o código.
#![no_std]
#![no_main]

use core::future::Future;
use core::pin::pin;
use core::ptr::{read_volatile, write_volatile};
use core::task::{Context, Poll, Waker};

#[panic_handler]
fn panico(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

const REG: *mut u32 = 0x6000_0000 as *mut u32;

#[allow(dead_code)]
fn toca(x: u32) -> u32 {
    unsafe {
        write_volatile(REG, x);
        read_volatile(REG)
    }
}

#[allow(dead_code)]
fn rodar<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[allow(dead_code)]
struct Flash;
#[allow(dead_code)]
impl Flash {
    fn ler(&self, p: u32, b: &mut [u8]) {
        for (i, x) in b.iter_mut().enumerate() {
            *x = toca(p + i as u32) as u8;
        }
    }
    fn gravar(&self, p: u32, b: &[u8]) {
        for (i, x) in b.iter().enumerate() {
            toca(p + i as u32 + *x as u32);
        }
    }
}

#[cfg(feature = "ekv")]
mod alvo {
    use super::*;
    use core::convert::Infallible;
    use ekv::flash::PageID;
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;

    impl ekv::flash::Flash for Flash {
        type Error = Infallible;
        fn page_count(&self) -> usize {
            256
        }
        async fn erase(&mut self, p: PageID) -> Result<(), Infallible> {
            toca(p.index() as u32);
            Ok(())
        }
        async fn read(&mut self, p: PageID, o: usize, d: &mut [u8]) -> Result<(), Infallible> {
            self.ler((p.index() * 4096 + o) as u32, d);
            Ok(())
        }
        async fn write(&mut self, p: PageID, o: usize, d: &[u8]) -> Result<(), Infallible> {
            self.gravar((p.index() * 4096 + o) as u32, d);
            Ok(())
        }
    }

    type Db = ekv::Database<Flash, NoopRawMutex>;
    /// Tamanho do banco na RAM, gravado no binário para a medição ler.
    #[no_mangle]
    #[used]
    pub static RAM_DO_BANCO: u32 = core::mem::size_of::<Db>() as u32;

    pub fn usar() {
        let db = Db::new(Flash, ekv::Config::default());
        rodar(async {
            if db.mount().await.is_err() {
                let _ = db.format().await;
            }
            let (mut k, mut v) = ([0u8; 64], [0u8; 256]);
            Flash.ler(0, &mut k);
            let mut w = db.write_transaction().await;
            toca(w.write(&k[..32], &v).await.is_ok() as u32);
            toca(w.delete(&k).await.is_ok() as u32);
            toca(w.commit().await.is_ok() as u32);
            let r = db.read_transaction().await;
            if let Ok(n) = r.read(&k, &mut v).await {
                toca(n as u32);
            }
            let (a, b) = ([1u8], [2u8]);
            let faixa = &a[..]..&b[..];
            if let Ok(mut c) = r.read_range(faixa).await {
                while let Ok(Some((x, y))) = c.next(&mut k, &mut v).await {
                    toca((x + y) as u32);
                }
            }
        });
    }
}

#[cfg(feature = "seq")]
mod alvo {
    use super::*;
    use embedded_storage_async::nor_flash::*;
    use sequential_storage::cache::{Cache, Uncached};
    use sequential_storage::map::{MapConfig, MapStorage};

    impl ErrorType for Flash {
        type Error = core::convert::Infallible;
    }
    impl ReadNorFlash for Flash {
        const READ_SIZE: usize = 4;
        async fn read(&mut self, o: u32, b: &mut [u8]) -> Result<(), Self::Error> {
            self.ler(o, b);
            Ok(())
        }
        fn capacity(&self) -> usize {
            1 << 20
        }
    }
    impl NorFlash for Flash {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 4096;
        async fn erase(&mut self, a: u32, b: u32) -> Result<(), Self::Error> {
            toca(a + b);
            Ok(())
        }
        async fn write(&mut self, o: u32, b: &[u8]) -> Result<(), Self::Error> {
            self.gravar(o, b);
            Ok(())
        }
    }
    type Mapa = MapStorage<u32, Flash, Cache<Uncached, Uncached, Uncached, u32>>;
    #[no_mangle]
    #[used]
    pub static RAM_DO_BANCO: u32 = core::mem::size_of::<Mapa>() as u32;

    pub fn usar() {
        let mut m = Mapa::new(Flash, MapConfig::new(0..1 << 20), Cache::new_uncached());
        let mut b = [0u8; 320];
        rodar(async {
            let v = [toca(1) as u8; 64];
            toca(m.store_item(&mut b, &toca(2), &v.as_slice()).await.is_ok() as u32);
            if let Ok(Some(x)) = m.fetch_item::<&[u8]>(&mut b, &toca(2)).await {
                toca(x.len() as u32);
            }
        });
    }
}

#[cfg(not(any(feature = "ekv", feature = "seq")))]
mod alvo {
    use super::*;
    pub fn usar() {
        let mut b = [0u8; 64];
        Flash.ler(0, &mut b);
        Flash.gravar(0, &b);
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    alvo::usar();
    loop {}
}
