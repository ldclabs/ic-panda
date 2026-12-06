//! Byte contract for external SMTP content encrypted to a dMsg recipient.
use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

/// Identifier stored with each received email.
pub const SUITE: &str = "xwing-hkdfsha256-aes256gcm/1";
/// Plaintext bytes per nonfinal chunk.
pub const CHUNK_SIZE: usize = 1 << 20;
/// Maximum inline ciphertext bytes, including its tag (16 KiB).
pub const INLINE_LIMIT: usize = 16 * 1024;
/// Maximum sealed metadata bytes, including its tag.
pub const META_LIMIT: usize = 8192;
/// Length of the X-Wing encapsulation and wrapped 32-byte secret.
pub const WRAPPED_SIZE: usize = 1120 + 32 + 16;

/// Generation uses eight big-endian octets. Identifiers are canonical ASCII.
pub struct InboundContext<'a> {
    /// Canonical recipient AccountId.
    pub recipient: &'a str,
    /// Canonical nonzero, 64-character hexadecimal ID.
    pub email_id: &'a str,
    /// Certified email key generation.
    pub generation: u64,
}

impl InboundContext<'_> {
    fn prefix(&self, domain: &[u8]) -> Vec<u8> {
        [
            domain,
            SUITE.as_bytes(),
            self.recipient.as_bytes(),
            self.email_id.as_bytes(),
        ]
        .join(&0)
    }

    fn generation_aad(&self, domain: &[u8]) -> Vec<u8> {
        let mut bytes = self.prefix(domain);
        bytes.push(0);
        bytes.extend_from_slice(&self.generation.to_be_bytes());
        bytes
    }

    /// Used as both HPKE info and AEAD associated data in base mode.
    pub fn kem_info(&self) -> Vec<u8> {
        self.generation_aad(b"dmsg/email-inbound-kem/v2")
    }

    fn chunk_aad(&self, index: u32, last: bool) -> Vec<u8> {
        let mut bytes = self.prefix(b"dmsg/email-chunk/v2");
        bytes.push(0);
        bytes.extend_from_slice(&index.to_be_bytes());
        bytes.push(u8::from(last));
        bytes
    }
}

/// One set per independent recipient copy. Seal metadata once and replay its ciphertext.
pub struct InboundKeys {
    chunk: Zeroizing<[u8; 32]>,
    prefix: [u8; 8],
    meta: Zeroizing<[u8; 32]>,
}

impl InboundKeys {
    /// The input is an independently generated, uniformly random 256-bit secret.
    pub fn derive(secret: &[u8; 32]) -> Self {
        let hk = Hkdf::<Sha256>::from_prk(secret).expect("32-byte SHA-256 PRK");
        let mut chunk = Zeroizing::new([0; 32]);
        let mut prefix = [0; 8];
        let mut meta = Zeroizing::new([0; 32]);
        hk.expand(b"dmsg/email-inbound/chunk-key/v2", chunk.as_mut())
            .expect("fixed output");
        hk.expand(b"dmsg/email-inbound/chunk-nonce/v2", &mut prefix)
            .expect("fixed output");
        hk.expand(b"dmsg/email-inbound/meta-key/v2", meta.as_mut())
            .expect("fixed output");
        Self {
            chunk,
            prefix,
            meta,
        }
    }

    fn nonce(&self, index: u32) -> Nonce<aes_gcm::aead::consts::U12> {
        let mut nonce = [0; 12];
        nonce[..8].copy_from_slice(&self.prefix);
        nonce[8..].copy_from_slice(&index.to_be_bytes());
        Nonce::from(nonce)
    }

    /// Seal the indexed plaintext chunk, authenticating the final marker.
    pub fn seal_chunk(
        &self,
        ctx: &InboundContext<'_>,
        index: u32,
        last: bool,
        bytes: &[u8],
    ) -> Result<Vec<u8>, aes_gcm::Error> {
        if bytes.len() > CHUNK_SIZE
            || (!last && bytes.len() != CHUNK_SIZE)
            || (bytes.is_empty() && index != 0)
        {
            return Err(aes_gcm::Error);
        }
        Aes256Gcm::new((&*self.chunk).into()).encrypt(
            &self.nonce(index),
            Payload {
                msg: bytes,
                aad: &ctx.chunk_aad(index, last),
            },
        )
    }

    /// Authenticate and open an ordered ciphertext chunk.
    pub fn open_chunk(
        &self,
        ctx: &InboundContext<'_>,
        index: u32,
        last: bool,
        bytes: &[u8],
    ) -> Result<Vec<u8>, aes_gcm::Error> {
        if !(16..=CHUNK_SIZE + 16).contains(&bytes.len())
            || (!last && bytes.len() != CHUNK_SIZE + 16)
            || (index != 0 && bytes.len() == 16)
        {
            return Err(aes_gcm::Error);
        }
        Aes256Gcm::new((&*self.chunk).into()).decrypt(
            &self.nonce(index),
            Payload {
                msg: bytes,
                aad: &ctx.chunk_aad(index, last),
            },
        )
    }

    /// Seal immutable metadata once under the independent metadata key.
    pub fn seal_meta(
        &self,
        ctx: &InboundContext<'_>,
        bytes: &[u8],
    ) -> Result<Vec<u8>, aes_gcm::Error> {
        if bytes.len() > META_LIMIT - 16 {
            return Err(aes_gcm::Error);
        }
        Aes256Gcm::new((&*self.meta).into()).encrypt(
            &Nonce::from([0; 12]),
            Payload {
                msg: bytes,
                aad: &ctx.generation_aad(b"dmsg/email-meta/v2"),
            },
        )
    }

    /// Authenticate the sealed metadata and its association with this email.
    pub fn open_meta(
        &self,
        ctx: &InboundContext<'_>,
        bytes: &[u8],
    ) -> Result<Vec<u8>, aes_gcm::Error> {
        if !(16..=META_LIMIT).contains(&bytes.len()) {
            return Err(aes_gcm::Error);
        }
        Aes256Gcm::new((&*self.meta).into()).decrypt(
            &Nonce::from([0; 12]),
            Payload {
                msg: bytes,
                aad: &ctx.generation_aad(b"dmsg/email-meta/v2"),
            },
        )
    }
}
