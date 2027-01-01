//! Criptografia do arquivo.
//!
//! Os dados são cifrados e autenticados com XChaCha20-Poly1305, por uma chave
//! sorteada na criação do banco. A senha, passada por Argon2id, só protege essa
//! chave; por isso trocar a senha não regrava os dados. Nada aqui é algoritmo
//! próprio: são implementações do projeto RustCrypto.

use crate::erro::{Erro, Res};
use argon2::{Algorithm, Argon2, Params, Version};
use blake2::{Blake2b512, Digest};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use zeroize::Zeroizing;

const NONCE: usize = 24;
/// Bytes a mais em cada trecho cifrado: número único e autenticação.
pub const EXTRA: usize = NONCE + 16;
/// Custo do Argon2id: memória em KiB e número de passadas.
pub const CUSTO: (u32, u32) = (64 * 1024, 3);

pub fn sortear<const N: usize>() -> Res<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| Erro::Midia(format!("o sistema não forneceu números aleatórios: {e}")))?;
    Ok(b)
}

pub struct Cofre {
    cifra: XChaCha20Poly1305,
    chave: Zeroizing<[u8; 32]>,
}

impl Cofre {
    fn com(chave: Zeroizing<[u8; 32]>) -> Self {
        Self { cifra: XChaCha20Poly1305::new((&*chave).into()), chave }
    }

    /// `contexto` é autenticado junto, mas não é gravado no resultado.
    pub fn fechar(&self, contexto: &[u8], claro: &[u8]) -> Res<Vec<u8>> {
        let nonce = sortear::<NONCE>()?;
        let c = self.cifra.encrypt(&nonce.into(), Payload { msg: claro, aad: contexto });
        let c = c.map_err(|_| Erro::Midia("falha ao cifrar".into()))?;
        Ok([&nonce[..], &c].concat())
    }

    /// `None` se a chave não é esta ou se algum byte mudou.
    pub fn abrir(&self, contexto: &[u8], b: &[u8]) -> Option<Vec<u8>> {
        let (nonce, c) = b.split_at_checked(NONCE)?;
        let nonce: [u8; NONCE] = nonce.try_into().ok()?;
        self.cifra.decrypt(&nonce.into(), Payload { msg: c, aad: contexto }).ok()
    }
}

/// A chave do banco, protegida pela senha.
#[derive(Clone, Debug, PartialEq)]
pub struct Fechadura {
    memoria: u32,
    passadas: u32,
    vias: u32,
    sal: [u8; 16],
    chave: [u8; 32 + EXTRA],
}

impl Fechadura {
    pub const TAMANHO: usize = 12 + 16 + 32 + EXTRA;

    fn da_senha(&self, senha: &str) -> Res<Cofre> {
        // Os limites impedem que um arquivo adulterado esgote a memória ou o tempo.
        let ok = (8..=1 << 20).contains(&self.memoria) && (1..=16).contains(&self.passadas) && (1..=4).contains(&self.vias);
        let p = ok.then(|| Params::new(self.memoria, self.passadas, self.vias, Some(32)).ok()).flatten();
        let p = p.ok_or_else(|| Erro::Corrompido("parâmetros da senha fora do permitido".into()))?;
        let mut k = Zeroizing::new([0; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, p)
            .hash_password_into(senha.as_bytes(), &self.sal, &mut *k)
            .map_err(|e| Erro::Midia(format!("não foi possível calcular a chave: {e}")))?;
        Ok(Cofre::com(k))
    }

    fn proteger(senha: &str, chave: &[u8; 32], (memoria, passadas): (u32, u32)) -> Res<Self> {
        if senha.is_empty() {
            return Err(Erro::Senha("a senha não pode ser vazia".into()));
        }
        let mut f = Self { memoria, passadas, vias: 1, sal: sortear()?, chave: [0; 32 + EXTRA] };
        f.chave = f.da_senha(senha)?.fechar(b"umbu chave", chave)?.try_into().unwrap();
        Ok(f)
    }

    /// Sorteia a chave de um banco novo.
    pub fn nova(senha: &str, custo: (u32, u32)) -> Res<(Self, Cofre)> {
        let chave = Zeroizing::new(sortear()?);
        Ok((Self::proteger(senha, &chave, custo)?, Cofre::com(chave)))
    }
    /// A mesma chave do banco, com outra senha.
    pub fn trocar(c: &Cofre, senha: &str) -> Res<Self> {
        Self::proteger(senha, &c.chave, CUSTO)
    }
    pub fn abrir(&self, senha: &str) -> Res<Cofre> {
        let k = self.da_senha(senha)?.abrir(b"umbu chave", &self.chave).map(Zeroizing::new);
        let k = k.ok_or_else(|| Erro::Senha("senha incorreta".into()))?;
        let k: [u8; 32] = k[..].try_into().map_err(|_| Erro::Corrompido("chave do banco".into()))?;
        Ok(Cofre::com(Zeroizing::new(k)))
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut b = vec![];
        for v in [self.memoria, self.passadas, self.vias] {
            b.extend(v.to_le_bytes());
        }
        b.extend(self.sal);
        b.extend(self.chave);
        b
    }
    pub fn de(b: &[u8]) -> Self {
        let n = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        Self { memoria: n(0), passadas: n(4), vias: n(8), sal: b[12..28].try_into().unwrap(), chave: b[28..28 + 32 + EXTRA].try_into().unwrap() }
    }
}

/// Lembra a senha de um banco já aberto, sem guardá-la, para conferir novas conexões.
pub struct Lembranca([u8; 32], [u8; 64]);

impl Lembranca {
    pub fn nova(senha: &str) -> Res<Self> {
        let s = sortear()?;
        Ok(Self(s, Self::resumo(&s, senha)))
    }
    fn resumo(s: &[u8; 32], senha: &str) -> [u8; 64] {
        Blake2b512::new().chain_update(s).chain_update(senha.as_bytes()).finalize().into()
    }
    pub fn confere(&self, senha: &str) -> bool {
        // Compara tudo, para o tempo não revelar onde está a diferença.
        Self::resumo(&self.0, senha).iter().zip(&self.1).fold(0, |a, (x, y)| a | (x ^ y)) == 0
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn senha_e_adulteracao() {
        let (f, c) = Fechadura::nova("segredo ç", CUSTO).unwrap();
        let f = Fechadura::de(&f.bytes());
        assert!(matches!(f.abrir("outra"), Err(Erro::Senha(_))));
        let d = f.abrir("segredo ç").unwrap();
        let b = c.fechar(b"x", b"dados").unwrap();
        assert_eq!(d.abrir(b"x", &b).unwrap(), b"dados");
        assert!(d.abrir(b"y", &b).is_none());
        for i in 0..b.len() {
            let mut r = b.clone();
            r[i] ^= 1;
            assert!(d.abrir(b"x", &r).is_none());
        }
        let g = Fechadura::trocar(&c, "nova").unwrap();
        assert_eq!(g.abrir("nova").unwrap().abrir(b"x", &b).unwrap(), b"dados");
        let mut r = f.bytes();
        r[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(Fechadura::de(&r).abrir("x"), Err(Erro::Corrompido(_))));
        let l = Lembranca::nova("a").unwrap();
        assert!(l.confere("a") && !l.confere("b"));
    }
}
