use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

use crate::core::db::DbHandle;
use crate::engine::rag::hybrid_retrieve;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const DEFAULT_MCP_BIND_ADDR: &str = "127.0.0.1:47120";
const MAX_MCP_REQUEST_BYTES: usize = 256 * 1024;
const MCP_CONNECTION_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Disabled by default (plan Phase 5).
    pub enabled: bool,
    /// Strictly loopback (`127.0.0.1`).
    pub bind_addr: String,
    pub read_only: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: DEFAULT_MCP_BIND_ADDR.to_string(),
            read_only: true,
        }
    }
}

/// Reject any non-loopback or malformed bind address (e.g. `127.0.0.1:80@evil.com`)
/// so the read-only MCP server never exposes local library data off-host.
pub fn is_loopback_bind_addr(addr: &str) -> bool {
    let trimmed = addr.trim();
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return sock.ip().is_loopback();
    }
    if let Some(port_str) = trimmed
        .strip_prefix("localhost:")
        .or_else(|| trimmed.strip_prefix("LOCALHOST:"))
    {
        return !port_str.is_empty() && port_str.parse::<u16>().is_ok();
    }
    false
}

/// Read-only MCP tool catalog (zero write, secret, or settings tools).
pub fn mcp_tools_list() -> Vec<Value> {
    vec![
        json!({
            "name": "list_books",
            "description": "列出资源库中的文档元数据（只读）",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "search_blocks",
            "description": "使用 FTS5/trigram 混合检索资源库段落（只读）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "book_id": { "type": "string" },
                    "top_k": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_excerpts",
            "description": "列出已保存的摘录与坐标（只读）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "book_id": { "type": "string" }
                },
                "additionalProperties": false
            }
        }),
    ]
}

/// Handle a single JSON-RPC 2.0 MCP request strictly in read-only mode.
pub async fn handle_mcp_jsonrpc(db: &DbHandle, config: &McpServerConfig, request: &Value) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    if !config.enabled {
        return jsonrpc_error(id, -32001, "本机只读 MCP 服务未开启。");
    }
    if !is_loopback_bind_addr(&config.bind_addr) {
        return jsonrpc_error(id, -32002, "MCP 服务仅允许绑定回环地址 127.0.0.1。");
    }
    let method = request.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = request.get("params").unwrap_or(&Value::Null);

    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "folio-mac-mcp-readonly", "version": env!("CARGO_PKG_VERSION") }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": mcp_tools_list() }
        }),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            match name {
                "list_books" => match db.list_books().await {
                    Ok(books) => {
                        let sanitized: Vec<Value> = books
                            .into_iter()
                            .map(|b| {
                                json!({
                                    "id": b.id,
                                    "title": b.title,
                                    "authors_json": b.authors_json,
                                    "file_format": b.file_format,
                                    "page_count": b.page_count,
                                    "last_page_idx": b.last_page_idx,
                                    "parse_tier": b.parse_tier,
                                    "parse_mode": b.parse_mode,
                                    "engine_id": b.engine_id,
                                    "added_at": b.added_at,
                                    "updated_at": b.updated_at,
                                })
                            })
                            .collect();
                        jsonrpc_tool_text(id, serde_json::to_string(&sanitized).unwrap_or_default())
                    }
                    Err(e) => jsonrpc_error(id, -32603, &e.to_string()),
                },
                "search_blocks" => {
                    let Some(query) = args
                        .get("query")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                    else {
                        return jsonrpc_error(id, -32602, "缺少 query 参数。");
                    };
                    let book_id = args
                        .get("book_id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let top_k = args
                        .get("top_k")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(6)
                        .clamp(1, 20) as usize;
                    match hybrid_retrieve(db, book_id, query, None, top_k).await {
                        Ok(hits) => {
                            jsonrpc_tool_text(id, serde_json::to_string(&hits).unwrap_or_default())
                        }
                        Err(e) => jsonrpc_error(id, -32603, &e.to_string()),
                    }
                }
                "list_excerpts" => {
                    let book_id = args
                        .get("book_id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    match db.list_excerpts(book_id).await {
                        Ok(items) => {
                            jsonrpc_tool_text(id, serde_json::to_string(&items).unwrap_or_default())
                        }
                        Err(e) => jsonrpc_error(id, -32603, &e.to_string()),
                    }
                }
                _ => jsonrpc_error(id, -32601, "未知只读工具（写操作与凭据接口已禁用）。"),
            }
        }
        _ => jsonrpc_error(id, -32601, "不支持的 MCP 方法。"),
    }
}

/// Handle owning a running loopback-only MCP HTTP/JSON-RPC listener.
pub struct McpServerHandle {
    local_addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl McpServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = (&mut self.task).await;
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// Bind and run a minimal loopback-only HTTP/JSON-RPC server for read-only MCP calls.
/// Refuses to start if `config.enabled` is false or `config.bind_addr` is not loopback.
pub async fn start_mcp_http_server(
    db: DbHandle,
    config: McpServerConfig,
) -> Result<McpServerHandle, std::io::Error> {
    if !config.enabled {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "MCP 服务未开启",
        ));
    }
    if !is_loopback_bind_addr(&config.bind_addr) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "MCP 仅允许绑定回环地址",
        ));
    }
    let listener = TcpListener::bind(config.bind_addr.trim()).await?;
    let local_addr = listener.local_addr()?;
    if !local_addr.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "MCP 监听地址不是回环接口",
        ));
    }

    let (tx, mut rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = &mut rx => break,
                _ = clients.join_next(), if !clients.is_empty() => {},
                accepted = listener.accept() => {
                    let Ok((mut sock, _)) = accepted else { break };
                    let db = db.clone();
                    let cfg = config.clone();
                    clients.spawn(async move {
                        let _ = serve_single_mcp_http_with_timeout(
                            &mut sock,
                            &db,
                            &cfg,
                            MCP_CONNECTION_TIMEOUT,
                        )
                        .await;
                    });
                }
            }
        }
        drop(listener);
        clients.shutdown().await;
    });

    Ok(McpServerHandle {
        local_addr,
        shutdown: Some(tx),
        task,
    })
}

async fn serve_single_mcp_http_with_timeout(
    sock: &mut tokio::net::TcpStream,
    db: &DbHandle,
    config: &McpServerConfig,
    timeout: Duration,
) -> Result<(), std::io::Error> {
    match tokio::time::timeout(timeout, serve_single_mcp_http(sock, db, config)).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "MCP 单连接处理超时",
        )),
    }
}

async fn serve_single_mcp_http(
    sock: &mut tokio::net::TcpStream,
    db: &DbHandle,
    config: &McpServerConfig,
) -> Result<(), std::io::Error> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if buf.len() > 16 * 1024 {
            return write_http_json(
                sock,
                431,
                "Request Header Fields Too Large",
                &jsonrpc_error(Value::Null, -32600, "请求头过大"),
            )
            .await;
        }
        let n = sock.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    if !req_line.starts_with("POST ") {
        return write_http_json(
            sock,
            405,
            "Method Not Allowed",
            &jsonrpc_error(Value::Null, -32600, "仅支持 POST JSON-RPC。"),
        )
        .await;
    }

    let mut content_len = 0_usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<usize>().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("origin") {
                let origin = v.trim();
                let allowed = url::Url::parse(origin)
                    .ok()
                    .is_some_and(|u| crate::core::http::is_loopback_or_unix_url(&u));
                if !origin.is_empty() && !allowed {
                    return write_http_json(
                        sock,
                        403,
                        "Forbidden",
                        &jsonrpc_error(Value::Null, -32002, "拒绝非回环 Origin 请求。"),
                    )
                    .await;
                }
            }
        }
    }

    if content_len > MAX_MCP_REQUEST_BYTES {
        return write_http_json(
            sock,
            413,
            "Payload Too Large",
            &jsonrpc_error(Value::Null, -32600, "请求体超过上限。"),
        )
        .await;
    }

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let n = sock.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_MCP_REQUEST_BYTES {
            return write_http_json(
                sock,
                413,
                "Payload Too Large",
                &jsonrpc_error(Value::Null, -32600, "请求体超过上限。"),
            )
            .await;
        }
    }
    body.truncate(content_len);

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return write_http_json(
                sock,
                400,
                "Bad Request",
                &jsonrpc_error(Value::Null, -32700, "JSON 解析失败。"),
            )
            .await;
        }
    };
    let reply = handle_mcp_jsonrpc(db, config, &payload).await;
    write_http_json(sock, 200, "OK", &reply).await
}

async fn write_http_json(
    sock: &mut tokio::net::TcpStream,
    status: u16,
    reason: &str,
    value: &Value,
) -> Result<(), std::io::Error> {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(header.as_bytes()).await?;
    sock.write_all(&body).await
}

fn jsonrpc_tool_text(id: Value, text: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }]
        }
    })
}

fn jsonrpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::db::BookRecord;

    #[test]
    fn loopback_bind_addr_strictly_parses_socket_addr() {
        assert!(is_loopback_bind_addr("127.0.0.1:47120"));
        assert!(is_loopback_bind_addr("127.0.0.1:0"));
        assert!(is_loopback_bind_addr("[::1]:47120"));
        assert!(is_loopback_bind_addr("localhost:47120"));
        assert!(!is_loopback_bind_addr("127.0.0.1:80@evil.com"));
        assert!(!is_loopback_bind_addr("localhost:80@evil.com"));
        assert!(!is_loopback_bind_addr("0.0.0.0:47120"));
        assert!(!is_loopback_bind_addr("[::]:47120"));
        assert!(!is_loopback_bind_addr("127.0.0.1:99999"));
    }

    #[tokio::test]
    async fn mcp_defaults_off_rejects_non_loopback_and_blocks_writes() {
        let db = DbHandle::open_in_memory().unwrap();
        let mut cfg = McpServerConfig::default();
        assert!(!cfg.enabled);
        assert!(cfg.read_only);

        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let disabled_resp = handle_mcp_jsonrpc(&db, &cfg, &req).await;
        assert!(disabled_resp.get("error").is_some());
        assert!(start_mcp_http_server(db.clone(), cfg.clone())
            .await
            .is_err());

        cfg.enabled = true;
        cfg.bind_addr = "0.0.0.0:47120".into();
        let non_loopback = handle_mcp_jsonrpc(&db, &cfg, &req).await;
        assert!(non_loopback.get("error").is_some());

        cfg.bind_addr = DEFAULT_MCP_BIND_ADDR.into();
        let list_resp = handle_mcp_jsonrpc(&db, &cfg, &req).await;
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);

        let write_req = json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "delete_secret", "arguments": {} }
        });
        let write_resp = handle_mcp_jsonrpc(&db, &cfg, &write_req).await;
        assert_eq!(write_resp["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn mcp_http_server_serves_list_books_without_file_path() {
        let db = DbHandle::open_in_memory().unwrap();
        db.upsert_book(BookRecord {
            id: "bk_mcp".into(),
            title: "MCP Test".into(),
            authors_json: "[]".into(),
            file_path: "/Users/secret/private.pdf".into(),
            file_sha256: "c".repeat(64),
            file_format: "pdf".into(),
            page_count: 2,
            last_page_idx: 0,
            parse_tier: "high".into(),
            parse_mode: "auto".into(),
            engine_id: Some("mineru_local".into()),
            added_at: 1,
            updated_at: 2,
        })
        .await
        .unwrap();

        let cfg = McpServerConfig {
            enabled: true,
            bind_addr: "127.0.0.1:0".into(),
            read_only: true,
        };
        let handle = start_mcp_http_server(db, cfg).await.unwrap();
        let addr = handle.local_addr();
        assert!(addr.ip().is_loopback());

        let mut stalled = tokio::net::TcpStream::connect(addr).await.unwrap();
        stalled.write_all(b"POST / HTTP/1.1\r\n").await.unwrap();
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_books","arguments":{}}}"#;
        let req = format!(
            "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("MCP Test"));
        assert!(!resp.contains("/Users/secret/private.pdf"));
        assert!(!resp.contains("file_path"));
        handle.stop().await;
        let closed = tokio::time::timeout(Duration::from_secs(1), stalled.read(&mut [0]))
            .await
            .expect("MCP shutdown left an accepted connection running");
        assert_eq!(closed.unwrap(), 0);
        TcpListener::bind(addr).await.unwrap();
    }

    #[tokio::test]
    async fn mcp_single_connection_times_out_when_client_stalls() {
        let db = DbHandle::open_in_memory().unwrap();
        let cfg = McpServerConfig {
            enabled: true,
            bind_addr: "127.0.0.1:0".into(),
            read_only: true,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let _stalled_client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut server_sock, _) = listener.accept().await.unwrap();
        let err = serve_single_mcp_http_with_timeout(
            &mut server_sock,
            &db,
            &cfg,
            Duration::from_millis(80),
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
