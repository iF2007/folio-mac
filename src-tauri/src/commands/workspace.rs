use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use folio_core::{
    build_llm_gateway, hybrid_retrieve, provider_presets, tokenize_for_fts,
    translate_blocks_cached, unix_now_ms, validate_citations, BookRecord, ChatMessage,
    ChatRequest, ChatRole, CitationCandidate, ConversationRecord, DictionaryRecord,
    ExcerptRecord, MdxDictionary, MessageRecord, ParseSnapshotRecord, ParsedBlockRow,
    PdfPageInfo, PdfTocEntry, ProviderProfile, SnapshotMeta, ThinkingMode, TranslateBlockInput,
    TranslateBlockResult,
};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;

use super::{get_settings, AppState};

#[derive(Debug, Clone, Serialize)]
pub struct CompanionReply {
    pub conversation_id: String,
    pub message_id: String,
    pub content: String,
    pub reasoning_content: Option<String>,
    pub citations: Vec<CitationCandidate>,
    pub valid_refs: Vec<u32>,
    pub invalid_refs: Vec<u32>,
    pub model: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DictLookupHit {
    pub word: String,
    pub resolved_word: String,
    pub dict_name: String,
    pub html: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbeddingSpaceSummary {
    pub model_id: String,
    pub dim: u32,
    pub space_version: u32,
    pub count: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AskCompanionArgs {
    pub book_id: Option<String>,
    pub conversation_id: Option<String>,
    pub question: String,
    pub selected_text: Option<String>,
    pub image_base64: Option<String>,
    pub image_media_type: Option<String>,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub thinking_mode: Option<ThinkingMode>,
}

#[tauri::command]
pub fn get_native_pdf_available(state: State<'_, AppState>) -> bool {
    state.pdf_backend.is_available()
}

#[tauri::command]
pub async fn list_books(state: State<'_, AppState>) -> Result<Vec<BookRecord>, String> {
    state.db.list_books().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn import_book(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<BookRecord, String> {
    let src = PathBuf::from(&file_path);
    if !src.is_file() {
        return Err("未找到指定文档文件。".to_string());
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "pdf" && ext != "epub" {
        return Err(format!("不支持的文档格式：.{ext}（仅支持 PDF 与 EPUB）。"));
    }

    let bytes = tokio::fs::read(&src)
        .await
        .map_err(|e| format!("读取文档失败：{e}"))?;
    let file_sha256 = folio_core::sha256_hex(&bytes);
    let book_id = format!("bk_{}", &file_sha256[..16]);
    let dest_dir = state.asset_root.join(&book_id);
    tokio::fs::create_dir_all(&dest_dir)
        .await
        .map_err(|e| format!("创建书库目录失败：{e}"))?;
    let dest_file = dest_dir.join(format!("source.{ext}"));
    tokio::fs::write(&dest_file, &bytes)
        .await
        .map_err(|e| format!("写入书库文件失败：{e}"))?;

    let mut page_count = 0_u32;
    if ext == "pdf" && state.pdf_backend.is_available() {
        if let Ok(cnt) = state.pdf_backend.open_document(&book_id, &dest_file) {
            page_count = cnt;
        }
    }

    let title = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未命名文档")
        .to_string();
    let settings = get_settings(state.clone()).await?;
    let now = unix_now_ms();
    let record = BookRecord {
        id: book_id,
        title,
        authors_json: "[]".to_string(),
        file_path: format!("{}/{}/source.{ext}", state.asset_root.display(), format!("bk_{}", &file_sha256[..16])),
        file_sha256,
        file_format: ext,
        page_count,
        last_page_idx: 0,
        parse_tier: "flash".to_string(),
        parse_mode: format!("{:?}", settings.service_hub.default_parse_mode).to_lowercase(),
        engine_id: Some("mineru_local".to_string()),
        added_at: now,
        updated_at: now,
    };
    state
        .db
        .upsert_book(record.clone())
        .await
        .map_err(|e| e.to_string())?;
    Ok(record)
}

#[tauri::command]
pub async fn delete_book(state: State<'_, AppState>, book_id: String) -> Result<bool, String> {
    state.pdf_backend.close_document(&book_id);
    state.tile_cache.invalidate_doc(&book_id);
    let dir = state.asset_root.join(&book_id);
    if dir.is_dir() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    state
        .db
        .delete_book(book_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_book_progress(
    state: State<'_, AppState>,
    book_id: String,
    last_page_idx: u32,
) -> Result<(), String> {
    state
        .db
        .update_book_progress(book_id, last_page_idx)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_book_blocks(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: Option<u32>,
) -> Result<Vec<ParsedBlockRow>, String> {
    state
        .db
        .list_book_blocks(book_id, page_idx)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_page_snapshots(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<Vec<SnapshotMeta>, String> {
    state
        .db
        .list_page_snapshots_for_page(book_id, page_idx)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_snapshot_payload(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
    tier: String,
    engine_id: String,
) -> Result<Option<String>, String> {
    let snap: Option<ParseSnapshotRecord> = state
        .db
        .get_parse_snapshot(book_id, page_idx, tier, engine_id)
        .await
        .map_err(|e| e.to_string())?;
    Ok(snap.map(|s| String::from_utf8_lossy(&s.payload_json).into_owned()))
}

#[tauri::command]
pub async fn get_pdf_page_info(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<PdfPageInfo, String> {
    ensure_pdf_open(&state, &book_id).await?;
    state
        .pdf_backend
        .page_info(&book_id, page_idx)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_book_toc(
    state: State<'_, AppState>,
    book_id: String,
) -> Result<Vec<PdfTocEntry>, String> {
    if !state.pdf_backend.is_available() {
        return Ok(Vec::new());
    }
    ensure_pdf_open(&state, &book_id).await?;
    state
        .pdf_backend
        .extract_toc(&book_id)
        .map_err(|e| e.to_string())
}

async fn ensure_pdf_open(state: &State<'_, AppState>, book_id: &str) -> Result<(), String> {
    if state.pdf_backend.page_count(book_id).is_ok() {
        return Ok(());
    }
    let book = state
        .db
        .get_book(book_id.to_string())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该文档记录。".to_string())?;
    state
        .pdf_backend
        .open_document(book_id, Path::new(&book.file_path))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn index_page_blocks(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
    mut blocks: Vec<ParsedBlockRow>,
) -> Result<usize, String> {
    for b in &mut blocks {
        if b.tokenized_text.trim().is_empty() && !b.text.trim().is_empty() {
            b.tokenized_text = tokenize_for_fts(&b.text);
        }
    }
    let n = blocks.len();
    state
        .db
        .replace_page_blocks(book_id, page_idx, blocks)
        .await
        .map_err(|e| e.to_string())?;
    Ok(n)
}

// ---- LLM & Companion ----

async fn resolve_provider_and_key(
    state: &State<'_, AppState>,
    provider_id: &str,
) -> Result<(ProviderProfile, Option<String>, Option<String>), String> {
    let settings = get_settings(state.clone()).await?;
    let profile = provider_presets()
        .into_iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| format!("未知供应商：{provider_id}。"))?;
    let api_key = if let Some(ref kid) = profile.secret_key_id {
        state
            .secrets
            .get_key(kid)
            .await
            .map_err(|e| e.to_string())?
    } else {
        None
    };
    let base_override = settings
        .service_hub
        .provider_overrides
        .get(provider_id)
        .and_then(|o| o.base_url.clone());
    Ok((profile, api_key, base_override))
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<Vec<String>, String> {
    let (profile, api_key, base_override) = resolve_provider_and_key(&state, &provider_id).await?;
    let gw = build_llm_gateway(profile, api_key, base_override);
    gw.list_models(&state.http)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_conversations(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<Vec<ConversationRecord>, String> {
    state
        .db
        .list_conversations(book_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<MessageRecord>, String> {
    state
        .db
        .list_messages(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<bool, String> {
    state
        .db
        .delete_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_embedding_spaces(
    state: State<'_, AppState>,
) -> Result<Vec<EmbeddingSpaceSummary>, String> {
    let rows = state
        .db
        .list_embedding_spaces()
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(model_id, dim, space_version, count)| EmbeddingSpaceSummary {
            model_id,
            dim,
            space_version,
            count,
        })
        .collect())
}

#[tauri::command]
pub async fn ask_companion(
    state: State<'_, AppState>,
    args: AskCompanionArgs,
) -> Result<CompanionReply, String> {
    let settings = get_settings(state.clone()).await?;
    let chat_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == folio_core::CapabilityId::Chat);
    let provider_id = args
        .provider_id
        .or_else(|| chat_route.and_then(|r| r.provider_id.clone()))
        .unwrap_or_else(|| "omlx".to_string());
    let (profile, api_key, base_override) = resolve_provider_and_key(&state, &provider_id).await?;
    let model_id = args
        .model_id
        .or_else(|| chat_route.and_then(|r| r.model_id.clone()))
        .or_else(|| profile.default_models.first().cloned())
        .ok_or_else(|| "未选择可用模型，请前往「设置 → 服务与模型」配置。".to_string())?;

    let citations = hybrid_retrieve(
        &state.db,
        args.book_id.clone(),
        &args.question,
        None,
        6,
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut context_lines = Vec::new();
    for c in &citations {
        context_lines.push(format!("[{}] (第 {} 页) {}", c.ref_id, c.page_idx + 1, c.snippet));
    }
    let system_prompt = if context_lines.is_empty() {
        "你是学术阅读伴读助手。回答简明准确；当前未检索到相关原文片段，请明确说明。"
            .to_string()
    } else {
        format!(
            "你是学术阅读伴读助手。仅依据下列原文片段回答，并在句末使用 [n] 标注对应引用编号（禁止编造编号）：\n\n{}",
            context_lines.join("\n\n")
        )
    };

    let user_prompt = match args.selected_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(sel) => format!("选中原文：\n{sel}\n\n问题：{}", args.question),
        None => args.question.clone(),
    };
    let user_msg = match (args.image_base64, args.image_media_type) {
        (Some(img), Some(mt)) if !img.is_empty() => ChatMessage::user_with_image(user_prompt, mt, img),
        _ => ChatMessage::text(ChatRole::User, user_prompt),
    };

    let mut req = ChatRequest::simple(
        model_id.clone(),
        vec![ChatMessage::text(ChatRole::System, system_prompt), user_msg],
    );
    req.thinking = args.thinking_mode.unwrap_or(ThinkingMode::Default);
    if let Some(ov) = settings.service_hub.provider_overrides.get(&provider_id) {
        req.clear_thinking = ov.clear_thinking_enabled;
        req.provider_pin = ov.provider_pin.clone();
    }

    let gw = build_llm_gateway(profile, api_key, base_override);
    let resp = gw
        .complete(req, &state.http, CancellationToken::new())
        .await
        .map_err(|e| e.to_string())?;

    let allowed: HashSet<u32> = citations.iter().map(|c| c.ref_id).collect();
    let validated = if settings.service_hub.citation_validation_enabled {
        validate_citations(&resp.content, &allowed)
    } else {
        folio_core::CitationValidationResult {
            sanitized_text: resp.content.clone(),
            valid_refs: Vec::new(),
            invalid_refs: Vec::new(),
        }
    };

    let now = unix_now_ms();
    let conv_id = args
        .conversation_id
        .unwrap_or_else(|| format!("conv_{}", folio_core::new_uuid()));
    state
        .db
        .upsert_conversation(ConversationRecord {
            id: conv_id.clone(),
            book_id: args.book_id,
            title: args.question.chars().take(40).collect(),
            provider_id: Some(provider_id),
            model_id: Some(resp.model.clone()),
            created_at: now,
            updated_at: now,
        })
        .await
        .map_err(|e| e.to_string())?;

    let _ = state
        .db
        .insert_message(MessageRecord {
            id: format!("msg_{}", folio_core::new_uuid()),
            conversation_id: conv_id.clone(),
            role: "user".into(),
            content: args.question,
            reasoning_content: None,
            citations_json: "[]".into(),
            created_at: now,
        })
        .await;

    let reply_id = format!("msg_{}", folio_core::new_uuid());
    let citations_json = serde_json::to_string(&citations).unwrap_or_else(|_| "[]".into());
    let _ = state
        .db
        .insert_message(MessageRecord {
            id: reply_id.clone(),
            conversation_id: conv_id.clone(),
            role: "assistant".into(),
            content: validated.sanitized_text.clone(),
            reasoning_content: resp.reasoning_content.clone(),
            citations_json,
            created_at: now + 1,
        })
        .await;

    Ok(CompanionReply {
        conversation_id: conv_id,
        message_id: reply_id,
        content: validated.sanitized_text,
        reasoning_content: resp.reasoning_content,
        citations,
        valid_refs: validated.valid_refs,
        invalid_refs: validated.invalid_refs,
        model: resp.model,
    })
}

// ---- Translation ----

#[tauri::command]
pub async fn translate_blocks(
    state: State<'_, AppState>,
    book_id: Option<String>,
    blocks: Vec<TranslateBlockInput>,
    source_lang: String,
    target_lang: String,
    glossary_hash: Option<String>,
) -> Result<Vec<TranslateBlockResult>, String> {
    let settings = get_settings(state.clone()).await?;
    let tr_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == folio_core::CapabilityId::Translation);
    let chat_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == folio_core::CapabilityId::Chat);
    let effective = match tr_route.map(|r| r.target) {
        Some(folio_core::RouteTargetKind::FollowChat) | None => chat_route,
        _ => tr_route,
    };
    let provider_id = effective
        .and_then(|r| r.provider_id.clone())
        .unwrap_or_else(|| "omlx".to_string());
    let (profile, api_key, base_override) = resolve_provider_and_key(&state, &provider_id).await?;
    let model_id = effective
        .and_then(|r| r.model_id.clone())
        .or_else(|| profile.default_models.first().cloned())
        .ok_or_else(|| "未配置翻译模型，请前往「设置 → 服务与模型」设置。".to_string())?;
    let gw = build_llm_gateway(profile, api_key, base_override);

    translate_blocks_cached(
        &state.db,
        gw.as_ref(),
        &state.http,
        book_id.as_deref(),
        &model_id,
        &source_lang,
        &target_lang,
        glossary_hash.as_deref().unwrap_or(""),
        settings.service_hub.latex_shield_enabled,
        blocks,
        CancellationToken::new(),
    )
    .await
    .map_err(|e| e.to_string())
}

// ---- Excerpts ----

#[tauri::command]
pub async fn list_excerpts(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<Vec<ExcerptRecord>, String> {
    state
        .db
        .list_excerpts(book_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_excerpt(
    state: State<'_, AppState>,
    excerpt: ExcerptRecord,
) -> Result<ExcerptRecord, String> {
    let mut rec = excerpt;
    let now = unix_now_ms();
    if rec.id.is_empty() {
        rec.id = format!("exc_{}", folio_core::new_uuid());
        rec.created_at = now;
    }
    rec.updated_at = now;
    state
        .db
        .upsert_excerpt(rec.clone())
        .await
        .map_err(|e| e.to_string())?;
    Ok(rec)
}

#[tauri::command]
pub async fn delete_excerpt(
    state: State<'_, AppState>,
    excerpt_id: String,
) -> Result<bool, String> {
    state
        .db
        .delete_excerpt(excerpt_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn export_excerpts_markdown(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<String, String> {
    let items = state
        .db
        .list_excerpts(book_id)
        .await
        .map_err(|e| e.to_string())?;
    let mut out = String::from("# Folio 摘录导出\n\n");
    for exc in items {
        out.push_str(&format!("## 第 {} 页\n\n> {}\n\n", exc.page_idx + 1, exc.quote_text.trim().replace('\n', "\n> ")));
        if !exc.note_text.trim().is_empty() {
            out.push_str(&format!("{}\n\n", exc.note_text.trim()));
        }
        out.push_str("---\n\n");
    }
    Ok(out)
}

// ---- Dictionaries (.mdx) ----

#[tauri::command]
pub async fn list_dictionaries(
    state: State<'_, AppState>,
) -> Result<Vec<DictionaryRecord>, String> {
    state
        .db
        .list_dictionaries()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_dictionary(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<DictionaryRecord, String> {
    let p = PathBuf::from(&file_path);
    let dict = Arc::new(MdxDictionary::open(&p).map_err(|e| e.to_string())?);
    let rec = DictionaryRecord {
        id: format!("dict_{}", folio_core::new_uuid()),
        name: dict.title().to_string(),
        file_path: file_path.clone(),
        format_version: dict.format_version().to_string(),
        entry_count: dict.entry_count(),
        enabled: true,
        priority: 0,
        added_at: unix_now_ms(),
    };
    state
        .db
        .upsert_dictionary(rec.clone())
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(mut cache) = state.dict_cache.lock() {
        cache.insert(file_path, dict);
    }
    Ok(rec)
}

#[tauri::command]
pub async fn remove_dictionary(
    state: State<'_, AppState>,
    dict_id: String,
) -> Result<bool, String> {
    state
        .db
        .delete_dictionary(dict_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn lookup_word(
    state: State<'_, AppState>,
    word: String,
) -> Result<Option<DictLookupHit>, String> {
    let dicts = state
        .db
        .list_dictionaries()
        .await
        .map_err(|e| e.to_string())?;
    for d in dicts.into_iter().filter(|d| d.enabled) {
        let loaded = {
            let mut cache = state
                .dict_cache
                .lock()
                .map_err(|_| "词典缓存锁异常。".to_string())?;
            if let Some(hit) = cache.get(&d.file_path) {
                Arc::clone(hit)
            } else {
                let opened = Arc::new(MdxDictionary::open(Path::new(&d.file_path)).map_err(|e| e.to_string())?);
                cache.insert(d.file_path.clone(), Arc::clone(&opened));
                opened
            }
        };
        if let Some(entry) = loaded.lookup(&word).map_err(|e| e.to_string())? {
            return Ok(Some(DictLookupHit {
                word: entry.word,
                resolved_word: entry.resolved_word,
                dict_name: d.name,
                html: entry.html,
            }));
        }
    }
    Ok(None)
}
