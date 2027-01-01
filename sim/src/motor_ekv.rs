//! Adaptadores do ekv (árvore LSM para flash NOR): o publicado e a cópia corrigida.

use crate::midia::SemEnergia;
use crate::motor::*;

macro_rules! adaptador {
    ($mod:ident, $c:ident, $nome:literal) => {
        pub mod $mod {
        use $c::config::PAGE_SIZE;
        use $c::flash::{Flash, PageID};
        use $c::Database;
        use super::*;
        use embassy_sync::blocking_mutex::raw::NoopRawMutex;

        struct Adaptador(M);

        impl Flash for Adaptador {
            type Error = SemEnergia;
            fn page_count(&self) -> usize {
                self.0.borrow().cfg.tamanho / PAGE_SIZE
            }
            async fn erase(&mut self, p: PageID) -> Result<(), SemEnergia> {
                self.0.borrow_mut().apagar(p.index() * PAGE_SIZE)
            }
            async fn read(&mut self, p: PageID, o: usize, d: &mut [u8]) -> Result<(), SemEnergia> {
                self.0.borrow_mut().ler(p.index() * PAGE_SIZE + o, d)
            }
            async fn write(&mut self, p: PageID, o: usize, d: &[u8]) -> Result<(), SemEnergia> {
                self.0.borrow_mut().gravar(p.index() * PAGE_SIZE + o, d)
            }
        }

        struct Ekv {
            db: Database<Adaptador, NoopRawMutex>,
            m: M,
        }

        fn banco(m: &M) -> Database<Adaptador, NoopRawMutex> {
            assert_eq!(m.borrow().cfg.pagina, PAGE_SIZE);
            let mut c = $c::Config::default();
            c.random_seed = m.borrow_mut().sortear() as u32;
            Database::new(Adaptador(m.clone()), c)
        }

        impl Motor for Ekv {
            fn aplicar(&mut self, tx: &Transacao) -> Result<(), Falha> {
                executar(async {
                    let mut w = self.db.write_transaction().await;
                    for (k, v) in tx {
                        match v {
                            Some(v) => w.write(k, v).await,
                            None => w.delete(k).await,
                        }
                        .map_err(|e| traduzir(&self.m, e))?;
                    }
                    w.commit().await.map_err(|e| traduzir(&self.m, e))
                })
            }

            fn ler_tudo(&mut self, _: &[Chave]) -> Result<Estado, Falha> {
                executar(async {
                    let r = self.db.read_transaction().await;
                    let mut c = r.read_all().await.map_err(|e| traduzir(&self.m, e))?;
                    let (mut k, mut v) = ([0u8; 64], [0u8; 1024]);
                    let mut s = Estado::new();
                    while let Some((a, b)) = c
                        .next(&mut k, &mut v)
                        .await
                        .map_err(|e| traduzir(&self.m, e))?
                    {
                        s.insert(k[..a].to_vec(), v[..b].to_vec());
                    }
                    Ok(s)
                })
            }
        }

        pub struct FabricaEkv;

        impl Fabrica for FabricaEkv {
            fn nome(&self) -> String {
                $nome.into()
            }
            fn formatar(&self, m: &M) -> Result<(), Falha> {
                executar(banco(m).format()).map_err(|e| traduzir(m, e))
            }
            fn abrir(&self, m: &M) -> Result<Box<dyn Motor>, Falha> {
                let db = banco(m);
                executar(db.mount()).map_err(|e| traduzir(m, e))?;
                Ok(Box::new(Ekv { db, m: m.clone() }))
            }
        }
        }
    };
}

adaptador!(publicado, ekv, "ekv 1.0.0");
adaptador!(corrigido, ekv_corrigido, "ekv 1.0.0 corrigido");
