use std::fmt;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Body, Client, Method, NoProxy, Proxy, Request, RequestBuilder, Response};
use serde::Serialize;
use thiserror::Error;
use url::Url;

use crate::core::types::{ProxyConfig, ProxyMode, ProxyProtocol};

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

/// Returns `true` if `url` targets an HTTP/HTTPS loopback host (`127.0.0.1`,
/// `localhost`, `localhost.`, `[::1]`, or any loopback IP) or a hostless Unix
/// domain socket (`unix:///path`).
pub fn is_loopback_or_unix_url(url: &Url) -> bool {
    let scheme = url.scheme();
    if scheme.eq_ignore_ascii_case("unix") {
        return url.host().is_none()
            && url.host_str().is_none_or(|h| h.is_empty())
            && url.path().starts_with('/');
    }

    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return false;
    }

    match url.host() {
        Some(url::Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost") || domain.eq_ignore_ascii_case("localhost.")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => url
            .host_str()
            .and_then(|s| s.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback()),
    }
}

fn display_host(url: &Url) -> String {
    if let Some(host) = url.host_str() {
        if !host.is_empty() {
            return host.to_string();
        }
    }
    if url.scheme().eq_ignore_ascii_case("unix") {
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

/// Opaque outbound request wrapper that cannot bypass [`HttpClient`]'s
/// send-time offline lock or `no_proxy` enforcement.
pub struct HttpRequest {
    inner: RequestBuilder,
    gateway: HttpClient,
}

impl HttpRequest {
    pub fn header(self, key: HeaderName, value: HeaderValue) -> Self {
        Self {
            inner: self.inner.header(key, value),
            gateway: self.gateway,
        }
    }

    pub fn try_header(self, key: &str, value: &str) -> Result<Self, HttpError> {
        let name = HeaderName::from_bytes(key.as_bytes())
            .map_err(|e| HttpError::BuildClient(format!("无效请求头名称: {e}")))?;
        let val = HeaderValue::from_str(value)
            .map_err(|e| HttpError::BuildClient(format!("无效请求头值: {e}")))?;
        Ok(self.header(name, val))
    }

    pub fn headers(self, headers: HeaderMap) -> Self {
        Self {
            inner: self.inner.headers(headers),
            gateway: self.gateway,
        }
    }

    pub fn bearer_auth<T: std::fmt::Display>(self, token: T) -> Self {
        Self {
            inner: self.inner.bearer_auth(token),
            gateway: self.gateway,
        }
    }

    pub fn json<T: Serialize + ?Sized>(self, json: &T) -> Self {
        Self {
            inner: self.inner.json(json),
            gateway: self.gateway,
        }
    }

    pub fn body<T: Into<Body>>(self, body: T) -> Self {
        Self {
            inner: self.inner.body(body),
            gateway: self.gateway,
        }
    }

    pub fn timeout(self, timeout: Duration) -> Self {
        Self {
            inner: self.inner.timeout(timeout),
            gateway: self.gateway,
        }
    }

    pub async fn send(self) -> Result<Response, HttpError> {
        let req = self.inner.build()?;
        self.gateway.send(req).await
    }
}

/// Defense-in-depth `NoProxy` list attached to custom `reqwest::Proxy` instances so
/// even redirected loopback hops bypass the external proxy.
const LOOPBACK_NO_PROXY_SPEC: &str = "localhost,localhost.,127.0.0.0/8,::1";

/// Subprocess environment plan derived from [`ProxyConfig`].
///
/// Custom `Debug` redacts `vars_to_set` values so proxy credentials never leak into logs.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProxyEnvPlan {
    pub vars_to_set: Vec<(String, String)>,
    pub vars_to_remove: Vec<&'static str>,
}

impl fmt::Debug for ProxyEnvPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<&str> = self.vars_to_set.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("ProxyEnvPlan")
            .field("vars_to_set_keys", &keys)
            .field("vars_to_remove", &self.vars_to_remove)
            .finish()
    }
}

fn format_proxy_host(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
        format!("[{trimmed}]")
    } else {
        trimmed.to_string()
    }
}

fn percent_encode_userinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

/// Validate a [`ProxyConfig`] before persisting or applying it.
///
/// Strict host/port validation is enforced only when `mode == ProxyMode::Custom`,
/// preserving saved draft fields while the user toggles to `Direct` or `System`.
pub fn validate_proxy_config(config: &ProxyConfig) -> Result<(), HttpError> {
    if config.mode != ProxyMode::Custom {
        return Ok(());
    }
    let host = config.host.trim();
    if host.is_empty() {
        return Err(HttpError::BuildClient(
            "自定义代理主机地址不能为空。".into(),
        ));
    }
    if host.contains("://")
        || host
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\r' | '\n' | '\0'))
    {
        return Err(HttpError::BuildClient(
            "自定义代理主机地址无效，请仅填写主机名或 IP（不含协议前缀和路径）。".into(),
        ));
    }
    if config.port == 0 {
        return Err(HttpError::BuildClient(
            "自定义代理端口必须在 1–65535 之间。".into(),
        ));
    }
    let formatted_host = format_proxy_host(host);
    let scheme = match config.protocol {
        ProxyProtocol::Http => "http",
        ProxyProtocol::Socks5 => "socks5h",
    };
    let candidate = format!("{scheme}://{formatted_host}:{}", config.port);
    Url::parse(&candidate)
        .map_err(|_| HttpError::BuildClient("自定义代理地址格式无效，请检查主机与端口。".into()))?;
    Ok(())
}

/// Build the subprocess environment mutation plan (`vars_to_set` + `vars_to_remove`)
/// corresponding to `config` and optional `password`.
pub fn proxy_subprocess_env(config: &ProxyConfig, password: Option<&str>) -> ProxyEnvPlan {
    const PROXY_ENV_KEYS: [&str; 6] = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ];
    match config.mode {
        ProxyMode::Direct => ProxyEnvPlan {
            vars_to_set: Vec::new(),
            vars_to_remove: PROXY_ENV_KEYS.to_vec(),
        },
        ProxyMode::System => ProxyEnvPlan::default(),
        ProxyMode::Custom => {
            if validate_proxy_config(config).is_err() {
                return ProxyEnvPlan::default();
            }
            let scheme = match config.protocol {
                ProxyProtocol::Http => "http",
                ProxyProtocol::Socks5 => "socks5h",
            };
            let formatted_host = format_proxy_host(&config.host);
            let auth_prefix = match config
                .username
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(user) => {
                    let enc_user = percent_encode_userinfo(user);
                    let enc_pass = percent_encode_userinfo(password.unwrap_or_default());
                    format!("{enc_user}:{enc_pass}@")
                }
                None => String::new(),
            };
            let proxy_url = format!("{scheme}://{auth_prefix}{formatted_host}:{}", config.port);
            let mut vars_to_set: Vec<(String, String)> = PROXY_ENV_KEYS
                .iter()
                .map(|k| ((*k).to_string(), proxy_url.clone()))
                .collect();
            vars_to_set.push((
                "NO_PROXY".to_string(),
                "localhost,127.0.0.1,::1".to_string(),
            ));
            vars_to_set.push((
                "no_proxy".to_string(),
                "localhost,127.0.0.1,::1".to_string(),
            ));
            ProxyEnvPlan {
                vars_to_set,
                vars_to_remove: Vec::new(),
            }
        }
    }
}

fn build_direct_client(offline_lock: Arc<AtomicBool>) -> Result<Client, HttpError> {
    Client::builder()
        .no_proxy()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .redirect(make_redirect_policy(offline_lock))
        .user_agent(concat!("folio-mac/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| HttpError::BuildClient(e.to_string()))
}

fn build_external_client(
    config: &ProxyConfig,
    password: Option<&str>,
    offline_lock: Arc<AtomicBool>,
) -> Result<Client, HttpError> {
    validate_proxy_config(config)?;
    let mut builder = Client::builder()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .redirect(make_redirect_policy(offline_lock))
        .user_agent(concat!("folio-mac/", env!("CARGO_PKG_VERSION")));

    match config.mode {
        ProxyMode::Direct => {
            builder = builder.no_proxy();
        }
        ProxyMode::System => {
            // Default reqwest system-proxy support (macOS System Settings + HTTP(S)_PROXY / ALL_PROXY).
        }
        ProxyMode::Custom => {
            let scheme = match config.protocol {
                ProxyProtocol::Http => "http",
                ProxyProtocol::Socks5 => "socks5h",
            };
            let formatted_host = format_proxy_host(&config.host);
            let proxy_url = format!("{scheme}://{formatted_host}:{}", config.port);
            let mut proxy = Proxy::all(&proxy_url)
                .map_err(|_| HttpError::BuildClient("自定义代理配置无效。".into()))?;
            if let Some(username) = config
                .username
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                proxy = proxy.basic_auth(username, password.unwrap_or_default());
            }
            proxy = proxy.no_proxy(NoProxy::from_string(LOOPBACK_NO_PROXY_SPEC));
            // Call `.no_proxy()` first to disable ambient system/env proxies so ONLY the custom proxy is used.
            builder = builder.no_proxy().proxy(proxy);
        }
    }

    builder
        .build()
        .map_err(|_| HttpError::BuildClient("构建代理 HTTP 客户端失败。".into()))
}

/// Single outbound HTTP gateway for the entire application.
///
/// Enforces the transport-level strict offline lock before every request AND on
/// every HTTP redirect hop, and applies the active global [`ProxyConfig`] to all
/// external HTTP/HTTPS requests. Loopback/Unix requests and all requests sent while
/// `offline_lock == true` unconditionally use a `.no_proxy()` client so system or
/// custom proxies cannot intercept local traffic.
#[derive(Clone)]
pub struct HttpClient {
    direct: Client,
    external: Arc<RwLock<Client>>,
    proxy_config: Arc<RwLock<ProxyConfig>>,
    offline_lock: Arc<AtomicBool>,
}

fn make_redirect_policy(offline_lock: Arc<AtomicBool>) -> Policy {
    Policy::custom(move |attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("重定向次数超过上限（10 次）。");
        }
        if let Err(err) =
            check_outbound_allowed(attempt.url(), offline_lock.load(Ordering::Acquire))
        {
            return attempt.error(err);
        }
        attempt.follow()
    })
}

impl HttpClient {
    /// Construct a new HTTP client bound to a shared `offline_lock` flag using
    /// the default [`ProxyConfig`] (`ProxyMode::System`).
    pub fn new(offline_lock: Arc<AtomicBool>) -> Result<Self, HttpError> {
        Self::new_with_proxy(offline_lock, &ProxyConfig::default(), None)
    }

    /// Construct a new HTTP client with an explicit global [`ProxyConfig`] and
    /// optional proxy password (from `SecretVault`).
    pub fn new_with_proxy(
        offline_lock: Arc<AtomicBool>,
        config: &ProxyConfig,
        password: Option<&str>,
    ) -> Result<Self, HttpError> {
        let direct = build_direct_client(Arc::clone(&offline_lock))?;
        let external = build_external_client(config, password, Arc::clone(&offline_lock))?;
        Ok(Self {
            direct,
            external: Arc::new(RwLock::new(external)),
            proxy_config: Arc::new(RwLock::new(config.clone())),
            offline_lock,
        })
    }

    /// Hot-swap the active global proxy configuration at runtime.
    pub fn set_proxy_config(
        &self,
        config: &ProxyConfig,
        password: Option<&str>,
    ) -> Result<(), HttpError> {
        let next_client = build_external_client(config, password, Arc::clone(&self.offline_lock))?;
        *self.external.write().unwrap_or_else(|e| e.into_inner()) = next_client;
        *self.proxy_config.write().unwrap_or_else(|e| e.into_inner()) = config.clone();
        Ok(())
    }

    /// Return a snapshot of the active [`ProxyConfig`].
    pub fn proxy_config(&self) -> ProxyConfig {
        self.proxy_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn select_client(&self, url: &Url, locked: bool) -> Client {
        if locked || is_loopback_or_unix_url(url) {
            self.direct.clone()
        } else {
            self.external
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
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

    pub fn request(&self, method: Method, raw_url: &str) -> Result<HttpRequest, HttpError> {
        let locked = self.is_offline_locked();
        let url = Url::parse(raw_url)?;
        check_outbound_allowed(&url, locked)?;
        let client = self.select_client(&url, locked);
        Ok(HttpRequest {
            inner: client.request(method, url),
            gateway: self.clone(),
        })
    }

    pub async fn get(&self, raw_url: &str) -> Result<Response, HttpError> {
        self.request(Method::GET, raw_url)?.send().await
    }

    pub async fn post(&self, raw_url: &str) -> Result<Response, HttpError> {
        self.request(Method::POST, raw_url)?.send().await
    }

    pub async fn put(&self, raw_url: &str) -> Result<Response, HttpError> {
        self.request(Method::PUT, raw_url)?.send().await
    }

    pub async fn put_bytes(
        &self,
        raw_url: &str,
        bytes: impl Into<Body>,
    ) -> Result<Response, HttpError> {
        self.request(Method::PUT, raw_url)?.body(bytes).send().await
    }

    pub async fn post_json<T: Serialize + ?Sized>(
        &self,
        raw_url: &str,
        body: &T,
    ) -> Result<Response, HttpError> {
        self.request(Method::POST, raw_url)?.json(body).send().await
    }

    /// Execute a pre-built `reqwest::Request`, enforcing the offline lock and
    /// selecting the `.no_proxy()` client for loopback/Unix URLs or when locked.
    pub async fn send(&self, request: Request) -> Result<Response, HttpError> {
        let locked = self.is_offline_locked();
        check_outbound_allowed(request.url(), locked)?;
        let client = self.select_client(request.url(), locked);
        match client.execute(request).await {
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

    #[test]
    fn offline_lock_blocks_non_http_schemes_and_unix_with_host() {
        for blocked in [
            "ftp://localhost/",
            "ws://localhost:8000/",
            "wss://127.0.0.1:8443/stream",
            "gopher://127.0.0.1:70/",
            "unix://evil.com/tmp/folio.sock",
            "unix://127.0.0.1/tmp/folio.sock",
            "unix:relative/folio.sock",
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

        for allowed in [
            "http://127.0.0.2:8000/x",
            "http://localhost.:8000/x",
            "https://[::1]:8443/x",
            "unix:///tmp/folio-mineru.sock",
        ] {
            let url = Url::parse(allowed).unwrap();
            assert!(
                check_outbound_allowed(&url, true).is_ok(),
                "expected allowed: {allowed}"
            );
        }
    }

    #[tokio::test]
    async fn http_request_enforces_lock_at_send_time() {
        let lock = Arc::new(AtomicBool::new(false));
        let client = HttpClient::new(Arc::clone(&lock)).unwrap();

        let req = client
            .request(Method::GET, "https://api.deepseek.com/v1/models")
            .unwrap();
        lock.store(true, Ordering::Release);

        let err = req.send().await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "严格离线锁已开启，已阻止请求 api.deepseek.com。"
        );
    }

    #[tokio::test]
    async fn offline_lock_ignores_http_proxy_for_loopback() {
        use std::sync::atomic::AtomicUsize;

        static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = ENV_LOCK.lock().await;

        struct EnvRestore {
            saved: Vec<(&'static str, Option<String>)>,
        }
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                for (k, v) in self.saved.drain(..) {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&proxy_hits);

        let proxy_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = proxy_listener.accept().await else {
                    break;
                };
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nproxied",
                    )
                    .await;
            }
        });

        let keys = ["HTTP_PROXY", "http_proxy", "NO_PROXY", "no_proxy"];
        let _restore = EnvRestore {
            saved: keys.iter().map(|k| (*k, std::env::var(k).ok())).collect(),
        };
        let proxy_url = format!("http://{proxy_addr}");
        std::env::set_var("HTTP_PROXY", &proxy_url);
        std::env::set_var("http_proxy", &proxy_url);
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");

        // Build client AFTER setting HTTP_PROXY so the proxied client inherits it.
        let client = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();

        // Pick an ephemeral unused port so direct loopback connections fail fast.
        let dead_port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };

        for target in [
            format!("http://127.0.0.1:{dead_port}/x"),
            format!("http://[::1]:{dead_port}/x"),
            format!("http://127.0.0.2:{dead_port}/x"),
            format!("http://localhost.:{dead_port}/x"),
        ] {
            let res = client
                .request(Method::GET, &target)
                .unwrap()
                .timeout(Duration::from_secs(2))
                .send()
                .await;
            assert!(
                res.is_err(),
                "loopback request to {target} should not succeed via mock proxy"
            );
        }

        assert_eq!(
            proxy_hits.load(Ordering::SeqCst),
            0,
            "HTTP_PROXY must never be consulted for loopback requests while locked"
        );
        proxy_task.abort();
    }
}
