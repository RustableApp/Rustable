//! Enforce a total wire-response budget before TDS allocates oversized values.
//! An oversized query fails visibly, never silently truncating cell contents.
use futures_util::io::{AsyncRead, AsyncWrite};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use tokio_util::compat::Compat;
const WIRE_LIMIT: usize = 32 * 1024 * 1024;
pub(super) struct BoundedIo {
    inner: Compat<tokio::net::TcpStream>,
    bytes: Arc<AtomicUsize>,
}
impl BoundedIo {
    pub fn new(inner: Compat<tokio::net::TcpStream>, bytes: Arc<AtomicUsize>) -> Self {
        Self { inner, bytes }
    }
}
impl AsyncRead for BoundedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let remaining = WIRE_LIMIT.saturating_sub(self.bytes.load(Ordering::Acquire));
        if remaining == 0 {
            return Poll::Ready(Err(io::Error::other(
                "SQL Server response exceeds 32 MiB. Use TOP, paging, or fewer columns.",
            )));
        }
        let limit = buf.len().min(remaining);
        match Pin::new(&mut self.inner).poll_read(cx, &mut buf[..limit]) {
            Poll::Ready(Ok(n)) => {
                self.bytes.fetch_add(n, Ordering::Release);
                Poll::Ready(Ok(n))
            }
            result => result,
        }
    }
}
impl AsyncWrite for BoundedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}
