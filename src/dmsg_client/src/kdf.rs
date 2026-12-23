//! One memory-hard derivation at a time in this host process.
use crate::crypto::Key;
use dmsg_types::{Error, Result};
use std::sync::Mutex;
use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroizing;

static TURN: Mutex<()> = Mutex::new(());

/// Whether `password` has the characters, as a person counts them, that any
/// password chosen here needs. What each one protects can be copied and guessed
/// at without this device; passwords chosen earlier still open what they did.
pub(crate) fn long_enough(password: &str) -> bool {
    password.graphemes(true).count() >= 12
}

pub(crate) fn derive(
    password: &[u8],
    salt: &[u8],
    memory: u32,
    time: u32,
    lanes: u32,
) -> Result<Zeroizing<Key>> {
    let _turn = TURN
        .try_lock()
        .map_err(|_| dmsg_types::invalid("KDF_BUSY"))?;
    let params =
        argon2::Params::new(memory, time, lanes, Some(32)).map_err(|_| Error::IntegrityFailed)?;
    let mut key = Zeroizing::new([0u8; 32]);
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password, salt, key.as_mut_slice())
        .map_err(|_| Error::IntegrityFailed)?;
    Ok(key)
}
