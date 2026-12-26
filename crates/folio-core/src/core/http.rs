use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::{Client, Method, Request, RequestBuilder, Response};
use serde::Serialize;
use thiserror::Error;
use url::Url;

/// Errors returned by the single outbound HTTP gateway.
#[derive(Debug, Error)]
pub enum HttpError {
    /// Exact copy required by plan §1.4.
    #[error("严格离线锁已开启，已阻止请求 {host}。")]
    BlockedByOfflineLock { host: String },

    #[error("URL 无效: {0}")]
    InvalidUrl(#[from] url::ParseError),

    #[error("请求失败: {0}")]
    Request(#[from] reqwest::Error),

    #[error("HTTP 客户端初始化失败: {0}")]
    BuildClient(String),
}

/// Returns `true` if `url` targets loopback (`127.0.0.1`, `localhost`, `[::1]`)
/// or a Unix domain socket (`unix:`).
pub fn is_loopback_or_unix_url(url: &Url) -> bool {
    if url.scheme().eq_ignore_ascii_case("unix") {
        return true;
    }

    match url.host() {
        Some(url::Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost")
                || domain.eq_ignore_ascii_case("localhost.")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => {
            // Handle edge cases like `http://127.0.0.1` already covered above,
            // or raw host_str parse fallback.
            url.host_str()
                .and_then(|s| s.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback())
        }
    }
}

fn display_host(url: &Url) -> String {
    if let Some(host) = url.host_str() {
        host.to_string()
    } else if url.scheme().eq_ignore_ascii_case("unix") {
        "unix".to_string()
    } else {
        url.as_str().to_string()
    }
}

/// Check whether an outbound request to `url` is permitted under the current
/// offline lock state.
pub fn check_outbound_allowed(url: &Url, offline_lock: bool) -> Result<(), HttpError> {
    if !offline_lock {
        return Ok(());
    }
    if is_loopback_or_unix_url(url) {
        return Ok(());
    }
    Err(HttpError::BlockedByOfflineLock {
        host: display_host(url),
    })
}

/// Single outbound HTTP gateway for the entire application.
///
/// Enforces the transport-level strict offline lock before every request AND on
/// every HTTP redirect hop.
#[derive(Clone)]
pub struct HttpClient {
    inner: Client,
    offline_lock: Arc<AtomicBool>,
}

impl HttpClient {
    /// Construct a new HTTP client bound to a shared `offline_lock` flag.
    pub fn new(offline_lock: Arc<AtomicBool>) -> Result<Self, HttpError> {
        let redirect_lock = Arc::clone(&offline_lock);
        let redirect_policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("重定向次数超过上限（10 次）。");
            }
            if let Err(err) = check_outbound_allowed(attempt.url(), redirect_lock.load(Ordering::Acquire)) {
                return attempt.error(err);
            }
            attempt.follow()
        });

        let inner = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(8)
            .redirect(redirect_policy)
            .user_agent(concat!("folio-mac/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| HttpError::BuildClient(e.to_string()))?;

        Ok(Self {
            inner,
            offline_lock,
        })
    }

    pub fn is_offline_locked(&self) -> bool {
        self.offline_lock.load(Ordering::Acquire)
    }

    pub fn set_offline_lock(&self, locked: bool) {
        self.offline_lock.store(locked, Ordering::Release);
    }

    pub fn offline_lock_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.offline_lock)
    }

    pub fn parse_and_check(&self, raw_url: &str) -> Result<Url, HttpError> {
        let url = Url::parse(raw_url)?;
        check_outbound_allowed(&url, self.is_offline_locked())?;
        Ok(url)
    }

    pub fn request(&self, method: Method, raw_url: &str) -> Result<RequestBuilder, HttpError> {
        let url = self.parse_and_check(raw_url)?;
        Ok(self.inner.request(method, url))
    }

    pub async fn get(&self, raw_url: &str) -> Result<Response, HttpError> {
        let req = self.request(Method::GET, raw_url)?.build()?;
        self.send(req).await
    }

    pub async fn post(&self, raw_url: &str) -> Result<Response, HttpError> {
        let req = self.request(Method::POST, raw_url)?.build()?;
        self.send(req).await
    }

    pub async fn put(&self, raw_url: &str) -> Result<Response, HttpError> {
        let req = self.request(Method::PUT, raw_url)?.build()?;
        self.send(req).await
    }

    pub async fn post_json<T: Serialize + ?Sized>(
        &self,
        raw_url: &str,
        body: &T,
    ) -> Result<Response, HttpError> {
        let req = self.request(Method::POST, raw_url)?.json(body).build()?;
        self.send(req).await
    }

    /// Execute a pre-built `reqwest::Request`, enforcing the offline lock.
    pub async fn send(&self, request: Request) -> Result<Response, HttpError> {
        check_outbound_allowed(request.url(), self.is_offline_locked())?;
        match self.inner.execute(request).await {
            Ok(resp) => Ok(resp),
            Err(err) => {
                // Unwrap our custom redirect policy error into BlockedByOfflineLock when applicable.
                if let Some(src) = std::error::Error::source(&err) {
                    if let Some(HttpError::BlockedByOfflineLock { host }) =
                        src.downcast_ref::<HttpError>()
                    {
                        return Err(HttpError::BlockedByOfflineLock { host: host.clone() });
                    }
                }
                let msg = err.to_string();
                if let Some(host) = extract_blocked_host(&msg) {
                    return Err(HttpError::BlockedByOfflineLock { host });
                }
                Err(HttpError::Request(err))
            }
        }
    }
}

fn extract_blocked_host(message: &str) -> Option<String> {
    let prefix = "严格离线锁已开启，已阻止请求 ";
    let idx = message.find(prefix)?;
    let rest = &message[idx + prefix.len()..];
    let end = rest.find('。')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn offline_lock_blocks_remote_hosts_with_exact_message() {
        let url = Url::parse("https://api.deepseek.com/v1/chat/completions").unwrap();
        let err = check_outbound_allowed(&url, true).unwrap_err();
        assert_eq!(
            err.to_string(),
            "严格离线锁已开启，已阻止请求 api.deepseek.com。"
        );

        let ip_url = Url::parse("http://8.8.8.8/dns").unwrap();
        let err2 = check_outbound_allowed(&ip_url, true).unwrap_err();
        assert_eq!(err2.to_string(), "严格离线锁已开启，已阻止请求 8.8.8.8。");

        // Allowed when lock is OFF
        assert!(check_outbound_allowed(&url, false).is_ok());
    }

    #[test]
    fn offline_lock_allows_loopback_and_unix_urls() {
        for allowed in [
            "http://127.0.0.1:8000/v1/health",
            "http://localhost:11434/api/tags",
            "http://LOCALHOST:30000/v1/chat/completions",
            "http://[::1]:8080/v1/models",
            "unix:///tmp/folio-mineru.sock",
        ] {
            let url = Url::parse(allowed).unwrap();
            assert!(
                check_outbound_allowed(&url, true).is_ok(),
                "expected allowed: {allowed}"
            );
        }
    }

    #[test]
    fn offline_lock_rejects_lookalike_domains() {
        for blocked in [
            "https://localhost.evil.com/steal",
            "https://127.0.0.1.nip.io/steal",
            "http://192.168.1.10:8000/v1/models",
            "http://0.0.0.0:8000/v1/models",
            "https://api.openai.com/v1/models",
        ] {
            let url = Url::parse(blocked).unwrap();
            assert!(
                matches!(
                    check_outbound_allowed(&url, true),
                    Err(HttpError::BlockedByOfflineLock { .. })
                ),
                "expected blocked: {blocked}"
            );
        }
    }

    #[tokio::test]
    async fn http_client_blocks_remote_before_network_and_allows_loopback() {
        let lock = Arc::new(AtomicBool::new(true));
        let client = HttpClient::new(Arc::clone(&lock)).unwrap();

        let remote_err = client
            .get("https://api.deepseek.com/v1/models")
            .await
            .unwrap_err();
        assert_eq!(
            remote_err.to_string(),
            "严格离线锁已开启，已阻止请求 api.deepseek.com。"
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await.unwrap();
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        });

        let resp = client
            .get(&format!("http://{addr}/v1/health"))
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "ok");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http_client_blocks_redirect_escape_from_loopback() {
        let lock = Arc::new(AtomicBool::new(true));
        let client = HttpClient::new(Arc::clone(&lock)).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await.unwrap();
            let response = "HTTP/1.1 302 Found\r\nLocation: https://api.deepseek.com/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            sock.write_all(response.as_bytes()).await.unwrap();
        });

        let err = client
            .get(&format!("http://{addr}/redirect"))
            .await
            .unwrap_err();
        assert!(
            matches!(err, HttpError::BlockedByOfflineLock { ref host } if host == "api.deepseek.com"),
            "unexpected error: {err:?}"
        );
        assert_eq!(
            err.to_string(),
            "严格离线锁已开启，已阻止请求 api.deepseek.com。"
        );
        server.await.unwrap();
    }
}
