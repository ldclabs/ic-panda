//! Bounded recovery for safe reads. Mutations are sent once; their owners
//! reconcile uncertain results using the original operation journal.

use crate::diagnostic::Diagnostic;
use bytes::Bytes;
use futures_timer::Delay;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(crate) struct Policy {
    pub attempts: usize,
    pub attempt: Duration,
    pub total: Duration,
    pub backoff: Duration,
}

pub(crate) const READ: Policy = Policy {
    attempts: 3,
    attempt: Duration::from_secs(8),
    total: Duration::from_secs(20),
    backoff: Duration::from_millis(250),
};
/// A complete inventory checks remote object availability before returning a page.
pub(crate) const SNAPSHOT_READ: Policy = Policy {
    attempts: 3,
    attempt: Duration::from_secs(15),
    total: Duration::from_secs(30),
    backoff: Duration::from_millis(250),
};

pub(crate) fn busy(delay_ms: u64) -> dmsg_types::Error {
    dmsg_types::Error::Unavailable(format!("busy: {}", delay_ms.clamp(1000, 86_400_000)))
}

pub(crate) fn retry_after(error: &dmsg_types::Error) -> Option<u64> {
    if let dmsg_types::Error::Unavailable(message) = error {
        return message.strip_prefix("busy: ").and_then(|v| v.parse().ok());
    }
    None
}

/// Chunk bodies of up to 1 MiB, which a slow link needs longer to carry.
pub(crate) const BULK: Policy = Policy {
    attempts: 3,
    attempt: Duration::from_secs(30),
    total: Duration::from_secs(60),
    backoff: Duration::from_millis(250),
};
pub(crate) const FINALIZE: Policy = Policy {
    attempts: 1,
    attempt: Duration::from_secs(40),
    total: Duration::from_secs(40),
    backoff: Duration::ZERO,
};

pub(crate) const WRITE: Policy = Policy {
    attempts: 1,
    attempt: Duration::from_secs(30),
    total: Duration::from_secs(30),
    backoff: Duration::ZERO,
};

#[derive(Debug)]
pub(crate) enum Failure {
    Request(reqwest::Error),
    TooLarge(http::StatusCode),
}

pub(crate) fn transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

pub(crate) fn transient(error: &reqwest::Error) -> bool {
    matches!(
        Diagnostic::request("unknown", error).reason,
        "timeout"
            | "connect"
            | "connection_closed"
            | "connection_reset"
            | "connection_refused"
            | "dns"
            | "request"
            | "body"
    ) && !error.is_builder()
}

pub(crate) fn unavailable(source: &str, reason: &str) -> dmsg_types::Error {
    let safe = Diagnostic::new(source, reason);
    dmsg_types::Error::Unavailable(format!("network: {} {}", safe.source, safe.reason))
}

/// Disable reqwest's own protocol retries so this is the only retry budget.
pub(crate) fn client() -> Result<reqwest::Client, reqwest::Error> {
    client_builder()
        .build()
        .inspect_err(|error| Diagnostic::request("client", error).emit())
}

/// Process-wide HTTP client reusing TLS sessions and HTTP/2 connections across
/// IC agents created for anonymous, login, payer, wallet, and peer reads.
pub(crate) fn shared_client() -> Result<reqwest::Client, reqwest::Error> {
    static SHARED: std::sync::Mutex<Option<reqwest::Client>> = std::sync::Mutex::new(None);
    let mut guard = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.as_ref() {
        return Ok(existing.clone());
    }
    let built = client()?;
    *guard = Some(built.clone());
    Ok(built)
}

const HTTP2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(3);
const HTTP2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        // Timing out an HTTP/2 stream leaves its pooled connection alive.
        // Detect a dead route within a single READ attempt so hyper evicts the
        // stalled connection before attempt 1 expires and retries open a fresh
        // one with a full attempt budget. Idle connections need no pings.
        .http2_keep_alive_interval(HTTP2_KEEP_ALIVE_INTERVAL)
        .http2_keep_alive_timeout(HTTP2_KEEP_ALIVE_TIMEOUT)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(WRITE.total)
}

/// Reads include the body in their timeout and retry budget. Byte limits
/// and certificate/protocol failures never trigger a retry.
pub(crate) async fn send(
    client: &reqwest::Client,
    request: reqwest::Request,
    source: &str,
    policy: Policy,
    limit: usize,
) -> Result<http::Response<Bytes>, Failure> {
    let started = Instant::now();
    let mut template = Some(request);
    for attempt in 0..policy.attempts {
        let mut request = if attempt + 1 == policy.attempts {
            template.take().expect("request available on final attempt")
        } else {
            template
                .as_ref()
                .expect("request available before final attempt")
                .try_clone()
                .expect("buffered HTTP request")
        };
        *request.timeout_mut() = Some(
            policy
                .attempt
                .min(policy.total.saturating_sub(started.elapsed())),
        );
        let result = exchange(client, request, limit).await;
        let retry = match &result {
            Err(Failure::Request(error)) => {
                Diagnostic::request(source, error).emit();
                transient(error)
            }
            Err(Failure::TooLarge(_)) => {
                Diagnostic::new(source, "response_too_large").emit();
                false
            }
            Ok(response) if !response.status().is_success() => {
                Diagnostic::http(source, response.status().as_u16()).emit();
                response.status().as_u16() != 429 && transient_status(response.status().as_u16())
            }
            Ok(_) => false,
        };
        if !retry || attempt + 1 == policy.attempts {
            return result;
        }
        let jitter = if policy.backoff.is_zero() {
            Duration::ZERO
        } else {
            Duration::from_millis(u64::from(crate::crypto::random_id()[0]) / 2)
        };
        let pause = policy.backoff * (1 << attempt) + jitter;
        if started.elapsed() + pause >= policy.total {
            return result;
        }
        Delay::new(pause).await;
    }
    unreachable!("a transport policy always attempts at least once")
}

async fn exchange(
    client: &reqwest::Client,
    request: reqwest::Request,
    limit: usize,
) -> Result<http::Response<Bytes>, Failure> {
    let mut response = client.execute(request).await.map_err(Failure::Request)?;
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Failure::TooLarge(response.status()));
    }
    let mut result = http::Response::new(Bytes::new());
    *result.status_mut() = response.status();
    *result.headers_mut() = response.headers().clone();
    let mut first: Option<Bytes> = None;
    let mut bytes: Option<Vec<u8>> = None;
    let mut total = 0usize;
    while let Some(chunk) = response.chunk().await.map_err(Failure::Request)? {
        if chunk.len() > limit.saturating_sub(total) {
            return Err(Failure::TooLarge(response.status()));
        }
        total += chunk.len();
        if let Some(buf) = bytes.as_mut() {
            buf.extend_from_slice(&chunk);
        } else if let Some(prev) = first.take() {
            let cap = response
                .content_length()
                .map_or(total, |n| (n as usize).min(limit).min(256 * 1024))
                .max(total);
            let mut buf = Vec::with_capacity(cap);
            buf.extend_from_slice(&prev);
            buf.extend_from_slice(&chunk);
            bytes = Some(buf);
        } else {
            first = Some(chunk);
        }
    }
    *result.body_mut() = match bytes {
        Some(buf) => Bytes::from(buf),
        None => first.unwrap_or_default(),
    };
    Ok(result)
}

/// IC queries and certificate/status reads are safe POSTs. Ingress calls
/// are deliberately excluded, irrespective of their HTTP failure code.
pub(crate) fn ic_read(method: &http::Method, path: &str) -> bool {
    method == http::Method::GET
        || (method == http::Method::POST
            && path.starts_with("/api/")
            && (path.ends_with("/query") || path.ends_with("/read_state")))
}

#[derive(Debug)]
pub(crate) struct IcTransport(pub reqwest::Client);

#[async_trait::async_trait]
impl ic_agent::agent::HttpService for IcTransport {
    async fn call<'a>(
        &'a self,
        build: &'a (dyn Fn() -> Result<http::Request<Bytes>, ic_agent::AgentError> + Send + Sync),
        _retries: usize,
        limit: Option<usize>,
    ) -> Result<http::Response<Bytes>, ic_agent::AgentError> {
        use ic_agent::{AgentError, agent::agent_error::TransportError};
        let request = build()?;
        let policy = if ic_read(request.method(), request.uri().path()) {
            READ
        } else {
            WRITE
        };
        let (parts, body) = request.into_parts();
        let request = http::Request::from_parts(parts, reqwest::Body::from(body))
            .try_into()
            .map_err(|e: reqwest::Error| AgentError::TransportError(TransportError::Reqwest(e)))?;
        send(
            &self.0,
            request,
            "ic",
            policy,
            limit.unwrap_or(4 * 1024 * 1024),
        )
        .await
        .map_err(|e| match e {
            Failure::Request(e) => AgentError::TransportError(TransportError::Reqwest(e)),
            Failure::TooLarge(_) => AgentError::ResponseSizeExceededLimit(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn server(
        replies: Vec<Option<&'static str>>,
    ) -> (String, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                loop {
                    let mut buffer = [0; 4096];
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                        let size = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .map_or(0, |n| n.trim().parse::<usize>().unwrap());
                        if bytes.len() >= end + 4 + size {
                            break;
                        }
                    }
                }
                requests.push(bytes);
                if let Some(reply) = reply {
                    socket.write_all(reply.as_bytes()).await.unwrap();
                }
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err(),
                "unexpected extra submission"
            );
            requests
        });
        (origin, task)
    }

    const OK: &str = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
    const BUSY: &str = "HTTP/1.1 503 Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";

    async fn stalled_http2() -> (reqwest::Client, String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut connection = h2::server::handshake(socket).await.unwrap();
            let (_, mut reply) = connection.accept().await.unwrap().unwrap();
            reply
                .send_response(http::Response::new(()), false)
                .unwrap()
                .send_data(Bytes::from_static(b"ok"), true)
                .unwrap();
            let (request, _) = connection.accept().await.unwrap().unwrap();
            assert_eq!(request.uri().path(), "/after-network-change");
            // Keep TCP open but stop processing HTTP/2, as when a route
            // disappears without a FIN/RST. New connections still work.
            let _stalled = connection;
            let (socket, _) = listener.accept().await.unwrap();
            let mut connection = h2::server::handshake(socket).await.unwrap();
            let (request, mut reply) = connection.accept().await.unwrap().unwrap();
            assert_eq!(request.uri().path(), "/after-network-change");
            assert_eq!(
                request.method(),
                http::Method::GET,
                "a mutation was replayed"
            );
            reply
                .send_response(http::Response::new(()), false)
                .unwrap()
                .send_data(Bytes::from_static(b"reconnected"), true)
                .unwrap();
            // Drive the response until the test closes the client.
            let _ = connection.accept().await;
        });
        let client = client_builder()
            .no_proxy()
            .http2_prior_knowledge()
            .build()
            .unwrap();
        let first = send(
            &client,
            client.get(&origin).build().unwrap(),
            "relay",
            READ,
            100,
        )
        .await
        .unwrap();
        assert_eq!(first.body(), "ok");
        (client, format!("{origin}/after-network-change"), server)
    }

    #[tokio::test]
    async fn rate_limits_return_to_the_scheduler_without_a_request_retry_burst() {
        let (url, server) = server(vec![Some("HTTP/1.1 429 Too Many Requests\r\nretry-after: 90\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")]).await;
        let http = client().unwrap();
        let request = http.get(url).build().unwrap();
        let response = send(&http, request, "relay", READ, 1024).await.unwrap();
        assert_eq!(response.status().as_u16(), 429);
        assert_eq!(response.headers()["retry-after"], "90");
        assert_eq!(server.await.unwrap().len(), 1);
    }

    #[test]
    fn read_timeouts_evict_stalled_http2_before_an_attempt_expires() {
        assert!(HTTP2_KEEP_ALIVE_INTERVAL + HTTP2_KEEP_ALIVE_TIMEOUT < READ.attempt);
        assert!(CONNECT_TIMEOUT < READ.attempt);
        assert!(READ.attempt * 2 < READ.total);
    }

    #[tokio::test]
    async fn a_stalled_pooled_http2_connection_is_replaced_within_the_read_budget() {
        let (client, url, server) = stalled_http2().await;
        let started = Instant::now();
        let recovered = send(
            &client,
            client.get(url).build().unwrap(),
            "relay",
            READ,
            100,
        )
        .await;
        server.abort();
        assert_eq!(recovered.unwrap().body(), "reconnected");
        assert!(started.elapsed() < READ.total);
    }

    #[tokio::test]
    async fn a_stalled_http2_mutation_is_not_replayed_and_a_later_read_reconnects() {
        let (client, url, server) = stalled_http2().await;
        let mutation = send(
            &client,
            client.post(&url).body("signed command").build().unwrap(),
            "relay",
            WRITE,
            100,
        )
        .await;
        let recovered = send(
            &client,
            client.get(url).build().unwrap(),
            "relay",
            READ,
            100,
        )
        .await;
        server.abort();
        assert!(matches!(mutation, Err(Failure::Request(_))));
        assert_eq!(recovered.unwrap().body(), "reconnected");
    }

    #[tokio::test]
    async fn safe_reads_recover_and_ingress_is_sent_once_even_on_503_or_lost_reply() {
        use ic_agent::agent::HttpService;
        for (path, replies) in [
            (
                "/api/v3/canister/aaaaa-aa/query",
                vec![Some(BUSY), None, Some(OK)],
            ),
            ("/api/v3/canister/aaaaa-aa/read_state", vec![None, Some(OK)]),
            ("/api/v4/canister/aaaaa-aa/call", vec![Some(BUSY)]),
            ("/api/v4/canister/aaaaa-aa/call", vec![None]),
        ] {
            let expected = replies.len();
            let (origin, server) = server(replies).await;
            let transport = IcTransport(client().unwrap());
            let build = || {
                Ok(http::Request::post(format!("{origin}{path}"))
                    .body(Bytes::from_static(b"same signed command"))
                    .unwrap())
            };
            let result = transport.call(&build, 99, Some(1024)).await;
            if path.ends_with("/query") || path.ends_with("/read_state") {
                assert_eq!(result.unwrap().body(), "ok");
            }
            let requests = server.await.unwrap();
            assert_eq!(requests.len(), expected);
            for pair in requests.windows(2) {
                assert_eq!(
                    pair[0], pair[1],
                    "a retry must not change the signed request"
                );
            }
        }
    }

    #[tokio::test]
    async fn permanent_http_and_oversize_responses_are_not_retried() {
        for (reply, limit) in [
            (
                "HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                10,
            ),
            (OK, 1),
        ] {
            let (origin, server) = server(vec![Some(reply)]).await;
            let client = client().unwrap();
            let result = send(
                &client,
                client.get(origin).build().unwrap(),
                "relay",
                READ,
                limit,
            )
            .await;
            if limit == 1 {
                assert!(matches!(result, Err(Failure::TooLarge(_))));
            } else {
                assert_eq!(result.unwrap().status(), 403);
            }
            assert_eq!(server.await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn response_body_stalls_obey_the_total_budget() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut bytes = [0; 4096];
                    assert!(socket.read(&mut bytes).await.unwrap() > 0);
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\na")
                        .await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                });
            }
        });
        let client = client().unwrap();
        let policy = Policy {
            attempts: 3,
            attempt: Duration::from_millis(50),
            total: Duration::from_millis(120),
            backoff: Duration::ZERO,
        };
        let started = Instant::now();
        let result = send(
            &client,
            client.get(origin).build().unwrap(),
            "relay",
            policy,
            10,
        )
        .await;
        assert!(matches!(result, Err(Failure::Request(e)) if e.is_timeout()));
        assert!(started.elapsed() < Duration::from_secs(1));
        server.abort();
    }

    #[tokio::test]
    async fn an_ic_update_with_no_reply_remains_unknown_and_is_not_resubmitted() {
        let (origin, server) = server(vec![None]).await;
        let mut config = crate::testing::config(false);
        config.ic_host = origin;
        let ic = crate::ic::Ic::anonymous(&config).await.unwrap();
        let result: dmsg_types::Result<()> = ic
            .update(candid::Principal::anonymous(), "mutate", ())
            .await;
        assert_eq!(result, Err(dmsg_types::Error::ExecutionUnknown));
        assert_eq!(server.await.unwrap().len(), 1);
    }
}
