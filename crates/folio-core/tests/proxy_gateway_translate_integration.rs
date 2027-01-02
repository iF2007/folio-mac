//! End-to-end local mock integration tests for:
//! - Global Proxy (`Direct`, `System`, `Custom` HTTP & RFC 1928 SOCKS5, loopback bypass,
//!   credential encoding/redaction, `offline_lock` priority, backup credential scrubbing)
//! - Custom Local Gateway (`ChatCompletions` & `Responses` protocols, non-streaming & SSE,
//!   `event:`-only SSE frames, `custom_headers`, `extra_body` deep-merge & reserved keys,
//!   endpoint suffix normalization, header validation, `embed`/`rerank` isolation)
//! - Keyless Google Translate (`translate_via_google_free`, `translate_blocks_google_free_cached`,
//!   auto-detect, zh↔en bidirectional default + second-pass correction, explicit targets,
//!   <=1400B percent-encoded chunking, Google-safe LaTeX shielding, HTTP 429 & HTML CAPTCHA)
//! - Model Hub (`ModelSource::Huggingface` default, strict no-fallback, Finder reveal path resolution)

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use folio_core::engine::translate::{translate_blocks_cached_with, TranslationBackend};
use folio_core::{
    build_llm_gateway_with_override, chunk_text_for_google_query, detect_language_hint,
    download_verified_file, encoded_query_value_len, export_library_backup, find_model_entry,
    normalize_openai_base_url, provider_presets, redact_proxy_credentials, resolve_download_url,
    resolve_installed_model_dir, resolve_target_lang, restore_latex_google, restore_library_backup,
    shield_latex_google, translate_blocks_cached, translate_blocks_google_free_cached,
    translate_via_google_free, validate_custom_headers, ChatMessage, ChatRequest, ChatRole,
    CustomGatewayProtocol, CustomProxyProtocol, DbHandle, HttpClient, HttpError, LlmError,
    ModelHubError, ModelSource, OverrideLlmGateway, ProviderOverride, ProxyConfig, ProxyMode,
    StreamEvent, TranslateBlockInput, TranslateError, GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;

static ENV_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

struct EnvRestore {
    saved: Vec<(String, Option<std::ffi::OsString>)>,
}

impl EnvRestore {
    fn capture(keys: &[&str]) -> Self {
        Self {
            saved: keys
                .iter()
                .map(|k| ((*k).to_string(), std::env::var_os(k)))
                .collect(),
        }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in self.saved.drain(..) {
            match v {
                Some(val) => std::env::set_var(&k, val),
                None => std::env::remove_var(&k),
            }
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("m1_{prefix}_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
struct CapturedHttpRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> CapturedHttpRequest {
    let mut raw = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = sock.read(&mut tmp).await.unwrap();
        if n == 0 {
            header_end = raw.len();
            break;
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let mut headers = BTreeMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }
    let mut body_bytes = raw[header_end..].to_vec();
    while body_bytes.len() < content_length {
        let n = sock.read(&mut tmp).await.unwrap();
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&tmp[..n]);
    }
    body_bytes.truncate(content_length);
    CapturedHttpRequest {
        method,
        target,
        headers,
        body: String::from_utf8_lossy(&body_bytes).to_string(),
    }
}

/// Spawn a minimal mock HTTP forward proxy that counts requests, captures headers,
/// and replies directly with synthetic HTTP responses per target path (no real internet I/O).
async fn spawn_mock_http_proxy(
    expected_proxy_auth: Option<&'static str>,
) -> (
    std::net::SocketAddr,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<CapturedHttpRequest>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let captured = Arc::new(Mutex::new(Vec::<CapturedHttpRequest>::new()));
    let hits_bg = Arc::clone(&hits);
    let cap_bg = Arc::clone(&captured);

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let hits_c = Arc::clone(&hits_bg);
            let cap_c = Arc::clone(&cap_bg);
            tokio::spawn(async move {
                let req = read_http_request(&mut sock).await;
                hits_c.fetch_add(1, Ordering::SeqCst);
                cap_c.lock().unwrap().push(req.clone());

                if let Some(expected_auth) = expected_proxy_auth {
                    let got = req.headers.get("proxy-authorization").map(String::as_str);
                    if got != Some(expected_auth) {
                        let resp = "HTTP/1.1 407 Proxy Auth Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                }

                let (content_type, body) = if req.target.contains("/translate_a/single") {
                    (
                        "application/json",
                        r#"[[["通过代理翻译","hello",null,null,1]],null,"en"]"#.to_string(),
                    )
                } else if req.target.contains("/v1/chat/completions") {
                    (
                        "application/json",
                        r#"{"id":"cmpl-1","model":"gpt-proxy","choices":[{"message":{"role":"assistant","content":"proxied-llm-ok"}}]}"#
                            .to_string(),
                    )
                } else if req.target.contains("/model.bin") {
                    (
                        "application/octet-stream",
                        "proxied-model-bytes".to_string(),
                    )
                } else {
                    ("text/plain", "via-http-proxy".to_string())
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, hits, captured, task)
}

/// Spawn a minimal mock RFC 1928 SOCKS5 server supporting no-auth (`0x00`) or
/// RFC 1929 username/password auth (`0x02`) and answering HTTP requests inside the
/// accepted CONNECT tunnel directly (zero real internet access).
async fn spawn_mock_socks5_proxy(
    expected_auth: Option<(&'static str, &'static str)>,
) -> (
    std::net::SocketAddr,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let targets = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_bg = Arc::clone(&hits);
    let targets_bg = Arc::clone(&targets);

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let hits_c = Arc::clone(&hits_bg);
            let targets_c = Arc::clone(&targets_bg);
            tokio::spawn(async move {
                // 1. Greeting: VER(1) NMETHODS(1) METHODS(N)
                let mut hdr = [0u8; 2];
                if sock.read_exact(&mut hdr).await.is_err() || hdr[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0u8; hdr[1] as usize];
                if sock.read_exact(&mut methods).await.is_err() {
                    return;
                }

                if let Some((exp_user, exp_pass)) = expected_auth {
                    if !methods.contains(&0x02) {
                        let _ = sock.write_all(&[0x05, 0xFF]).await;
                        return;
                    }
                    let _ = sock.write_all(&[0x05, 0x02]).await;
                    // RFC 1929 subnegotiation: VER(1) ULEN(1) UNAME PLEN(1) PASSWD
                    let mut auth_hdr = [0u8; 2];
                    if sock.read_exact(&mut auth_hdr).await.is_err() || auth_hdr[0] != 0x01 {
                        return;
                    }
                    let mut uname = vec![0u8; auth_hdr[1] as usize];
                    if sock.read_exact(&mut uname).await.is_err() {
                        return;
                    }
                    let mut plen = [0u8; 1];
                    if sock.read_exact(&mut plen).await.is_err() {
                        return;
                    }
                    let mut passwd = vec![0u8; plen[0] as usize];
                    if sock.read_exact(&mut passwd).await.is_err() {
                        return;
                    }
                    let ok = uname == exp_user.as_bytes() && passwd == exp_pass.as_bytes();
                    let _ = sock.write_all(&[0x01, if ok { 0x00 } else { 0x01 }]).await;
                    if !ok {
                        return;
                    }
                } else {
                    let _ = sock.write_all(&[0x05, 0x00]).await;
                }

                // 2. CONNECT request: VER CMD RSV ATYP DST.ADDR DST.PORT
                let mut req_hdr = [0u8; 4];
                if sock.read_exact(&mut req_hdr).await.is_err()
                    || req_hdr[0] != 0x05
                    || req_hdr[1] != 0x01
                {
                    return;
                }
                let host = match req_hdr[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        if sock.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        if sock.read_exact(&mut len).await.is_err() {
                            return;
                        }
                        let mut dom = vec![0u8; len[0] as usize];
                        if sock.read_exact(&mut dom).await.is_err() {
                            return;
                        }
                        String::from_utf8_lossy(&dom).to_string()
                    }
                    0x04 => {
                        let mut ip = [0u8; 16];
                        if sock.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        std::net::Ipv6Addr::from(ip).to_string()
                    }
                    _ => return,
                };
                let mut port_bytes = [0u8; 2];
                if sock.read_exact(&mut port_bytes).await.is_err() {
                    return;
                }
                let port = u16::from_be_bytes(port_bytes);

                hits_c.fetch_add(1, Ordering::SeqCst);
                targets_c.lock().unwrap().push(format!("{host}:{port}"));

                // Reply succeeded (0x00), bound 127.0.0.1:0
                let _ = sock
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await;

                // Read HTTP request tunneled inside the SOCKS5 stream and answer directly.
                let http_req = read_http_request(&mut sock).await;
                let (ct, body) = if http_req.target.contains("/translate_a/single") {
                    (
                        "application/json",
                        r#"[[["SOCKS5翻译成功","hello",null,null,1]],null,"en"]"#.to_string(),
                    )
                } else if http_req.target.contains("/v1/chat/completions") {
                    (
                        "application/json",
                        r#"{"id":"cmpl-s5","model":"socks-model","choices":[{"message":{"role":"assistant","content":"via-socks5-llm"}}]}"#
                            .to_string(),
                    )
                } else if http_req.target.contains("/model.bin") {
                    ("application/octet-stream", "via-socks5-model".to_string())
                } else {
                    ("text/plain", "via-socks5".to_string())
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, hits, targets, task)
}

// =============================================================================
// 1. Global Proxy Tests (Direct, System, Custom HTTP, Custom SOCKS5, Loopback, Offline Lock)
// =============================================================================

#[tokio::test]
async fn proxy_custom_http_routes_external_llm_download_and_translate_while_loopback_bypasses() {
    use base64::Engine as _;
    let expected_auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("user@corp:p@ss:word#1%")
    );
    let expected_auth: &'static str = Box::leak(expected_auth.into_boxed_str());
    let (proxy_addr, proxy_hits, captured, proxy_task) =
        spawn_mock_http_proxy(Some(expected_auth)).await;

    let client = HttpClient::with_proxy(
        Arc::new(AtomicBool::new(false)),
        ProxyConfig {
            mode: ProxyMode::Custom,
            protocol: CustomProxyProtocol::Http,
            host: proxy_addr.ip().to_string(),
            port: proxy_addr.port(),
            username: Some("user@corp".into()),
        },
        Some("p@ss:word#1%".into()),
    )
    .unwrap();

    // 1. External LLM API routes through HTTP proxy
    let mut profile = provider_presets()
        .into_iter()
        .find(|p| p.id == "openai")
        .unwrap();
    profile.base_url = "http://api.external-proxy-test.invalid/v1".into();
    let gw = build_llm_gateway_with_override(profile, Some("sk-test".into()), None);
    let llm_resp = gw
        .complete(
            ChatRequest::simple("gpt-proxy", vec![ChatMessage::text(ChatRole::User, "hi")]),
            &client,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(llm_resp.content, "proxied-llm-ok");

    // 2. External model download routes through HTTP proxy
    let tmp = TempDir::new("http_proxy_dl");
    let expected_bytes = b"proxied-model-bytes";
    let expected_sha = hex::encode(Sha256::digest(expected_bytes));
    let dl = download_verified_file(
        &client,
        ModelSource::Huggingface,
        "http://models.external-proxy-test.invalid/model.bin",
        &tmp.0.join("model.bin"),
        Some(expected_bytes.len() as u64),
        Some(&expected_sha),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(dl.bytes_written, expected_bytes.len() as u64);

    // 3. Keyless Google Translate routes through HTTP proxy
    let tr = translate_via_google_free(
        &client,
        "http://translate.external-proxy-test.invalid/translate_a/single",
        "hello",
        "auto",
        "zh-CN",
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(tr.translated_text, "通过代理翻译");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 3);

    // 4. Loopback (127.0.0.1, localhost, [::1]) MUST bypass the custom proxy directly (0 extra proxy hits)
    let local_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = local_srv.local_addr().unwrap();
    let local_task = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut s, _) = local_srv.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\ndirect-local")
                .await;
        }
    });

    let r1 = client
        .get(&format!("http://127.0.0.1:{}/ping", local_addr.port()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(r1, "direct-local");
    let r2 = client
        .get(&format!("http://localhost:{}/ping", local_addr.port()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(r2, "direct-local");
    local_task.await.unwrap();

    // IPv6 [::1] loopback bypass (use dead port if IPv6 bind unavailable or live IPv6 listener)
    if let Ok(v6_srv) = TcpListener::bind("[::1]:0").await {
        let v6_port = v6_srv.local_addr().unwrap().port();
        let v6_task = tokio::spawn(async move {
            let (mut s, _) = v6_srv.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            let _ = s
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\ndirect-v6",
                )
                .await;
        });
        let rv6 = client
            .get(&format!("http://[::1]:{v6_port}/ping"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(rv6, "direct-v6");
        v6_task.await.unwrap();
    } else {
        let _ = client
            .request(reqwest::Method::GET, "http://[::1]:9/ping")
            .unwrap()
            .timeout(Duration::from_millis(500))
            .send()
            .await;
    }

    assert_eq!(
        proxy_hits.load(Ordering::SeqCst),
        3,
        "loopback traffic must never hit custom HTTP proxy; captured={:?}",
        captured.lock().unwrap()
    );

    // 5. offline_lock == true blocks external requests BEFORE hitting proxy
    client.set_offline_lock(true);
    let err = client
        .get("http://api.external-proxy-test.invalid/blocked")
        .await
        .unwrap_err();
    assert!(matches!(err, HttpError::BlockedByOfflineLock { .. }));
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 3);

    proxy_task.abort();
}

#[tokio::test]
async fn proxy_custom_socks5_routes_external_with_auth_and_bypasses_loopback() {
    let (socks_addr, socks_hits, socks_targets, socks_task) =
        spawn_mock_socks5_proxy(Some(("alice@dev", "p@ss:123%"))).await;

    let client = HttpClient::with_proxy(
        Arc::new(AtomicBool::new(false)),
        ProxyConfig {
            mode: ProxyMode::Custom,
            protocol: CustomProxyProtocol::Socks5,
            host: socks_addr.ip().to_string(),
            port: socks_addr.port(),
            username: Some("alice@dev".into()),
        },
        Some("p@ss:123%".into()),
    )
    .unwrap();

    // 1. External LLM API via SOCKS5
    let mut profile = provider_presets()
        .into_iter()
        .find(|p| p.id == "openai")
        .unwrap();
    profile.base_url = "http://llm.socks-test.invalid/v1".into();
    let gw = build_llm_gateway_with_override(profile, None, None);
    let llm_resp = gw
        .complete(
            ChatRequest::simple("socks-model", vec![ChatMessage::text(ChatRole::User, "hi")]),
            &client,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(llm_resp.content, "via-socks5-llm");

    // 2. External model download via SOCKS5
    let tmp = TempDir::new("socks5_dl");
    let expected = b"via-socks5-model";
    let dl = download_verified_file(
        &client,
        ModelSource::Huggingface,
        "http://dl.socks-test.invalid/model.bin",
        &tmp.0.join("m.bin"),
        Some(expected.len() as u64),
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(dl.bytes_written, expected.len() as u64);

    // 3. Keyless Google Translate via SOCKS5
    let tr = translate_via_google_free(
        &client,
        "http://tr.socks-test.invalid/translate_a/single",
        "hello",
        "auto",
        "zh-CN",
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(tr.translated_text, "SOCKS5翻译成功");

    assert_eq!(socks_hits.load(Ordering::SeqCst), 3);
    let targets = socks_targets.lock().unwrap().clone();
    assert!(targets.contains(&"llm.socks-test.invalid:80".to_string()));
    assert!(targets.contains(&"dl.socks-test.invalid:80".to_string()));
    assert!(targets.contains(&"tr.socks-test.invalid:80".to_string()));

    // 4. Loopback bypasses SOCKS5 directly
    let local_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = local_srv.local_addr().unwrap().port();
    let local_task = tokio::spawn(async move {
        let (mut s, _) = local_srv.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        let _ = s
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nlocal")
            .await;
    });
    let local_body = client
        .get(&format!("http://127.0.0.1:{local_port}/ok"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(local_body, "local");
    local_task.await.unwrap();
    assert_eq!(socks_hits.load(Ordering::SeqCst), 3);

    socks_task.abort();
}

#[tokio::test]
async fn proxy_direct_ignores_env_and_system_mode_uses_http_proxy_env_while_bypassing_loopback() {
    let _guard = ENV_LOCK.lock().await;
    let _restore = EnvRestore::capture(&[
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ]);

    let (proxy_addr, proxy_hits, _, proxy_task) = spawn_mock_http_proxy(None).await;
    let proxy_url = format!("http://{proxy_addr}");
    std::env::set_var("HTTP_PROXY", &proxy_url);
    std::env::set_var("http_proxy", &proxy_url);
    std::env::remove_var("NO_PROXY");
    std::env::remove_var("no_proxy");

    // 1. System mode routes external host through HTTP_PROXY env var
    let sys_client = HttpClient::with_proxy(
        Arc::new(AtomicBool::new(false)),
        ProxyConfig {
            mode: ProxyMode::System,
            ..ProxyConfig::default()
        },
        None,
    )
    .unwrap();
    let body = sys_client
        .get("http://sys-proxy-check.invalid/test")
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "via-http-proxy");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    // Loopback bypasses system proxy
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let loopback_err = sys_client
        .request(
            reqwest::Method::GET,
            &format!("http://127.0.0.1:{dead_port}/x"),
        )
        .unwrap()
        .timeout(Duration::from_millis(500))
        .send()
        .await;
    assert!(loopback_err.is_err());
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    // 2. Direct mode MUST ignore HTTP_PROXY env var completely (0 additional proxy hits)
    let direct_client = HttpClient::with_proxy(
        Arc::new(AtomicBool::new(false)),
        ProxyConfig {
            mode: ProxyMode::Direct,
            ..ProxyConfig::default()
        },
        None,
    )
    .unwrap();
    let direct_res = direct_client
        .request(
            reqwest::Method::GET,
            "http://direct-mode-check.invalid/test",
        )
        .unwrap()
        .timeout(Duration::from_secs(2))
        .send()
        .await;
    assert!(direct_res.is_err(), "Direct mode must not use HTTP_PROXY");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    proxy_task.abort();
}

// =============================================================================
// 2. Custom Local Gateway Tests (Chat Completions + Responses + Headers + Extra Body)
// =============================================================================

#[tokio::test]
async fn custom_gateway_chat_completions_and_responses_with_headers_extra_body_and_sse() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CapturedHttpRequest>::new()));
    let cap_bg = Arc::clone(&captured);

    let srv = tokio::spawn(async move {
        for _ in 0..7 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            cap_bg.lock().unwrap().push(req.clone());

            let (ct, body) = match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/api/gw/models") => (
                    "application/json",
                    r#"{"data":[{"id":"qwen3-8b"},{"id":"qwen3-8b"},{"id":"deepseek-r1"}]}"#
                        .to_string(),
                ),
                ("POST", "/api/gw/chat/completions") => {
                    let parsed: serde_json::Value = serde_json::from_str(&req.body).unwrap();
                    if parsed["stream"] == true {
                        (
                            "text/event-stream",
                            concat!(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Chat \"},\"finish_reason\":null}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Stream\"},\"finish_reason\":\"stop\"}]}\n\n",
                                "data: [DONE]\n\n"
                            )
                            .to_string(),
                        )
                    } else {
                        (
                            "application/json",
                            r#"{"id":"c1","model":"qwen3-8b","choices":[{"message":{"role":"assistant","content":"Chat Sync OK"}}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#
                                .to_string(),
                        )
                    }
                }
                ("POST", "/api/gw/responses") => {
                    let parsed: serde_json::Value = serde_json::from_str(&req.body).unwrap();
                    if parsed["stream"] == true {
                        // Mix event:-only SSE frames (no "type" inside JSON) and typed frames
                        (
                            "text/event-stream",
                            concat!(
                                "event: response.reasoning_summary_text.delta\n",
                                "data: {\"delta\":\"think-1\"}\n\n",
                                "event: response.output_text.delta\n",
                                "data: {\"delta\":\"Resp \"}\n\n",
                                "event: response.output_text.delta\n",
                                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Stream\"}\n\n",
                                "event: response.completed\n",
                                "data: {\"response\":{\"model\":\"qwen3-resp\"}}\n\n"
                            )
                            .to_string(),
                        )
                    } else {
                        (
                            "application/json",
                            r#"{"id":"resp_1","model":"qwen3-resp","output":[{"type":"reasoning","summary":[{"text":"step-by-step"}]},{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Responses "}]},{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Sync OK"}]}],"usage":{"input_tokens":12,"output_tokens":7}}"#
                                .to_string(),
                        )
                    }
                }
                ("POST", "/api/gw/embeddings") => (
                    "application/json",
                    r#"{"data":[{"index":0,"embedding":[0.1,0.2,0.3]}]}"#.to_string(),
                ),
                ("POST", "/api/gw/rerank") => (
                    "application/json",
                    r#"{"results":[{"index":0,"relevance_score":0.95}]}"#.to_string(),
                ),
                _ => (
                    "text/plain",
                    format!("unexpected {} {}", req.method, req.target),
                ),
            };

            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let profile = provider_presets()
        .into_iter()
        .find(|p| p.id == "custom_local")
        .unwrap();

    let mut custom_headers = BTreeMap::new();
    custom_headers.insert("X-Tenant".into(), "folio-lab".into());
    custom_headers.insert("Authorization".into(), "CustomToken override-99".into());

    let mut extra_body = serde_json::Map::new();
    extra_body.insert("top_p".into(), serde_json::json!(0.85));
    extra_body.insert(
        "metadata".into(),
        serde_json::json!({"source": "folio", "nested": {"k": 1}}),
    );
    // Attempt to spoof reserved fields: driver must keep stream & model authoritative!
    extra_body.insert("stream".into(), serde_json::json!(true));
    extra_body.insert("model".into(), serde_json::json!("spoofed-model"));

    // Endpoint suffix normalization: pasted `/chat/completions` is stripped cleanly.
    assert_eq!(
        normalize_openai_base_url(&format!("http://{addr}/api/gw/chat/completions/")),
        format!("http://{addr}/api/gw")
    );
    assert_eq!(
        normalize_openai_base_url(&format!("http://{addr}/api/gw/responses")),
        format!("http://{addr}/api/gw")
    );
    assert_eq!(
        normalize_openai_base_url(&format!("http://{addr}/api/gw/models")),
        format!("http://{addr}/api/gw")
    );

    // 1. ChatCompletions override (with trailing /chat/completions pasted by user)
    let ov_chat = ProviderOverride {
        base_url: Some(format!("http://{addr}/api/gw/chat/completions")),
        api_protocol: Some(CustomGatewayProtocol::ChatCompletions),
        default_model: Some("qwen3-8b".into()),
        custom_headers: custom_headers.clone(),
        extra_body: Some(extra_body.clone()),
        ..ProviderOverride::default()
    };
    let gw_chat =
        build_llm_gateway_with_override(profile.clone(), Some("sk-ignored".into()), Some(&ov_chat));

    // list_models sends custom headers & deduplicates
    let models = gw_chat.list_models(&http).await.unwrap();
    assert_eq!(models, vec!["qwen3-8b", "deepseek-r1"]);

    // non-streaming chat completion
    let chat_sync = gw_chat
        .complete(
            ChatRequest::simple("qwen3-8b", vec![ChatMessage::text(ChatRole::User, "hello")]),
            &http,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(chat_sync.content, "Chat Sync OK");

    // streaming chat completion
    let (tx1, mut rx1) = mpsc::channel(16);
    let chat_stream = gw_chat
        .stream_chat(
            ChatRequest::simple("qwen3-8b", vec![ChatMessage::text(ChatRole::User, "hello")]),
            &http,
            tx1,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(chat_stream.content, "Chat Stream");
    let mut evts1 = Vec::new();
    while let Ok(e) = rx1.try_recv() {
        evts1.push(e);
    }
    assert!(evts1.iter().any(|e| matches!(e, StreamEvent::Done { .. })));

    // 2. Responses protocol override (with multi-turn instructions + user image + assistant history)
    let mut extra_resp = extra_body.clone();
    extra_resp.insert("stream".into(), serde_json::json!(false));
    let ov_resp = ProviderOverride {
        base_url: Some(format!("http://{addr}/api/gw/responses")),
        api_protocol: Some(CustomGatewayProtocol::Responses),
        default_model: Some("qwen3-resp".into()),
        custom_headers: custom_headers.clone(),
        extra_body: Some(extra_resp),
        ..ProviderOverride::default()
    };
    let gw_resp = build_llm_gateway_with_override(profile, None, Some(&ov_resp));

    let multi_turn = vec![
        ChatMessage::text(ChatRole::System, "You are a paper assistant."),
        ChatMessage::user_with_image("Describe figure", "image/png", "AQID"),
        ChatMessage::text(ChatRole::Assistant, "It shows a chart."),
        ChatMessage::text(ChatRole::User, "Summarize."),
    ];

    let resp_sync = gw_resp
        .complete(
            ChatRequest::simple("qwen3-resp", multi_turn.clone()),
            &http,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp_sync.content, "Responses Sync OK");
    assert_eq!(resp_sync.reasoning_content.as_deref(), Some("step-by-step"));
    assert_eq!(resp_sync.prompt_tokens, Some(12));
    assert_eq!(resp_sync.completion_tokens, Some(7));

    // streaming Responses with event:-only SSE frames
    let (tx2, mut rx2) = mpsc::channel(16);
    let resp_stream = gw_resp
        .stream_chat(
            ChatRequest::simple("qwen3-resp", multi_turn),
            &http,
            tx2,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp_stream.content, "Resp Stream");
    assert_eq!(resp_stream.reasoning_content.as_deref(), Some("think-1"));
    assert_eq!(resp_stream.model, "qwen3-resp");
    let mut evts2 = Vec::new();
    while let Ok(e) = rx2.try_recv() {
        evts2.push(e);
    }
    assert!(evts2
        .iter()
        .any(|e| matches!(e, StreamEvent::ReasoningDelta { text } if text == "think-1")));
    assert!(evts2
        .iter()
        .any(|e| matches!(e, StreamEvent::Done { finish_reason: Some(r) } if r == "completed")));

    // 3. embed & rerank receive custom_headers, NOT extra_body
    let vecs = gw_resp
        .embed("emb-1", &["doc".to_string()], &http)
        .await
        .unwrap();
    assert_eq!(vecs, vec![vec![0.1_f32, 0.2, 0.3]]);
    let rr = gw_resp
        .rerank("rr-1", "q", &["doc".to_string()], 1, &http)
        .await
        .unwrap();
    assert_eq!(rr.len(), 1);

    srv.await.unwrap();

    // Verify all 7 captured requests
    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 7);
    for r in reqs.iter() {
        assert_eq!(
            r.headers.get("x-tenant").map(String::as_str),
            Some("folio-lab")
        );
        assert_eq!(
            r.headers.get("authorization").map(String::as_str),
            Some("CustomToken override-99"),
            "custom Authorization must override Bearer on {}",
            r.target
        );
    }

    // Check Chat Completions non-stream body: stream forced false, model authoritative, extra_body merged
    let chat_body: serde_json::Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(chat_body["model"], "qwen3-8b");
    assert_eq!(chat_body["stream"], false);
    assert_eq!(chat_body["top_p"], 0.85);
    assert_eq!(chat_body["metadata"]["nested"]["k"], 1);

    // Check Responses non-stream body: instructions + multi-turn input + input_image + output_text
    let resp_body: serde_json::Value = serde_json::from_str(&reqs[3].body).unwrap();
    assert_eq!(resp_body["model"], "qwen3-resp");
    assert_eq!(resp_body["stream"], false);
    assert_eq!(resp_body["instructions"], "You are a paper assistant.");
    assert_eq!(resp_body["input"][0]["role"], "user");
    assert_eq!(resp_body["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(resp_body["input"][0]["content"][1]["type"], "input_image");
    assert_eq!(
        resp_body["input"][0]["content"][1]["image_url"],
        "data:image/png;base64,AQID"
    );
    assert_eq!(resp_body["input"][1]["role"], "assistant");
    assert_eq!(resp_body["input"][1]["content"][0]["type"], "output_text");
    assert_eq!(resp_body["top_p"], 0.85);

    // Check Responses stream body: stream forced true despite extra_body.stream=false
    let resp_stream_body: serde_json::Value = serde_json::from_str(&reqs[4].body).unwrap();
    assert_eq!(resp_stream_body["stream"], true);

    // Check embed & rerank did NOT receive extra_body keys
    let emb_body: serde_json::Value = serde_json::from_str(&reqs[5].body).unwrap();
    assert!(emb_body.get("top_p").is_none());
    assert!(emb_body.get("metadata").is_none());
    let rr_body: serde_json::Value = serde_json::from_str(&reqs[6].body).unwrap();
    assert!(rr_body.get("top_p").is_none());
    assert!(rr_body.get("metadata").is_none());
}

#[test]
fn custom_header_validation_rejects_hop_by_hop_crlf_duplicates_and_empty() {
    for forbidden in [
        "Host",
        "content-length",
        "Transfer-Encoding",
        "Connection",
        "TE",
        "Upgrade",
        "Keep-Alive",
        "Proxy-Connection",
    ] {
        let mut h = BTreeMap::new();
        h.insert(forbidden.to_string(), "x".to_string());
        assert!(
            matches!(validate_custom_headers(&h), Err(LlmError::InvalidConfig(_))),
            "must reject forbidden header {forbidden}"
        );
    }

    let mut crlf = BTreeMap::new();
    crlf.insert("X-Test".into(), "ok\r\nInjected: 1".into());
    assert!(matches!(
        validate_custom_headers(&crlf),
        Err(LlmError::InvalidConfig(_))
    ));

    let mut dup = BTreeMap::new();
    dup.insert("X-Custom".into(), "a".into());
    dup.insert("x-custom".into(), "b".into());
    assert!(matches!(
        validate_custom_headers(&dup),
        Err(LlmError::InvalidConfig(_))
    ));

    let mut empty = BTreeMap::new();
    empty.insert("   ".into(), "v".into());
    assert!(matches!(
        validate_custom_headers(&empty),
        Err(LlmError::InvalidConfig(_))
    ));

    let mut valid = BTreeMap::new();
    valid.insert("X-Api-Version".into(), "2026-01".into());
    assert!(validate_custom_headers(&valid).is_ok());
}

// =============================================================================
// 3. Keyless Google Translate Tests
// =============================================================================

#[tokio::test]
async fn google_translate_auto_detect_second_pass_explicit_chunking_latex_and_errors() {
    // 1. Unit checks: detect_language_hint, resolve_target_lang, Google-safe LaTeX shield, chunking
    assert_eq!(detect_language_hint("Hello world"), "en");
    assert_eq!(detect_language_hint("机器学习基础"), "zh");
    assert_eq!(detect_language_hint("こんにちは世界"), "ja");
    assert_eq!(detect_language_hint("안녕하세요"), "ko");
    assert_eq!(detect_language_hint("Привет мир"), "ru");

    assert_eq!(resolve_target_lang("Hello world", None, "auto"), "zh-CN");
    assert_eq!(resolve_target_lang("机器学习基础", None, "auto"), "en");
    assert_eq!(
        resolve_target_lang("Hello world", Some("zh-CN"), "auto"),
        "en"
    );
    assert_eq!(resolve_target_lang("Hello world", None, "ja"), "ja");
    assert_eq!(resolve_target_lang("Hello world", None, "zh"), "zh-CN");

    let (shielded, slots) = shield_latex_google(r"Energy $E=mc^2$ and $$\int_0^1 x dx$$.");
    assert_eq!(slots.len(), 2);
    assert!(shielded.contains("[[FM0]]") && shielded.contains("[[FM1]]"));
    // Tolerates whitespace, lowercase, and fullwidth bracket mangling from Google Translate
    let mangled = "能量 [ [ fm 0 ] ] 与 【【FM１】】。";
    let restored = restore_latex_google(mangled, &slots).unwrap();
    assert_eq!(restored, r"能量 $E=mc^2$ 与 $$\int_0^1 x dx$$。");

    // Long CJK text > 500 chars must chunk strictly <= 1400 percent-encoded bytes
    let long_cjk = "深度学习模型在自然语言处理与计算机视觉领域取得了显著进展。".repeat(30);
    assert!(long_cjk.chars().count() > 500);
    let chunks = chunk_text_for_google_query(&long_cjk, GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES);
    assert!(
        chunks.len() >= 5,
        "expected multiple chunks, got {}",
        chunks.len()
    );
    for chunk in &chunks {
        assert!(
            encoded_query_value_len(chunk) <= GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES,
            "chunk exceeded 1400 encoded bytes: {}",
            encoded_query_value_len(chunk)
        );
    }
    assert_eq!(chunks.concat(), long_cjk);

    // 2. Local mock Google Translate server covering:
    //    - en -> auto zh-CN (with LaTeX space mangling)
    //    - zh -> auto en
    //    - explicit target `ja`
    //    - second-pass correction (heuristic guesses en -> sends tl=zh-CN, server detects zh-CN -> retries with tl=en)
    //    - multi-chunk block sharing consistent `(sl, tl)`
    //    - HTTP 429 rate limit & HTML CAPTCHA (must NOT poison SQLite cache)
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let queries = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let queries_bg = Arc::clone(&queries);

    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let req = read_http_request(&mut sock).await;
            let parsed_url = url::Url::parse(&format!("http://localhost{}", req.target)).unwrap();
            let mut sl = String::new();
            let mut tl = String::new();
            let mut q = String::new();
            for (k, v) in parsed_url.query_pairs() {
                match k.as_ref() {
                    "sl" => sl = v.into_owned(),
                    "tl" => tl = v.into_owned(),
                    "q" => q = v.into_owned(),
                    _ => {}
                }
            }
            // Enforce query byte budget on every request
            assert!(
                encoded_query_value_len(&q) <= GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES,
                "encoded q exceeded 1400 bytes"
            );
            queries_bg
                .lock()
                .unwrap()
                .push((sl.clone(), tl.clone(), q.clone()));

            let (status, ct, body) = if q.contains("TRIGGER_429") {
                ("429 Too Many Requests", "text/plain", "rate limited".into())
            } else if q.contains("TRIGGER_CAPTCHA") {
                (
                    "200 OK",
                    "text/html",
                    "<html><body>Our systems have detected unusual traffic</body></html>".into(),
                )
            } else if q == "SECOND_PASS_ZH" {
                if tl == "zh-CN" {
                    // Server says the text is actually Chinese!
                    (
                        "200 OK",
                        "application/json",
                        r#"[[["SECOND_PASS_ZH","SECOND_PASS_ZH",null,null,1]],null,"zh-CN"]"#
                            .into(),
                    )
                } else {
                    (
                        "200 OK",
                        "application/json",
                        r#"[[["Corrected English","SECOND_PASS_ZH",null,null,1]],null,"zh-CN"]"#
                            .into(),
                    )
                }
            } else if q.contains("[[FM0]]") {
                (
                    "200 OK",
                    "application/json",
                    r#"[[["公式为 [ [ FM 0 ] ]","Energy [[FM0]]",null,null,1]],null,"en"]"#.into(),
                )
            } else if tl == "ja" {
                (
                    "200 OK",
                    "application/json",
                    r#"[[["こんにちは","Hello",null,null,1]],null,"en"]"#.into(),
                )
            } else if tl == "en" {
                (
                    "200 OK",
                    "application/json",
                    serde_json::json!([[[format!("[EN:{q}]"), q, null, null, 1]], null, "zh-CN"])
                        .to_string(),
                )
            } else {
                (
                    "200 OK",
                    "application/json",
                    serde_json::json!([[[format!("[ZH:{q}]"), q, null, null, 1]], null, "en"])
                        .to_string(),
                )
            };

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let base_url = format!("http://{addr}/translate_a/single");
    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let db = DbHandle::open_in_memory().unwrap();

    // A. English with LaTeX -> auto zh-CN (and verified cached on second call)
    let r_en = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "auto",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b1".into(),
            page_idx: 0,
            text: "Energy $E=mc^2$".into(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(r_en[0].translated_text, "公式为 $E=mc^2$");
    assert_eq!(r_en[0].detected_source_lang.as_deref(), Some("en"));
    assert_eq!(r_en[0].resolved_target_lang.as_deref(), Some("zh-CN"));
    assert!(!r_en[0].shield_fallback);
    assert!(!r_en[0].from_cache);

    let hits_after_first = queries.lock().unwrap().len();
    let r_en_cached = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "auto",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b1".into(),
            page_idx: 0,
            text: "Energy $E=mc^2$".into(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(r_en_cached[0].from_cache);
    assert_eq!(queries.lock().unwrap().len(), hits_after_first);

    // B. Chinese -> auto en
    let r_zh = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "auto",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b2".into(),
            page_idx: 0,
            text: "人工智能系统".into(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(r_zh[0].resolved_target_lang.as_deref(), Some("en"));
    assert_eq!(r_zh[0].detected_source_lang.as_deref(), Some("zh-CN"));
    assert_eq!(r_zh[0].translated_text, "[EN:人工智能系统]");

    // C. Explicit target `ja`
    let r_ja = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "ja",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b3".into(),
            page_idx: 0,
            text: "Hello".into(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(r_ja[0].translated_text, "こんにちは");
    assert_eq!(r_ja[0].resolved_target_lang.as_deref(), Some("ja"));

    // D. Second-pass correction when Google's detected language matches initial auto target
    let r_2nd = translate_via_google_free(
        &http,
        &base_url,
        "SECOND_PASS_ZH",
        "auto",
        "auto",
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(r_2nd.translated_text, "Corrected English");
    assert_eq!(r_2nd.detected_source_lang.as_deref(), Some("zh-CN"));
    assert_eq!(r_2nd.resolved_target_lang, "en");

    // E. Long CJK multi-chunk shares a single consistent target language ("en") across all chunks
    let before_long = queries.lock().unwrap().len();
    let r_long = translate_via_google_free(
        &http,
        &base_url,
        &long_cjk,
        "auto",
        "auto",
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(r_long.resolved_target_lang, "en");
    let long_queries: Vec<_> = queries.lock().unwrap()[before_long..].to_vec();
    assert!(long_queries.len() >= 5);
    assert!(long_queries
        .iter()
        .all(|(sl, tl, _)| sl == "auto" && tl == "en"));

    // F. HTTP 429 and HTML CAPTCHA return clear localized errors and never cache error rows
    let err_429 = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "auto",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b429".into(),
            page_idx: 0,
            text: "TRIGGER_429".into(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err_429, TranslateError::GoogleFree(ref m) if m.contains("429")));

    let err_cap = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "auto",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "bcap".into(),
            page_idx: 0,
            text: "TRIGGER_CAPTCHA".into(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err_cap, TranslateError::GoogleFree(ref m) if m.contains("非预期内容")));

    // Confirm neither error wrote a poisoned row into translations
    let count_poisoned: i64 = db
        .call(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM translations WHERE source_text IN ('TRIGGER_429', 'TRIGGER_CAPTCHA')",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(count_poisoned, 0);

    // G. Offline lock blocks external Google Translate URL before hitting network
    let locked_http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let blocked = translate_via_google_free(
        &locked_http,
        "https://translate.googleapis.com/translate_a/single",
        "hello",
        "auto",
        "zh-CN",
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        blocked,
        TranslateError::Http(HttpError::BlockedByOfflineLock { .. })
    ));

    srv.abort();
}

// =============================================================================
// 4. Backup Credential Scrubbing & Model Download No-Fallback + Finder Reveal
// =============================================================================

#[tokio::test]
async fn backup_export_scrubs_sensitive_custom_headers_and_proxy_password_while_keeping_safe_headers(
) {
    let tmp = TempDir::new("backup_scrub");
    let db_path = tmp.0.join("folio.db");
    let assets = tmp.0.join("library");
    std::fs::create_dir_all(&assets).unwrap();

    let db = DbHandle::open(&db_path).unwrap();
    db.put_secret("proxy_password".into(), vec![1; 12], vec![9; 32])
        .await
        .unwrap();
    let raw_settings = serde_json::json!({
        "theme": "dark",
        "locale": "zh-CN",
        "proxy": {
            "mode": "custom",
            "protocol": "socks5",
            "host": "127.0.0.1",
            "port": 1080,
            "username": "alice",
            "password": "legacy-plaintext-password",
            "Password": "Legacy-Capital-Password"
        },
        "service_hub": {
            "provider_overrides": {
                "custom_local": {
                    "base_url": "http://127.0.0.1:1234/v1",
                    "api_protocol": "responses",
                    "custom_headers": {
                        "Authorization": "Bearer secret-1",
                        "Proxy-Authorization": "Basic secret-2",
                        "Cookie": "session=secret-cookie",
                        "Set-Cookie": "id=secret-set-cookie",
                        "X-API-Key": "secret-3",
                        "X-Custom-ApiKey": "secret-4",
                        "X-Access-Key": "access-key-secret",
                        "X-Access_Key": "access-key-underscore",
                        "X-Auth-Token": "secret-5",
                        "X-Client-Secret": "secret-6",
                        "X-Password": "hdr-password",
                        "X-Passwd": "hdr-passwd",
                        "X-Credential": "hdr-cred",
                        "X-Custom-Auth": "hdr-auth",
                        "X-Tenant": "keep-me",
                        "X-App-Name": "folio",
                        "X-Trace-Id": "trace-42"
                    }
                }
            }
        }
    });
    db.set_setting("app_settings_v1".into(), raw_settings.to_string())
        .await
        .unwrap();
    db.close().await;

    let zip_path = tmp.0.join("scrubbed.zip");
    export_library_backup(&db_path, &assets, &zip_path).unwrap();

    let restore_dir = tmp.0.join("restored");
    restore_library_backup(&zip_path, &restore_dir).unwrap();

    let conn = rusqlite::Connection::open(restore_dir.join("folio.db")).unwrap();
    let secret_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(secret_cnt, 0);

    let settings_str: String = conn
        .query_row(
            "SELECT value_json FROM settings WHERE key = 'app_settings_v1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let settings_val: serde_json::Value = serde_json::from_str(&settings_str).unwrap();
    assert!(
        settings_val["proxy"].get("password").is_none()
            && settings_val["proxy"].get("Password").is_none(),
        "legacy proxy.password / proxy.Password must be stripped"
    );
    let headers = settings_val["service_hub"]["provider_overrides"]["custom_local"]
        ["custom_headers"]
        .as_object()
        .unwrap();
    assert_eq!(
        headers.len(),
        3,
        "only non-sensitive headers should remain: {headers:?}"
    );
    assert_eq!(
        headers.get("X-Tenant").and_then(|v| v.as_str()),
        Some("keep-me")
    );
    assert_eq!(
        headers.get("X-App-Name").and_then(|v| v.as_str()),
        Some("folio")
    );
    assert_eq!(
        headers.get("X-Trace-Id").and_then(|v| v.as_str()),
        Some("trace-42")
    );
    assert!(!settings_str.contains("secret-"));
    assert!(!settings_str.contains("legacy-plaintext-password"));
    assert!(!settings_str.contains("Legacy-Capital-Password"));
    assert!(!settings_str.contains("access-key-secret"));
    assert!(!settings_str.contains("hdr-password"));
}

#[tokio::test]
async fn model_download_strict_no_fallback_and_finder_reveal_resolution() {
    // 1. Failing download on primary source MUST fail directly with 404 without retrying other sources
    let primary_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let primary_addr = primary_srv.local_addr().unwrap();
    let primary_hits = Arc::new(AtomicUsize::new(0));
    let primary_hits_bg = Arc::clone(&primary_hits);
    let primary_task = tokio::spawn(async move {
        let (mut s, _) = primary_srv.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        primary_hits_bg.fetch_add(1, Ordering::SeqCst);
        let _ = s
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found")
            .await;
    });

    let tmp = TempDir::new("model_nofallback_reveal");
    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let err = download_verified_file(
        &http,
        ModelSource::Huggingface,
        &format!("http://{primary_addr}/missing.gguf"),
        &tmp.0.join("missing.gguf"),
        None,
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ModelHubError::HttpStatus { status: 404, .. }));
    assert_eq!(primary_hits.load(Ordering::SeqCst), 1);
    assert!(!tmp.0.join("missing.gguf").exists());
    primary_task.await.unwrap();

    // ModelScopeUnavailable never falls back to Hugging Face / hf-mirror
    let gemma = find_model_entry("google/embeddinggemma-2").unwrap();
    assert!(matches!(
        resolve_download_url(&gemma, "config.json", ModelSource::Modelscope),
        Err(ModelHubError::ModelScopeUnavailable { .. })
    ));

    // 2. Finder reveal resolution: installed pack succeeds, uninstalled errors, traversal & symlink rejected
    let model_dir = tmp.0.join("models");
    let mineru_models = tmp.0.join("mineru_models");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::create_dir_all(&mineru_models).unwrap();

    // Uninstalled model returns NotInstalled
    assert!(matches!(
        resolve_installed_model_dir(&model_dir, &mineru_models, "tencent/Hy-MT3-1.8B-GGUF"),
        Err(ModelHubError::NotInstalled(_))
    ));
    // Path traversal rejected
    assert!(matches!(
        resolve_installed_model_dir(&model_dir, &mineru_models, "../../etc"),
        Err(ModelHubError::InvalidModelId(_))
    ));

    // Installed single-file model (Hy-MT3-1.8B-GGUF) resolves to canonical dir
    let hymt = find_model_entry("tencent/Hy-MT3-1.8B-GGUF").unwrap();
    let hymt_dir = model_dir.join("tencent--Hy-MT3-1.8B-GGUF");
    std::fs::create_dir_all(&hymt_dir).unwrap();
    let spec = &hymt.default_files[0];
    std::fs::File::create(hymt_dir.join(&spec.filename))
        .unwrap()
        .set_len(spec.size_bytes.unwrap())
        .unwrap();
    let resolved = resolve_installed_model_dir(&model_dir, &mineru_models, &hymt.id).unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&hymt_dir).unwrap());

    // Installed MinerU pack under mineru_models fallback also resolves cleanly
    let onnx = find_model_entry("MinerU-4.5_models_onnx").unwrap();
    let onnx_dir = mineru_models.join(&onnx.id);
    for f in &onnx.default_files {
        let p = onnx_dir.join(&f.filename);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::File::create(&p)
            .unwrap()
            .set_len(f.size_bytes.unwrap())
            .unwrap();
    }
    let resolved_onnx = resolve_installed_model_dir(&model_dir, &mineru_models, &onnx.id).unwrap();
    assert_eq!(resolved_onnx, std::fs::canonicalize(&onnx_dir).unwrap());

    // Symlink at model directory must be rejected with PathEscape
    #[cfg(unix)]
    {
        let outside = tmp.0.join("outside_target");
        std::fs::create_dir_all(&outside).unwrap();
        let sym_dir = model_dir.join("Qwen--Qwen3-Reranker-0.6B");
        std::os::unix::fs::symlink(&outside, &sym_dir).unwrap();
        assert!(matches!(
            resolve_installed_model_dir(&model_dir, &mineru_models, "Qwen/Qwen3-Reranker-0.6B"),
            Err(ModelHubError::PathEscape(_))
        ));
    }

    // Verify redaction helper never leaves password in error text
    let masked = redact_proxy_credentials("connect failed to socks5h://alice:s3cr3t@10.0.0.1:1080");
    assert!(!masked.contains("s3cr3t"));
    assert!(masked.contains("socks5h://***@10.0.0.1:1080"));
}

// =============================================================================
// 5. Gate 2 Adversarial Regression Tests (Redirects + Google Placeholder Boundary)
// =============================================================================

#[tokio::test]
async fn gateway_custom_headers_only_follow_same_origin_redirects() {
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = origin.local_addr().unwrap();
    let next = destination.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for (target, location) in [
            ("/v1/models", "/next".into()),
            ("/next", format!("http://{next}/models")),
        ] {
            let (mut sock, _) = origin.accept().await.unwrap();
            let request = read_http_request(&mut sock).await;
            assert_eq!(request.target, target);
            assert_eq!(request.headers["x-routing"], "fixture-a");
            let response = format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            sock.write_all(response.as_bytes()).await.unwrap();
        }
        let (mut sock, _) = destination.accept().await.unwrap();
        let request = read_http_request(&mut sock).await;
        let body = r#"{"data":[{"id":"model-from-redirect"}]}"#;
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        sock.write_all(response.as_bytes()).await.unwrap();
        request.headers.contains_key("x-routing")
    });
    let profile = provider_presets()
        .into_iter()
        .find(|p| p.id == "custom_local")
        .unwrap();
    let gateway = build_llm_gateway_with_override(
        profile,
        None,
        Some(&ProviderOverride {
            base_url: Some(format!("http://{addr}/v1")),
            custom_headers: BTreeMap::from([("X-Routing".into(), "fixture-a".into())]),
            ..Default::default()
        }),
    );
    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    assert_eq!(
        gateway.list_models(&http).await.unwrap(),
        ["model-from-redirect"]
    );
    assert!(!server.await.unwrap());
}

#[tokio::test]
async fn google_translation_transport_errors_omit_query_text() {
    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    for reply in [
        "",
        "HTTP/1.1 200 OK\r\nContent-Length: 99\r\nConnection: close\r\n\r\n[",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut sock).await;
            assert!(request.target.contains("q=private-fixture-text"));
            sock.write_all(reply.as_bytes()).await.unwrap();
        });
        let err = translate_via_google_free(
            &http,
            &format!("http://{addr}/translate_a/single"),
            "private-fixture-text",
            "en",
            "zh-CN",
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        assert!(!err.to_string().contains("private-fixture-text"));
        if reply.is_empty() {
            assert!(err.to_string().contains("/translate_a/single"));
        }
    }
}

#[tokio::test]
async fn llm_translation_cache_partitions_provider_endpoint_and_formula_protection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for count in 1..=5 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut sock).await;
            let body =
                serde_json::json!({"choices":[{"message":{"content":format!("译文 {count}")}}]})
                    .to_string();
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            sock.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let gateway = |id: &str, path: &str| {
        let profile = provider_presets().into_iter().find(|p| p.id == id).unwrap();
        OverrideLlmGateway {
            inner: build_llm_gateway_with_override(
                profile,
                None,
                Some(&ProviderOverride {
                    base_url: Some(format!("http://{addr}/{path}")),
                    ..Default::default()
                }),
            ),
            clear_thinking: None,
            provider_pin: None,
            reasoning_level: None,
        }
    };
    let a = gateway("custom_local", "first");
    let b = gateway("custom_local", "second");
    let c = gateway("omlx", "second");
    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let db = DbHandle::open_in_memory().unwrap();
    for (gateway, shield, force, text, cached) in [
        (&a, false, false, "译文 1", false),
        (&a, false, false, "译文 1", true),
        (&b, false, false, "译文 2", false),
        (&c, false, false, "译文 3", false),
        (&c, true, false, "译文 4", false),
        (&c, true, false, "译文 4", true),
        (&c, true, true, "译文 5", false),
        (&c, true, false, "译文 5", true),
    ] {
        let blocks = vec![TranslateBlockInput {
            block_id: "b".into(),
            page_idx: 0,
            text: "sample text".into(),
        }];
        let result = if force {
            translate_blocks_cached_with(
                &db,
                TranslationBackend::Llm {
                    gateway,
                    model_id: "same-model",
                },
                &http,
                None,
                "en",
                "zh-CN",
                "",
                shield,
                blocks,
                CancellationToken::new(),
                true,
            )
            .await
        } else {
            translate_blocks_cached(
                &db,
                gateway,
                &http,
                None,
                "same-model",
                "en",
                "zh-CN",
                "",
                shield,
                blocks,
                CancellationToken::new(),
            )
            .await
        }
        .unwrap();
        assert_eq!(
            (result[0].translated_text.as_str(), result[0].from_cache),
            (text, cached)
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn redirects_reselect_direct_vs_proxy_transport_on_every_hop_and_enforce_offline_lock() {
    let _guard = ENV_LOCK.lock().await;
    let _restore = EnvRestore::capture(&[
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ]);

    // Local loopback server answering on 127.0.0.1 (also reachable via localhost. and 127.0.0.1)
    let local_v1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_v1_port = local_v1.local_addr().unwrap().port();
    let local_v1_hits = Arc::new(AtomicUsize::new(0));
    let local_v1_auth_seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let local_v1_hits_bg = Arc::clone(&local_v1_hits);
    let local_v1_auth_bg = Arc::clone(&local_v1_auth_seen);
    let local_v1_task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = local_v1.accept().await else {
                break;
            };
            let req = read_http_request(&mut s).await;
            local_v1_hits_bg.fetch_add(1, Ordering::SeqCst);
            local_v1_auth_bg
                .lock()
                .unwrap()
                .push(req.headers.get("authorization").cloned());
            let resp = if req.target == "/redir-to-ext" {
                "HTTP/1.1 302 Found\r\nLocation: http://ext.redirect-target.invalid/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\ndirect-target"
                    .to_string()
            };
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });

    // Optional second loopback IP 127.0.0.2 (bind if available on host; fall back to testing
    // 127.0.0.2 direct dial fails cleanly without ever hitting the proxy).
    let local_v2 = TcpListener::bind("127.0.0.2:0").await.ok();
    let (local_v2_port, local_v2_hits, local_v2_task) = match local_v2 {
        Some(listener) => {
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(AtomicUsize::new(0));
            let hits_bg = Arc::clone(&hits);
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut s, _)) = listener.accept().await else {
                        break;
                    };
                    let _ = read_http_request(&mut s).await;
                    hits_bg.fetch_add(1, Ordering::SeqCst);
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\ndirect-127-2")
                        .await;
                }
            });
            (port, Some(hits), Some(task))
        }
        None => (local_v1_port, None, None),
    };

    // Mock HTTP proxy that returns redirects for `/to-*` paths and records EVERY request target.
    let proxy_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_srv.local_addr().unwrap();
    let proxy_targets = Arc::new(Mutex::new(Vec::<String>::new()));
    let proxy_targets_bg = Arc::clone(&proxy_targets);
    let proxy_task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = proxy_srv.accept().await else {
                break;
            };
            let targets_c = Arc::clone(&proxy_targets_bg);
            tokio::spawn(async move {
                let req = read_http_request(&mut s).await;
                targets_c.lock().unwrap().push(req.target.clone());
                let resp = if req.target.contains("/to-127-2") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.2:{local_v2_port}/landing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if req.target.contains("/to-localhost-dot") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://localhost.:{local_v1_port}/landing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if req.target.contains("/to-127-1") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{local_v1_port}/landing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if req.target.contains("ext.redirect-target.invalid/final") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nproxied-final!"
                        .to_string()
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 21\r\nConnection: close\r\n\r\nproxy-saw-loopback-!!"
                        .to_string()
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    // Case A & B: Custom HTTP proxy + external -> 302 loopback (127.0.0.2 & localhost.)
    let custom_client = HttpClient::with_proxy(
        Arc::new(AtomicBool::new(false)),
        ProxyConfig {
            mode: ProxyMode::Custom,
            protocol: CustomProxyProtocol::Http,
            host: proxy_addr.ip().to_string(),
            port: proxy_addr.port(),
            username: None,
        },
        None,
    )
    .unwrap();

    // Case A: external -> 302 http://127.0.0.2:<port>/landing
    let res_v2 = custom_client
        .request(reqwest::Method::GET, "http://ext.test.invalid/to-127-2")
        .unwrap()
        .bearer_auth("secret-origin-token")
        .timeout(Duration::from_millis(500))
        .send()
        .await;
    if let Some(ref hits_v2) = local_v2_hits {
        let body = res_v2.unwrap().text().await.unwrap();
        assert_eq!(body, "direct-127-2");
        assert_eq!(hits_v2.load(Ordering::SeqCst), 1);
    } else {
        // Even if 127.0.0.2 is unconfigured on macOS lo0, proxy MUST NOT receive the 127.0.0.2 hop!
        let _ = res_v2;
    }

    // Case B: external -> 302 http://localhost.:<port>/landing (also checks cross-origin auth stripping)
    let body_ldot = custom_client
        .request(
            reqwest::Method::GET,
            "http://ext.test.invalid/to-localhost-dot",
        )
        .unwrap()
        .bearer_auth("secret-origin-token")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body_ldot, "direct-target");
    assert!(
        local_v1_auth_seen.lock().unwrap().last().unwrap().is_none(),
        "Authorization header must be stripped on cross-origin redirect"
    );

    // Case C: System proxy (HTTP_PROXY set, NO_PROXY unset) + external -> 302 http://127.0.0.1:<port>/landing
    let proxy_url = format!("http://{proxy_addr}");
    std::env::set_var("HTTP_PROXY", &proxy_url);
    std::env::set_var("http_proxy", &proxy_url);
    std::env::remove_var("NO_PROXY");
    std::env::remove_var("no_proxy");
    let sys_client = HttpClient::with_proxy(
        Arc::new(AtomicBool::new(false)),
        ProxyConfig {
            mode: ProxyMode::System,
            ..ProxyConfig::default()
        },
        None,
    )
    .unwrap();
    let body_sys = sys_client
        .get("http://ext.test.invalid/to-127-1")
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body_sys, "direct-target");

    // Case D: Custom HTTP proxy + loopback 127.0.0.1 -> 302 http://ext.redirect-target.invalid/final
    // The external hop MUST route THROUGH the custom proxy!
    let body_ext = custom_client
        .get(&format!("http://127.0.0.1:{local_v1_port}/redir-to-ext"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body_ext, "proxied-final!");

    // Verify the proxy NEVER received ANY loopback target host, and DID receive the external hop!
    let seen = proxy_targets.lock().unwrap().clone();
    assert_eq!(
        seen.len(),
        4,
        "expected exactly 4 external proxy hits: {seen:?}"
    );
    for target in &seen {
        let parsed = url::Url::parse(target).expect("proxy target is absolute URL");
        assert!(
            !folio_core::is_proxy_bypass_url(&parsed),
            "proxy must NEVER receive loopback redirect hops; saw: {seen:?}"
        );
    }
    assert!(
        seen.iter()
            .any(|t| t == "http://ext.redirect-target.invalid/final"),
        "proxy must receive external hop from loopback 302; saw: {seen:?}"
    );

    // Case E: offline_lock == true + loopback 127.0.0.1 -> 302 external STILL returns BlockedByOfflineLock!
    custom_client.set_offline_lock(true);
    let err = custom_client
        .get(&format!("http://127.0.0.1:{local_v1_port}/redir-to-ext"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, HttpError::BlockedByOfflineLock { ref host } if host == "ext.redirect-target.invalid"),
        "expected BlockedByOfflineLock on loopback->external redirect, got {err:?}"
    );

    local_v1_task.abort();
    if let Some(t) = local_v2_task {
        t.abort();
    }
    proxy_task.abort();
}

#[tokio::test]
async fn google_translate_chunker_never_splits_latex_placeholder_and_normalizes_auto_case() {
    // Construct input where `"测".repeat(154)` encodes to 154 * 9 = 1386 bytes, so `[[FM0]]`
    // (15 encoded bytes) straddles the exact 1400-byte chunk boundary!
    let raw_block = format!("{}$E=mc^2$结束", "测".repeat(154));
    let (shielded, slots) = shield_latex_google(&raw_block);
    assert_eq!(slots, vec!["$E=mc^2$"]);
    assert!(shielded.contains("[[FM0]]"));

    let chunks = chunk_text_for_google_query(&shielded, GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES);
    assert!(chunks.len() >= 2);
    assert_eq!(chunks.concat(), shielded);
    for chunk in &chunks {
        assert!(
            encoded_query_value_len(chunk) <= GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES,
            "chunk exceeded 1400B: {}",
            encoded_query_value_len(chunk)
        );
    }
    assert_eq!(
        chunks.iter().filter(|c| c.contains("[[FM0]]")).count(),
        1,
        "placeholder [[FM0]] must remain wholly inside a single chunk: {chunks:?}"
    );

    // Also verify end-to-end against local mock Google server with uppercase `"AUTO"` source/target
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let wire_chunks = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let wire_bg = Arc::clone(&wire_chunks);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let req = read_http_request(&mut s).await;
            let u = url::Url::parse(&format!("http://localhost{}", req.target)).unwrap();
            let mut sl = String::new();
            let mut tl = String::new();
            let mut q = String::new();
            for (k, v) in u.query_pairs() {
                match k.as_ref() {
                    "sl" => sl = v.into_owned(),
                    "tl" => tl = v.into_owned(),
                    "q" => q = v.into_owned(),
                    _ => {}
                }
            }
            wire_bg.lock().unwrap().push((sl, tl, q.clone()));
            let body = serde_json::json!([[[format!("T({q})"), q, null, null, 1]], null, "zh-CN"])
                .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });

    let db = DbHandle::open_in_memory().unwrap();
    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let base_url = format!("http://{addr}/translate_a/single");

    let res = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "AUTO",
        "AUTO",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b_boundary".into(),
            page_idx: 0,
            text: raw_block.clone(),
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(!res[0].shield_fallback, "placeholder must restore cleanly");
    assert!(res[0].translated_text.contains("$E=mc^2$"));
    assert_eq!(res[0].resolved_target_lang.as_deref(), Some("en"));

    let seen_wire = wire_chunks.lock().unwrap().clone();
    assert!(seen_wire.len() >= 2);
    assert!(
        seen_wire
            .iter()
            .all(|(sl, tl, _)| sl == "auto" && tl == "en"),
        "expected normalized sl=auto, tl=en on every chunk: {seen_wire:?}"
    );
    assert_eq!(
        seen_wire
            .iter()
            .filter(|(_, _, q)| q.contains("[[FM0]]"))
            .count(),
        1,
        "wire chunks must keep [[FM0]] intact: {seen_wire:?}"
    );

    // Second call with lowercase `"auto"` must hit the exact same normalized cache entry
    let hits_before = wire_chunks.lock().unwrap().len();
    let cached = translate_blocks_google_free_cached(
        &db,
        &http,
        &base_url,
        None,
        "auto",
        "auto",
        "",
        true,
        vec![TranslateBlockInput {
            block_id: "b_boundary".into(),
            page_idx: 0,
            text: raw_block,
        }],
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(cached[0].from_cache);
    assert_eq!(wire_chunks.lock().unwrap().len(), hits_before);

    srv.abort();
}

// =============================================================================
// 5. Reasoning Level Wire Mapping + Custom Cloud Gateway (OpenAI & Anthropic) + Migration
// =============================================================================

#[tokio::test]
async fn custom_local_gateway_reasoning_level_wire_mapping_chat_and_responses() {
    use folio_core::core::types::ReasoningLevel;
    use folio_core::providers::llm::{resolve_effective_reasoning_level, ThinkingMode};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CapturedHttpRequest>::new()));
    let cap_bg = Arc::clone(&captured);

    let srv = tokio::spawn(async move {
        for _ in 0..4 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            cap_bg.lock().unwrap().push(req.clone());
            let body = if req.target.ends_with("/responses") {
                r#"{"id":"r1","model":"qwen3-local","output_text":"resp-ok"}"#
            } else {
                r#"{"id":"c1","model":"qwen3-local","choices":[{"message":{"role":"assistant","content":"chat-ok"}}]}"#
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let profile = provider_presets()
        .into_iter()
        .find(|p| p.id == "custom_local")
        .unwrap();

    // 1. Chat Completions with ReasoningLevel::Xhigh
    let ov_xhigh = ProviderOverride {
        base_url: Some(format!("http://{addr}/v1")),
        api_protocol: Some(CustomGatewayProtocol::ChatCompletions),
        reasoning_level: Some(ReasoningLevel::Xhigh),
        ..ProviderOverride::default()
    };
    let gw1 = build_llm_gateway_with_override(profile.clone(), None, Some(&ov_xhigh));
    let mut req1 = ChatRequest::simple("qwen3-local", vec![ChatMessage::text(ChatRole::User, "q")]);
    req1.reasoning_level =
        resolve_effective_reasoning_level(ThinkingMode::Default, Some(&ov_xhigh));
    gw1.complete(req1, &http, CancellationToken::new())
        .await
        .unwrap();

    // 2. Chat Completions with ReasoningLevel::Off
    let ov_off = ProviderOverride {
        base_url: Some(format!("http://{addr}/v1")),
        api_protocol: Some(CustomGatewayProtocol::ChatCompletions),
        reasoning_level: Some(ReasoningLevel::Off),
        ..ProviderOverride::default()
    };
    let gw2 = build_llm_gateway_with_override(profile.clone(), None, Some(&ov_off));
    let mut req2 = ChatRequest::simple("qwen3-local", vec![ChatMessage::text(ChatRole::User, "q")]);
    req2.reasoning_level = resolve_effective_reasoning_level(ThinkingMode::Default, Some(&ov_off));
    gw2.complete(req2, &http, CancellationToken::new())
        .await
        .unwrap();

    // 3. Responses API with ReasoningLevel::Max
    let ov_resp = ProviderOverride {
        base_url: Some(format!("http://{addr}/v1")),
        api_protocol: Some(CustomGatewayProtocol::Responses),
        reasoning_level: Some(ReasoningLevel::Max),
        ..ProviderOverride::default()
    };
    let gw3 = build_llm_gateway_with_override(profile.clone(), None, Some(&ov_resp));
    let mut req3 = ChatRequest::simple("qwen3-local", vec![ChatMessage::text(ChatRole::User, "q")]);
    req3.reasoning_level = resolve_effective_reasoning_level(ThinkingMode::Default, Some(&ov_resp));
    gw3.complete(req3, &http, CancellationToken::new())
        .await
        .unwrap();

    // 4. Unconfigured reasoning_level (None) injects ZERO reasoning fields
    let ov_none = ProviderOverride {
        base_url: Some(format!("http://{addr}/v1")),
        api_protocol: Some(CustomGatewayProtocol::ChatCompletions),
        reasoning_level: None,
        ..ProviderOverride::default()
    };
    let gw4 = build_llm_gateway_with_override(profile, None, Some(&ov_none));
    let mut req4 = ChatRequest::simple("qwen3-local", vec![ChatMessage::text(ChatRole::User, "q")]);
    req4.reasoning_level = resolve_effective_reasoning_level(ThinkingMode::Default, Some(&ov_none));
    gw4.complete(req4, &http, CancellationToken::new())
        .await
        .unwrap();

    srv.await.unwrap();
    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 4);

    let b1: serde_json::Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(b1["reasoning_effort"], "xhigh");
    assert_eq!(b1["chat_template_kwargs"]["enable_thinking"], true);

    let b2: serde_json::Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(b2["reasoning_effort"], "none");
    assert_eq!(b2["chat_template_kwargs"]["enable_thinking"], false);

    let b3: serde_json::Value = serde_json::from_str(&reqs[2].body).unwrap();
    assert_eq!(b3["reasoning"]["effort"], "max");

    let b4: serde_json::Value = serde_json::from_str(&reqs[3].body).unwrap();
    assert!(b4.get("reasoning_effort").is_none());
    assert!(b4.get("chat_template_kwargs").is_none());
}

#[tokio::test]
async fn custom_cloud_gateway_offline_lock_and_anthropic_protocol_e2e() {
    use folio_core::core::presets::{
        default_service_hub_config, migrate_removed_providers, validate_custom_cloud_gateways,
    };
    use folio_core::core::types::{CapabilityId, CustomCloudGateway, ProviderProtocol};

    // 1. Offline lock blocks remote custom cloud gateway
    let mut hub = default_service_hub_config();
    hub.custom_cloud_gateways.push(CustomCloudGateway {
        id: "custom_cloud_remote".into(),
        name: "Remote Anthropic Relay".into(),
        protocol: ProviderProtocol::AnthropicMessages,
        base_url: "https://relay.example.invalid".into(),
        capabilities: vec![CapabilityId::Chat, CapabilityId::Translation],
        default_models: vec!["claude-sonnet-5-6".into()],
        notes: String::new(),
        secret_key_id: None,
    });
    validate_custom_cloud_gateways(&hub.custom_cloud_gateways).unwrap();

    let remote_profile = hub
        .resolved_providers()
        .into_iter()
        .find(|p| p.id == "custom_cloud_remote")
        .unwrap();
    assert_eq!(
        remote_profile.secret_key_id.as_deref(),
        Some("custom_cloud_remote_api_key")
    );
    let locked_http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let locked_gw = build_llm_gateway_with_override(remote_profile, Some("sk-ant".into()), None);
    let err = locked_gw
        .complete(
            ChatRequest::simple(
                "claude-sonnet-5-6",
                vec![ChatMessage::text(ChatRole::User, "hi")],
            ),
            &locked_http,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        LlmError::Http(HttpError::BlockedByOfflineLock { .. })
    ));

    // 2. Legacy removed provider (together) migrates cleanly preserving secret_key_id
    let mut legacy_hub = default_service_hub_config();
    legacy_hub.provider_overrides.insert(
        "together".into(),
        ProviderOverride {
            default_model: Some("meta-llama/Llama-4-Scout".into()),
            ..ProviderOverride::default()
        },
    );
    assert!(migrate_removed_providers(&mut legacy_hub));
    let migrated = legacy_hub
        .resolved_providers()
        .into_iter()
        .find(|p| p.id == "custom_cloud_together")
        .unwrap();
    assert_eq!(migrated.secret_key_id.as_deref(), Some("together"));
}
