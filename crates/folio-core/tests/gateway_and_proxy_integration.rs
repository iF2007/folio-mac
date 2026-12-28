use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use folio_core::{
    build_llm_gateway_with_options, build_openai_responses_payload, default_app_settings,
    download_verified_file_with_progress, export_library_backup, merge_extra_body,
    parse_openai_responses_response, provider_presets, proxy_subprocess_env,
    restore_library_backup_staged, sha256_hex, validate_custom_headers, validate_proxy_config,
    AppSettings, ChatMessage, ChatRequest, ChatRole, CustomGatewayProtocol, DbHandle,
    GoogleTranslateFreeClient, HttpClient, HttpError, LlmGatewayOptions, ModelSource,
    ProviderOverride, ProxyConfig, ProxyMode, ProxyProtocol, StreamEvent, ThinkingMode,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Shared lock for any test reading or mutating `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|k| (*k, std::env::var(k).ok())).collect();
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.saved.drain(..) {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[derive(Debug, Clone)]
struct CapturedHttpRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<CapturedHttpRequest> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head.lines();
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();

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
    while buf.len() < header_end + content_length {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body =
        String::from_utf8_lossy(&buf[header_end..buf.len().min(header_end + content_length)])
            .to_string();
    Some(CapturedHttpRequest {
        method,
        target,
        headers,
        body,
    })
}

fn custom_local_profile() -> folio_core::ProviderProfile {
    provider_presets()
        .into_iter()
        .find(|p| p.id == "custom_local")
        .expect("custom_local preset")
}

// ============================================================================
// R2: Custom Local Gateway Integration Tests
// ============================================================================

#[tokio::test]
async fn custom_gateway_chat_completions_non_streaming_and_sse_with_headers_and_extra_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CapturedHttpRequest>::new()));
    let cap_bg = Arc::clone(&captured);

    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await.unwrap();
            let body_json: serde_json::Value =
                serde_json::from_str(&req.body).unwrap_or(serde_json::Value::Null);
            let is_stream = body_json
                .get("stream")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            cap_bg.lock().unwrap().push(req);

            if !is_stream {
                let payload = serde_json::json!({
                    "id": "chatcmpl-1",
                    "model": "qwen3-32b",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": "chat-ok" },
                        "finish_reason": "stop"
                    }],
                    "usage": { "prompt_tokens": 11, "completion_tokens": 4 }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            } else {
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"step1\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        }
    });

    let mut custom_headers = BTreeMap::new();
    custom_headers.insert("X-Gateway-Token".into(), "tok-xyz-123".into());
    custom_headers.insert("Authorization".into(), "ApiKey override-secret".into());

    let mut extra_body = serde_json::Map::new();
    extra_body.insert("top_p".into(), serde_json::json!(0.85));
    extra_body.insert("stream".into(), serde_json::json!(true)); // must NOT flip non-streaming!
    extra_body.insert(
        "metadata".into(),
        serde_json::json!({"tenant": "folio-local"}),
    );

    let gw = build_llm_gateway_with_options(
        custom_local_profile(),
        Some("ignored-default-key".into()),
        LlmGatewayOptions {
            // Deliberately include `/chat/completions` suffix to test normalization.
            base_url_override: Some(format!("http://{addr}/v1/chat/completions/")),
            gateway_protocol: CustomGatewayProtocol::ChatCompletions,
            custom_headers,
            extra_body: Some(extra_body),
        },
    );

    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let req = ChatRequest::simple(
        "qwen3-32b",
        vec![ChatMessage::text(ChatRole::User, "hello")],
    );

    let non_stream = gw
        .complete(req.clone(), &http, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(non_stream.content, "chat-ok");
    assert_eq!(non_stream.prompt_tokens, Some(11));

    let (tx, mut rx) = mpsc::channel(16);
    let streamed = gw
        .stream_chat(req, &http, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(streamed.content, "hello");
    assert_eq!(streamed.reasoning_content.as_deref(), Some("step1"));
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events
        .iter()
        .any(|e| matches!(e, StreamEvent::Done { finish_reason: Some(r) } if r == "stop")));

    server.await.unwrap();

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    for (idx, r) in reqs.iter().enumerate() {
        assert_eq!(r.method, "POST");
        assert_eq!(r.target, "/v1/chat/completions");
        assert_eq!(
            r.headers.get("x-gateway-token").map(String::as_str),
            Some("tok-xyz-123")
        );
        assert_eq!(
            r.headers.get("authorization").map(String::as_str),
            Some("ApiKey override-secret")
        );
        let json: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(json["top_p"], serde_json::json!(0.85));
        assert_eq!(json["metadata"]["tenant"], "folio-local");
        assert_eq!(json["stream"], serde_json::json!(idx == 1));
    }
}

#[tokio::test]
async fn custom_gateway_responses_non_streaming_sse_multimodal_and_models_normalization() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CapturedHttpRequest>::new()));
    let cap_bg = Arc::clone(&captured);

    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await.unwrap();
            let path = req.target.clone();
            let body_json: serde_json::Value =
                serde_json::from_str(&req.body).unwrap_or(serde_json::Value::Null);
            let is_stream = body_json
                .get("stream")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            cap_bg.lock().unwrap().push(req);

            if path == "/v1/models" {
                let payload = r#"{"data":[{"id":"gpt-5-mini"},{"id":"qwen3-local"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            } else if !is_stream {
                let payload = serde_json::json!({
                    "id": "resp-1",
                    "model": "gpt-5-mini",
                    "status": "completed",
                    "output": [
                        {
                            "type": "reasoning",
                            "summary": [{ "type": "summary_text", "text": "thought-1" }]
                        },
                        {
                            "type": "message",
                            "role": "assistant",
                            "content": [{ "type": "output_text", "text": "responses-ok" }]
                        }
                    ],
                    "usage": { "input_tokens": 20, "output_tokens": 7 }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            } else {
                let sse = concat!(
                    "event: response.reasoning_summary_text.delta\n",
                    "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"plan \"}\n\n",
                    "event: response.output_text.delta\n",
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"stream-\"}\n\n",
                    "event: response.output_text.delta\n",
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":15,\"output_tokens\":6}}}\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        }
    });

    let mut custom_headers = BTreeMap::new();
    custom_headers.insert("X-Env".into(), "dev-gateway".into());
    let mut extra_body = serde_json::Map::new();
    extra_body.insert("reasoning".into(), serde_json::json!({"effort": "low"}));

    let gw = build_llm_gateway_with_options(
        custom_local_profile(),
        Some("sk-local".into()),
        LlmGatewayOptions {
            // Deliberately paste `/responses` suffix to verify normalization for `/models` and `/responses`.
            base_url_override: Some(format!("http://{addr}/v1/responses")),
            gateway_protocol: CustomGatewayProtocol::Responses,
            custom_headers,
            extra_body: Some(extra_body),
        },
    );

    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let models = gw.list_models(&http).await.unwrap();
    assert_eq!(models, vec!["gpt-5-mini", "qwen3-local"]);

    let mut req = ChatRequest::simple(
        "gpt-5-mini",
        vec![
            ChatMessage::text(ChatRole::System, "Be concise."),
            ChatMessage::user_with_image("Describe", "image/png", "AAAA"),
        ],
    );
    req.thinking = ThinkingMode::Enabled; // must NOT emit invalid `thinking.type` on Responses API
    req.max_tokens = Some(128);

    let non_stream = gw
        .complete(req.clone(), &http, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(non_stream.content, "responses-ok");
    assert_eq!(non_stream.reasoning_content.as_deref(), Some("thought-1"));
    assert_eq!(non_stream.prompt_tokens, Some(20));
    assert_eq!(non_stream.completion_tokens, Some(7));

    let (tx, mut rx) = mpsc::channel(16);
    let streamed = gw
        .stream_chat(req, &http, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(streamed.content, "stream-done");
    assert_eq!(streamed.reasoning_content.as_deref(), Some("plan "));
    assert_eq!(streamed.prompt_tokens, Some(15));
    assert_eq!(streamed.completion_tokens, Some(6));
    let mut saw_done = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, StreamEvent::Done { finish_reason: Some(ref r) } if r == "completed") {
            saw_done = true;
        }
    }
    assert!(saw_done);

    server.await.unwrap();

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].target, "/v1/models");
    assert_eq!(
        reqs[0].headers.get("x-env").map(String::as_str),
        Some("dev-gateway")
    );
    assert_eq!(reqs[1].target, "/v1/responses");
    let body1: serde_json::Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(body1["instructions"], "Be concise.");
    assert_eq!(body1["max_output_tokens"], 128);
    assert_eq!(body1["reasoning"]["effort"], "low");
    assert!(body1.get("thinking").is_none());
    assert_eq!(body1["input"][0]["role"], "user");
    assert_eq!(body1["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(body1["input"][0]["content"][1]["type"], "input_image");
    assert_eq!(
        body1["input"][0]["content"][1]["image_url"],
        "data:image/png;base64,AAAA"
    );
    assert_eq!(reqs[2].target, "/v1/responses");
}

#[test]
fn custom_headers_validation_extra_body_merge_and_legacy_serde_compat() {
    // Reject forbidden headers
    for forbidden in ["Host", "content-length", "Transfer-Encoding", "CONNECTION"] {
        let mut h = BTreeMap::new();
        h.insert(forbidden.to_string(), "x".to_string());
        assert!(validate_custom_headers(&h).is_err());
    }
    // Reject CRLF
    let mut crlf = BTreeMap::new();
    crlf.insert("X-Test".into(), "ok\r\nEvil: 1".into());
    assert!(validate_custom_headers(&crlf).is_err());

    // Reject case-insensitive duplicate header names
    let mut dup = BTreeMap::new();
    dup.insert("X-Custom".into(), "a".into());
    dup.insert("x-custom".into(), "b".into());
    assert!(validate_custom_headers(&dup).is_err());

    // Recursive merge preserves nested keys and pins stream
    let mut base = serde_json::json!({
        "model": "m",
        "stream": false,
        "reasoning": { "summary": "auto" }
    });
    let extra: serde_json::Map<String, serde_json::Value> = serde_json::from_value(
        serde_json::json!({ "stream": true, "reasoning": { "effort": "high" } }),
    )
    .unwrap();
    merge_extra_body(&mut base, &extra, false);
    assert_eq!(base["stream"], serde_json::json!(false));
    assert_eq!(base["reasoning"]["summary"], "auto");
    assert_eq!(base["reasoning"]["effort"], "high");

    // Responses payload & parser edge cases
    let req = ChatRequest::simple("m", vec![ChatMessage::text(ChatRole::User, "hi")]);
    let built = build_openai_responses_payload(&req, None);
    assert_eq!(built["model"], "m");
    assert!(built.get("thinking").is_none());

    let parsed_top = parse_openai_responses_response(
        r#"{"output_text":"direct-text","status":"completed"}"#,
        "m",
    )
    .unwrap();
    assert_eq!(parsed_top.content, "direct-text");
    assert!(parse_openai_responses_response(
        r#"{"status":"failed","error":{"message":"boom"}}"#,
        "m"
    )
    .is_err());

    // Legacy ProviderOverride & AppSettings round-trip
    let legacy_ov: ProviderOverride =
        serde_json::from_str(r#"{"base_url":"http://127.0.0.1:1234/v1"}"#).unwrap();
    assert_eq!(legacy_ov.gateway_protocol, None);
    assert!(legacy_ov.custom_headers.is_empty());
    assert_eq!(legacy_ov.extra_body, None);

    let mut settings = default_app_settings();
    let mut custom_headers = BTreeMap::new();
    custom_headers.insert("X-Auth".into(), "secret".into());
    let ov = ProviderOverride {
        gateway_protocol: Some(CustomGatewayProtocol::Responses),
        custom_headers,
        extra_body: Some(extra),
        ..Default::default()
    };
    settings
        .service_hub
        .provider_overrides
        .insert("custom_local".into(), ov);
    let encoded = serde_json::to_string(&settings).unwrap();
    let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, settings);
}

#[tokio::test]
async fn backup_export_strips_custom_headers_from_app_settings() {
    let dir = std::env::temp_dir().join(format!("folio_backup_hdr_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("folio.db");
    let asset_root = dir.join("library");
    std::fs::create_dir_all(&asset_root).unwrap();
    let zip_path = dir.join("backup.zip");
    let stage_dir = dir.join("stage");

    let db = DbHandle::open(&db_path).unwrap();
    let mut settings = default_app_settings();
    let mut custom_headers = BTreeMap::new();
    custom_headers.insert("Authorization".into(), "Bearer super-secret-hdr".into());
    let ov = ProviderOverride {
        base_url: Some("http://127.0.0.1:1234/v1".into()),
        gateway_protocol: Some(CustomGatewayProtocol::Responses),
        custom_headers,
        ..Default::default()
    };
    settings
        .service_hub
        .provider_overrides
        .insert("custom_local".into(), ov);
    db.set_setting(
        "app_settings_v1".to_string(),
        serde_json::to_string(&settings).unwrap(),
    )
    .await
    .unwrap();
    drop(db);

    let manifest = export_library_backup(&db_path, &asset_root, &zip_path).unwrap();
    assert!(manifest.secrets_stripped);

    restore_library_backup_staged(&zip_path, &stage_dir).unwrap();
    let restored_db = DbHandle::open(stage_dir.join("folio.db")).unwrap();
    let raw = restored_db
        .get_setting("app_settings_v1".to_string())
        .await
        .unwrap()
        .expect("app_settings_v1");
    assert!(!raw.contains("super-secret-hdr"));
    let restored: AppSettings = serde_json::from_str(&raw).unwrap();
    let restored_ov = restored
        .service_hub
        .provider_overrides
        .get("custom_local")
        .unwrap();
    assert_eq!(
        restored_ov.gateway_protocol,
        Some(CustomGatewayProtocol::Responses)
    );
    assert!(restored_ov.custom_headers.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// R3: Global Proxy Integration Tests (Direct / System / Custom HTTP / Custom SOCKS5)
// ============================================================================

async fn spawn_mock_http_proxy(
    expected_basic_auth: Option<String>,
    response_body: String,
    content_type: &'static str,
) -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let expected = expected_basic_auth.clone();
            let body = response_body.clone();
            tokio::spawn(async move {
                let Some(req) = read_http_request(&mut sock).await else {
                    return;
                };
                if let Some(exp) = expected {
                    let got = req.headers.get("proxy-authorization").cloned();
                    if got.as_deref() != Some(exp.as_str()) {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        return;
                    }
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, hits, task)
}

/// Minimal RFC 1928 + RFC 1929 SOCKS5 proxy that records the requested domain (`ATYP=0x03`)
/// and forwards the TCP stream to a local mock origin server.
async fn spawn_mock_socks5_proxy(
    origin_addr: SocketAddr,
    expected_auth: Option<(String, String)>,
) -> (
    SocketAddr,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen_hosts = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_bg = Arc::clone(&hits);
    let hosts_bg = Arc::clone(&seen_hosts);

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                break;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let auth_cfg = expected_auth.clone();
            let hosts = Arc::clone(&hosts_bg);
            tokio::spawn(async move {
                // 1) Greeting: VER, NMETHODS, METHODS...
                let mut hdr = [0u8; 2];
                if client.read_exact(&mut hdr).await.is_err() || hdr[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0u8; hdr[1] as usize];
                if client.read_exact(&mut methods).await.is_err() {
                    return;
                }
                if let Some((exp_u, exp_p)) = auth_cfg {
                    if !methods.contains(&0x02) {
                        let _ = client.write_all(&[0x05, 0xFF]).await;
                        return;
                    }
                    let _ = client.write_all(&[0x05, 0x02]).await;
                    // RFC 1929 subnegotiation: VER(1), ULEN, UNAME, PLEN, PASSWD
                    let mut v_ulen = [0u8; 2];
                    if client.read_exact(&mut v_ulen).await.is_err() || v_ulen[0] != 0x01 {
                        return;
                    }
                    let mut u_bytes = vec![0u8; v_ulen[1] as usize];
                    if client.read_exact(&mut u_bytes).await.is_err() {
                        return;
                    }
                    let mut plen = [0u8; 1];
                    if client.read_exact(&mut plen).await.is_err() {
                        return;
                    }
                    let mut p_bytes = vec![0u8; plen[0] as usize];
                    if client.read_exact(&mut p_bytes).await.is_err() {
                        return;
                    }
                    let ok = String::from_utf8_lossy(&u_bytes) == exp_u
                        && String::from_utf8_lossy(&p_bytes) == exp_p;
                    let _ = client
                        .write_all(&[0x01, if ok { 0x00 } else { 0x01 }])
                        .await;
                    if !ok {
                        return;
                    }
                } else {
                    let _ = client.write_all(&[0x05, 0x00]).await;
                }

                // 2) CONNECT request: VER, CMD, RSV, ATYP, DST.ADDR, DST.PORT
                let mut req_hdr = [0u8; 4];
                if client.read_exact(&mut req_hdr).await.is_err() || req_hdr[1] != 0x01 {
                    return;
                }
                let host_str = match req_hdr[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        if client.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        if client.read_exact(&mut len).await.is_err() {
                            return;
                        }
                        let mut dom = vec![0u8; len[0] as usize];
                        if client.read_exact(&mut dom).await.is_err() {
                            return;
                        }
                        String::from_utf8_lossy(&dom).to_string()
                    }
                    0x04 => {
                        let mut ip = [0u8; 16];
                        if client.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        std::net::Ipv6Addr::from(ip).to_string()
                    }
                    _ => return,
                };
                let mut port_bytes = [0u8; 2];
                if client.read_exact(&mut port_bytes).await.is_err() {
                    return;
                }
                hosts.lock().unwrap().push(host_str);

                let Ok(mut upstream) = TcpStream::connect(origin_addr).await else {
                    let _ = client
                        .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                };
                let _ = client
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    (addr, hits, seen_hosts, task)
}

#[tokio::test]
async fn proxy_direct_and_system_modes_respect_env_and_bypass_loopback() {
    let _env_lock = ENV_LOCK.lock().await;
    let _guard = EnvGuard::capture(&["HTTP_PROXY", "http_proxy", "NO_PROXY", "no_proxy"]);

    let (proxy_addr, proxy_hits, proxy_task) =
        spawn_mock_http_proxy(None, "via-system-proxy".into(), "text/plain").await;

    let loopback_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let loopback_addr = loopback_listener.local_addr().unwrap();
    let loopback_task = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = loopback_listener.accept().await.unwrap();
            let _ = read_http_request(&mut sock).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndirect",
                )
                .await;
        }
    });

    let proxy_url = format!("http://{proxy_addr}");
    std::env::set_var("HTTP_PROXY", &proxy_url);
    std::env::set_var("http_proxy", &proxy_url);
    std::env::remove_var("NO_PROXY");
    std::env::remove_var("no_proxy");

    // 1) System mode routes external host through HTTP_PROXY, but loopback bypasses proxy.
    let sys_client = HttpClient::new_with_proxy(
        Arc::new(AtomicBool::new(false)),
        &ProxyConfig {
            mode: ProxyMode::System,
            ..ProxyConfig::default()
        },
        None,
    )
    .unwrap();
    let ext = sys_client
        .get("http://example.folio.test/ping")
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(ext, "via-system-proxy");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    let local = sys_client
        .get(&format!("http://{loopback_addr}/health"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(local, "direct");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    // 2) Direct mode ignores HTTP_PROXY completely.
    let direct_client = HttpClient::new_with_proxy(
        Arc::new(AtomicBool::new(false)),
        &ProxyConfig {
            mode: ProxyMode::Direct,
            ..ProxyConfig::default()
        },
        None,
    )
    .unwrap();
    let local2 = direct_client
        .get(&format!("http://{loopback_addr}/health"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(local2, "direct");
    let ext_direct = direct_client
        .request(reqwest::Method::GET, "http://example.folio.test/ping")
        .unwrap()
        .timeout(Duration::from_secs(2))
        .send()
        .await;
    assert!(ext_direct.is_err());
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    loopback_task.await.unwrap();
    proxy_task.abort();
}

#[tokio::test]
async fn proxy_custom_http_with_auth_offline_lock_and_hot_reconfigure() {
    use base64::Engine;
    let auth_header = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("alice:s3cr3t")
    );
    let (proxy_addr, proxy_hits, proxy_task) =
        spawn_mock_http_proxy(Some(auth_header), "http-proxy-ok".into(), "text/plain").await;

    let loopback_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let loopback_addr = loopback_listener.local_addr().unwrap();
    let loopback_task = tokio::spawn(async move {
        let (mut sock, _) = loopback_listener.accept().await.unwrap();
        let _ = read_http_request(&mut sock).await;
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nlocal")
            .await;
    });

    let lock = Arc::new(AtomicBool::new(false));
    let client = HttpClient::new_with_proxy(
        Arc::clone(&lock),
        &ProxyConfig {
            mode: ProxyMode::Direct,
            ..ProxyConfig::default()
        },
        None,
    )
    .unwrap();

    // Hot-swap to Custom HTTP proxy with auth.
    let custom_cfg = ProxyConfig {
        mode: ProxyMode::Custom,
        protocol: ProxyProtocol::Http,
        host: "127.0.0.1".into(),
        port: proxy_addr.port(),
        username: Some("alice".into()),
    };
    client
        .set_proxy_config(&custom_cfg, Some("s3cr3t"))
        .unwrap();
    assert_eq!(client.proxy_config(), custom_cfg);

    let text = client
        .get("http://external.folio.test/v1/models")
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(text, "http-proxy-ok");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    // Loopback MUST bypass custom HTTP proxy.
    let local_text = client
        .get(&format!("http://{loopback_addr}/local"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(local_text, "local");
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    // Offline lock MUST block before contacting proxy.
    lock.store(true, Ordering::Release);
    let err = client
        .get("http://external.folio.test/blocked")
        .await
        .unwrap_err();
    assert!(matches!(err, HttpError::BlockedByOfflineLock { .. }));
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    loopback_task.await.unwrap();
    proxy_task.abort();
}

#[tokio::test]
async fn proxy_custom_socks5_with_auth_routes_llm_translate_and_model_download() {
    // Origin server serving 3 endpoints: LLM chat, Google Translate Free, and Model Hub file download.
    let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    let model_bytes = b"folio-mock-gguf-payload-0123456789".to_vec();
    let model_sha = sha256_hex(&model_bytes);
    let model_bytes_bg = model_bytes.clone();

    let origin_task = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut sock, _) = origin_listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await.unwrap();
            if req.target.starts_with("/v1/chat/completions") {
                let body = r#"{"model":"m","choices":[{"message":{"role":"assistant","content":"socks-llm-ok"}}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            } else if req.target.starts_with("/translate_a/single") {
                let body = r#"[[["你好世界","Hello world",null,null,1]],null,"en"]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            } else {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    model_bytes_bg.len()
                );
                sock.write_all(hdr.as_bytes()).await.unwrap();
                sock.write_all(&model_bytes_bg).await.unwrap();
            }
        }
    });

    let (socks_addr, socks_hits, seen_hosts, socks_task) =
        spawn_mock_socks5_proxy(origin_addr, Some(("bob".into(), "p@ss!".into()))).await;

    let socks_cfg = ProxyConfig {
        mode: ProxyMode::Custom,
        protocol: ProxyProtocol::Socks5,
        host: "127.0.0.1".into(),
        port: socks_addr.port(),
        username: Some("bob".into()),
    };
    let client =
        HttpClient::new_with_proxy(Arc::new(AtomicBool::new(false)), &socks_cfg, Some("p@ss!"))
            .unwrap();

    // 1) LLM request via SOCKS5
    let gw = build_llm_gateway_with_options(
        custom_local_profile(),
        None,
        LlmGatewayOptions {
            base_url_override: Some("http://llm.folio.test/v1".into()),
            ..LlmGatewayOptions::default()
        },
    );
    let llm_resp = gw
        .complete(
            ChatRequest::simple("m", vec![ChatMessage::text(ChatRole::User, "hi")]),
            &client,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(llm_resp.content, "socks-llm-ok");

    // 2) Google Translate Free via SOCKS5
    let gtrans =
        GoogleTranslateFreeClient::new(Some("http://translate.folio.test/translate_a/single"));
    let tr = gtrans
        .translate_text(
            &client,
            "Hello world",
            "auto",
            "zh-CN",
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(tr.translated_text, "你好世界");

    // 3) Model Hub verified download via SOCKS5
    let dl_dir = std::env::temp_dir().join(format!("folio_socks_dl_{}", uuid::Uuid::new_v4()));
    let dest = dl_dir.join("model.gguf");
    let outcome = download_verified_file_with_progress(
        &client,
        ModelSource::Huggingface,
        "http://hf.folio.test/model.gguf",
        &dest,
        Some(model_bytes.len() as u64),
        Some(&model_sha),
        CancellationToken::new(),
        |_, _| {},
    )
    .await
    .unwrap();
    assert_eq!(outcome.sha256, model_sha);
    assert_eq!(std::fs::read(&dest).unwrap(), model_bytes);
    let _ = std::fs::remove_dir_all(&dl_dir);

    assert_eq!(socks_hits.load(Ordering::SeqCst), 3);
    let hosts = seen_hosts.lock().unwrap().clone();
    assert!(hosts.contains(&"llm.folio.test".to_string()));
    assert!(hosts.contains(&"translate.folio.test".to_string()));
    assert!(hosts.contains(&"hf.folio.test".to_string()));

    origin_task.await.unwrap();
    socks_task.abort();
}

#[test]
fn proxy_validation_and_subprocess_env_redaction() {
    assert!(validate_proxy_config(&ProxyConfig::default()).is_ok());
    assert!(validate_proxy_config(&ProxyConfig {
        mode: ProxyMode::Custom,
        protocol: ProxyProtocol::Http,
        host: "".into(),
        port: 7890,
        username: None,
    })
    .is_err());
    assert!(validate_proxy_config(&ProxyConfig {
        mode: ProxyMode::Custom,
        protocol: ProxyProtocol::Socks5,
        host: "http://127.0.0.1".into(),
        port: 7890,
        username: None,
    })
    .is_err());
    assert!(validate_proxy_config(&ProxyConfig {
        mode: ProxyMode::Custom,
        protocol: ProxyProtocol::Socks5,
        host: "127.0.0.1".into(),
        port: 0,
        username: None,
    })
    .is_err());

    let direct_plan = proxy_subprocess_env(
        &ProxyConfig {
            mode: ProxyMode::Direct,
            ..ProxyConfig::default()
        },
        None,
    );
    assert!(direct_plan.vars_to_set.is_empty());
    assert!(direct_plan.vars_to_remove.contains(&"HTTP_PROXY"));

    let custom_plan = proxy_subprocess_env(
        &ProxyConfig {
            mode: ProxyMode::Custom,
            protocol: ProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            username: Some("user".into()),
        },
        Some("super-secret-pass"),
    );
    let dbg = format!("{custom_plan:?}");
    assert!(!dbg.contains("super-secret-pass"));
    assert!(custom_plan
        .vars_to_set
        .iter()
        .any(|(k, v)| k == "ALL_PROXY" && v.starts_with("socks5h://")));
}
