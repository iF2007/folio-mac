use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::db::DbHandle;
use crate::engine::rag::hybrid_retrieve;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const DEFAULT_MCP_BIND_ADDR: &str = "127.0.0.1:47120";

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

/// Reject any non-loopback bind address so the read-only MCP server never exposes
/// local library data on a LAN or public interface.
pub fn is_loopback_bind_addr(addr: &str) -> bool {
    let trimmed = addr.trim();
    trimmed.starts_with("127.0.0.1:") || trimmed.starts_with("[::1]:") || trimmed.starts_with("localhost:")
}

/// Read-only MCP tool catalog (zero write, secret, or settings tools).
pub fn mcp_tools_list() -> Vec<Value> {
    vec![
        json!({
            "name": "list_books",
            "description": "列出书库中的文档元数据（只读）",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "search_blocks",
            "description": "使用 FTS5/trigram 混合检索书库段落（只读）",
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
                    Ok(books) => jsonrpc_tool_text(id, serde_json::to_string(&books).unwrap_or_default()),
                    Err(e) => jsonrpc_error(id, -32603, &e.to_string()),
                },
                "search_blocks" => {
                    let Some(query) = args.get("query").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) else {
                        return jsonrpc_error(id, -32602, "缺少 query 参数。");
                    };
                    let book_id = args.get("book_id").and_then(|v| v.as_str()).map(str::to_string);
                    let top_k = args.get("top_k").and_then(|v| v.as_u64()).unwrap_or(6).clamp(1, 20) as usize;
                    match hybrid_retrieve(db, book_id, query, None, top_k).await {
                        Ok(hits) => jsonrpc_tool_text(id, serde_json::to_string(&hits).unwrap_or_default()),
                        Err(e) => jsonrpc_error(id, -32603, &e.to_string()),
                    }
                }
                "list_excerpts" => {
                    let book_id = args.get("book_id").and_then(|v| v.as_str()).map(str::to_string);
                    match db.list_excerpts(book_id).await {
                        Ok(items) => jsonrpc_tool_text(id, serde_json::to_string(&items).unwrap_or_default()),
                        Err(e) => jsonrpc_error(id, -32603, &e.to_string()),
                    }
                }
                _ => jsonrpc_error(id, -32601, "未知只读工具（写操作与凭据接口已禁用）。"),
            }
        }
        _ => jsonrpc_error(id, -32601, "不支持的 MCP 方法。"),
    }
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

    #[tokio::test]
    async fn mcp_defaults_off_rejects_non_loopback_and_blocks_writes() {
        let db = DbHandle::open_in_memory().unwrap();
        let mut cfg = McpServerConfig::default();
        assert!(!cfg.enabled);
        assert!(cfg.read_only);

        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let disabled_resp = handle_mcp_jsonrpc(&db, &cfg, &req).await;
        assert!(disabled_resp.get("error").is_some());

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
}
