//! Shared length-prefixed framing, directional sequence-numbered AES-256-GCM
//! session channel, and local TCP/route helpers for `nearby` and `transfer`.

use crate::codec::{canonical, decode};
use crate::crypto::{
    Aes256GcmCipher, aes_cipher, aes_gcm_open_with_cipher, aes_gcm_seal_with_cipher, frame_aad,
    frame_nonce,
};
use dmsg_types::{Error, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

/// AES-256-GCM authentication tag length.
pub const TAG: usize = 16;
/// Sender direction byte in frame nonces and AAD.
pub const SENDER: u8 = 0;
/// Receiver direction byte in frame nonces and AAD.
pub const RECEIVER: u8 = 1;

/// Ordered binary-frame transport shared by TCP streams, WebSocket relays, and
/// Apple AWDL `NWConnection` byte bridges.
pub trait FrameTransport: Send {
    /// Send one complete frame payload.
    fn send_frame(&mut self, bytes: &[u8]) -> impl Future<Output = Result<()>> + Send;

    /// Receive the next complete frame payload, enforcing `max` bytes.
    fn recv_frame(&mut self, max: usize) -> impl Future<Output = Result<Vec<u8>>> + Send;
}

/// Length-prefixed (`u32` big-endian) frame transport over any `AsyncRead + AsyncWrite`.
pub struct StreamTransport<S> {
    stream: S,
    tag: &'static str,
    min_len: usize,
}

impl<S> StreamTransport<S> {
    /// Wrap a byte stream for `nearby` framing (non-empty frames).
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            tag: "nearby",
            min_len: 1,
        }
    }

    /// Wrap a byte stream with a custom diagnostic tag and minimum frame length.
    pub(crate) fn with_tag(stream: S, tag: &'static str, min_len: usize) -> Self {
        Self {
            stream,
            tag,
            min_len,
        }
    }
}

fn io_error(tag: &str, err: std::io::Error) -> Error {
    match err.kind() {
        std::io::ErrorKind::UnexpectedEof => {
            Error::Unavailable(format!("{tag}: connection closed"))
        }
        _ => Error::Unavailable(format!("{tag}: {err}")),
    }
}

/// Write one length-prefixed (`u32` big-endian) frame to `stream`.
pub(crate) async fn write_length_prefixed<S: AsyncWrite + Unpin>(
    stream: &mut S,
    tag: &str,
    bytes: &[u8],
) -> Result<()> {
    let len = u32::try_from(bytes.len()).map_err(|_| Error::QuotaExceeded)?;
    stream
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|e| io_error(tag, e))?;
    stream
        .write_all(bytes)
        .await
        .map_err(|e| io_error(tag, e))?;
    stream.flush().await.map_err(|e| io_error(tag, e))
}

/// Read one length-prefixed (`u32` big-endian) frame in `min_len..=max` from `stream`.
pub(crate) async fn read_length_prefixed<S: AsyncRead + Unpin>(
    stream: &mut S,
    tag: &str,
    min_len: usize,
    max: usize,
) -> Result<Vec<u8>> {
    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| io_error(tag, e))?;
    let len = u32::from_be_bytes(head) as usize;
    ensure(len >= min_len && len <= max, Error::QuotaExceeded)?;
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .await
        .map_err(|e| io_error(tag, e))?;
    Ok(buf)
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> FrameTransport for StreamTransport<S> {
    async fn send_frame(&mut self, bytes: &[u8]) -> Result<()> {
        write_length_prefixed(&mut self.stream, self.tag, bytes).await
    }

    async fn recv_frame(&mut self, max: usize) -> Result<Vec<u8>> {
        read_length_prefixed(&mut self.stream, self.tag, self.min_len, max).await
    }
}

/// Seal a session frame body under `cipher` for `(domain, sid, direction, sequence)`.
pub(crate) fn seal_session_frame_with_cipher<B: Serialize>(
    cipher: &Aes256GcmCipher,
    domain: &str,
    sid: &[u8; 16],
    direction: u8,
    sequence: u64,
    max_body: usize,
    body: &B,
) -> Result<Vec<u8>> {
    let plain = Zeroizing::new(canonical(body));
    ensure(plain.len() <= max_body, Error::QuotaExceeded)?;
    Ok(aes_gcm_seal_with_cipher(
        cipher,
        &frame_nonce(direction, sequence),
        &plain,
        &frame_aad(domain, sid, direction, sequence),
    ))
}

/// Open and decode a session frame body under `cipher` for `(domain, sid, direction, sequence)`.
pub(crate) fn open_session_frame_with_cipher<B: DeserializeOwned + Serialize>(
    cipher: &Aes256GcmCipher,
    domain: &str,
    sid: &[u8; 16],
    direction: u8,
    sequence: u64,
    max_body: usize,
    sealed: &[u8],
) -> Result<B> {
    let plain = aes_gcm_open_with_cipher(
        cipher,
        &frame_nonce(direction, sequence),
        sealed,
        &frame_aad(domain, sid, direction, sequence),
    )?;
    decode(&plain, max_body)
}

/// Directional, sequence-numbered AES-256-GCM frame channel over any [`FrameTransport`].
pub(crate) struct EncryptedChannel<T> {
    transport: T,
    cipher: Aes256GcmCipher,
    domain: &'static str,
    sid: [u8; 16],
    max_body: usize,
    direction: u8,
    sent: u64,
    received: u64,
}

impl<T: FrameTransport> EncryptedChannel<T> {
    /// Construct a directional encrypted channel starting at sequence 0.
    pub(crate) fn new(
        transport: T,
        key: &[u8; 32],
        domain: &'static str,
        sid: [u8; 16],
        max_body: usize,
        direction: u8,
    ) -> Self {
        Self {
            transport,
            cipher: aes_cipher(key),
            domain,
            sid,
            max_body,
            direction,
            sent: 0,
            received: 0,
        }
    }

    /// Encrypt and send the next outbound frame.
    pub(crate) async fn send<B: Serialize>(&mut self, body: &B) -> Result<()> {
        let sealed = seal_session_frame_with_cipher(
            &self.cipher,
            self.domain,
            &self.sid,
            self.direction,
            self.sent,
            self.max_body,
            body,
        )?;
        self.sent += 1;
        self.transport.send_frame(&sealed).await
    }

    /// Receive, decrypt, and decode the next inbound frame within `timeout`.
    pub(crate) async fn recv<B: DeserializeOwned + Serialize>(
        &mut self,
        timeout: Duration,
        timeout_msg: &'static str,
    ) -> Result<B> {
        let sealed = tokio::time::timeout(timeout, self.transport.recv_frame(self.max_body + TAG))
            .await
            .map_err(|_| Error::Unavailable(timeout_msg.into()))??;
        let body = open_session_frame_with_cipher(
            &self.cipher,
            self.domain,
            &self.sid,
            1 - self.direction,
            self.received,
            self.max_body,
            &sealed,
        )?;
        self.received += 1;
        Ok(body)
    }
}

/// Bind a dual-stack IPv4+IPv6 TCP listener on an ephemeral port (falling back to IPv4).
pub(crate) async fn listen_dual_stack(tag: &str) -> Result<TcpListener> {
    let dual_stack = || -> std::io::Result<TcpListener> {
        let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, None)?;
        // Windows defaults to an IPv6-only socket; the IPv4 address shown to the
        // other device must reach this port too.
        socket.set_only_v6(false)?;
        socket.set_nonblocking(true)?;
        socket.bind(&SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0).into())?;
        socket.listen(128)?;
        TcpListener::from_std(socket.into())
    };
    match dual_stack() {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
            .await
            .map_err(|e| Error::Unavailable(format!("{tag}: {e}"))),
    }
}

/// Discover this device's primary non-unspecified IPv4 route address without sending packets.
pub(crate) fn default_route_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}
