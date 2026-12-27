use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use folio_core::{
    build_llm_gateway, compare_backends, enqueue_flash_then_refine, export_library_backup,
    extract_epub_chapters, handle_mcp_jsonrpc, hybrid_retrieve, parse_mineru_profile_stages,
    persist_parsed_document, provider_presets, repair_parsed_document_from_native,
    repair_parsed_document_ocr_text, restore_library_backup_staged, start_mcp_http_server,
    tokenize_for_fts, translate_blocks_cached, unix_now_ms, validate_citations, validate_doc_id,
    AppSettings, BackendBenchmarkReport, BackupManifest, BenchmarkComparison, BookRecord,
    CapabilityId, CapabilityRoute, ChatMessage, ChatRequest, ChatRole, CitationCandidate,
    ConversationRecord, DbHandle, DictionaryRecord, DocumentParser, EmbeddingSpace, ExcerptRecord,
    McpServerConfig, MdxDictionary, MessageRecord, MinerUV1Driver, OcrRequest, OverrideLlmGateway,
    ParseMode, ParseSnapshotRecord, ParseTier, ParsedBlockRow, PdfPageInfo, PdfTocEntry,
    ProviderKind, ProviderProfile, RouteTargetKind, SnapshotMeta, StageTiming, StreamEvent,
    StructuredDocApiDriver, StructuredOcrKind, ThinkingMode, TileRequest, TranslateBlockInput,
    TranslateBlockResult, VisionLlmOcrDriver,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{load_app_settings, AppState, MCP_CONFIG_DB_KEY, SETTINGS_DB_KEY};

const MAX_REPARSE_FILE_BYTES: u64 = 200 * 1024 * 1024; // 200 MiB cap for HTTP upload

fn is_embedding_model_id(model_id: &str) -> bool {
    model_id.to_ascii_lowercase().contains("embed")
}

fn is_auto_generation_candidate(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    !lower.trim().is_empty()
        && !lower.contains("embed")
        && !lower.contains("rerank")
        && !lower.contains("-ocr")
        && !lower.contains("ocr-")
}

fn resolve_generation_model_id(
    route_model: Option<String>,
    profile: &ProviderProfile,
) -> Option<String> {
    if let Some(model_id) = route_model.filter(|id| !id.trim().is_empty()) {
        return (!is_embedding_model_id(&model_id)).then_some(model_id);
    }
    profile
        .default_models
        .iter()
        .find(|id| is_auto_generation_candidate(id))
        .cloned()
}

fn pick_first_generation_model(models: &[String]) -> Option<String> {
    models
        .iter()
        .map(|id| id.trim())
        .find(|id| is_auto_generation_candidate(id))
        .map(str::to_string)
}

fn pick_fallback_cloud_provider(
    capability: CapabilityId,
    providers: &[ProviderProfile],
    configured_key_ids: &HashSet<String>,
    offline_lock: bool,
) -> Option<(ProviderProfile, String)> {
    if offline_lock {
        return None;
    }
    for profile in providers {
        if profile.kind != ProviderKind::Cloud || !profile.capabilities.contains(&capability) {
            continue;
        }
        if profile.requires_api_key {
            let key_id = profile.secret_key_id.as_deref().unwrap_or(&profile.id);
            if !configured_key_ids.contains(key_id) {
                continue;
            }
        }
        if let Some(model_id) = pick_first_generation_model(&profile.default_models) {
            return Some((profile.clone(), model_id));
        }
    }
    None
}

struct ResolvedGenerationTarget {
    provider_id: String,
    profile: ProviderProfile,
    api_key: Option<String>,
    base_override: Option<String>,
    model_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatReadinessStatus {
    pub configured: bool,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub has_cloud_key: bool,
}

async fn configured_cloud_key_ids(
    state: &AppState,
    providers: &[ProviderProfile],
) -> HashSet<String> {
    let key_ids: Vec<String> = providers
        .iter()
        .filter(|p| p.kind == ProviderKind::Cloud)
        .filter_map(|p| p.secret_key_id.clone())
        .collect();
    if key_ids.is_empty() {
        return HashSet::new();
    }
    match state.secrets.key_status(&key_ids).await {
        Ok(statuses) => statuses
            .into_iter()
            .filter(|s| s.configured)
            .map(|s| s.key_id)
            .collect(),
        Err(_) => HashSet::new(),
    }
}

async fn probe_local_generation_model(
    state: &AppState,
    settings: &AppSettings,
    profile: &ProviderProfile,
) -> Option<ResolvedGenerationTarget> {
    let api_key = if let Some(ref kid) = profile.secret_key_id {
        state.secrets.get_key(kid).await.ok().flatten()
    } else {
        None
    };
    let base_override = settings
        .service_hub
        .provider_overrides
        .get(&profile.id)
        .and_then(|o| o.base_url.clone());
    let gw = build_llm_gateway(profile.clone(), api_key.clone(), base_override.clone());
    let models = gw.list_models(&state.http).await.ok()?;
    let model_id = pick_first_generation_model(&models)?;
    Some(ResolvedGenerationTarget {
        provider_id: profile.id.clone(),
        profile: profile.clone(),
        api_key,
        base_override,
        model_id,
    })
}

#[allow(clippy::too_many_arguments)]
async fn resolve_generation_target(
    state: &AppState,
    settings: &AppSettings,
    capability: CapabilityId,
    effective_route: Option<&CapabilityRoute>,
    explicit_provider: Option<String>,
    explicit_model: Option<String>,
    probe_configured_local: bool,
) -> Result<Option<ResolvedGenerationTarget>, String> {
    let providers = provider_presets();
    let offline_locked = settings.service_hub.offline_lock || state.http.is_offline_locked();

    // Honor explicit caller overrides (still refusing embedding models).
    if explicit_provider.is_some() || explicit_model.is_some() {
        let provider_id = explicit_provider
            .or_else(|| effective_route.and_then(|r| r.provider_id.clone()))
            .unwrap_or_else(|| "omlx".to_string());
        let (profile, api_key, base_override) =
            resolve_provider_and_key(state, &provider_id).await?;
        let Some(model_id) = resolve_generation_model_id(
            explicit_model.or_else(|| effective_route.and_then(|r| r.model_id.clone())),
            &profile,
        ) else {
            return Ok(None);
        };
        return Ok(Some(ResolvedGenerationTarget {
            provider_id,
            profile,
            api_key,
            base_override,
            model_id,
        }));
    }

    // Respect explicitly disabled route.
    if let Some(route) = effective_route {
        if !route.enabled || route.target == RouteTargetKind::Disabled {
            return Ok(None);
        }
    }

    let configured_provider_id = effective_route
        .and_then(|r| r.provider_id.clone())
        .unwrap_or_else(|| "omlx".to_string());
    let configured_model = effective_route
        .and_then(|r| r.model_id.clone())
        .filter(|id| !id.trim().is_empty());

    // Refuse an explicitly configured embedding model.
    if configured_model
        .as_deref()
        .is_some_and(is_embedding_model_id)
    {
        return Ok(None);
    }

    if let Ok((profile, api_key, base_override)) =
        resolve_provider_and_key(state, &configured_provider_id).await
    {
        if let Some(model_id) = configured_model {
            if profile.kind == ProviderKind::Cloud {
                if offline_locked || (profile.requires_api_key && api_key.is_none()) {
                    return Ok(None);
                }
            } else if probe_configured_local {
                let gw = build_llm_gateway(profile.clone(), api_key.clone(), base_override.clone());
                if gw.list_models(&state.http).await.is_err() {
                    return Ok(None);
                }
            }
            return Ok(Some(ResolvedGenerationTarget {
                provider_id: configured_provider_id,
                profile,
                api_key,
                base_override,
                model_id,
            }));
        }

        // Route has no explicit model_id: prefer a non-embedding default on the configured
        // provider when usable (e.g. cloud provider with key, or llama_cpp/mlx_lm).
        if let Some(model_id) = resolve_generation_model_id(None, &profile) {
            let cloud_ready = profile.kind == ProviderKind::Cloud
                && !offline_locked
                && (!profile.requires_api_key || api_key.is_some());
            if profile.kind == ProviderKind::Local || cloud_ready {
                if profile.kind == ProviderKind::Cloud || !probe_configured_local {
                    return Ok(Some(ResolvedGenerationTarget {
                        provider_id: configured_provider_id,
                        profile,
                        api_key,
                        base_override,
                        model_id,
                    }));
                }
                let gw = build_llm_gateway(profile.clone(), api_key.clone(), base_override.clone());
                if gw.list_models(&state.http).await.is_ok() {
                    return Ok(Some(ResolvedGenerationTarget {
                        provider_id: configured_provider_id,
                        profile,
                        api_key,
                        base_override,
                        model_id,
                    }));
                }
            }
        }

        // 1. If the configured local provider is listening and serves a generation model, use it.
        if profile.kind == ProviderKind::Local && profile.capabilities.contains(&capability) {
            if let Some(live) = probe_local_generation_model(state, settings, &profile).await {
                return Ok(Some(live));
            }
        }
    }

    // 2. If not offline-locked and the user saved a cloud key, route to that cloud provider.
    if !offline_locked {
        let configured_keys = configured_cloud_key_ids(state, &providers).await;
        if let Some((profile, model_id)) =
            pick_fallback_cloud_provider(capability, &providers, &configured_keys, false)
        {
            let api_key = if let Some(ref kid) = profile.secret_key_id {
                state.secrets.get_key(kid).await.ok().flatten()
            } else {
                None
            };
            let base_override = settings
                .service_hub
                .provider_overrides
                .get(&profile.id)
                .and_then(|o| o.base_url.clone());
            return Ok(Some(ResolvedGenerationTarget {
                provider_id: profile.id.clone(),
                profile,
                api_key,
                base_override,
                model_id,
            }));
        }
    }

    // 3. Otherwise probe other local generation runtimes that are actually listening.
    for candidate_id in ["omlx", "ollama", "llama_cpp", "mlx_lm", "custom_local"] {
        if candidate_id == configured_provider_id {
            continue;
        }
        let Some(profile) = providers
            .iter()
            .find(|p| p.id == candidate_id && p.kind == ProviderKind::Local)
        else {
            continue;
        };
        if !profile.capabilities.contains(&capability) {
            continue;
        }
        if let Some(live) = probe_local_generation_model(state, settings, profile).await {
            return Ok(Some(live));
        }
    }

    Ok(None)
}

#[tauri::command]
pub async fn check_chat_readiness(
    state: State<'_, AppState>,
) -> Result<ChatReadinessStatus, String> {
    let settings = load_app_settings(&state).await?;
    let providers = provider_presets();
    let has_cloud_key = !configured_cloud_key_ids(&state, &providers)
        .await
        .is_empty();
    let chat_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Chat);
    let target = resolve_generation_target(
        &state,
        &settings,
        CapabilityId::Chat,
        chat_route,
        None,
        None,
        true,
    )
    .await?;
    Ok(match target {
        Some(resolved) => ChatReadinessStatus {
            configured: true,
            provider_id: Some(resolved.provider_id),
            model_id: Some(resolved.model_id),
            has_cloud_key,
        },
        None => ChatReadinessStatus {
            configured: false,
            provider_id: None,
            model_id: None,
            has_cloud_key,
        },
    })
}

fn localize_model_runtime_error(provider_id: &str, err: impl std::fmt::Display) -> String {
    let message = err.to_string();
    let unreachable = message.contains("error sending request")
        || message.contains("Connection refused")
        || message.contains("tcp connect")
        || message.contains("dns error");
    if unreachable {
        format!(
            "本地模型服务 {provider_id} 未启动或不可达。请前往「设置 → 服务与模型」启动该引擎，或改用已保存密钥的云端供应商。"
        )
    } else {
        message
    }
}

async fn read_source_bytes(state: &AppState, path: &str) -> Result<Arc<Vec<u8>>, String> {
    let path_buf = PathBuf::from(path);
    let meta = tokio::fs::metadata(&path_buf)
        .await
        .map_err(|e| format!("读取原文文件失败：{e}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    {
        let cache = state.source_bytes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref() {
            if cached.path == path_buf && cached.mtime_secs == mtime && cached.len == meta.len() {
                return Ok(Arc::clone(&cached.bytes));
            }
        }
    }
    let bytes = Arc::new(
        tokio::fs::read(&path_buf)
            .await
            .map_err(|e| format!("读取原文文件失败：{e}"))?,
    );
    *state.source_bytes.lock().unwrap_or_else(|e| e.into_inner()) = Some(super::SourceBytesCache {
        path: path_buf,
        mtime_secs: mtime,
        len: meta.len(),
        bytes: Arc::clone(&bytes),
    });
    Ok(bytes)
}

pub fn is_supported_import_ext(ext: &str) -> bool {
    matches!(ext, "pdf" | "epub" | "png" | "jpg" | "jpeg" | "webp")
}

pub fn is_image_format(fmt: &str) -> bool {
    matches!(fmt, "png" | "jpg" | "jpeg" | "webp")
}

fn parsed_has_searchable_text(doc: &folio_core::ParsedDocument) -> bool {
    doc.pages.iter().any(|page| {
        page.blocks.iter().any(|block| {
            block
                .text
                .chars()
                .filter(|ch| ch.is_alphanumeric())
                .take(8)
                .count()
                >= 8
        })
    })
}

fn tier_fallback_chain(requested: ParseTier) -> Vec<ParseTier> {
    match requested {
        ParseTier::Xhigh => vec![
            ParseTier::Xhigh,
            ParseTier::High,
            ParseTier::Medium,
            ParseTier::Flash,
        ],
        ParseTier::High => vec![ParseTier::High, ParseTier::Medium, ParseTier::Flash],
        ParseTier::Medium => vec![ParseTier::Medium, ParseTier::Flash],
        ParseTier::Flash => vec![ParseTier::Flash],
    }
}

fn tier_is_advertised(tier: ParseTier, advertised: &[String]) -> bool {
    advertised.is_empty()
        || advertised
            .iter()
            .any(|item| item == tier.mineru_tier() || item == tier.as_str())
}

fn mineru_error_unavailable(err: &str) -> bool {
    err.to_ascii_lowercase().contains("not available")
}

fn mineru_error_broken_pipe(err: &str) -> bool {
    err.to_ascii_lowercase().contains("broken pipe")
}

async fn restart_local_mineru(state: &AppState) -> Result<(), String> {
    let mut mgr = state.mineru.lock().await;
    mgr.stop().await;
    mgr.start().map_err(|e| format!("MinerU 启动失败：{e}"))?;
    mgr.wait_ready(&state.http, std::time::Duration::from_secs(90))
        .await
        .map_err(|e| format!("MinerU 健康检查未通过：{e}"))?;
    Ok(())
}

async fn parse_mineru_best_available(
    state: &AppState,
    drv: &MinerUV1Driver,
    req: OcrRequest,
    local: bool,
) -> Result<
    (
        folio_core::ParsedDocument,
        folio_core::ExtractedMinerUZip,
        ParseTier,
    ),
    String,
> {
    let advertised = if local {
        let mgr = state.mineru.lock().await;
        mgr.list_tiers(&state.http).await
    } else {
        Vec::new()
    };
    let mut chain: Vec<ParseTier> = tier_fallback_chain(req.tier)
        .into_iter()
        .filter(|tier| tier_is_advertised(*tier, &advertised))
        .collect();
    if chain.is_empty() {
        chain.push(ParseTier::Flash);
    }

    let mut last_error = None;
    for tier in chain {
        let mut attempt = req.clone();
        attempt.tier = tier;
        let mut result = drv
            .parse_with_assets(attempt.clone(), &state.http, CancellationToken::new())
            .await;
        if local
            && result
                .as_ref()
                .err()
                .is_some_and(|err| mineru_error_broken_pipe(&err.to_string()))
        {
            restart_local_mineru(state).await?;
            result = drv
                .parse_with_assets(attempt, &state.http, CancellationToken::new())
                .await;
        }
        match result {
            Ok((doc, extracted))
                if tier == ParseTier::Flash || parsed_has_searchable_text(&doc) =>
            {
                return Ok((doc, extracted, tier));
            }
            Ok(_) => {
                last_error = Some(format!("MinerU {} 档没有返回可检索文本。", tier.as_str()));
            }
            Err(err) if mineru_error_unavailable(&err.to_string()) => {
                last_error = Some(err.to_string());
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Err(last_error.unwrap_or_else(|| "MinerU 解析失败。".to_string()))
}

pub fn mime_for_book_format(fmt: &str) -> String {
    match fmt {
        "pdf" => "application/pdf".to_string(),
        "png" => "image/png".to_string(),
        "jpg" | "jpeg" => "image/jpeg".to_string(),
        "webp" => "image/webp".to_string(),
        "epub" => "application/epub+zip".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EpubChapterPayload {
    pub index: u32,
    pub title: String,
    pub html: String,
    pub text: String,
    pub page_count: u32,
}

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
pub struct CompanionStreamEventPayload {
    pub conversation_id: String,
    pub kind: String,
    pub text: Option<String>,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReparsePageResult {
    pub blocks: Vec<ParsedBlockRow>,
    pub snapshots: Vec<SnapshotMeta>,
    pub engine_id: String,
    pub tier: ParseTier,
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
    let db = state.db_handle().await?;
    db.list_books().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn import_book(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<BookRecord, String> {
    let db = state.db_handle().await?;
    let src = PathBuf::from(&file_path);
    if !src.is_file() {
        return Err("未找到指定文档文件。".to_string());
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !is_supported_import_ext(&ext) {
        return Err(format!(
            "不支持的文档格式：.{ext}（支持 PDF、EPUB、PNG、JPG、WEBP）。"
        ));
    }

    // Stream-hash in 64 KiB chunks so huge PDFs never load wholly into RAM.
    let src_for_hash = src.clone();
    let file_sha256 =
        tokio::task::spawn_blocking(move || folio_core::sha256_file_hex(&src_for_hash))
            .await
            .map_err(|e| format!("哈希任务失败：{e}"))?
            .map_err(|e| format!("读取文档失败：{e}"))?;
    let book_id = format!("bk_{}", &file_sha256[..16]);
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let dest_dir = state.asset_root.join(&book_id);
    tokio::fs::create_dir_all(&dest_dir)
        .await
        .map_err(|e| format!("创建书库目录失败：{e}"))?;
    let dest_file = dest_dir.join(format!("source.{ext}"));
    let same_file = matches!(
        (std::fs::canonicalize(&src), std::fs::canonicalize(&dest_file)),
        (Ok(a), Ok(b)) if a == b
    );
    if !same_file {
        tokio::fs::copy(&src, &dest_file)
            .await
            .map_err(|e| format!("复制书库文件失败：{e}"))?;
    }

    let mut page_count = 0_u32;
    if ext == "pdf" && state.pdf_backend.is_available() {
        if let Ok(cnt) = state.pdf_backend.open_document(&book_id, &dest_file) {
            page_count = cnt;
        }
    } else if is_image_format(&ext) {
        page_count = 1;
    }

    let title = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未命名文档")
        .to_string();
    let settings = load_app_settings(&state).await?;
    let ocr_provider = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Ocr)
        .and_then(|r| r.provider_id.clone())
        .unwrap_or_else(|| "mineru_local".to_string());
    let now = unix_now_ms();
    let existing = db
        .get_book(book_id.clone())
        .await
        .map_err(|e| e.to_string())?;
    let record = BookRecord {
        id: book_id.clone(),
        title,
        authors_json: existing
            .as_ref()
            .map(|b| b.authors_json.clone())
            .unwrap_or_else(|| "[]".to_string()),
        file_path: dest_file.to_string_lossy().into_owned(),
        file_sha256,
        file_format: ext.clone(),
        page_count,
        last_page_idx: existing.as_ref().map(|b| b.last_page_idx).unwrap_or(0),
        parse_tier: existing
            .as_ref()
            .map(|b| b.parse_tier.clone())
            .unwrap_or_else(|| "flash".to_string()),
        parse_mode: existing
            .as_ref()
            .map(|b| b.parse_mode.clone())
            .unwrap_or_else(|| {
                format!("{:?}", settings.service_hub.default_parse_mode).to_lowercase()
            }),
        engine_id: existing
            .as_ref()
            .and_then(|b| b.engine_id.clone())
            .or(Some(ocr_provider.clone())),
        added_at: existing.as_ref().map(|b| b.added_at).unwrap_or(now),
        updated_at: now,
    };
    db.upsert_book(record.clone())
        .await
        .map_err(|e| e.to_string())?;
    state
        .book_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(book_id.clone(), dest_file.clone());

    if ext == "epub" {
        let indexed = ensure_epub_indexed(&state, &record).await?;
        return Ok(indexed);
    }

    if ext == "pdf" || is_image_format(&ext) {
        let pages = record.page_count.max(1);
        let visible = [record.last_page_idx.min(pages.saturating_sub(1))];
        enqueue_flash_then_refine(
            &state.scheduler,
            &book_id,
            pages,
            &visible,
            settings.service_hub.default_parse_tier,
            &ocr_provider,
        );
    }

    Ok(record)
}

#[tauri::command]
pub async fn delete_book(state: State<'_, AppState>, book_id: String) -> Result<bool, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    state.scheduler.cancel_book(&book_id);
    state.pdf_backend.close_document(&book_id);
    state.tile_cache.invalidate_doc(&book_id);
    state
        .book_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&book_id);
    let dir = state.asset_root.join(&book_id);
    if dir.is_dir() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    db.delete_book(book_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_book_progress(
    state: State<'_, AppState>,
    book_id: String,
    last_page_idx: u32,
) -> Result<(), String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    db.update_book_progress(book_id, last_page_idx)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_book_blocks(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: Option<u32>,
) -> Result<Vec<ParsedBlockRow>, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    db.list_book_blocks(book_id, page_idx)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_page_snapshots(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<Vec<SnapshotMeta>, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    db.list_page_snapshots_for_page(book_id, page_idx)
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
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    let snap: Option<ParseSnapshotRecord> = db
        .get_parse_snapshot(book_id, page_idx, tier, engine_id)
        .await
        .map_err(|e| e.to_string())?;
    Ok(snap.map(|s| String::from_utf8_lossy(&s.payload_json).into_owned()))
}

fn validate_safe_rel_image_path(rel: &str) -> Option<PathBuf> {
    let norm = rel.strip_prefix("./").unwrap_or(rel);
    if !norm.starts_with("images/") || norm.contains('\\') || norm.contains('\0') {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(norm).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            _ => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

async fn persist_extracted_images(
    asset_root: &Path,
    book_id: &str,
    images: &HashMap<String, Vec<u8>>,
) -> Result<(), String> {
    let book_dir = asset_root.join(book_id);
    for (rel_name, bytes) in images {
        let Some(safe_rel) = validate_safe_rel_image_path(rel_name) else {
            tracing::warn!(book_id, path = %rel_name, "跳过非法 MinerU ZIP 图片路径");
            continue;
        };
        let target = book_dir.join(safe_rel);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建图片切片目录失败：{e}"))?;
        }
        tokio::fs::write(&target, bytes)
            .await
            .map_err(|e| format!("写入图片切片失败：{e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn reparse_page(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
    tier: ParseTier,
    parse_mode: Option<ParseMode>,
    provider_id: Option<String>,
) -> Result<ReparsePageResult, String> {
    reparse_page_inner(&state, book_id, page_idx, tier, parse_mode, provider_id).await
}

pub async fn reparse_page_inner(
    state: &AppState,
    book_id: String,
    page_idx: u32,
    tier: ParseTier,
    parse_mode: Option<ParseMode>,
    provider_id: Option<String>,
) -> Result<ReparsePageResult, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    let book = db
        .get_book(book_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该文档记录。".to_string())?;
    if book.file_format == "epub" {
        return Err("EPUB 使用本地章节抽取，无需页级 OCR 重排。".to_string());
    }
    let settings = load_app_settings(state).await?;
    let ocr_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Ocr);
    let chosen_provider = provider_id
        .or_else(|| ocr_route.and_then(|r| r.provider_id.clone()))
        .unwrap_or_else(|| "mineru_local".to_string());
    let (profile, api_key, base_override) =
        resolve_provider_and_key(state, &chosen_provider).await?;

    let meta = tokio::fs::metadata(&book.file_path)
        .await
        .map_err(|e| format!("读取原文元数据失败：{e}"))?;
    if meta.len() > MAX_REPARSE_FILE_BYTES {
        return Err("文档体积超过 200 MiB 上传上限，请先拆分或使用本地页级渲染。".to_string());
    }

    let mode = parse_mode.unwrap_or(settings.service_hub.default_parse_mode);
    let model_override = ocr_route
        .and_then(|r| r.model_id.clone())
        .or_else(|| profile.default_models.first().cloned());
    let base_url = base_override
        .clone()
        .unwrap_or_else(|| profile.base_url.clone());

    if chosen_provider == "mineru_local" {
        let mut mgr = state.mineru.lock().await;
        if !mgr.is_running() {
            mgr.start().map_err(|e| {
                let msg = e.to_string();
                if msg.contains("No such file")
                    || msg.contains("not found")
                    || msg.contains("os error 2")
                {
                    "未找到 mineru-api。请先安装 MinerU 4.5.6，并确认 mineru-api 在 PATH 中。"
                        .to_string()
                } else {
                    format!("MinerU 启动失败：{msg}")
                }
            })?;
            mgr.wait_ready(&state.http, std::time::Duration::from_secs(90))
                .await
                .map_err(|e| format!("MinerU 健康检查未通过：{e}"))?;
        }
    }

    let (mut parsed, raw_snapshot_bytes) = match chosen_provider.as_str() {
        "mineru_local" | "mineru_cloud" => {
            let file_bytes = read_source_bytes(state, &book.file_path).await?;
            let req = OcrRequest {
                doc_id: book_id.clone(),
                file_name: format!("source.{}", book.file_format),
                file_bytes,
                mime_type: mime_for_book_format(&book.file_format),
                tier,
                parse_mode: mode,
                page_range: if book.file_format == "pdf" {
                    Some(format!("{}", page_idx + 1))
                } else {
                    None
                },
                dpi: Some(settings.service_hub.memory_budget.pdf_render_dpi),
                model_override: ocr_route.and_then(|r| r.model_id.clone()),
                version_override: None,
            };
            let drv = if chosen_provider == "mineru_cloud" {
                let key = api_key.ok_or_else(|| "未配置 MinerU 云端 API Key。".to_string())?;
                let mut d = MinerUV1Driver::cloud(key);
                if let Some(ov) = base_override.filter(|s| !s.trim().is_empty()) {
                    d.base_url = ov.trim_end_matches('/').to_string();
                }
                d
            } else {
                MinerUV1Driver::local(base_url, api_key)
            };
            let (doc, extracted, used_tier) =
                parse_mineru_best_available(state, &drv, req, chosen_provider == "mineru_local")
                    .await?;
            persist_extracted_images(&state.asset_root, &book_id, &extracted.images).await?;
            let mut doc = doc;
            doc.tier = used_tier;
            (doc, extracted.middle_json)
        }
        "paddleocr_vl" | "textin" | "llamaparse" | "mistral_ocr" | "reducto"
        | "azure_doc_intel" => {
            let file_bytes = read_source_bytes(state, &book.file_path).await?;
            let req = OcrRequest {
                doc_id: book_id.clone(),
                file_name: format!("source.{}", book.file_format),
                file_bytes,
                mime_type: mime_for_book_format(&book.file_format),
                tier,
                parse_mode: mode,
                page_range: if book.file_format == "pdf" {
                    Some(format!("{}", page_idx + 1))
                } else {
                    None
                },
                dpi: Some(settings.service_hub.memory_budget.pdf_render_dpi),
                model_override: ocr_route.and_then(|r| r.model_id.clone()),
                version_override: None,
            };
            let kind = match chosen_provider.as_str() {
                "paddleocr_vl" => StructuredOcrKind::PaddleOcrVl,
                "textin" => StructuredOcrKind::TextInXParse,
                "llamaparse" => StructuredOcrKind::LlamaParseV2,
                "mistral_ocr" => StructuredOcrKind::MistralOcr41,
                "reducto" => StructuredOcrKind::Reducto,
                _ => StructuredOcrKind::AzureDocIntelV4,
            };
            let app_id = if kind == StructuredOcrKind::TextInXParse {
                state.secrets.get_key("textin_app_id").await.ok().flatten()
            } else {
                None
            };
            let drv = StructuredDocApiDriver::new(kind, base_url, api_key, app_id);
            let doc = drv
                .parse(req, &state.http, CancellationToken::new())
                .await
                .map_err(|e| e.to_string())?;
            let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
            (doc, raw)
        }
        _ if profile.capabilities.contains(&CapabilityId::VisionQa)
            || profile.capabilities.contains(&CapabilityId::Ocr) =>
        {
            let model = model_override
                .ok_or_else(|| format!("供应商 {chosen_provider} 未配置视觉 OCR 模型 ID。"))?;
            let (img_bytes, file_name, mime) = if book.file_format == "pdf" {
                if !state.pdf_backend.is_available() {
                    return Err(
                        "使用视觉 LLM 进行页级 PDF 解析需要原生 PDF 渲染桥接（macOS）。"
                            .to_string(),
                    );
                }
                ensure_pdf_open(state, &book_id).await?;
                let tile = state
                    .pdf_backend
                    .render_tile(&TileRequest::full_page(
                        book_id.clone(),
                        page_idx,
                        2.0,
                        false,
                    ))
                    .map_err(|e| format!("渲染 PDF 页面失败：{e}"))?;
                (
                    Arc::new(tile.png_bytes),
                    format!("page_{page_idx}.png"),
                    "image/png".to_string(),
                )
            } else {
                let bytes = read_source_bytes(state, &book.file_path).await?;
                (
                    bytes,
                    format!("source.{}", book.file_format),
                    mime_for_book_format(&book.file_format),
                )
            };
            let gw = build_llm_gateway(profile, api_key, base_override);
            let drv = VisionLlmOcrDriver::new(gw, model, chosen_provider.clone());
            let req = OcrRequest {
                doc_id: book_id.clone(),
                file_name,
                file_bytes: img_bytes,
                mime_type: mime,
                tier,
                parse_mode: ParseMode::Ocr,
                page_range: if book.file_format == "pdf" {
                    Some(format!("{}", page_idx + 1))
                } else {
                    None
                },
                dpi: Some(settings.service_hub.memory_budget.pdf_render_dpi),
                model_override: None,
                version_override: None,
            };
            let doc = drv
                .parse(req, &state.http, CancellationToken::new())
                .await
                .map_err(|e| e.to_string())?;
            let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
            (doc, raw)
        }
        _ => {
            return Err(format!(
                "暂不支持直接使用 {chosen_provider} 作为页级 PDF 解析引擎。"
            ));
        }
    };

    // Align single-page extraction results to the requested `page_idx` so snapshots
    // and blocks always index under the actual page (not 0 or `u32::MAX`).
    if parsed.pages.len() == 1 {
        let p = &mut parsed.pages[0];
        p.page_idx = page_idx;
        for blk in &mut p.blocks {
            blk.page_idx = page_idx;
        }
    }
    // Keep the tier that actually produced this page. A requested high/xhigh
    // run may have fallen back to medium or flash on this host.
    if book.file_format == "pdf"
        && state.pdf_backend.is_available()
        && ensure_pdf_open(state, &book_id).await.is_ok()
    {
        let mut native_by_page = HashMap::new();
        for page in &parsed.pages {
            if let Ok(lines) = state
                .pdf_backend
                .extract_line_rects(&book_id, page.page_idx)
            {
                let native = lines
                    .into_iter()
                    .map(|line| line.text)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !native.trim().is_empty() {
                    native_by_page.insert(page.page_idx, native);
                }
            }
        }
        if !native_by_page.is_empty() {
            repair_parsed_document_from_native(&mut parsed, &native_by_page);
        }
    }
    repair_parsed_document_ocr_text(&mut parsed);

    persist_parsed_document(&db, &parsed, &raw_snapshot_bytes)
        .await
        .map_err(|e| e.to_string())?;

    let rows = db
        .list_book_blocks(book_id.clone(), Some(page_idx))
        .await
        .map_err(|e| e.to_string())?;

    let tier_str = parsed.tier.as_str().to_string();
    let mode_str = format!("{mode:?}").to_lowercase();
    let _ = db
        .update_book_parse_meta(
            book_id.clone(),
            tier_str,
            mode_str,
            Some(chosen_provider.clone()),
            None,
        )
        .await;

    let snapshots = db
        .list_page_snapshots_for_page(book_id, page_idx)
        .await
        .map_err(|e| e.to_string())?;

    Ok(ReparsePageResult {
        blocks: rows,
        snapshots,
        engine_id: chosen_provider,
        tier: parsed.tier,
    })
}

#[tauri::command]
pub async fn get_pdf_page_info(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<PdfPageInfo, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    ensure_pdf_open(&state, &book_id).await?;
    state
        .pdf_backend
        .page_info(&book_id, page_idx)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_book_native_blocks(
    state: State<'_, AppState>,
    book_id: String,
) -> Result<Vec<ParsedBlockRow>, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    if !state.pdf_backend.is_available() {
        return Ok(Vec::new());
    }
    ensure_pdf_open(&state, &book_id).await?;
    let page_count = state
        .pdf_backend
        .page_count(&book_id)
        .map_err(|e| e.to_string())?;
    let mut blocks = Vec::new();
    for page_idx in 0..page_count {
        let lines = state
            .pdf_backend
            .extract_line_rects(&book_id, page_idx)
            .map_err(|e| e.to_string())?;
        for (block_index, line) in lines.into_iter().enumerate() {
            let text = line.text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            let bbox_json = serde_json::to_string(&line.bbox).unwrap_or_else(|_| "{}".into());
            blocks.push(ParsedBlockRow {
                id: format!("{book_id}-native-{page_idx}-{block_index}"),
                book_id: book_id.clone(),
                page_idx,
                block_index: block_index as u32,
                block_type: "paragraph".into(),
                bbox_json,
                tokenized_text: tokenize_for_fts(&text),
                text,
                content_html: None,
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
            });
        }
    }
    Ok(blocks)
}

#[tauri::command]
pub async fn get_book_toc(
    state: State<'_, AppState>,
    book_id: String,
) -> Result<Vec<PdfTocEntry>, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    let book = db
        .get_book(book_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该文档记录。".to_string())?;
    if book.file_format == "epub" {
        let chapters =
            extract_epub_chapters(Path::new(&book.file_path)).map_err(|e| e.to_string())?;
        return Ok(chapters
            .into_iter()
            .map(|ch| PdfTocEntry {
                title: ch.title,
                page_idx: Some(ch.index),
                level: 1,
                children: Vec::new(),
            })
            .collect());
    }
    if !state.pdf_backend.is_available() {
        return Ok(Vec::new());
    }
    ensure_pdf_open(&state, &book_id).await?;
    state
        .pdf_backend
        .extract_toc(&book_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_epub_chapter(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<EpubChapterPayload, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    let book = db
        .get_book(book_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该文档记录。".to_string())?;
    if book.file_format != "epub" {
        return Err("当前文档不是 EPUB。".to_string());
    }
    let indexed = ensure_epub_indexed(&state, &book).await?;
    let chapters =
        extract_epub_chapters(Path::new(&indexed.file_path)).map_err(|e| e.to_string())?;
    let page_count = chapters.len() as u32;
    let chapter = chapters
        .into_iter()
        .find(|ch| ch.index == page_idx)
        .ok_or_else(|| "未找到该 EPUB 章节。".to_string())?;
    Ok(EpubChapterPayload {
        index: chapter.index,
        title: chapter.title,
        html: chapter.html,
        text: chapter.text,
        page_count,
    })
}

pub async fn ensure_epub_indexed(
    state: &AppState,
    book: &BookRecord,
) -> Result<BookRecord, String> {
    let path = PathBuf::from(&book.file_path);
    let chapters = tokio::task::spawn_blocking(move || extract_epub_chapters(&path))
        .await
        .map_err(|e| format!("EPUB 抽取任务失败：{e}"))?
        .map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    for chapter in &chapters {
        let text = chapter.text.clone();
        db.replace_page_blocks(
            book.id.clone(),
            chapter.index,
            vec![ParsedBlockRow {
                id: format!("{}-epub-{}", book.id, chapter.index),
                book_id: book.id.clone(),
                page_idx: chapter.index,
                block_index: 0,
                block_type: "paragraph".into(),
                bbox_json: "{}".into(),
                tokenized_text: tokenize_for_fts(&text),
                text,
                content_html: Some(chapter.html.clone()),
                latex: None,
                image_path: None,
                level: Some(1),
                rotation_deg: 0.0,
            }],
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    let mut updated = book.clone();
    updated.page_count = chapters.len() as u32;
    updated.parse_tier = "flash".to_string();
    updated.updated_at = unix_now_ms();
    db.upsert_book(updated.clone())
        .await
        .map_err(|e| e.to_string())?;
    Ok(updated)
}

async fn ensure_pdf_open(state: &AppState, book_id: &str) -> Result<(), String> {
    if state.pdf_backend.page_count(book_id).is_ok() {
        return Ok(());
    }
    let db = state.db_handle().await?;
    let book = db
        .get_book(book_id.to_string())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该文档记录。".to_string())?;
    let count = state
        .pdf_backend
        .open_document(book_id, Path::new(&book.file_path))
        .map_err(|e| e.to_string())?;
    state
        .book_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(book_id.to_string(), PathBuf::from(&book.file_path));
    if count > 0 && book.page_count != count {
        let mut updated = book;
        updated.page_count = count;
        let _ = db.upsert_book(updated).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn index_page_blocks(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
    mut blocks: Vec<ParsedBlockRow>,
) -> Result<usize, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    for b in &mut blocks {
        if b.tokenized_text.trim().is_empty() && !b.text.trim().is_empty() {
            b.tokenized_text = tokenize_for_fts(&b.text);
        }
    }
    let n = blocks.len();
    db.replace_page_blocks(book_id, page_idx, blocks)
        .await
        .map_err(|e| e.to_string())?;
    Ok(n)
}

// ---- LLM & Companion ----

async fn resolve_provider_and_key(
    state: &AppState,
    provider_id: &str,
) -> Result<(ProviderProfile, Option<String>, Option<String>), String> {
    let settings = load_app_settings(state).await?;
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
    base_url: Option<String>,
) -> Result<Vec<String>, String> {
    let (profile, api_key, base_override) = resolve_provider_and_key(&state, &provider_id).await?;
    let draft = base_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let gw = build_llm_gateway(profile, api_key, draft.or(base_override));
    gw.list_models(&state.http).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_conversations(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<Vec<ConversationRecord>, String> {
    let db = state.db_handle().await?;
    db.list_conversations(book_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<MessageRecord>, String> {
    let db = state.db_handle().await?;
    db.list_messages(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<bool, String> {
    let db = state.db_handle().await?;
    db.delete_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_embedding_spaces(
    state: State<'_, AppState>,
) -> Result<Vec<EmbeddingSpaceSummary>, String> {
    let db = state.db_handle().await?;
    let rows = db
        .list_embedding_spaces()
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(
            |(model_id, dim, space_version, count)| EmbeddingSpaceSummary {
                model_id,
                dim,
                space_version,
                count,
            },
        )
        .collect())
}

async fn try_embed_query(
    state: &State<'_, AppState>,
    db: &DbHandle,
    settings: &AppSettings,
    query: &str,
) -> Option<(Vec<f32>, EmbeddingSpace)> {
    let emb_route = settings.service_hub.routes.iter().find(|r| {
        r.capability == CapabilityId::Embedding
            && r.enabled
            && r.target != RouteTargetKind::Disabled
    })?;
    let emb_provider_id = emb_route.provider_id.as_deref()?;
    let emb_model_id = emb_route.model_id.as_deref()?;
    let spaces = db.list_embedding_spaces().await.ok()?;
    let (_, dim, space_version, _) = spaces
        .into_iter()
        .find(|(m, _, _, cnt)| m == emb_model_id && *cnt > 0)?;
    let (profile, api_key, base_override) = resolve_provider_and_key(state, emb_provider_id)
        .await
        .ok()?;
    let gw = build_llm_gateway(profile, api_key, base_override);
    let vecs = gw
        .embed(emb_model_id, &[query.to_string()], &state.http)
        .await
        .map_err(|e| tracing::warn!(error = %e, "查询向量化失败，回退至 FTS5/trigram 检索"))
        .ok()?;
    let q_vec = vecs.into_iter().next()?;
    if q_vec.len() as u32 != dim {
        tracing::warn!(
            actual = q_vec.len(),
            expected = dim,
            "查询向量维度与索引不一致，回退至 FTS5/trigram 检索"
        );
        return None;
    }
    Some((
        q_vec,
        EmbeddingSpace {
            model_id: emb_model_id.to_string(),
            dim,
            space_version,
        },
    ))
}

#[tauri::command]
pub async fn ask_companion(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    args: AskCompanionArgs,
) -> Result<CompanionReply, String> {
    let db = state.db_handle().await?;
    let settings = load_app_settings(&state).await?;
    let has_image = args
        .image_base64
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    let chat_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Chat);
    let vision_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::VisionQa);
    let effective_route = if has_image {
        match vision_route.map(|r| r.target) {
            Some(RouteTargetKind::FollowChat) | None => chat_route,
            _ => vision_route,
        }
    } else {
        chat_route
    };

    let required_cap = if has_image {
        CapabilityId::VisionQa
    } else {
        CapabilityId::Chat
    };
    let resolved = resolve_generation_target(
        &state,
        &settings,
        required_cap,
        effective_route,
        args.provider_id,
        args.model_id,
        false,
    )
    .await?
    .ok_or_else(|| "尚未配置对话模型或密钥，请前往「设置 → 服务与模型」配置。".to_string())?;
    let ResolvedGenerationTarget {
        provider_id,
        profile,
        api_key,
        base_override,
        model_id,
    } = resolved;

    let retrieval_query = match args
        .selected_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sel) if args.question.chars().count() < 24 => {
            format!(
                "{} {}",
                args.question,
                sel.chars().take(120).collect::<String>()
            )
        }
        _ => args.question.clone(),
    };
    let query_emb = try_embed_query(&state, &db, &settings, &retrieval_query).await;
    let emb_ref = query_emb.as_ref().map(|(v, sp)| (v.as_slice(), sp));
    let citations = hybrid_retrieve(&db, args.book_id.clone(), &retrieval_query, emb_ref, 6)
        .await
        .map_err(|e| e.to_string())?;

    let mut context_lines = Vec::new();
    for c in &citations {
        context_lines.push(format!(
            "[{}] (第 {} 页) {}",
            c.ref_id,
            c.page_idx + 1,
            c.snippet
        ));
    }
    let system_prompt = if context_lines.is_empty() {
        "你是学术阅读伴读助手。回答简明准确；当前未检索到相关原文片段，请明确说明。".to_string()
    } else {
        format!(
            "你是学术阅读伴读助手。仅依据下列原文片段回答，并在句末使用 [n] 标注对应引用编号（禁止编造编号）：\n\n{}",
            context_lines.join("\n\n")
        )
    };

    let conv_id = args
        .conversation_id
        .clone()
        .unwrap_or_else(|| format!("conv_{}", folio_core::new_uuid()));
    let existing_conv = db
        .get_conversation(conv_id.clone())
        .await
        .map_err(|e| e.to_string())?;

    let mut messages = vec![ChatMessage::text(ChatRole::System, system_prompt)];
    if existing_conv.is_some() {
        if let Ok(history) = db.list_messages(conv_id.clone()).await {
            let start = history.len().saturating_sub(12);
            for m in &history[start..] {
                let role = match m.role.as_str() {
                    "assistant" => ChatRole::Assistant,
                    "system" => ChatRole::System,
                    _ => ChatRole::User,
                };
                messages.push(ChatMessage::text(role, m.content.clone()));
            }
        }
    }

    let user_prompt = match args
        .selected_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sel) => format!("选中原文：\n{sel}\n\n问题：{}", args.question),
        None => args.question.clone(),
    };
    let user_msg = match (args.image_base64, args.image_media_type) {
        (Some(img), Some(mt)) if !img.is_empty() => {
            ChatMessage::user_with_image(user_prompt, mt, img)
        }
        _ => ChatMessage::text(ChatRole::User, user_prompt),
    };
    messages.push(user_msg);

    let mut req = ChatRequest::simple(model_id.clone(), messages);
    req.thinking = args.thinking_mode.unwrap_or(ThinkingMode::Default);
    if let Some(ov) = settings.service_hub.provider_overrides.get(&provider_id) {
        req.clear_thinking = ov.clear_thinking_enabled;
        req.provider_pin = ov.provider_pin.clone();
    }

    // Stream deltas over Tauri event `companion-stream` while returning accumulated reply.
    let (tx, mut rx) = mpsc::channel::<StreamEvent>(64);
    let conv_for_evt = conv_id.clone();
    let app_for_evt = app.clone();
    let provider_for_evt = provider_id.clone();
    let forwarder = tokio::spawn(async move {
        while let Some(evt) = rx.recv().await {
            let payload = match evt {
                StreamEvent::Delta { text } => CompanionStreamEventPayload {
                    conversation_id: conv_for_evt.clone(),
                    kind: "delta".into(),
                    text: Some(text),
                    finish_reason: None,
                },
                StreamEvent::ReasoningDelta { text } => CompanionStreamEventPayload {
                    conversation_id: conv_for_evt.clone(),
                    kind: "reasoning_delta".into(),
                    text: Some(text),
                    finish_reason: None,
                },
                StreamEvent::Done { finish_reason } => CompanionStreamEventPayload {
                    conversation_id: conv_for_evt.clone(),
                    kind: "done".into(),
                    text: None,
                    finish_reason,
                },
                StreamEvent::Error { message } => CompanionStreamEventPayload {
                    conversation_id: conv_for_evt.clone(),
                    kind: "error".into(),
                    text: Some(localize_model_runtime_error(&provider_for_evt, message)),
                    finish_reason: None,
                },
            };
            let _ = app_for_evt.emit("companion-stream", payload);
        }
    });

    let gw = build_llm_gateway(profile, api_key, base_override);
    let resp_res = gw
        .stream_chat(req, &state.http, tx, CancellationToken::new())
        .await;
    let _ = forwarder.await;
    let resp = resp_res.map_err(|e| localize_model_runtime_error(&provider_id, e))?;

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
    let (title, created_at) = match existing_conv {
        Some(prev) => (prev.title, prev.created_at),
        None => (args.question.chars().take(40).collect(), now),
    };
    db.upsert_conversation(ConversationRecord {
        id: conv_id.clone(),
        book_id: args.book_id,
        title,
        provider_id: Some(provider_id),
        model_id: Some(resp.model.clone()),
        created_at,
        updated_at: now,
    })
    .await
    .map_err(|e| e.to_string())?;

    let _ = db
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
    let _ = db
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
    let db = state.db_handle().await?;
    let settings = load_app_settings(&state).await?;
    let tr_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Translation);
    let chat_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Chat);
    let effective = match tr_route.map(|r| r.target) {
        Some(RouteTargetKind::FollowChat) | None => chat_route,
        _ => tr_route,
    };
    let resolved = resolve_generation_target(
        &state,
        &settings,
        CapabilityId::Translation,
        effective,
        None,
        None,
        false,
    )
    .await?
    .ok_or_else(|| "未配置翻译模型，请前往「设置 → 服务与模型」设置。".to_string())?;
    let ResolvedGenerationTarget {
        provider_id,
        profile,
        api_key,
        base_override,
        model_id,
    } = resolved;
    let inner_gw = build_llm_gateway(profile, api_key, base_override);
    let ov = settings.service_hub.provider_overrides.get(&provider_id);
    let gw = OverrideLlmGateway {
        inner: inner_gw,
        clear_thinking: ov.and_then(|o| o.clear_thinking_enabled),
        provider_pin: ov.and_then(|o| o.provider_pin.clone()),
    };

    translate_blocks_cached(
        &db,
        &gw,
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
    .map_err(|e| localize_model_runtime_error(&provider_id, e))
}

// ---- Excerpts ----

#[tauri::command]
pub async fn list_excerpts(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<Vec<ExcerptRecord>, String> {
    let db = state.db_handle().await?;
    db.list_excerpts(book_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_excerpt(
    state: State<'_, AppState>,
    excerpt: ExcerptRecord,
) -> Result<ExcerptRecord, String> {
    validate_doc_id(&excerpt.book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    let mut rec = excerpt;
    let now = unix_now_ms();
    if rec.id.is_empty() {
        rec.id = format!("exc_{}", folio_core::new_uuid());
        rec.created_at = now;
    }
    rec.updated_at = now;
    db.upsert_excerpt(rec.clone())
        .await
        .map_err(|e| e.to_string())?;
    Ok(rec)
}

#[tauri::command]
pub async fn delete_excerpt(
    state: State<'_, AppState>,
    excerpt_id: String,
) -> Result<bool, String> {
    let db = state.db_handle().await?;
    db.delete_excerpt(excerpt_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn export_excerpts_markdown(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<String, String> {
    let db = state.db_handle().await?;
    let items = db.list_excerpts(book_id).await.map_err(|e| e.to_string())?;
    let mut out = String::from("# Folio 摘录导出\n\n");
    for exc in items {
        out.push_str(&format!(
            "## 第 {} 页\n\n> {}\n\n",
            exc.page_idx + 1,
            exc.quote_text.trim().replace('\n', "\n> ")
        ));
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
    let db = state.db_handle().await?;
    db.list_dictionaries().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_dictionary(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<DictionaryRecord, String> {
    let db = state.db_handle().await?;
    let p = PathBuf::from(&file_path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "mdx" {
        return Err("仅支持 .mdx 格式离线词典文件。".to_string());
    }
    if !p.is_file() {
        return Err("未找到指定的 .mdx 词典文件。".to_string());
    }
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
    db.upsert_dictionary(rec.clone())
        .await
        .map_err(|e| e.to_string())?;
    let mut cache = state.dict_cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(file_path, dict);
    Ok(rec)
}

#[tauri::command]
pub async fn remove_dictionary(
    state: State<'_, AppState>,
    dict_id: String,
) -> Result<bool, String> {
    let db = state.db_handle().await?;
    if let Ok(dicts) = db.list_dictionaries().await {
        if let Some(target) = dicts.into_iter().find(|d| d.id == dict_id) {
            let mut cache = state.dict_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(&target.file_path);
        }
    }
    db.delete_dictionary(dict_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn lookup_word(
    state: State<'_, AppState>,
    word: String,
) -> Result<Option<DictLookupHit>, String> {
    let db = state.db_handle().await?;
    let dicts = db.list_dictionaries().await.map_err(|e| e.to_string())?;
    for d in dicts.into_iter().filter(|d| d.enabled) {
        let loaded = {
            let mut cache = state.dict_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = cache.get(&d.file_path) {
                Arc::clone(hit)
            } else {
                let opened = Arc::new(
                    MdxDictionary::open(Path::new(&d.file_path)).map_err(|e| e.to_string())?,
                );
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

// ---- Phase 5: Benchmark, Backup/Restore, Read-Only Local MCP ----

#[tauri::command]
pub fn parse_benchmark_log(raw_log: String) -> Vec<StageTiming> {
    parse_mineru_profile_stages(&raw_log)
}

#[tauri::command]
pub fn compare_benchmark_reports(
    reports: Vec<BackendBenchmarkReport>,
    safe_limit_mb: Option<u32>,
) -> BenchmarkComparison {
    compare_backends(reports, safe_limit_mb.unwrap_or(8_704))
}

#[tauri::command]
pub fn export_backup(
    state: State<'_, AppState>,
    output_path: String,
) -> Result<BackupManifest, String> {
    let db_path = state.data_dir.join("folio.db");
    export_library_backup(&db_path, &state.asset_root, Path::new(&output_path))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn restore_backup(
    state: State<'_, AppState>,
    zip_path: String,
) -> Result<BackupManifest, String> {
    let stage_dir = state
        .data_dir
        .join(format!(".restore_stage_{}", folio_core::new_uuid()));
    let manifest =
        restore_library_backup_staged(Path::new(&zip_path), &stage_dir).map_err(|e| {
            let _ = std::fs::remove_dir_all(&stage_dir);
            e.to_string()
        })?;

    // Pause MCP listener before swapping the SQLite DB handle.
    let prev_mcp = state.mcp_server.lock().await.take();
    drop(prev_mcp);

    let db_path = state.data_dir.join("folio.db");
    let pre_backup = state.data_dir.join("folio.db.pre_restore");
    let staged_db = stage_dir.join("folio.db");
    let staged_lib = stage_dir.join("library");

    let mut db_guard = state.db.write().await;
    if let Some(old_db) = db_guard.take() {
        let _ = old_db
            .call(|conn| {
                conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
                Ok(())
            })
            .await;
        drop(old_db);
    }

    if staged_db.is_file() {
        if db_path.is_file() {
            let _ = std::fs::rename(&db_path, &pre_backup);
        }
        for suffix in ["-wal", "-shm"] {
            let sidecar = state.data_dir.join(format!("folio.db{suffix}"));
            if sidecar.exists() {
                let _ = std::fs::remove_file(&sidecar);
            }
        }
        if let Err(err) = std::fs::rename(&staged_db, &db_path) {
            if pre_backup.is_file() {
                let _ = std::fs::rename(&pre_backup, &db_path);
            }
            if let Ok(reopened) = DbHandle::open(&db_path) {
                state.secrets.replace_db(reopened.clone()).await;
                *db_guard = Some(reopened);
            }
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("替换数据库失败：{err}"));
        }
    }

    let reopened = match DbHandle::open(&db_path) {
        Ok(handle) => {
            let _ = std::fs::remove_file(&pre_backup);
            handle
        }
        Err(err) => {
            if pre_backup.is_file() {
                let _ = std::fs::rename(&pre_backup, &db_path);
            }
            if let Ok(old) = DbHandle::open(&db_path) {
                state.secrets.replace_db(old.clone()).await;
                *db_guard = Some(old);
            }
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("打开恢复后的数据库失败，已回滚：{err}"));
        }
    };

    if staged_lib.is_dir() {
        if let Err(err) = move_dir_contents(&staged_lib, &state.asset_root) {
            state.secrets.replace_db(reopened.clone()).await;
            *db_guard = Some(reopened);
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("恢复书库文件失败：{err}"));
        }
    }
    let _ = std::fs::remove_dir_all(&stage_dir);

    // Sync offline lock state from restored DB, update SecretVault handle, and clear caches.
    if let Ok(Some(raw)) = reopened.get_setting(SETTINGS_DB_KEY.to_string()).await {
        if let Ok(restored_settings) = serde_json::from_str::<AppSettings>(&raw) {
            state
                .http
                .set_offline_lock(restored_settings.service_hub.offline_lock);
        }
    }
    state.secrets.replace_db(reopened.clone()).await;
    *db_guard = Some(reopened);
    drop(db_guard);

    state
        .dict_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    state.tile_cache.clear();
    if let Ok(db) = state.db_handle().await {
        if let Ok(list) = db.list_books().await {
            let mut paths = state.book_paths.lock().unwrap_or_else(|e| e.into_inner());
            paths.clear();
            for b in list {
                state.pdf_backend.close_document(&b.id);
                paths.insert(b.id, PathBuf::from(b.file_path));
            }
        }
        if let Ok(Some(raw)) = db.get_setting(MCP_CONFIG_DB_KEY.to_string()).await {
            if let Ok(cfg) = serde_json::from_str::<McpServerConfig>(&raw) {
                *state.mcp_config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
            }
        }
    }

    Ok(manifest)
}

fn move_dir_contents(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&from)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            move_dir_contents(&from, &to)?;
        } else {
            if to.exists() {
                std::fs::remove_file(&to)?;
            }
            std::fs::rename(&from, &to)?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn get_mcp_config(state: State<'_, AppState>) -> Result<McpServerConfig, String> {
    let cfg = state.mcp_config.lock().unwrap_or_else(|e| e.into_inner());
    Ok(cfg.clone())
}

#[tauri::command]
pub async fn set_mcp_config(
    state: State<'_, AppState>,
    config: McpServerConfig,
) -> Result<McpServerConfig, String> {
    if !folio_core::is_loopback_bind_addr(&config.bind_addr) {
        return Err("MCP 服务仅允许绑定回环地址 127.0.0.1。".to_string());
    }
    let enforced = McpServerConfig {
        read_only: true,
        ..config
    };

    let mut srv_guard = state.mcp_server.lock().await;
    // Always stop previous listener before toggling or rebinding.
    if let Some(prev) = srv_guard.take() {
        prev.stop();
    }
    if enforced.enabled {
        let db = state.db_handle().await?;
        let handle = start_mcp_http_server(db, enforced.clone())
            .await
            .map_err(|e| format!("启动本机只读 MCP 监听失败：{e}"))?;
        *srv_guard = Some(handle);
    }

    {
        let mut guard = state.mcp_config.lock().unwrap_or_else(|e| e.into_inner());
        *guard = enforced.clone();
    }
    let db = state.db_handle().await?;
    let json = serde_json::to_string(&enforced).map_err(|e| e.to_string())?;
    db.set_setting(MCP_CONFIG_DB_KEY.to_string(), json)
        .await
        .map_err(|e| e.to_string())?;
    Ok(enforced)
}

#[tauri::command]
pub async fn mcp_handle_request(
    state: State<'_, AppState>,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let db = state.db_handle().await?;
    let cfg = state
        .mcp_config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Ok(handle_mcp_jsonrpc(&db, &cfg, &request).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_safe_rel_image_path_blocks_traversal_and_non_images() {
        assert_eq!(
            validate_safe_rel_image_path("images/page_0_eq_1.webp"),
            Some(PathBuf::from("images/page_0_eq_1.webp"))
        );
        assert_eq!(
            validate_safe_rel_image_path("./images/fig.png"),
            Some(PathBuf::from("images/fig.png"))
        );
        assert!(validate_safe_rel_image_path("images/../secret.txt").is_none());
        assert!(validate_safe_rel_image_path("/images/abs.png").is_none());
        assert!(validate_safe_rel_image_path("other/file.png").is_none());
        assert!(validate_safe_rel_image_path("images\\win.png").is_none());
    }

    #[test]
    fn import_accepts_pdf_epub_and_common_images() {
        for ext in ["pdf", "epub", "png", "jpg", "jpeg", "webp"] {
            assert!(is_supported_import_ext(ext), "{ext}");
        }
        assert!(!is_supported_import_ext("txt"));
        assert_eq!(mime_for_book_format("jpg"), "image/jpeg");
        assert_eq!(mime_for_book_format("png"), "image/png");
    }

    #[test]
    fn chat_does_not_fall_back_to_an_embedding_default_model() {
        let profile = provider_presets()
            .into_iter()
            .find(|item| item.id == "omlx")
            .expect("omlx preset");
        assert_eq!(resolve_generation_model_id(None, &profile), None);
        assert_eq!(
            resolve_generation_model_id(Some("embeddinggemma-2".into()), &profile),
            None
        );
        assert_eq!(
            resolve_generation_model_id(Some("qwen3-chat".into()), &profile).as_deref(),
            Some("qwen3-chat")
        );
        let refused = localize_model_runtime_error(
            "omlx",
            "HTTP 请求失败: 请求失败: error sending request for url (http://127.0.0.1:8088/v1/chat/completions)",
        );
        assert!(refused.contains("未启动或不可达"), "{refused}");
        assert!(!refused.contains("127.0.0.1:8088"), "{refused}");
    }

    #[test]
    fn generation_fallback_respects_offline_lock_and_filters_non_chat_models() {
        let providers = provider_presets();
        let mut keys = HashSet::new();
        keys.insert("deepseek".to_string());
        keys.insert("dashscope".to_string());
        keys.insert("siliconflow".to_string());

        // Offline lock blocks all cloud fallback.
        assert!(
            pick_fallback_cloud_provider(CapabilityId::Chat, &providers, &keys, true).is_none()
        );

        // Saved DeepSeek key serves Chat and Translation, skipping non-generation defaults.
        let (chat_provider, chat_model) =
            pick_fallback_cloud_provider(CapabilityId::Chat, &providers, &keys, false)
                .expect("deepseek chat fallback");
        assert_eq!(chat_provider.id, "deepseek");
        assert_eq!(chat_model, "deepseek-v4-pro");

        // Vision Q&A skips text-only DeepSeek and OCR/embed/rerank models.
        assert!(
            pick_fallback_cloud_provider(CapabilityId::VisionQa, &providers, &keys, false)
                .is_none()
        );
        keys.insert("openai".to_string());
        let (vision_provider, vision_model) =
            pick_fallback_cloud_provider(CapabilityId::VisionQa, &providers, &keys, false)
                .expect("openai vision fallback");
        assert_eq!(vision_provider.id, "openai");
        assert_eq!(vision_model, "gpt-6.3-astra");

        // Live local model list skips embedding/rerank/ocr ids.
        let live_models = vec![
            "embeddinggemma-2".to_string(),
            "Qwen3-Reranker-0.6B".to_string(),
            "qwen3-chat".to_string(),
        ];
        assert_eq!(
            pick_first_generation_model(&live_models).as_deref(),
            Some("qwen3-chat")
        );
    }

    #[test]
    fn searchable_text_requires_a_real_ocr_span() {
        let empty = folio_core::ParsedDocument {
            schema_version: "2.0".into(),
            doc_id: "doc".into(),
            tier: folio_core::ParseTier::Medium,
            parse_mode: folio_core::ParseMode::Ocr,
            engine_id: "mineru_local".into(),
            pages: vec![folio_core::ParsedPage {
                page_idx: 0,
                width_pt: None,
                height_pt: None,
                blocks: vec![folio_core::DocumentBlock {
                    id: "b1".into(),
                    page_idx: 0,
                    index: 0,
                    block_type: folio_core::BlockType::Text,
                    bbox: folio_core::NormalizedRect {
                        x0: 0.0,
                        y0: 0.0,
                        x1: 1.0,
                        y1: 1.0,
                    },
                    content_html: None,
                    text: "—".into(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                }],
            }],
        };
        assert!(!parsed_has_searchable_text(&empty));
    }

    #[test]
    fn unavailable_high_tier_falls_back_through_medium_before_flash() {
        assert_eq!(
            tier_fallback_chain(ParseTier::High),
            vec![ParseTier::High, ParseTier::Medium, ParseTier::Flash]
        );
        assert_eq!(
            tier_fallback_chain(ParseTier::Xhigh),
            vec![
                ParseTier::Xhigh,
                ParseTier::High,
                ParseTier::Medium,
                ParseTier::Flash
            ]
        );
        let advertised = vec!["flash".to_string(), "basic".to_string()];
        let chosen: Vec<_> = tier_fallback_chain(ParseTier::High)
            .into_iter()
            .filter(|tier| tier_is_advertised(*tier, &advertised))
            .collect();
        assert_eq!(chosen, vec![ParseTier::Medium, ParseTier::Flash]);
    }
}
