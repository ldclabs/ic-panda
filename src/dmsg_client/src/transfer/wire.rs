//! The frames: a length-prefixed hello in plain text, then length-prefixed
//! AES-256-GCM frames under the session key. A frame's nonce is its
//! direction byte, three zero bytes and its sequence number; its AAD binds
//! the session, the direction and the sequence number, so a frame replayed,
//! reordered or moved to the other direction does not open.

use super::{Category, DOMAIN, Entry, SessionId};
use crate::codec::{canonical, decode};
#[cfg(test)]
use crate::crypto::aes_cipher;
use crate::local_frame::{
    EncryptedChannel, StreamTransport, read_length_prefixed, write_length_prefixed,
};
pub(super) use crate::local_frame::{RECEIVER, SENDER};
#[cfg(test)]
use crate::local_frame::{open_session_frame_with_cipher, seal_session_frame_with_cipher};
use dmsg_types::{AccountId, Ed25519Signature, Hash, Result};
use serde::{Deserialize, Serialize};
use serde_bytes::{ByteArray, ByteBuf};
use tokio::io::{AsyncRead, AsyncWrite};
use zeroize::Zeroizing;

/// The largest frame body: a sealed 1 MiB chunk with its framing, or a
/// manifest page.
pub const MAX_BODY: usize = 1024 * 1024 + 64 * 1024;
/// The largest hello.
const MAX_HELLO: usize = 4096;

/// What the sender signs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// [`super::FORMAT`].
    pub format: u8,
    /// The deployment, such as `production`.
    pub environment: String,
    /// The account both devices belong to.
    pub account: AccountId,
    /// The sending device.
    pub from: Hash,
    /// The receiving device.
    pub to: Hash,
    /// The receiver's session.
    pub session_id: ByteArray<16>,
    /// The HPKE encapsulated key.
    pub enc: ByteBuf,
    /// The session key sealed to the receiver's HPKE key.
    pub key: ByteBuf,
    /// The manifest's digest.
    pub manifest: Hash,
}

/// A transfer's first frame: the header and the sender's Ed25519 signature
/// of `digest("dmsg/device-transfer/v1", header)`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    /// The header.
    pub header: Header,
    /// The sending device's signature.
    pub signature: Ed25519Signature,
}

/// An encrypted frame's content.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    /// Part of the manifest, entries in name order; the last part says so.
    Manifest {
        /// Entries.
        entries: Vec<Entry>,
        /// The manifest ends here.
        last: bool,
    },
    /// The receiver's first frame: the manifest it already holds from an
    /// earlier connection, which the sender then does not send again.
    Have {
        /// That manifest's digest.
        manifest: Option<Hash>,
    },
    /// Chunks and records the receiver asks for, at most
    /// [`super::MAX_WANT`] in all; the replies follow in that order, the
    /// chunks first.
    Want {
        /// Record names from the manifest.
        records: Vec<String>,
        /// Chunk digests the manifest references.
        blobs: Vec<Hash>,
    },
    /// A record's canonical CBOR; empty when the record is gone.
    Record {
        /// Its name.
        key: String,
        /// Its value.
        value: ByteBuf,
    },
    /// A sealed chunk.
    Blob {
        /// Its SHA-256.
        digest: Hash,
        /// Its bytes.
        bytes: ByteBuf,
    },
    /// The receiver went through every entry of `categories`, whose
    /// manifest digest `committed` is.
    Done {
        /// The categories chosen.
        categories: Vec<Category>,
        /// Their entries' manifest digest.
        committed: Hash,
    },
    /// The sender checked [`Body::Done`].
    Ack {
        /// Changes still awaiting cloud sync on the sender.
        pending_sync: u64,
    },
    /// Either side stops, with an error code.
    Abort {
        /// Such as `DEVICE_NOT_APPROVED`.
        code: String,
    },
}

/// Send the hello.
///
/// # Errors
/// Returns `Error::Unavailable` when the connection fails.
pub(super) async fn write_hello<S: AsyncWrite + Unpin>(
    stream: &mut S,
    hello: &Hello,
) -> Result<()> {
    write_length_prefixed(stream, "transfer", &canonical(hello)).await
}

/// Read the hello; its checks are the receiver's.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for a malformed hello.
pub(super) async fn read_hello<S: AsyncRead + Unpin>(stream: &mut S) -> Result<Hello> {
    decode(
        &read_length_prefixed(stream, "transfer", 0, MAX_HELLO).await?,
        MAX_HELLO,
    )
}

/// Seal `body` as the frame `sequence` of `direction`.
#[cfg(test)]
pub(super) fn seal(
    key: &[u8; 32],
    session: &SessionId,
    direction: u8,
    sequence: u64,
    body: &Body,
) -> Result<Vec<u8>> {
    seal_session_frame_with_cipher(
        &aes_cipher(key),
        DOMAIN,
        session,
        direction,
        sequence,
        MAX_BODY,
        body,
    )
}

/// Open the frame `sequence` of `direction`.
#[cfg(test)]
pub(super) fn open(
    key: &[u8; 32],
    session: &SessionId,
    direction: u8,
    sequence: u64,
    sealed: &[u8],
) -> Result<Body> {
    open_session_frame_with_cipher(
        &aes_cipher(key),
        DOMAIN,
        session,
        direction,
        sequence,
        MAX_BODY,
        sealed,
    )
}

/// One side of the encrypted frames.
pub(super) struct Channel<S> {
    inner: EncryptedChannel<StreamTransport<S>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Channel<S> {
    pub(super) fn new(
        stream: S,
        key: Zeroizing<[u8; 32]>,
        session: SessionId,
        direction: u8,
    ) -> Self {
        Self {
            inner: EncryptedChannel::new(
                StreamTransport::with_tag(stream, "transfer", 0),
                &key,
                DOMAIN,
                session,
                MAX_BODY,
                direction,
            ),
        }
    }

    /// Send the next frame.
    pub(super) async fn send(&mut self, body: &Body) -> Result<()> {
        self.inner.send(body).await
    }

    /// Receive the next frame, within the idle timeout.
    pub(super) async fn recv(&mut self) -> Result<Body> {
        self.inner
            .recv(
                super::IDLE_TIMEOUT,
                "transfer: the other device went silent",
            )
            .await
    }
}
