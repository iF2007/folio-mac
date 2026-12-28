use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE,
    LOCATION, PROXY_AUTHORIZATION,
};
use reqwest::redirect::Policy;
use reqwest::{
    Body, Client, Method, NoProxy, Proxy, Request, RequestBuilder, Response, StatusCode,
};
use serde::Serialize;
use thiserror::Error;
use url::Url;

use crate::core::types::{CustomProxyProtocol, ProxyConfig, ProxyMode};

pub const LOOPBACK_NO_PROXY: &str = "localhost,localhost.,127.0.0.0/8,::1";
pub const SUBPROCESS_NO_PROXY: &str = "localhost,127.0.0.1,127.0.0.0/8,::1";
pub const MAX_REDIRECT_HOPS: usize = 10;
pub const MAX_SOCKS5_CREDENTIAL_BYTES: usize = 255;
pub const PROXY_ENV_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
];

/// Environment variable mutations for child processes (`uv`/`pip`, `mineru-api`) so
/// subprocess network calls obey the active global [`ProxyConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubprocessProxyEnv {
    pub set_vars: Vec<(String, String)>,
    pub remove_vars: Vec<&'static str>,
}

/// Errors returned by the single outbound HTTP gateway.
#[derive(Debug, Error)]
pub enum HttpError {
    /// Exact copy required by plan §1.4.
    #[error("严格离线锁已开启，已阻止请求 {host}。")]
    BlockedByOfflineLock { host: String },

    #[error("URL 无效: {0}")]
    InvalidUrl(#[from] url::ParseError),

    #[error("代理配置无效: {0}")]
    InvalidProxy(String),

    #[error("请求失败: {0}")]
    Request(String),

    #[error("HTTP 客户端初始化失败: {0}")]
    BuildClient(String),
}

/// Mask any embedded `scheme://user:pass@host` credentials in logs or error text.
///
/// Only stops scanning the authority at whitespace or URI authority terminators (`/`, `?`, `#`),
/// so passwords containing `]`, `)`, `"`, or `'` before `@` are still fully masked while IPv6
/// hosts like `[::1]:1080` after `@` remain intact.
pub fn redact_proxy_credentials(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(scheme_pos) = rest.find("://") {
        let authority_start = scheme_pos + 3;
        out.push_str(&rest[..authority_start]);
        let after_scheme = &rest[authority_start..];
        let authority_end = after_scheme
            .find(['/', '?', '#', ' ', '\t', '\r', '\n'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &after_scheme[authority_end..];
    }
    out.push_str(rest);
    out
}

/// Validate a [`ProxyConfig`] before applying or persisting it.
///
/// `ProxyMode::Direct` and `ProxyMode::System` are always valid regardless of leftover
/// `host`/`port` inputs so users can switch modes without losing their custom inputs.
pub fn validate_proxy_config(config: &ProxyConfig) -> Result<(), HttpError> {
    if config.mode != ProxyMode::Custom {
        return Ok(());
    }
    let host = config.host.trim();
    if host.is_empty() {
        return Err(HttpError::InvalidProxy("自定义代理地址不能为空。".into()));
    }
    if host.contains("://")
        || host
            .chars()
            .any(|c| matches!(c, '/' | '?' | '#' | '@') || c.is_whitespace() || c.is_control())
    {
        return Err(HttpError::InvalidProxy(
            "代理主机仅填写域名或 IP，不要包含协议头、路径或凭据。".into(),
        ));
    }
    if config.port == 0 {
        return Err(HttpError::InvalidProxy(
            "代理端口必须在 1–65535 之间。".into(),
        ));
    }
    // Verify the host and username parse cleanly via `url::Url::set_host` (handling IPv4, domains, IPv6)
    // and enforce SOCKS5 RFC 1929 username length bounds.
    let _ = build_proxy_url(
        config.protocol,
        host,
        config.port,
        config.username.as_deref(),
        None,
    )?;
    Ok(())
}

fn encode_proxy_userinfo(raw: &str) -> String {
    // Percent-encode RFC 3986 non-unreserved bytes plus `%` so hyper-util's
    // `percent_decode_str` always recovers the exact credential (including literal `%`,
    // `@`, `:`, `/`, `#`, `?`).
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Construct a URL-safe proxy URL using `url::Url` setters so IPv6 literals are
/// bracketed properly and credentials containing `@`, `:`, `/`, `#`, `?`, `%` are
/// percent-encoded without string interpolation bugs.
pub fn build_proxy_url(
    protocol: CustomProxyProtocol,
    raw_host: &str,
    port: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Url, HttpError> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return Err(HttpError::InvalidProxy("自定义代理地址不能为空。".into()));
    }
    if port == 0 {
        return Err(HttpError::InvalidProxy(
            "代理端口必须在 1–65535 之间。".into(),
        ));
    }
    let stripped_v6 = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let formatted_host = if stripped_v6.parse::<Ipv6Addr>().is_ok() {
        format!("[{stripped_v6}]")
    } else if trimmed.contains(':') {
        return Err(HttpError::InvalidProxy(
            "代理主机格式无效（IPv6 地址请填写合法地址，端口请填在端口栏）。".into(),
        ));
    } else {
        trimmed.to_string()
    };

    let base_scheme = match protocol {
        CustomProxyProtocol::Http => "http://placeholder",
        CustomProxyProtocol::Socks5 => "socks5h://placeholder",
    };
    let mut url = Url::parse(base_scheme)
        .map_err(|e| HttpError::InvalidProxy(redact_proxy_credentials(&e.to_string())))?;
    url.set_host(Some(&formatted_host))
        .map_err(|_| HttpError::InvalidProxy(format!("代理主机无效: {trimmed}")))?;
    url.set_port(Some(port))
        .map_err(|_| HttpError::InvalidProxy(format!("代理端口无效: {port}")))?;

    let user = username.map(str::trim).filter(|s| !s.is_empty());
    let pass = password.filter(|s| !s.is_empty());
    if protocol == CustomProxyProtocol::Socks5 {
        if let Some(u) = user {
            if u.len() > MAX_SOCKS5_CREDENTIAL_BYTES {
                return Err(HttpError::InvalidProxy(
                    "SOCKS5 代理用户名长度不能超过 255 字节（RFC 1929 限制）。".into(),
                ));
            }
        }
        if let Some(p) = pass {
            if p.len() > MAX_SOCKS5_CREDENTIAL_BYTES {
                return Err(HttpError::InvalidProxy(
                    "SOCKS5 代理密码长度不能超过 255 字节（RFC 1929 限制）。".into(),
                ));
            }
        }
    }
    if let Some(u) = user {
        let encoded_u = encode_proxy_userinfo(u);
        url.set_username(&encoded_u)
            .map_err(|_| HttpError::InvalidProxy("代理用户名无法编码。".into()))?;
        if let Some(p) = pass {
            let encoded_p = encode_proxy_userinfo(p);
            url.set_password(Some(&encoded_p))
                .map_err(|_| HttpError::InvalidProxy("代理密码无法编码。".into()))?;
        }
    } else if let Some(p) = pass {
        let encoded_p = encode_proxy_userinfo(p);
        url.set_username("")
            .map_err(|_| HttpError::InvalidProxy("代理用户名无法编码。".into()))?;
        url.set_password(Some(&encoded_p))
            .map_err(|_| HttpError::InvalidProxy("代理密码无法编码。".into()))?;
    }
    Ok(url)
}

/// Parse macOS `/usr/sbin/scutil --proxy` output and return a SOCKS5 `(host, port)` pair
/// ONLY when `SOCKSEnable : 1` is active AND neither `HTTPEnable` nor `HTTPSEnable` is `1`.
pub fn parse_scutil_socks_proxy(output: &str) -> Option<(String, u16)> {
    let mut http_enable = false;
    let mut https_enable = false;
    let mut socks_enable = false;
    let mut socks_host: Option<String> = None;
    let mut socks_port: Option<u16> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPSEnable" => https_enable = val == "1",
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" if !val.is_empty() => socks_host = Some(val.to_string()),
            "SOCKSPort" => socks_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            _ => {}
        }
    }

    if http_enable || https_enable || !socks_enable {
        return None;
    }
    Some((socks_host?, socks_port?))
}

fn has_env_proxy_configured() -> bool {
    PROXY_ENV_VARS
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
}

/// Consult macOS `/usr/sbin/scutil --proxy` for a system SOCKS5 proxy fallback when
/// no standard proxy env var is set and HTTP/HTTPS system proxies are disabled.
#[cfg(target_os = "macos")]
pub fn detect_macos_system_socks_proxy() -> Option<Url> {
    if has_env_proxy_configured() {
        return None;
    }
    let output = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (host, port) = parse_scutil_socks_proxy(&stdout)?;
    build_proxy_url(CustomProxyProtocol::Socks5, &host, port, None, None).ok()
}

#[cfg(not(target_os = "macos"))]
pub fn detect_macos_system_socks_proxy() -> Option<Url> {
    None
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

/// Returns `true` when outbound traffic must bypass all proxies and connect directly.
#[inline]
pub fn is_proxy_bypass_url(url: &Url) -> bool {
    is_loopback_or_unix_url(url)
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
        let req = self
            .inner
            .build()
            .map_err(|e| HttpError::Request(redact_proxy_credentials(&e.to_string())))?;
        self.gateway.send(req).await
    }
}

/// Single outbound HTTP gateway for the entire application.
///
/// Enforces the transport-level strict offline lock before every request AND on
/// every HTTP redirect hop, and applies dynamic global [`ProxyConfig`] (`Direct`,
/// `System` with macOS SOCKS5 fallback, or `Custom` HTTP/SOCKS5) to all external
/// traffic while keeping loopback (`127.0.0.1`, `localhost`, `[::1]`, `unix://`)
/// unconditionally direct.
#[derive(Clone)]
pub struct HttpClient {
    direct: Client,
    external: Arc<RwLock<Client>>,
    proxy_config: Arc<RwLock<ProxyConfig>>,
    proxy_password: Arc<RwLock<Option<String>>>,
    offline_lock: Arc<AtomicBool>,
}

fn base_client_builder() -> reqwest::ClientBuilder {
    // Redirects are handled hop-by-hop inside `HttpClient::send` so every hop
    // re-validates `offline_lock` and re-selects `direct` vs `external` transport.
    Client::builder()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .redirect(Policy::none())
        .user_agent(concat!("folio-mac/", env!("CARGO_PKG_VERSION")))
}

fn build_direct_client() -> Result<Client, HttpError> {
    base_client_builder()
        .no_proxy()
        .build()
        .map_err(|e| HttpError::BuildClient(redact_proxy_credentials(&e.to_string())))
}

fn build_external_client(
    config: &ProxyConfig,
    password: Option<&str>,
) -> Result<Client, HttpError> {
    validate_proxy_config(config)?;
    match config.mode {
        ProxyMode::Direct => build_direct_client(),
        ProxyMode::System => {
            if let Some(socks_url) = detect_macos_system_socks_proxy() {
                let mut proxy = Proxy::all(socks_url.as_str()).map_err(|e| {
                    HttpError::InvalidProxy(redact_proxy_credentials(&e.to_string()))
                })?;
                proxy = proxy.no_proxy(NoProxy::from_string(LOOPBACK_NO_PROXY));
                base_client_builder()
                    .no_proxy()
                    .proxy(proxy)
                    .build()
                    .map_err(|e| HttpError::BuildClient(redact_proxy_credentials(&e.to_string())))
            } else {
                base_client_builder()
                    .build()
                    .map_err(|e| HttpError::BuildClient(redact_proxy_credentials(&e.to_string())))
            }
        }
        ProxyMode::Custom => {
            let url = build_proxy_url(
                config.protocol,
                &config.host,
                config.port,
                config.username.as_deref(),
                password,
            )?;
            let mut proxy = Proxy::all(url.as_str())
                .map_err(|e| HttpError::InvalidProxy(redact_proxy_credentials(&e.to_string())))?;
            proxy = proxy.no_proxy(NoProxy::from_string(LOOPBACK_NO_PROXY));
            // Call `.no_proxy()` before `.proxy(...)` so host env proxy vars never bleed
            // into an explicit custom proxy configuration.
            base_client_builder()
                .no_proxy()
                .proxy(proxy)
                .build()
                .map_err(|e| HttpError::BuildClient(redact_proxy_credentials(&e.to_string())))
        }
    }
}

impl HttpClient {
    /// Construct a new HTTP client bound to a shared `offline_lock` flag using the
    /// default [`ProxyConfig`] (`ProxyMode::System`).
    pub fn new(offline_lock: Arc<AtomicBool>) -> Result<Self, HttpError> {
        Self::with_proxy(offline_lock, ProxyConfig::default(), None)
    }

    /// Construct a new HTTP client with an explicit initial [`ProxyConfig`] and
    /// optional encrypted-vault proxy password.
    pub fn with_proxy(
        offline_lock: Arc<AtomicBool>,
        proxy: ProxyConfig,
        proxy_password: Option<String>,
    ) -> Result<Self, HttpError> {
        let direct = build_direct_client()?;
        let external = build_external_client(&proxy, proxy_password.as_deref())?;
        Ok(Self {
            direct,
            external: Arc::new(RwLock::new(external)),
            proxy_config: Arc::new(RwLock::new(proxy)),
            proxy_password: Arc::new(RwLock::new(proxy_password)),
            offline_lock,
        })
    }

    /// Atomically validate and hot-reload the outbound proxy configuration.
    ///
    /// If validation or client construction fails, the previously active client and
    /// stored proxy configuration remain untouched.
    pub fn set_proxy(
        &self,
        proxy: ProxyConfig,
        proxy_password: Option<String>,
    ) -> Result<(), HttpError> {
        let next_client = build_external_client(&proxy, proxy_password.as_deref())?;
        *self.external.write().unwrap_or_else(|e| e.into_inner()) = next_client;
        *self.proxy_config.write().unwrap_or_else(|e| e.into_inner()) = proxy;
        *self
            .proxy_password
            .write()
            .unwrap_or_else(|e| e.into_inner()) = proxy_password;
        Ok(())
    }

    /// Return a snapshot of the currently active [`ProxyConfig`].
    pub fn proxy_config(&self) -> ProxyConfig {
        self.proxy_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Compute subprocess proxy environment mutations matching the active [`ProxyConfig`].
    pub fn subprocess_proxy_env(&self) -> SubprocessProxyEnv {
        let config = self.proxy_config();
        let password = self
            .proxy_password
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match config.mode {
            ProxyMode::Direct => SubprocessProxyEnv {
                set_vars: Vec::new(),
                remove_vars: PROXY_ENV_VARS.to_vec(),
            },
            ProxyMode::Custom => {
                let Ok(url) = build_proxy_url(
                    config.protocol,
                    &config.host,
                    config.port,
                    config.username.as_deref(),
                    password.as_deref(),
                ) else {
                    return SubprocessProxyEnv::default();
                };
                let url_str = url.to_string();
                let mut set_vars: Vec<(String, String)> = PROXY_ENV_VARS
                    .iter()
                    .map(|k| ((*k).to_string(), url_str.clone()))
                    .collect();
                set_vars.push(("NO_PROXY".into(), SUBPROCESS_NO_PROXY.into()));
                set_vars.push(("no_proxy".into(), SUBPROCESS_NO_PROXY.into()));
                SubprocessProxyEnv {
                    set_vars,
                    remove_vars: Vec::new(),
                }
            }
            ProxyMode::System => {
                if let Some(socks_url) = detect_macos_system_socks_proxy() {
                    let s = socks_url.to_string();
                    SubprocessProxyEnv {
                        set_vars: vec![
                            ("ALL_PROXY".into(), s.clone()),
                            ("all_proxy".into(), s),
                            ("NO_PROXY".into(), SUBPROCESS_NO_PROXY.into()),
                            ("no_proxy".into(), SUBPROCESS_NO_PROXY.into()),
                        ],
                        remove_vars: Vec::new(),
                    }
                } else {
                    SubprocessProxyEnv::default()
                }
            }
        }
    }

    fn external_client(&self) -> Client {
        self.external
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
        let inner = if locked || is_proxy_bypass_url(&url) {
            self.direct.request(method, url)
        } else {
            self.external_client().request(method, url)
        };
        Ok(HttpRequest {
            inner,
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
    /// selecting `self.direct` vs `self.external` on the initial request AND on every
    /// HTTP redirect hop (`301`/`302`/`303`/`307`/`308`, up to 10 hops).
    pub async fn send(&self, request: Request) -> Result<Response, HttpError> {
        let mut current = request;
        let mut hops = 0usize;

        loop {
            let locked = self.is_offline_locked();
            check_outbound_allowed(current.url(), locked)?;

            let current_url = current.url().clone();
            let current_method = current.method().clone();
            let current_headers = current.headers().clone();
            let current_timeout = current.timeout().copied();
            // Snapshot request for potential 307/308 body-preserving redirects before moving `current`.
            let cloned_for_preserve = current.try_clone();

            let result = if locked || is_proxy_bypass_url(&current_url) {
                self.direct.execute(current).await
            } else {
                self.external_client().execute(current).await
            };

            let resp = match result {
                Ok(r) => r,
                Err(err) => {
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
                    return Err(HttpError::Request(redact_proxy_credentials(&msg)));
                }
            };

            let status = resp.status();
            if !is_redirect_status(status) {
                return Ok(resp);
            }
            let Some(raw_loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                return Ok(resp);
            };
            if hops >= MAX_REDIRECT_HOPS {
                return Err(HttpError::Request("重定向次数超过上限（10 次）。".into()));
            }
            let next_url = current_url.join(raw_loc.trim())?;
            // Enforce offline lock immediately before following this redirect hop.
            check_outbound_allowed(&next_url, self.is_offline_locked())?;

            let cross_origin = !same_origin(&current_url, &next_url);
            let switch_to_get = matches!(status, StatusCode::SEE_OTHER)
                || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
                    && current_method != Method::GET
                    && current_method != Method::HEAD);

            let mut next_req = if switch_to_get {
                let mut req = Request::new(Method::GET, next_url);
                *req.headers_mut() = current_headers;
                req.headers_mut().remove(CONTENT_LENGTH);
                req.headers_mut().remove(CONTENT_TYPE);
                *req.timeout_mut() = current_timeout;
                req
            } else if let Some(mut preserved) = cloned_for_preserve {
                *preserved.url_mut() = next_url;
                preserved
            } else if current_method == Method::GET || current_method == Method::HEAD {
                let mut req = Request::new(current_method, next_url);
                *req.headers_mut() = current_headers;
                *req.timeout_mut() = current_timeout;
                req
            } else {
                // Streaming non-cloneable body on 307/308 cannot be replayed; return redirect response.
                return Ok(resp);
            };

            if cross_origin {
                next_req.headers_mut().remove(AUTHORIZATION);
                next_req.headers_mut().remove(PROXY_AUTHORIZATION);
                next_req.headers_mut().remove(COOKIE);
            }

            hops += 1;
            current = next_req;
        }
    }
}

fn is_redirect_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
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

    #[test]
    fn validate_and_build_proxy_url_handles_ipv6_special_chars_and_redaction() {
        assert!(validate_proxy_config(&ProxyConfig {
            mode: ProxyMode::Direct,
            protocol: CustomProxyProtocol::Http,
            host: String::new(),
            port: 0,
            username: None,
        })
        .is_ok());

        assert!(validate_proxy_config(&ProxyConfig {
            mode: ProxyMode::System,
            protocol: CustomProxyProtocol::Socks5,
            host: "://invalid".into(),
            port: 0,
            username: None,
        })
        .is_ok());

        for bad in [
            ProxyConfig {
                mode: ProxyMode::Custom,
                protocol: CustomProxyProtocol::Http,
                host: "   ".into(),
                port: 7890,
                username: None,
            },
            ProxyConfig {
                mode: ProxyMode::Custom,
                protocol: CustomProxyProtocol::Http,
                host: "http://127.0.0.1".into(),
                port: 7890,
                username: None,
            },
            ProxyConfig {
                mode: ProxyMode::Custom,
                protocol: CustomProxyProtocol::Socks5,
                host: "127.0.0.1".into(),
                port: 0,
                username: None,
            },
            ProxyConfig {
                mode: ProxyMode::Custom,
                protocol: CustomProxyProtocol::Socks5,
                host: "user@proxy.local".into(),
                port: 1080,
                username: None,
            },
            ProxyConfig {
                mode: ProxyMode::Custom,
                protocol: CustomProxyProtocol::Http,
                host: "proxy.local/path".into(),
                port: 8080,
                username: None,
            },
        ] {
            assert!(
                matches!(validate_proxy_config(&bad), Err(HttpError::InvalidProxy(_))),
                "expected invalid proxy: {bad:?}"
            );
        }

        let ipv6_url = build_proxy_url(
            CustomProxyProtocol::Socks5,
            "::1",
            1080,
            Some("user@domain"),
            Some("p@ss:w/rd#?%"),
        )
        .unwrap();
        assert_eq!(ipv6_url.scheme(), "socks5h");
        assert_eq!(ipv6_url.host_str(), Some("[::1]"));
        assert_eq!(ipv6_url.port(), Some(1080));
        assert!(ipv6_url
            .as_str()
            .contains("user%40domain:p%40ss%3Aw%2Frd%23%3F%25@"));

        let redacted = redact_proxy_credentials(&format!("proxy error via {}", ipv6_url));
        assert!(!redacted.contains("p%40ss"));
        assert!(!redacted.contains("user%40domain"));
        assert!(redacted.contains("socks5h://***@[::1]:1080"));

        // Passwords containing `]`, `)`, `"`, or `'` before `@` MUST be masked completely,
        // while keeping IPv6 `[::1]` hosts after `@` intact.
        for secret_pw in ["p]ss", "p)ss", "p\"ss", "p'ss"] {
            let line = format!("failed connecting to socks5h://user:{secret_pw}@[::1]:1080/foo");
            let masked = redact_proxy_credentials(&line);
            assert!(
                !masked.contains(secret_pw),
                "secret {secret_pw:?} leaked in {masked:?}"
            );
            assert_eq!(
                masked, "failed connecting to socks5h://***@[::1]:1080/foo",
                "unexpected redaction for {secret_pw:?}"
            );
        }

        // SOCKS5 RFC 1929 limits username and password each to <= 255 UTF-8 bytes.
        let long_256 = "a".repeat(256);
        assert!(matches!(
            build_proxy_url(
                CustomProxyProtocol::Socks5,
                "127.0.0.1",
                1080,
                Some(&long_256),
                None,
            ),
            Err(HttpError::InvalidProxy(_))
        ));
        assert!(matches!(
            build_proxy_url(
                CustomProxyProtocol::Socks5,
                "127.0.0.1",
                1080,
                Some("alice"),
                Some(&long_256),
            ),
            Err(HttpError::InvalidProxy(_))
        ));
        assert!(matches!(
            validate_proxy_config(&ProxyConfig {
                mode: ProxyMode::Custom,
                protocol: CustomProxyProtocol::Socks5,
                host: "127.0.0.1".into(),
                port: 1080,
                username: Some(long_256),
            }),
            Err(HttpError::InvalidProxy(_))
        ));
        let ok_255 = "b".repeat(255);
        assert!(build_proxy_url(
            CustomProxyProtocol::Socks5,
            "127.0.0.1",
            1080,
            Some(&ok_255),
            Some(&ok_255),
        )
        .is_ok());
    }

    #[test]
    fn parse_scutil_socks_proxy_only_fires_when_http_proxies_disabled() {
        let socks_only = r#"
<dictionary> {
  HTTPEnable : 0
  HTTPSEnable : 0
  SOCKSEnable : 1
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7891
}
"#;
        assert_eq!(
            parse_scutil_socks_proxy(socks_only),
            Some(("127.0.0.1".to_string(), 7891))
        );

        let socks_disabled = r#"
<dictionary> {
  HTTPEnable : 0
  HTTPSEnable : 0
  SOCKSEnable : 0
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7891
}
"#;
        assert_eq!(parse_scutil_socks_proxy(socks_disabled), None);

        let http_also_enabled = r#"
<dictionary> {
  HTTPEnable : 1
  HTTPProxy : 127.0.0.1
  HTTPPort : 7890
  SOCKSEnable : 1
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7891
}
"#;
        assert_eq!(parse_scutil_socks_proxy(http_also_enabled), None);
    }

    #[test]
    fn subprocess_proxy_env_matches_direct_and_custom_modes() {
        let client = HttpClient::with_proxy(
            Arc::new(AtomicBool::new(false)),
            ProxyConfig {
                mode: ProxyMode::Direct,
                ..ProxyConfig::default()
            },
            None,
        )
        .unwrap();
        let direct_env = client.subprocess_proxy_env();
        assert!(direct_env.set_vars.is_empty());
        assert_eq!(direct_env.remove_vars, PROXY_ENV_VARS.to_vec());

        client
            .set_proxy(
                ProxyConfig {
                    mode: ProxyMode::Custom,
                    protocol: CustomProxyProtocol::Socks5,
                    host: "127.0.0.1".into(),
                    port: 10808,
                    username: Some("alice".into()),
                },
                Some("s@cret".into()),
            )
            .unwrap();
        let custom_env = client.subprocess_proxy_env();
        assert!(custom_env.remove_vars.is_empty());
        for var in PROXY_ENV_VARS {
            assert!(
                custom_env
                    .set_vars
                    .iter()
                    .any(|(k, v)| k == var && v == "socks5h://alice:s%40cret@127.0.0.1:10808"),
                "missing {var} in {:?}",
                custom_env.set_vars
            );
        }
        assert!(custom_env
            .set_vars
            .iter()
            .any(|(k, v)| k == "NO_PROXY" && v == SUBPROCESS_NO_PROXY));
        assert!(custom_env
            .set_vars
            .iter()
            .any(|(k, v)| k == "no_proxy" && v == SUBPROCESS_NO_PROXY));

        // Invalid set_proxy leaves previously active proxy intact (atomic update).
        let err = client
            .set_proxy(
                ProxyConfig {
                    mode: ProxyMode::Custom,
                    protocol: CustomProxyProtocol::Http,
                    host: "".into(),
                    port: 0,
                    username: None,
                },
                None,
            )
            .unwrap_err();
        assert!(matches!(err, HttpError::InvalidProxy(_)));
        assert_eq!(client.proxy_config().mode, ProxyMode::Custom);
        assert_eq!(client.proxy_config().port, 10808);
    }
}
