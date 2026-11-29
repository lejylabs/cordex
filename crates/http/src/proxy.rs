//! Pure-Rust HTTP `CONNECT` and SOCKS5 (RFC 1928 / RFC 1929) proxy support.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::Request;
use http_body_util::Full;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;

use crate::error::HttpError;
use crate::transport::{RawResponse, Transport, collect_limited};

/// Proxy protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyScheme {
    /// HTTP `CONNECT` tunnel (`http://...`).
    HttpConnect,
    /// SOCKS5 proxy with remote DNS resolution (`socks5://...` / `socks5h://...`).
    Socks5,
}

/// Outbound proxy configuration for [`ClientBuilder::proxy`](crate::ClientBuilder::proxy).
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    /// Proxy protocol (`HttpConnect` or `Socks5`).
    pub scheme: ProxyScheme,
    /// Proxy hostname or IP address.
    pub host: Box<str>,
    /// Proxy TCP port.
    pub port: u16,
    /// Optional username for proxy authentication.
    pub username: Option<Box<str>>,
    /// Optional password for proxy authentication (redacted in `Debug`).
    pub password: Option<Box<str>>,
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyConfig")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl ProxyConfig {
    /// Parse a proxy URL: `http://[user:pass@]host:port` or
    /// `socks5://[user:pass@]host:port` (also accepts `socks5h://`).
    pub fn parse(url: &str) -> Result<Self, HttpError> {
        let (scheme, rest, default_port) = if let Some(r) = url.strip_prefix("http://") {
            (ProxyScheme::HttpConnect, r, 8080)
        } else if let Some(r) = url.strip_prefix("socks5h://") {
            (ProxyScheme::Socks5, r, 1080)
        } else if let Some(r) = url.strip_prefix("socks5://") {
            (ProxyScheme::Socks5, r, 1080)
        } else {
            return Err(HttpError::validation(format!(
                "unsupported proxy scheme in `{url}` (expected http:// or socks5://)"
            )));
        };

        let authority = rest.split('/').next().unwrap_or(rest);
        let (auth, host_port) = match authority.rsplit_once('@') {
            Some((a, hp)) => (Some(a), hp),
            None => (None, authority),
        };

        let (username, password) = match auth {
            Some(a) => match a.split_once(':') {
                Some((u, p)) => (Some(u.into()), Some(p.into())),
                None => (Some(a.into()), None),
            },
            None => (None, None),
        };

        let (host, port) = if let Some(bracket_end) = host_port.find(']') {
            let h = &host_port[1..bracket_end];
            let p = host_port[bracket_end + 1..]
                .strip_prefix(':')
                .map(|s| {
                    s.parse::<u16>().map_err(|_| {
                        HttpError::validation(format!("invalid proxy port in `{url}`"))
                    })
                })
                .transpose()?
                .unwrap_or(default_port);
            (h, p)
        } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
            let p = p_str
                .parse::<u16>()
                .map_err(|_| HttpError::validation(format!("invalid proxy port in `{url}`")))?;
            (h, p)
        } else {
            (host_port, default_port)
        };

        if host.is_empty() {
            return Err(HttpError::validation(format!(
                "missing proxy host in `{url}`"
            )));
        }

        Ok(Self {
            scheme,
            host: host.into(),
            port,
            username,
            password,
        })
    }

    /// Open a TCP tunnel through this proxy to `target_host:target_port`.
    pub async fn connect(
        &self,
        target_host: &str,
        target_port: u16,
        timeout: Duration,
    ) -> Result<TcpStream, HttpError> {
        let addr = format!("{}:{}", self.host, self.port);
        let mut stream = tokio::time::timeout(timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| HttpError::transport("proxy connect timed out"))?
            .map_err(HttpError::transport)?;
        let _ = stream.set_nodelay(true);

        match self.scheme {
            ProxyScheme::HttpConnect => {
                http_connect_handshake(
                    &mut stream,
                    target_host,
                    target_port,
                    self.username.as_deref(),
                    self.password.as_deref(),
                )
                .await?;
            }
            ProxyScheme::Socks5 => {
                socks5_handshake(
                    &mut stream,
                    target_host,
                    target_port,
                    self.username.as_deref(),
                    self.password.as_deref(),
                )
                .await?;
            }
        }
        Ok(stream)
    }
}

async fn http_connect_handshake(
    stream: &mut TcpStream,
    host: &str,
    port: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<(), HttpError> {
    let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(user) = username {
        let creds = format!("{user}:{}", password.unwrap_or(""));
        let encoded = base64_encode(creds.as_bytes());
        req.push_str("Proxy-Authorization: Basic ");
        req.push_str(&encoded);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .await
        .map_err(HttpError::transport)?;

    let mut buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() >= 8192 {
            return Err(HttpError::transport(
                "proxy CONNECT response header too large",
            ));
        }
        let n = stream.read(&mut byte).await.map_err(HttpError::transport)?;
        if n == 0 {
            return Err(HttpError::transport(
                "proxy closed connection during CONNECT handshake",
            ));
        }
        buf.push(byte[0]);
    }

    let status_line = std::str::from_utf8(&buf)
        .ok()
        .and_then(|s| s.lines().next())
        .unwrap_or("");
    let ok = status_line
        .split_whitespace()
        .nth(1)
        .is_some_and(|code| code == "200");
    if !ok {
        return Err(HttpError::transport(format!(
            "proxy CONNECT rejected: {status_line}"
        )));
    }
    Ok(())
}

async fn socks5_handshake(
    stream: &mut TcpStream,
    host: &str,
    port: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<(), HttpError> {
    let has_auth = username.is_some();
    if has_auth {
        stream
            .write_all(&[0x05, 0x02, 0x00, 0x02])
            .await
            .map_err(HttpError::transport)?;
    } else {
        stream
            .write_all(&[0x05, 0x01, 0x00])
            .await
            .map_err(HttpError::transport)?;
    }

    let mut greeting = [0u8; 2];
    stream
        .read_exact(&mut greeting)
        .await
        .map_err(HttpError::transport)?;
    if greeting[0] != 0x05 {
        return Err(HttpError::transport("invalid SOCKS5 version"));
    }

    match greeting[1] {
        0x00 => {}
        0x02 => {
            let user = username.unwrap_or("").as_bytes();
            let pass = password.unwrap_or("").as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err(HttpError::transport("SOCKS5 credentials exceed 255 bytes"));
            }
            let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
            auth.push(0x01);
            auth.push(u8::try_from(user.len()).unwrap_or(255));
            auth.extend_from_slice(user);
            auth.push(u8::try_from(pass.len()).unwrap_or(255));
            auth.extend_from_slice(pass);
            stream
                .write_all(&auth)
                .await
                .map_err(HttpError::transport)?;

            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .await
                .map_err(HttpError::transport)?;
            if auth_resp[1] != 0x00 {
                return Err(HttpError::transport("SOCKS5 authentication failed"));
            }
        }
        _ => return Err(HttpError::transport("SOCKS5 proxy rejected auth methods")),
    }

    let req = build_socks5_connect_request(host, port)?;
    stream.write_all(&req).await.map_err(HttpError::transport)?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(HttpError::transport)?;
    if head[0] != 0x05 || head[1] != 0x00 {
        return Err(HttpError::transport(format!(
            "SOCKS5 CONNECT failed with code {}",
            head[1]
        )));
    }
    let addr_len = match head[3] {
        0x01 => 4usize,
        0x04 => 16usize,
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .await
                .map_err(HttpError::transport)?;
            usize::from(len[0])
        }
        _ => return Err(HttpError::transport("invalid SOCKS5 ATYP in reply")),
    };
    let mut discard = vec![0u8; addr_len + 2];
    stream
        .read_exact(&mut discard)
        .await
        .map_err(HttpError::transport)?;
    Ok(())
}

fn build_socks5_connect_request(host: &str, port: u16) -> Result<Vec<u8>, HttpError> {
    let mut req = Vec::with_capacity(22);
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(v4) => {
                req.extend_from_slice(&[0x05, 0x01, 0x00, 0x01]);
                req.extend_from_slice(&v4.octets());
            }
            std::net::IpAddr::V6(v6) => {
                req.extend_from_slice(&[0x05, 0x01, 0x00, 0x04]);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let host_bytes = host.as_bytes();
        if host_bytes.len() > 255 {
            return Err(HttpError::transport("SOCKS5 target hostname too long"));
        }
        req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03]);
        req.push(u8::try_from(host_bytes.len()).unwrap_or(255));
        req.extend_from_slice(host_bytes);
    }
    req.extend_from_slice(&port.to_be_bytes());
    Ok(req)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((n >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(n & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

/// [`Transport`] that tunnels outbound HTTP/HTTPS requests through an HTTP
/// `CONNECT` or SOCKS5 proxy.
pub(crate) struct ProxyTransport {
    config: ProxyConfig,
    tls: Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
    max_body: usize,
}

impl ProxyTransport {
    pub(crate) fn new(
        config: ProxyConfig,
        connect_timeout: Duration,
        max_body: usize,
    ) -> Result<Self, HttpError> {
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(HttpError::transport)?
        .with_platform_verifier()
        .map_err(HttpError::transport)?
        .with_no_client_auth();
        Ok(Self {
            config,
            tls: Arc::new(tls),
            connect_timeout,
            max_body,
        })
    }
}

impl Transport for ProxyTransport {
    fn send(
        &self,
        request: Request<Bytes>,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, HttpError>> + Send + '_>> {
        let max_body = self.max_body;
        Box::pin(async move {
            let mut request = request;
            let is_https = request.uri().scheme_str() != Some("http");
            let host = request
                .uri()
                .host()
                .ok_or_else(|| HttpError::validation("request URI missing host"))?
                .to_owned();
            let default_port = if is_https { 443 } else { 80 };
            let port = request.uri().port_u16().unwrap_or(default_port);

            if !request.headers().contains_key(http::header::HOST) {
                let host_header = if port == default_port {
                    host.clone()
                } else {
                    format!("{host}:{port}")
                };
                if let Ok(val) = http::HeaderValue::from_str(&host_header) {
                    request.headers_mut().insert(http::header::HOST, val);
                }
            }
            let origin_uri = request
                .uri()
                .path_and_query()
                .map_or("/", http::uri::PathAndQuery::as_str);
            if let Ok(uri) = origin_uri.parse() {
                *request.uri_mut() = uri;
            }

            let stream = self
                .config
                .connect(&host, port, self.connect_timeout)
                .await?;

            let response = if is_https {
                let server_name = ServerName::try_from(host)
                    .map_err(|_| HttpError::validation("invalid TLS server name"))?;
                let conn = rustls::ClientConnection::new(Arc::clone(&self.tls), server_name)
                    .map_err(HttpError::transport)?;
                let tls_stream = SyncTlsStream { tcp: stream, conn };
                let (mut sender, h1) =
                    hyper::client::conn::http1::handshake(TokioIo::new(tls_stream))
                        .await
                        .map_err(HttpError::transport)?;
                tokio::spawn(async move {
                    let _ = h1.await;
                });
                sender
                    .send_request(request.map(Full::new))
                    .await
                    .map_err(HttpError::transport)?
            } else {
                let (mut sender, h1) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
                    .await
                    .map_err(HttpError::transport)?;
                tokio::spawn(async move {
                    let _ = h1.await;
                });
                sender
                    .send_request(request.map(Full::new))
                    .await
                    .map_err(HttpError::transport)?
            };

            let status = response.status();
            let headers = response.headers().clone();
            let body = collect_limited(response.into_body(), max_body).await?;
            Ok(RawResponse {
                status,
                headers,
                body,
            })
        })
    }
}

/// Minimal safe async TLS adapter over `TcpStream` + `rustls::ClientConnection`.
struct SyncTlsStream {
    tcp: TcpStream,
    conn: rustls::ClientConnection,
}

struct PollIo<'a, 'b> {
    tcp: Pin<&'a mut TcpStream>,
    cx: &'a mut Context<'b>,
}

impl io::Read for PollIo<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut rbuf = ReadBuf::new(buf);
        match self.tcp.as_mut().poll_read(self.cx, &mut rbuf) {
            Poll::Ready(Ok(())) => Ok(rbuf.filled().len()),
            Poll::Ready(Err(e)) => Err(e),
            Poll::Pending => Err(io::Error::from(io::ErrorKind::WouldBlock)),
        }
    }
}

impl io::Write for PollIo<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.tcp.as_mut().poll_write(self.cx, buf) {
            Poll::Ready(Ok(n)) => Ok(n),
            Poll::Ready(Err(e)) => Err(e),
            Poll::Pending => Err(io::Error::from(io::ErrorKind::WouldBlock)),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.tcp.as_mut().poll_flush(self.cx) {
            Poll::Ready(Ok(())) => Ok(()),
            Poll::Ready(Err(e)) => Err(e),
            Poll::Pending => Err(io::Error::from(io::ErrorKind::WouldBlock)),
        }
    }
}

impl AsyncRead for SyncTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let mut io = PollIo {
            tcp: Pin::new(&mut this.tcp),
            cx,
        };
        let mut stream = rustls::Stream::new(&mut this.conn, &mut io);
        match io::Read::read(&mut stream, buf.initialize_unfilled()) {
            Ok(n) => {
                buf.advance(n);
                Poll::Ready(Ok(()))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }
}

impl AsyncWrite for SyncTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let mut io = PollIo {
            tcp: Pin::new(&mut this.tcp),
            cx,
        };
        let mut stream = rustls::Stream::new(&mut this.conn, &mut io);
        match io::Write::write(&mut stream, buf) {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let mut io = PollIo {
            tcp: Pin::new(&mut this.tcp),
            cx,
        };
        let mut stream = rustls::Stream::new(&mut this.conn, &mut io);
        match io::Write::flush(&mut stream) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.conn.send_close_notify();
        let mut io = PollIo {
            tcp: Pin::new(&mut this.tcp),
            cx,
        };
        let _ = this.conn.write_tls(&mut io);
        Pin::new(&mut this.tcp).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_http_and_socks5_urls() {
        let Ok(p1) = ProxyConfig::parse("http://user:pass@127.0.0.1:8080") else {
            panic!("http proxy");
        };
        assert_eq!(p1.scheme, ProxyScheme::HttpConnect);
        assert_eq!(p1.host.as_ref(), "127.0.0.1");
        assert_eq!(p1.port, 8080);
        assert_eq!(p1.username.as_deref(), Some("user"));
        assert_eq!(p1.password.as_deref(), Some("pass"));

        let Ok(p2) = ProxyConfig::parse("socks5h://proxy.internal:1080") else {
            panic!("socks5 proxy");
        };
        assert_eq!(p2.scheme, ProxyScheme::Socks5);
        assert_eq!(p2.host.as_ref(), "proxy.internal");
        assert_eq!(p2.port, 1080);
        assert!(p2.username.is_none());
    }

    #[test]
    fn base64_encodes_basic_auth() {
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }
}
