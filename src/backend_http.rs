//! Bounded HTTP on backend workers. Dropping a selected request future aborts the
//! local transfer; it does not promise that a server-side job was cancelled.
use futures_util::future::{Either, select};
use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
/// Bound opaque continuation state before cloning or retaining pagination history.
pub fn page_token(value: &serde_json::Value) -> Result<Option<String>, &'static str> {
    if value.is_null() {
        return Ok(None);
    }
    let token = value
        .as_str()
        .ok_or("Server returned an invalid continuation token")?;
    if token.len() > 64 * 1024 || token.chars().any(char::is_control) {
        return Err("Server continuation token exceeds the supported bounds");
    }
    Ok((!token.is_empty()).then(|| token.to_owned()))
}
/// Returned IDs are used only as path segments on the configured service origin.
pub fn job_id(value: &serde_json::Value) -> Option<&str> {
    value.as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 1024
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Cancelled,
    Timeout,
    Transport,
    TooLarge,
}
pub struct Transport {
    pub client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
}
pub struct Response {
    pub status: reqwest::StatusCode,
    pub bytes: Vec<u8>,
}
/// Cancellation is observed while awaiting headers or body chunks. A short grace
/// on submission permits recovery of the returned job ID for explicit cleanup.
pub async fn interruptible<F: Future>(
    future: F,
    cancel: &AtomicBool,
    grace: Duration,
) -> Result<F::Output, Error> {
    let cancelled = async {
        while !cancel.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !grace.is_zero() {
            tokio::time::sleep(grace).await;
        }
    };
    futures_util::pin_mut!(future, cancelled);
    match select(future, cancelled).await {
        Either::Left((value, _)) => Ok(value),
        Either::Right(_) => Err(Error::Cancelled),
    }
}
impl Transport {
    pub fn new() -> Result<Self, Error> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| Error::Transport)?;
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Transport)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .connect_timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| Error::Transport)?;
        Ok(Self { client, runtime })
    }
    pub fn send(
        &self,
        request: reqwest::RequestBuilder,
        cancel: &AtomicBool,
        timeout: Duration,
        grace: Duration,
        limit: usize,
    ) -> Result<Response, Error> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        self.runtime.block_on(async {
            let request = async {
                let mut response = request.send().await.map_err(|_| Error::Transport)?;
                let status = response.status();
                if response.content_length().is_some_and(|n| n > limit as u64) {
                    return Err(Error::TooLarge);
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
                    if chunk.len() > limit.saturating_sub(bytes.len()) {
                        return Err(Error::TooLarge);
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(Response { status, bytes })
            };
            match tokio::time::timeout(timeout, interruptible(request, cancel, grace)).await {
                Ok(Ok(value)) => value,
                Ok(Err(error)) => Err(error),
                Err(_) => Err(Error::Timeout),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, mpsc},
        thread,
        time::Instant,
    };
    #[test]
    fn pre_cancelled_submission_never_dispatches_even_with_grace() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let transport = Transport::new().unwrap();
        let result = transport.send(
            transport
                .client
                .post(format!("http://{}", listener.local_addr().unwrap())),
            &AtomicBool::new(true),
            Duration::from_secs(30),
            Duration::from_secs(2),
            1024,
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }
    #[test]
    fn cancellation_interrupts_stalled_headers_and_body_without_replay() {
        for body_started in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let (sent, received) = mpsc::channel();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                if body_started {
                    socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n",
                        )
                        .unwrap();
                }
                flag.store(true, Ordering::Relaxed);
                sent.send(()).unwrap();
                assert_eq!(
                    socket.read(&mut byte).unwrap(),
                    0,
                    "cancellation must close stalled transfer"
                );
                listener.set_nonblocking(true).unwrap();
                assert!(
                    listener.accept().is_err(),
                    "request must not be automatically replayed"
                );
            });
            let transport = Transport::new().unwrap();
            let start = Instant::now();
            let result = transport.send(
                transport.client.get(format!("http://{address}")),
                &cancel,
                Duration::from_secs(30),
                Duration::ZERO,
                16,
            );
            received.recv().unwrap();
            assert!(matches!(result, Err(Error::Cancelled)));
            assert!(start.elapsed() < Duration::from_secs(1));
            server.join().unwrap();
        }
    }
    #[test]
    fn declared_oversized_response_is_rejected_before_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut byte = [0u8; 1];
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n")
                .unwrap();
        });
        let transport = Transport::new().unwrap();
        assert!(matches!(
            transport.send(
                transport.client.get(format!("http://{address}")),
                &AtomicBool::new(false),
                Duration::from_secs(2),
                Duration::ZERO,
                16
            ),
            Err(Error::TooLarge)
        ));
        server.join().unwrap();
    }
}

#[cfg(test)]
mod response_bounds_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn continuation_and_job_identifiers_are_bounded_before_retention() {
        assert_eq!(page_token(&json!(null)).unwrap(), None);
        assert_eq!(page_token(&json!("")).unwrap(), None);
        assert_eq!(
            page_token(&json!("opaque+/=")).unwrap().as_deref(),
            Some("opaque+/=")
        );
        for invalid in [
            json!({}),
            json!(3),
            json!("x".repeat(65537)),
            json!("bad\nvalue"),
        ] {
            assert!(page_token(&invalid).is_err());
        }
        for invalid in [
            json!(null),
            json!(""),
            json!("../jobs/secret"),
            json!("https://other.example"),
            json!("x".repeat(1025)),
            json!("bad\nvalue"),
        ] {
            assert!(job_id(&invalid).is_none());
        }
        assert_eq!(job_id(&json!("fixture-job_123")), Some("fixture-job_123"));
    }
}
