use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use folio_core::{
    build_llm_gateway_with_override, check_llama_server_health, compare_backends,
    enqueue_flash_then_refine, ensure_local_vlm_ready, expand_user_path, export_library_backup,
    extract_epub_chapter_at, extract_epub_chapters, handle_mcp_jsonrpc, hybrid_retrieve,
    interpolate_unaligned_bboxes, list_mineru_tiers_endpoint, normalize_dpi_for_engine,
    normalize_tier_for_engine, parse_mineru_profile_stages, persist_parsed_document,
    repair_parsed_document_from_native, repair_parsed_document_ocr_text,
    resolve_llama_server_binary, resolve_local_vlm_weights, restore_library_backup_staged,
    start_mcp_http_server, tokenize_for_fts, translate_blocks_cached,
    translate_blocks_google_free_cached, translate_via_google_free, unix_now_ms,
    validate_citations, validate_custom_headers, validate_doc_id, vlm_ocr_profile, AppSettings,
    BackendBenchmarkReport, BackupManifest, BboxAligner, BenchmarkComparison, BlockType,
    BookRecord, CapabilityId, CapabilityRoute, ChatMessage, ChatRequest, ChatRole,
    CitationCandidate, ConversationRecord, CustomGatewayProtocol, DbHandle, DictionaryRecord,
    DocumentBlock, DocumentParser, EmbeddingSpace, ExcerptRecord, LocalVlmRuntimeManager,
    McpServerConfig, MdxDictionary, MessageRecord, MinerUV1Driver, NativeLineRect, NormalizedRect,
    OcrRequest, OverrideLlmGateway, ParseMode, ParseSnapshotRecord, ParseTier, ParsedBlockRow,
    ParsedDocument, ParsedPage, PdfPageInfo, PdfTocEntry, ProviderKind, ProviderOverride,
    ProviderProfile, ProviderProtocol, RerankItem, RouteTargetKind, SnapshotMeta, StageTiming,
    StreamEvent, StructuredDocApiDriver, StructuredOcrKind, ThinkingMode, TileRequest,
    TranslateBlockInput, TranslateBlockResult, VisionLlmOcrDriver, VlmOcrDriver,
    GOOGLE_TRANSLATE_FREE_BASE_URL, GOOGLE_TRANSLATE_FREE_MODEL_ID,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{
    apply_runtime_settings, compute_effective_mineru_ceiling, load_app_settings,
    reload_http_proxy_from_settings, restart_mineru_and_wait, start_mineru_and_wait,
    stop_idle_mineru_for_16gb, AppState, MCP_CONFIG_DB_KEY, SETTINGS_DB_KEY,
};

const MAX_REPARSE_FILE_BYTES: u64 = 200 * 1024 * 1024; // 200 MiB cap for HTTP upload
const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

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
        && !lower.contains("ovisocr")
        && !lower.contains("moomkzm9")
}

fn resolve_generation_model_id(
    route_model: Option<String>,
    provider_override: Option<&ProviderOverride>,
    profile: &ProviderProfile,
) -> Option<String> {
    if let Some(model_id) = route_model.filter(|id| !id.trim().is_empty()) {
        return (!is_embedding_model_id(&model_id)).then_some(model_id);
    }
    if let Some(model_id) = provider_override
        .and_then(|o| o.default_model.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return (!is_embedding_model_id(model_id)).then(|| model_id.to_string());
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
    provider_overrides: &BTreeMap<String, ProviderOverride>,
    configured_key_ids: &HashSet<String>,
    offline_lock: bool,
) -> Option<(ProviderProfile, String)> {
    if offline_lock {
        return None;
    }
    for profile in providers {
        // NeverEscalateToCloud: keyless Google Translate must only run when explicitly routed.
        if profile.protocol == ProviderProtocol::GoogleTranslateFree {
            continue;
        }
        if profile.kind != ProviderKind::Cloud || !profile.capabilities.contains(&capability) {
            continue;
        }
        if profile.requires_api_key {
            let key_id = profile.secret_key_id.as_deref().unwrap_or(&profile.id);
            if !configured_key_ids.contains(key_id) {
                continue;
            }
        }
        if let Some(ov_model) = provider_overrides
            .get(&profile.id)
            .and_then(|o| o.default_model.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty() && !is_embedding_model_id(id))
        {
            return Some((profile.clone(), ov_model.to_string()));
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
    provider_override: Option<ProviderOverride>,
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
    let provider_override = settings
        .service_hub
        .provider_overrides
        .get(&profile.id)
        .cloned();
    let gw = build_llm_gateway_with_override(
        profile.clone(),
        api_key.clone(),
        provider_override.as_ref(),
    );
    let models = tokio::time::timeout(LOCAL_PROBE_TIMEOUT, gw.list_models(&state.http))
        .await
        .ok()?
        .ok()?;
    let model_id = pick_first_generation_model(&models)?;
    Some(ResolvedGenerationTarget {
        provider_id: profile.id.clone(),
        profile: profile.clone(),
        api_key,
        provider_override,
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
    preloaded_cloud_keys: Option<&HashSet<String>>,
) -> Result<Option<ResolvedGenerationTarget>, String> {
    let providers = settings.service_hub.resolved_providers();
    let offline_locked = settings.service_hub.offline_lock || state.http.is_offline_locked();

    // Honor explicit caller overrides (still refusing embedding models).
    if explicit_provider.is_some() || explicit_model.is_some() {
        let provider_id = explicit_provider
            .or_else(|| effective_route.and_then(|r| r.provider_id.clone()))
            .unwrap_or_else(|| "omlx".to_string());
        let (profile, api_key, provider_override) =
            resolve_provider_and_key(state, settings, &provider_id).await?;
        let Some(model_id) = resolve_generation_model_id(
            explicit_model.or_else(|| effective_route.and_then(|r| r.model_id.clone())),
            provider_override.as_ref(),
            &profile,
        ) else {
            return Ok(None);
        };
        return Ok(Some(ResolvedGenerationTarget {
            provider_id,
            profile,
            api_key,
            provider_override,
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

    if let Ok((profile, api_key, provider_override)) =
        resolve_provider_and_key(state, settings, &configured_provider_id).await
    {
        if let Some(model_id) = configured_model {
            if profile.kind == ProviderKind::Cloud {
                if offline_locked || (profile.requires_api_key && api_key.is_none()) {
                    return Ok(None);
                }
            } else if probe_configured_local {
                let gw = build_llm_gateway_with_override(
                    profile.clone(),
                    api_key.clone(),
                    provider_override.as_ref(),
                );
                if !matches!(
                    tokio::time::timeout(LOCAL_PROBE_TIMEOUT, gw.list_models(&state.http)).await,
                    Ok(Ok(_))
                ) {
                    return Ok(None);
                }
            }
            return Ok(Some(ResolvedGenerationTarget {
                provider_id: configured_provider_id,
                profile,
                api_key,
                provider_override,
                model_id,
            }));
        }

        // Route has no explicit model_id: prefer override.default_model or a non-embedding
        // default on the configured provider when usable (e.g. cloud provider with key, or
        // custom_local / llama_cpp / mlx_lm).
        let mut configured_local_probed = false;
        if let Some(model_id) =
            resolve_generation_model_id(None, provider_override.as_ref(), &profile)
        {
            let cloud_ready = profile.kind == ProviderKind::Cloud
                && !offline_locked
                && (!profile.requires_api_key || api_key.is_some());
            if profile.kind == ProviderKind::Local || cloud_ready {
                if profile.kind == ProviderKind::Cloud || !probe_configured_local {
                    return Ok(Some(ResolvedGenerationTarget {
                        provider_id: configured_provider_id,
                        profile,
                        api_key,
                        provider_override,
                        model_id,
                    }));
                }
                configured_local_probed = true;
                let gw = build_llm_gateway_with_override(
                    profile.clone(),
                    api_key.clone(),
                    provider_override.as_ref(),
                );
                if matches!(
                    tokio::time::timeout(LOCAL_PROBE_TIMEOUT, gw.list_models(&state.http)).await,
                    Ok(Ok(_))
                ) {
                    return Ok(Some(ResolvedGenerationTarget {
                        provider_id: configured_provider_id,
                        profile,
                        api_key,
                        provider_override,
                        model_id,
                    }));
                }
            }
        }

        // 1. If the configured local provider is listening and serves a generation model, use it.
        //    Skip re-probing when the probe above already timed out or failed (L3).
        if !configured_local_probed
            && profile.kind == ProviderKind::Local
            && profile.capabilities.contains(&capability)
        {
            if let Some(live) = probe_local_generation_model(state, settings, &profile).await {
                return Ok(Some(live));
            }
        }
    }

    // 2. If not offline-locked and the user saved a cloud key, route to that cloud provider.
    if !offline_locked {
        let fetched_keys;
        let configured_keys = match preloaded_cloud_keys {
            Some(keys) => keys,
            None => {
                fetched_keys = configured_cloud_key_ids(state, &providers).await;
                &fetched_keys
            }
        };
        if let Some((profile, model_id)) = pick_fallback_cloud_provider(
            capability,
            &providers,
            &settings.service_hub.provider_overrides,
            configured_keys,
            false,
        ) {
            let api_key = if let Some(ref kid) = profile.secret_key_id {
                state.secrets.get_key(kid).await.ok().flatten()
            } else {
                None
            };
            let provider_override = settings
                .service_hub
                .provider_overrides
                .get(&profile.id)
                .cloned();
            return Ok(Some(ResolvedGenerationTarget {
                provider_id: profile.id.clone(),
                profile,
                api_key,
                provider_override,
                model_id,
            }));
        }
    }

    // 3. Concurrently probe other local generation runtimes with a short 2s timeout,
    //    preserving the exact priority order (S6).
    let mut probe_tasks = tokio::task::JoinSet::new();
    let mut priority_idx = 0_usize;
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
        let api_key = if let Some(ref kid) = profile.secret_key_id {
            state.secrets.get_key(kid).await.ok().flatten()
        } else {
            None
        };
        let provider_override = settings
            .service_hub
            .provider_overrides
            .get(&profile.id)
            .cloned();
        let http = state.http.clone();
        let profile_owned = profile.clone();
        let idx = priority_idx;
        priority_idx += 1;
        probe_tasks.spawn(async move {
            let gw = build_llm_gateway_with_override(
                profile_owned.clone(),
                api_key.clone(),
                provider_override.as_ref(),
            );
            let models = tokio::time::timeout(LOCAL_PROBE_TIMEOUT, gw.list_models(&http))
                .await
                .ok()?
                .ok()?;
            let model_id = pick_first_generation_model(&models)?;
            Some((
                idx,
                ResolvedGenerationTarget {
                    provider_id: profile_owned.id.clone(),
                    profile: profile_owned,
                    api_key,
                    provider_override,
                    model_id,
                },
            ))
        });
    }

    let mut best: Option<(usize, ResolvedGenerationTarget)> = None;
    while let Some(joined) = probe_tasks.join_next().await {
        if let Ok(Some((idx, target))) = joined {
            if best.as_ref().is_none_or(|(best_idx, _)| idx < *best_idx) {
                best = Some((idx, target));
                if idx == 0 {
                    probe_tasks.abort_all();
                    break;
                }
            }
        }
    }
    if let Some((_, target)) = best {
        return Ok(Some(target));
    }

    Ok(None)
}

#[tauri::command]
pub async fn check_chat_readiness(
    state: State<'_, AppState>,
) -> Result<ChatReadinessStatus, String> {
    let settings = load_app_settings(&state).await?;
    let providers = settings.service_hub.resolved_providers();
    let cloud_keys = configured_cloud_key_ids(&state, &providers).await;
    let has_cloud_key = !cloud_keys.is_empty();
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
        Some(&cloud_keys),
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

fn parsed_has_searchable_text(doc: &ParsedDocument) -> bool {
    doc.pages.iter().flat_map(|p| &p.blocks).any(|b| {
        b.text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(8)
            .count()
            >= 8
    })
}

fn canonical_ocr_provider_id(provider_id: &str) -> &str {
    if provider_id == "mistral_ocr" {
        "mistral"
    } else {
        provider_id
    }
}

fn structured_ocr_kind_for_provider(provider_id: &str) -> Option<StructuredOcrKind> {
    match provider_id {
        "paddleocr_vl" => Some(StructuredOcrKind::PaddleOcrVl),
        "textin" => Some(StructuredOcrKind::TextInXParse),
        "llamaparse" => Some(StructuredOcrKind::LlamaParseV2),
        "mistral" | "mistral_ocr" => Some(StructuredOcrKind::MistralOcr41),
        "reducto" => Some(StructuredOcrKind::Reducto),
        "azure_doc_intel" => Some(StructuredOcrKind::AzureDocIntelV4),
        _ => None,
    }
}

fn is_ocr_capable_default_model(model_id: &str) -> bool {
    let l = model_id.to_ascii_lowercase();
    !l.trim().is_empty() && !l.contains("embed") && !l.contains("rerank")
}

fn resolve_ocr_model_override(
    chosen: &str,
    route: Option<&CapabilityRoute>,
    profile: &ProviderProfile,
) -> Option<String> {
    let canon = canonical_ocr_provider_id(chosen);
    let from_route = route
        .filter(|r| {
            r.provider_id
                .as_deref()
                .is_some_and(|p| canonical_ocr_provider_id(p) == canon)
        })
        .and_then(|r| r.model_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    from_route.or_else(|| {
        profile
            .default_models
            .iter()
            .find(|id| id.to_ascii_lowercase().contains("ocr") && is_ocr_capable_default_model(id))
            .or_else(|| {
                profile
                    .default_models
                    .iter()
                    .find(|id| is_ocr_capable_default_model(id))
            })
            .cloned()
    })
}

fn normalize_single_page_blocks(parsed: &mut ParsedDocument, book_id: &str, page_idx: u32) {
    if let [p] = parsed.pages.as_mut_slice() {
        p.page_idx = page_idx;
        for blk in &mut p.blocks {
            blk.page_idx = page_idx;
            blk.id = format!("{book_id}-p{page_idx}-b{}", blk.index);
        }
    }
}

fn next_book_parse_tier(existing: &str, page_tier: ParseTier, manual: bool) -> ParseTier {
    if manual {
        return page_tier;
    }
    ParseTier::from_mineru_wire(existing).map_or(page_tier, |cur| cur.max(page_tier))
}

fn tier_fallback_chain(requested: ParseTier) -> Vec<ParseTier> {
    [
        ParseTier::Advanced,
        ParseTier::Standard,
        ParseTier::Basic,
        ParseTier::Flash,
    ]
    .into_iter()
    .filter(|&t| t <= requested)
    .collect()
}

fn tier_is_advertised(tier: ParseTier, adv: &[String]) -> bool {
    adv.is_empty()
        || adv
            .iter()
            .any(|x| x == tier.mineru_tier() || x == tier.as_str())
}

async fn ensure_local_mineru_for_tier(
    state: &AppState,
    settings: &AppSettings,
    tier: ParseTier,
    manual: bool,
) -> Result<Vec<String>, String> {
    let (max_ceil, small_ok, vlm_ok, _) =
        compute_effective_mineru_ceiling(state, settings, tier).await;
    if manual && tier > max_ceil {
        let offline = settings.service_hub.offline_lock || state.http.is_offline_locked();
        let t = tier.as_str();
        return Err(if !small_ok {
            format!("本地尚未安装 MinerU 模型包，当前仅支持 flash 档。请先在「设置 → 服务与模型」下载所需模型包后再使用 {t} 档。")
        } else if offline && !vlm_ok {
            format!("严格离线锁已开启且本地尚未安装视觉模型（VLM）包，无法在离线状态下启动 {t} 档。请先关闭离线锁并在「设置 → 服务与模型」下载视觉模型，或改选 flash / basic 档。")
        } else {
            format!("当前仅安装了小模型包（未包含视觉模型），不支持 {t} 档。请前往「设置 → 服务与模型」切换为推荐模型包并下载视觉模型，或改选 flash / basic 档。")
        });
    }
    let (running, mut cfg) = {
        let mut mgr = state.mineru.lock().await;
        (mgr.is_running(), mgr.config().clone())
    };
    let mut restarted = false;
    if manual && tier > cfg.tier_ceiling {
        cfg.tier_ceiling = tier.min(max_ceil);
        cfg.tier = cfg.tier_ceiling;
        restart_mineru_and_wait(
            state,
            Some(cfg),
            Duration::from_secs(90),
            "MinerU 升档重启健康检查未通过",
        )
        .await?;
        restarted = true;
    } else if !running {
        apply_runtime_settings(state, settings).await;
        start_mineru_and_wait(state, Duration::from_secs(90), "MinerU 健康检查未通过").await?;
        restarted = true;
    }
    let mut adv = list_mineru_tiers_endpoint(&state.http, &state.mineru_base_url()).await;
    if manual && !adv.is_empty() && !tier_is_advertised(tier, &adv) && !restarted {
        let mut next = state.mineru.lock().await.config().clone();
        next.tier_ceiling = next.tier_ceiling.max(tier).min(max_ceil);
        next.tier = tier.min(next.tier_ceiling);
        restart_mineru_and_wait(
            state,
            Some(next),
            Duration::from_secs(90),
            "MinerU 升档重启健康检查未通过",
        )
        .await?;
        adv = list_mineru_tiers_endpoint(&state.http, &state.mineru_base_url()).await;
    }
    if manual && !adv.is_empty() && !tier_is_advertised(tier, &adv) {
        return Err(format!("本地 MinerU 当前未开放 {} 档（已开放：{}）。请先在「设置 → 服务与模型」确认对应模型包已下载完整，或改选可用档位。", tier.as_str(), adv.join(", ")));
    }
    Ok(adv)
}

#[allow(clippy::too_many_arguments)]
fn build_ocr_request(
    book_id: &str,
    file_name: String,
    file_bytes: Arc<Vec<u8>>,
    mime_type: String,
    is_pdf: bool,
    tier: ParseTier,
    parse_mode: ParseMode,
    page_idx: u32,
    dpi: u32,
    model_override: Option<String>,
) -> OcrRequest {
    OcrRequest {
        doc_id: book_id.into(),
        file_name,
        file_bytes,
        mime_type,
        tier,
        parse_mode,
        page_range: is_pdf.then(|| (page_idx + 1).to_string()),
        dpi: Some(dpi),
        model_override,
        version_override: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn parse_mineru_best_available(
    state: &AppState,
    drv: &MinerUV1Driver,
    req: OcrRequest,
    local: bool,
    manual: bool,
    adv: Vec<String>,
    cancel: CancellationToken,
) -> Result<(ParsedDocument, folio_core::ExtractedMinerUZip, ParseTier), String> {
    if cancel.is_cancelled() {
        return Err(folio_core::OcrError::Canceled.to_string());
    }
    let mut chain: Vec<ParseTier> = if local && manual {
        if !adv.is_empty() && !tier_is_advertised(req.tier, &adv) {
            return Err(format!("本地 MinerU 当前未开放 {} 档（已开放：{}）。请先安装对应模型包并重启 MinerU，或改选可用档位。", req.tier.as_str(), adv.join(", ")));
        }
        vec![req.tier]
    } else {
        tier_fallback_chain(req.tier)
            .into_iter()
            .filter(|t| tier_is_advertised(*t, &adv))
            .collect()
    };
    if chain.is_empty() {
        chain.push(ParseTier::Flash);
    }
    let mut last_err = None;
    for tier in chain {
        if cancel.is_cancelled() {
            return Err(folio_core::OcrError::Canceled.to_string());
        }
        let attempt = OcrRequest {
            tier,
            ..req.clone()
        };
        let mut res = drv
            .parse_with_assets(attempt.clone(), &state.http, cancel.clone())
            .await;
        if local
            && !cancel.is_cancelled()
            && res
                .as_ref()
                .err()
                .is_some_and(|e| e.to_string().to_ascii_lowercase().contains("broken pipe"))
        {
            restart_mineru_and_wait(
                state,
                None,
                Duration::from_secs(90),
                "MinerU 健康检查未通过",
            )
            .await?;
            res = drv
                .parse_with_assets(attempt, &state.http, cancel.clone())
                .await;
        }
        match res {
            Ok((doc, ext))
                if tier == ParseTier::Flash
                    || parsed_has_searchable_text(&doc)
                    || (local && manual) =>
            {
                return Ok((doc, ext, tier))
            }
            Ok(_) => last_err = Some(format!("MinerU {} 档没有返回可检索文本。", tier.as_str())),
            Err(e) if e.to_string().to_ascii_lowercase().contains("not available") => {
                if local && manual {
                    return Err(format!("本地 MinerU 无法执行 {} 档重排：{e}。请确认对应模型包已安装并检查引擎配置。", tier.as_str()));
                }
                last_err = Some(e.to_string());
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(last_err.unwrap_or_else(|| "MinerU 解析失败。".into()))
}

fn is_placeholder_bbox(b: NormalizedRect) -> bool {
    (b.x0 - 0.05).abs() < 1e-4
        && (b.y0 - 0.05).abs() < 1e-4
        && (b.x1 - 0.95).abs() < 1e-4
        && (b.y1 - 0.95).abs() < 1e-4
}

fn should_use_native_flash_fast_path(
    explicit_manual: bool,
    tier: ParseTier,
    mode: ParseMode,
    file_format: &str,
    has_native_lines: bool,
) -> bool {
    !explicit_manual
        && tier == ParseTier::Flash
        && mode != ParseMode::Ocr
        && file_format == "pdf"
        && has_native_lines
}

fn is_two_column_prose_band(band: &[&NativeLineRect]) -> bool {
    let mut left_y = (f32::INFINITY, f32::NEG_INFINITY);
    let mut right_y = (f32::INFINITY, f32::NEG_INFINITY);
    let mut left_widths = Vec::new();
    let mut right_widths = Vec::new();
    for line in band {
        let w = line.bbox.width();
        if w < 0.48 && line.bbox.x1 <= 0.52 {
            left_y.0 = left_y.0.min(line.bbox.y0);
            left_y.1 = left_y.1.max(line.bbox.y1);
            left_widths.push(w);
        } else if w < 0.48 && line.bbox.x0 >= 0.48 {
            right_y.0 = right_y.0.min(line.bbox.y0);
            right_y.1 = right_y.1.max(line.bbox.y1);
            right_widths.push(w);
        }
    }
    if left_widths.len() < 3 || right_widths.len() < 3 {
        return false;
    }
    let overlap = (left_y.1.min(right_y.1) - left_y.0.max(right_y.0)).max(0.0);
    let total_span = (left_y.1.max(right_y.1) - left_y.0.min(right_y.0)).max(1e-4);
    let avg = |ws: &[f32]| ws.iter().sum::<f32>() / ws.len() as f32;
    (overlap >= 0.20 || overlap / total_span >= 0.55)
        && avg(&left_widths).max(avg(&right_widths)) >= 0.22
}

/// Column-aware native PDFKit paragraph clustering for background `FlashPreIndex` (`>= 40` alnum).
/// Segments lines into vertical bands separated by full-width lines (`width >= 0.55`) so
/// full-width content below a table or two-column band never reorders ahead of narrow lines.
fn build_native_flash_document(
    book_id: &str,
    page_idx: u32,
    engine_id: &str,
    lines: &[NativeLineRect],
) -> Option<ParsedDocument> {
    if lines
        .iter()
        .flat_map(|l| l.text.chars())
        .filter(|c| c.is_alphanumeric())
        .take(40)
        .count()
        < 40
    {
        return None;
    }
    let mut by_y: Vec<&NativeLineRect> =
        lines.iter().filter(|l| !l.text.trim().is_empty()).collect();
    by_y.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    fn flush_narrow_band<'a>(
        band: &mut Vec<&'a NativeLineRect>,
        out: &mut Vec<&'a NativeLineRect>,
    ) {
        if band.is_empty() {
            return;
        }
        if is_two_column_prose_band(band) {
            band.sort_by(|a, b| {
                let col = |l: &NativeLineRect| u8::from(l.bbox.center().0 >= 0.5);
                col(a)
                    .cmp(&col(b))
                    .then_with(|| a.bbox.y0.total_cmp(&b.bbox.y0))
                    .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
            });
            out.append(band);
        } else {
            // Natural row-by-row order (group lines sharing a visual row within Y tolerance, then X).
            band.sort_by(|a, b| {
                a.bbox
                    .y0
                    .total_cmp(&b.bbox.y0)
                    .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
            });
            let mut row: Vec<&'a NativeLineRect> = Vec::new();
            let mut row_y = 0.0_f32;
            let mut row_h = 0.0_f32;
            for line in band.drain(..) {
                let tol = row_h.max(line.bbox.height()).max(0.01) * 0.6;
                if row.is_empty() || (line.bbox.y0 - row_y).abs() <= tol {
                    if row.is_empty() {
                        row_y = line.bbox.y0;
                        row_h = line.bbox.height();
                    }
                    row.push(line);
                } else {
                    row.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
                    out.append(&mut row);
                    row_y = line.bbox.y0;
                    row_h = line.bbox.height();
                    row.push(line);
                }
            }
            if !row.is_empty() {
                row.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
                out.append(&mut row);
            }
        }
    }

    let mut ordered: Vec<&NativeLineRect> = Vec::with_capacity(by_y.len());
    let mut narrow_band: Vec<&NativeLineRect> = Vec::new();
    for line in by_y {
        if line.bbox.width() >= 0.55 {
            flush_narrow_band(&mut narrow_band, &mut ordered);
            ordered.push(line);
        } else {
            narrow_band.push(line);
        }
    }
    flush_narrow_band(&mut narrow_band, &mut ordered);

    let mut blocks: Vec<DocumentBlock> = Vec::new();
    for line in ordered {
        let text = line.text.trim();
        let merge = blocks.last().is_some_and(|p| {
            let lh = p.bbox.height().min(line.bbox.height()).max(0.01);
            let gap = line.bbox.y0 - p.bbox.y1;
            (p.bbox.x0 - line.bbox.x0).abs() < 0.14
                && (p.bbox.x1.min(line.bbox.x1) - p.bbox.x0.max(line.bbox.x0)) > 0.05
                && (-lh * 0.4..=lh * 1.45).contains(&gap)
        });
        if merge {
            let p = blocks.last_mut().unwrap();
            if p.text.ends_with('-') {
                p.text.pop();
            } else {
                p.text.push(' ');
            }
            p.text.push_str(text);
            if let Ok(r) = NormalizedRect::clamped(
                p.bbox.x0.min(line.bbox.x0),
                p.bbox.y0.min(line.bbox.y0),
                p.bbox.x1.max(line.bbox.x1),
                p.bbox.y1.max(line.bbox.y1),
            ) {
                p.bbox = r;
            }
        } else {
            let idx = blocks.len() as u32;
            blocks.push(DocumentBlock {
                id: format!("{book_id}-p{page_idx}-b{idx}"),
                page_idx,
                index: idx,
                block_type: BlockType::Text,
                bbox: line.bbox,
                content_html: None,
                text: text.into(),
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans: Vec::new(),
            });
        }
    }
    (!blocks.is_empty()).then(|| ParsedDocument {
        schema_version: "pdfkit-native-1.0".into(),
        doc_id: book_id.into(),
        tier: ParseTier::Flash,
        parse_mode: ParseMode::Auto,
        engine_id: engine_id.into(),
        pages: vec![ParsedPage {
            page_idx,
            width_pt: None,
            height_pt: None,
            blocks,
        }],
    })
}

async fn render_page_for_vlm(
    state: &AppState,
    book: &BookRecord,
    page_idx: u32,
    dpi: u32,
    max_edge_px: u32,
) -> Result<(Arc<Vec<u8>>, String, String), String> {
    if book.file_format != "pdf" {
        let meta = tokio::fs::metadata(&book.file_path)
            .await
            .map_err(|e| format!("读取原文元数据失败：{e}"))?;
        if meta.len() > MAX_REPARSE_FILE_BYTES {
            return Err("图像体积超过 200 MiB 处理上限，请先压缩后再试。".to_string());
        }
        let bytes = read_source_bytes(state, &book.file_path).await?;
        return Ok((
            bytes,
            format!("source.{}", book.file_format),
            mime_for_book_format(&book.file_format),
        ));
    }
    if !state.pdf_backend.is_available() {
        return Err("使用视觉 OCR 进行页级 PDF 解析需要原生 PDF 渲染桥接（macOS）。".into());
    }
    ensure_pdf_open(state, &book.id).await?;
    let (pdf, id) = (Arc::clone(&state.pdf_backend), book.id.clone());
    let img =
        tokio::task::spawn_blocking(move || pdf.render_page_jpeg(&id, page_idx, dpi, max_edge_px))
            .await
            .map_err(|e| format!("渲染 PDF 页面任务失败：{e}"))?
            .map_err(|e| format!("渲染 PDF 页面失败：{e}"))?;
    let ext = if img.mime_type == "image/jpeg" {
        "jpg"
    } else {
        "png"
    };
    Ok((
        Arc::new(img.bytes),
        format!("page_{page_idx}.{ext}"),
        img.mime_type,
    ))
}

async fn crop_vlm_image_blocks(
    state: &AppState,
    book_id: &str,
    page_idx: u32,
    doc: &mut ParsedDocument,
) {
    let Some(page) = doc.pages.first_mut() else {
        return;
    };
    for blk in &mut page.blocks {
        if !matches!(blk.block_type, BlockType::Image | BlockType::Chart) {
            continue;
        }
        blk.image_path = None;
        let b = blk.bbox;
        if b.width() < 0.02 || b.height() < 0.02 || (b.width() > 0.96 && b.height() > 0.96) {
            continue;
        }
        let req = TileRequest {
            doc_id: book_id.into(),
            page_idx,
            x: b.x0,
            y: b.y0,
            width: b.width(),
            height: b.height(),
            scale: 1.5,
            dark_mode_preserve_images: false,
        };
        let pdf = Arc::clone(&state.pdf_backend);
        let Ok(Ok(tile)) = tokio::task::spawn_blocking(move || pdf.render_tile(&req)).await else {
            continue;
        };
        let rel = format!("images/ovis_p{page_idx}_b{}.png", blk.index);
        let target = state.asset_root.join(book_id).join(&rel);
        let dir_ok = match target.parent() {
            Some(p) => tokio::fs::create_dir_all(p).await.is_ok(),
            None => false,
        };
        if dir_ok && tokio::fs::write(&target, &tile.png_bytes).await.is_ok() {
            blk.image_path = Some(rel);
        }
    }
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
    import_book_inner(&state, &file_path).await
}

pub(crate) async fn import_book_inner(
    state: &AppState,
    file_path: &str,
) -> Result<BookRecord, String> {
    let db = state.db_handle().await?;
    let src = PathBuf::from(file_path);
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
        let pdf_backend = Arc::clone(&state.pdf_backend);
        let id_for_open = book_id.clone();
        let file_for_open = dest_file.clone();
        if let Ok(Ok(cnt)) = tokio::task::spawn_blocking(move || {
            pdf_backend.open_document(&id_for_open, &file_for_open)
        })
        .await
        {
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
    let settings = load_app_settings(state).await?;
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
        let indexed = ensure_epub_indexed(state, &record).await?;
        return Ok(indexed);
    }

    if ext == "pdf" || is_image_format(&ext) {
        let pages = record.page_count.max(1);
        let indexed = db
            .list_indexed_pages(book_id.clone())
            .await
            .unwrap_or_default();
        let has_missing_page = (0..pages).any(|page| !indexed.contains(&page));
        if has_missing_page {
            let visible = [record.last_page_idx.min(pages.saturating_sub(1))];
            let target_tier =
                normalize_tier_for_engine(&ocr_provider, settings.service_hub.default_parse_tier);
            enqueue_flash_then_refine(
                &state.scheduler,
                &book_id,
                pages,
                &visible,
                target_tier,
                &ocr_provider,
            );
        }
    }

    Ok(record)
}

fn clear_source_bytes_for_book(state: &AppState, book_id: &str, removed_path: Option<&Path>) {
    let dir = state.asset_root.join(book_id);
    let mut cache = state.source_bytes.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = cache.as_ref() {
        let matches_book = removed_path.is_some_and(|p| p == cached.path.as_path())
            || cached.path.starts_with(&dir);
        if matches_book {
            *cache = None;
        }
    }
}

#[tauri::command]
pub async fn delete_book(state: State<'_, AppState>, book_id: String) -> Result<bool, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    state.scheduler.cancel_book(&book_id);
    state.pdf_backend.close_document(&book_id);
    state.tile_cache.invalidate_doc(&book_id);
    let removed_path = state
        .book_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&book_id);
    clear_source_bytes_for_book(&state, &book_id, removed_path.as_deref());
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
    reparse_page_inner(
        &state,
        book_id,
        page_idx,
        tier,
        parse_mode,
        provider_id,
        CancellationToken::new(),
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn reparse_page_inner(
    state: &AppState,
    book_id: String,
    page_idx: u32,
    tier: ParseTier,
    parse_mode: Option<ParseMode>,
    provider_id: Option<String>,
    cancel: CancellationToken,
    explicit_manual: bool,
) -> Result<ReparsePageResult, String> {
    if cancel.is_cancelled() {
        return Err(folio_core::OcrError::Canceled.to_string());
    }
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
    let chosen_provider = canonical_ocr_provider_id(
        &provider_id
            .or_else(|| ocr_route.and_then(|r| r.provider_id.clone()))
            .unwrap_or_else(|| "mineru_local".to_string()),
    )
    .to_string();
    let mode = parse_mode.unwrap_or(settings.service_hub.default_parse_mode);

    // Pre-fetch native PDFKit lines once when available: used by FlashPreIndex fast-path,
    // Basic/Flash VLM BboxAligner, and post-OCR native inline-math repair.
    let native_lines = if book.file_format == "pdf"
        && state.pdf_backend.is_available()
        && ensure_pdf_open(state, &book_id).await.is_ok()
    {
        let (pdf, id) = (Arc::clone(&state.pdf_backend), book_id.clone());
        tokio::task::spawn_blocking(move || {
            pdf.extract_line_rects(&id, page_idx).unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    let fast_doc = should_use_native_flash_fast_path(
        explicit_manual,
        tier,
        mode,
        &book.file_format,
        !native_lines.is_empty(),
    )
    .then(|| build_native_flash_document(&book_id, page_idx, &chosen_provider, &native_lines))
    .flatten();

    let effective_tier = normalize_tier_for_engine(&chosen_provider, tier);

    let (mut parsed, raw_snapshot_bytes) = if let Some(doc) = fast_doc {
        let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
        (doc, raw)
    } else {
        parse_via_provider(
            state,
            &settings,
            &book,
            ocr_route,
            &chosen_provider,
            page_idx,
            effective_tier,
            mode,
            explicit_manual,
            &native_lines,
            cancel.clone(),
        )
        .await?
    };

    if cancel.is_cancelled() {
        return Err(folio_core::OcrError::Canceled.to_string());
    }
    normalize_single_page_blocks(&mut parsed, &book_id, page_idx);
    if parsed.schema_version != "pdfkit-native-1.0" {
        if !native_lines.is_empty() {
            let native_text = native_lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if !native_text.trim().is_empty() {
                repair_parsed_document_from_native(
                    &mut parsed,
                    &HashMap::from([(page_idx, native_text)]),
                );
            }
        }
        repair_parsed_document_ocr_text(&mut parsed);
    }

    persist_parsed_document(&db, &parsed, &raw_snapshot_bytes)
        .await
        .map_err(|e| e.to_string())?;
    let rows = db
        .list_book_blocks(book_id.clone(), Some(page_idx))
        .await
        .map_err(|e| e.to_string())?;
    let latest_tier = db
        .get_book(book_id.clone())
        .await
        .ok()
        .flatten()
        .map(|b| b.parse_tier)
        .unwrap_or(book.parse_tier);
    let effective_tier = next_book_parse_tier(&latest_tier, parsed.tier, explicit_manual);
    let _ = db
        .update_book_parse_meta(
            book_id.clone(),
            effective_tier.as_str().to_string(),
            format!("{mode:?}").to_lowercase(),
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

#[allow(clippy::too_many_arguments)]
async fn parse_via_provider(
    state: &AppState,
    settings: &AppSettings,
    book: &BookRecord,
    ocr_route: Option<&CapabilityRoute>,
    chosen_provider: &str,
    page_idx: u32,
    tier: ParseTier,
    mode: ParseMode,
    explicit_manual: bool,
    native_lines: &[NativeLineRect],
    cancel: CancellationToken,
) -> Result<(ParsedDocument, Vec<u8>), String> {
    let (profile, api_key, provider_override) =
        resolve_provider_and_key(state, settings, chosen_provider).await?;
    let base_override = provider_override.as_ref().and_then(|o| o.base_url.clone());
    let model_override = resolve_ocr_model_override(chosen_provider, ocr_route, &profile);
    let base_url = base_override
        .clone()
        .unwrap_or_else(|| profile.base_url.clone());
    let is_pdf = book.file_format == "pdf";

    if profile.protocol == ProviderProtocol::LocalVlmOcr {
        let vp = vlm_ocr_profile(&profile.id)
            .ok_or_else(|| format!("未注册本地视觉 OCR 引擎配置：{}", profile.id))?;
        let managed =
            LocalVlmRuntimeManager::external_endpoint_override(vp, base_override.as_deref())
                .is_none();
        let _permit = explicit_manual.then(|| state.local_vlm_sem.acquire());
        let _permit_guard = match _permit {
            Some(f) => f.await.ok(),
            None => None,
        };
        if managed {
            let already_running = {
                let mut mgr = state.local_vlm.lock().await;
                mgr.set_network_policy(
                    settings.service_hub.offline_lock,
                    state.http.subprocess_proxy_env(),
                );
                mgr.is_running()
            };
            if !already_running {
                stop_idle_mineru_for_16gb(state).await;
            }
        }
        let model_dir = expand_user_path(&settings.service_hub.model_dir);
        let (endpoint, weights, _in_flight) = ensure_local_vlm_ready(
            &state.local_vlm,
            vp,
            model_override.as_deref(),
            base_override.as_deref(),
            &model_dir,
            &state.http,
            Duration::from_secs(90),
            cancel.clone(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let (img_bytes, file_name, mime) = render_page_for_vlm(
            state,
            book,
            page_idx,
            vp.default_dpi,
            vp.max_edge_px.min(folio_core::MAX_TILE_EDGE_PX),
        )
        .await?;
        let has_native = is_pdf && !native_lines.is_empty();
        let drv = VlmOcrDriver::local_endpoint(*vp, endpoint, weights.active_model_id, api_key);
        let req = build_ocr_request(
            &book.id,
            file_name,
            img_bytes,
            mime,
            is_pdf,
            tier,
            ParseMode::Ocr,
            page_idx,
            vp.default_dpi,
            None,
        );
        let mut doc = drv
            .parse(req, &state.http, cancel)
            .await
            .map_err(|e| e.to_string())?;
        if !matches!(tier, ParseTier::Advanced) && has_native {
            if let Some(page) = doc.pages.first_mut() {
                // Refine image-space XY-cut visual bboxes with exact PDFKit NativeLineRects when
                // available. If native alignment matches 0 blocks, keep the already-localized
                // XY-cut visual bboxes intact rather than overwriting them with dummy slices;
                // only interpolate if placeholder [0.05, 0.05, 0.95, 0.95] rects remain.
                let aligned = BboxAligner::align_blocks(&mut page.blocks, native_lines);
                if aligned == 0 && page.blocks.iter().any(|blk| is_placeholder_bbox(blk.bbox)) {
                    let flags: Vec<bool> = page
                        .blocks
                        .iter()
                        .map(|blk| !is_placeholder_bbox(blk.bbox))
                        .collect();
                    interpolate_unaligned_bboxes(&mut page.blocks, &flags);
                }
            }
        }
        if is_pdf && state.pdf_backend.is_available() {
            crop_vlm_image_blocks(state, &book.id, page_idx, &mut doc).await;
        }
        let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
        return Ok((doc, raw));
    }

    let meta = tokio::fs::metadata(&book.file_path)
        .await
        .map_err(|e| format!("读取原文元数据失败：{e}"))?;
    if meta.len() > MAX_REPARSE_FILE_BYTES {
        return Err("文档体积超过 200 MiB 上传上限，请先拆分或使用本地页级渲染。".to_string());
    }
    let dpi = settings.service_hub.memory_budget.pdf_render_dpi;

    if matches!(chosen_provider, "mineru_local" | "mineru_cloud") {
        let local = chosen_provider == "mineru_local";
        let _permit = if local && explicit_manual {
            state.mineru_sem.acquire().await.ok()
        } else {
            None
        };
        let advertised = if local {
            ensure_local_mineru_for_tier(state, settings, tier, explicit_manual).await?
        } else {
            Vec::new()
        };
        let file_bytes = read_source_bytes(state, &book.file_path).await?;
        let req = build_ocr_request(
            &book.id,
            format!("source.{}", book.file_format),
            file_bytes,
            mime_for_book_format(&book.file_format),
            is_pdf,
            tier,
            mode,
            page_idx,
            dpi,
            model_override,
        );
        let drv = if local {
            MinerUV1Driver::local(base_url, api_key)
        } else {
            let mut d = MinerUV1Driver::cloud(
                api_key.ok_or_else(|| "未配置 MinerU 云端 API Key。".to_string())?,
            );
            if let Some(ov) = base_override.filter(|s| !s.trim().is_empty()) {
                d.base_url = ov.trim_end_matches('/').to_string();
            }
            d
        };
        let (mut doc, extracted, used_tier) = parse_mineru_best_available(
            state,
            &drv,
            req,
            local,
            explicit_manual,
            advertised,
            cancel,
        )
        .await?;
        persist_extracted_images(&state.asset_root, &book.id, &extracted.images).await?;
        doc.tier = used_tier;
        return Ok((doc, extracted.middle_json));
    }

    if let Some(kind) = structured_ocr_kind_for_provider(chosen_provider) {
        let file_bytes = read_source_bytes(state, &book.file_path).await?;
        let engine_dpi = normalize_dpi_for_engine(chosen_provider, dpi);
        let req = build_ocr_request(
            &book.id,
            format!("source.{}", book.file_format),
            file_bytes,
            mime_for_book_format(&book.file_format),
            is_pdf,
            tier,
            mode,
            page_idx,
            engine_dpi,
            model_override,
        );
        let app_id = if kind == StructuredOcrKind::TextInXParse {
            state.secrets.get_key("textin_app_id").await.ok().flatten()
        } else {
            None
        };
        let doc = StructuredDocApiDriver::new(kind, base_url, api_key, app_id)
            .parse(req, &state.http, cancel)
            .await
            .map_err(|e| e.to_string())?;
        let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
        return Ok((doc, raw));
    }

    if profile.capabilities.contains(&CapabilityId::VisionQa)
        || profile.capabilities.contains(&CapabilityId::Ocr)
    {
        let model = model_override
            .ok_or_else(|| format!("供应商 {chosen_provider} 未配置视觉 OCR 模型 ID。"))?;
        let (img_bytes, file_name, mime) =
            render_page_for_vlm(state, book, page_idx, dpi, folio_core::MAX_TILE_EDGE_PX).await?;
        let inner_gw =
            build_llm_gateway_with_override(profile, api_key, provider_override.as_ref());
        let ov = provider_override
            .as_ref()
            .or_else(|| settings.service_hub.provider_overrides.get(chosen_provider));
        let gw: Box<dyn folio_core::LlmGateway> = Box::new(OverrideLlmGateway {
            inner: inner_gw,
            clear_thinking: ov.and_then(|o| o.clear_thinking_enabled),
            provider_pin: ov.and_then(|o| o.provider_pin.clone()),
            reasoning_level: ov.and_then(|o| o.reasoning_level),
        });
        let req = build_ocr_request(
            &book.id,
            file_name,
            img_bytes,
            mime,
            is_pdf,
            tier,
            ParseMode::Ocr,
            page_idx,
            dpi,
            None,
        );
        let doc = VisionLlmOcrDriver::new(gw, model, chosen_provider.to_string())
            .parse(req, &state.http, cancel)
            .await
            .map_err(|e| e.to_string())?;
        let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
        return Ok((doc, raw));
    }

    Err(format!(
        "暂不支持直接使用 {chosen_provider} 作为页级 PDF 解析引擎。"
    ))
}

#[tauri::command]
pub async fn get_pdf_page_info(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<PdfPageInfo, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    ensure_pdf_open(&state, &book_id).await?;
    let pdf_backend = Arc::clone(&state.pdf_backend);
    tokio::task::spawn_blocking(move || pdf_backend.page_info(&book_id, page_idx))
        .await
        .map_err(|e| format!("读取 PDF 页面信息任务失败：{e}"))?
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
    let pdf_backend = Arc::clone(&state.pdf_backend);
    tokio::task::spawn_blocking(move || -> Result<Vec<ParsedBlockRow>, String> {
        let page_count = pdf_backend
            .page_count(&book_id)
            .map_err(|e| e.to_string())?;
        let mut blocks = Vec::new();
        for page_idx in 0..page_count {
            let lines = pdf_backend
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
    })
    .await
    .map_err(|e| format!("提取 PDF 原生文本块任务失败：{e}"))?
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
        let epub_path = PathBuf::from(&book.file_path);
        let chapters = tokio::task::spawn_blocking(move || extract_epub_chapters(&epub_path))
            .await
            .map_err(|e| format!("EPUB 目录抽取任务失败：{e}"))?
            .map_err(|e| e.to_string())?;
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
    let pdf_backend = Arc::clone(&state.pdf_backend);
    tokio::task::spawn_blocking(move || pdf_backend.extract_toc(&book_id))
        .await
        .map_err(|e| format!("提取 PDF 目录任务失败：{e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_epub_chapter(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<EpubChapterPayload, String> {
    get_epub_chapter_inner(&state, book_id, page_idx).await
}

pub async fn get_epub_chapter_inner(
    state: &AppState,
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
    let indexed = ensure_epub_indexed(state, &book).await?;
    let epub_path = PathBuf::from(&indexed.file_path);
    let chapter =
        tokio::task::spawn_blocking(move || extract_epub_chapter_at(&epub_path, page_idx))
            .await
            .map_err(|e| format!("EPUB 章节抽取任务失败：{e}"))?
            .map_err(|e| e.to_string())?;
    let page_count = indexed.page_count.max(chapter.index + 1);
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
    let db = state.db_handle().await?;
    let indexed_pages = db
        .list_indexed_pages(book.id.clone())
        .await
        .map_err(|e| e.to_string())?;
    if !indexed_pages.is_empty() {
        if book.page_count > 0 {
            return Ok(book.clone());
        }
        let mut updated = book.clone();
        updated.page_count = indexed_pages.len() as u32;
        updated.updated_at = unix_now_ms();
        db.upsert_book(updated.clone())
            .await
            .map_err(|e| e.to_string())?;
        return Ok(updated);
    }

    type IndexedPageBatch = (u32, Vec<ParsedBlockRow>);
    let path = PathBuf::from(&book.file_path);
    let book_id = book.id.clone();
    let (chapter_count, pages_batch) =
        tokio::task::spawn_blocking(move || -> Result<(u32, Vec<IndexedPageBatch>), String> {
            let chapters = extract_epub_chapters(&path).map_err(|e| e.to_string())?;
            let count = chapters.len() as u32;
            let pages = chapters
                .into_iter()
                .map(|chapter| {
                    let tokenized_text = tokenize_for_fts(&chapter.text);
                    let row = ParsedBlockRow {
                        id: format!("{book_id}-epub-{}", chapter.index),
                        book_id: book_id.clone(),
                        page_idx: chapter.index,
                        block_index: 0,
                        block_type: "paragraph".into(),
                        bbox_json: "{}".into(),
                        tokenized_text,
                        text: chapter.text,
                        content_html: Some(chapter.html),
                        latex: None,
                        image_path: None,
                        level: Some(1),
                        rotation_deg: 0.0,
                    };
                    (chapter.index, vec![row])
                })
                .collect();
            Ok((count, pages))
        })
        .await
        .map_err(|e| format!("EPUB 抽取任务失败：{e}"))??;

    db.replace_book_blocks_batch(book.id.clone(), pages_batch)
        .await
        .map_err(|e| e.to_string())?;

    let mut updated = book.clone();
    updated.page_count = chapter_count;
    updated.parse_tier = "flash".to_string();
    updated.updated_at = unix_now_ms();
    db.upsert_book(updated.clone())
        .await
        .map_err(|e| e.to_string())?;
    Ok(updated)
}

async fn ensure_pdf_open(state: &AppState, book_id: &str) -> Result<(), String> {
    let pdf_probe = Arc::clone(&state.pdf_backend);
    let probe_id = book_id.to_string();
    if tokio::task::spawn_blocking(move || pdf_probe.page_count(&probe_id).is_ok())
        .await
        .unwrap_or(false)
    {
        return Ok(());
    }
    let db = state.db_handle().await?;
    let book = db
        .get_book(book_id.to_string())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该文档记录。".to_string())?;
    let pdf_backend = Arc::clone(&state.pdf_backend);
    let doc_id = book_id.to_string();
    let file_path = PathBuf::from(&book.file_path);
    let count = tokio::task::spawn_blocking(move || pdf_backend.open_document(&doc_id, &file_path))
        .await
        .map_err(|e| format!("打开 PDF 文档任务失败：{e}"))?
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
    blocks: Vec<ParsedBlockRow>,
) -> Result<usize, String> {
    validate_doc_id(&book_id).map_err(|e| e.to_string())?;
    let db = state.db_handle().await?;
    let blocks = tokio::task::spawn_blocking(move || {
        let mut out = blocks;
        for b in &mut out {
            if b.tokenized_text.trim().is_empty() && !b.text.trim().is_empty() {
                b.tokenized_text = tokenize_for_fts(&b.text);
            }
        }
        out
    })
    .await
    .map_err(|e| format!("分词索引任务失败：{e}"))?;
    let n = blocks.len();
    db.replace_page_blocks(book_id, page_idx, blocks)
        .await
        .map_err(|e| e.to_string())?;
    Ok(n)
}

// ---- LLM & Companion ----

async fn resolve_provider_and_key(
    state: &AppState,
    settings: &AppSettings,
    provider_id: &str,
) -> Result<(ProviderProfile, Option<String>, Option<ProviderOverride>), String> {
    let profile = settings
        .service_hub
        .resolved_providers()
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
    let provider_override = settings
        .service_hub
        .provider_overrides
        .get(provider_id)
        .cloned();
    Ok((profile, api_key, provider_override))
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    provider_id: String,
    base_url: Option<String>,
    api_protocol: Option<CustomGatewayProtocol>,
    custom_headers: Option<BTreeMap<String, String>>,
    extra_body: Option<serde_json::Map<String, serde_json::Value>>,
) -> Result<Vec<String>, String> {
    test_provider_connection_inner(
        &state,
        &provider_id,
        base_url,
        api_protocol,
        custom_headers,
        extra_body,
    )
    .await
}

pub(crate) async fn test_provider_connection_inner(
    state: &AppState,
    provider_id: &str,
    base_url: Option<String>,
    api_protocol: Option<CustomGatewayProtocol>,
    custom_headers: Option<BTreeMap<String, String>>,
    extra_body: Option<serde_json::Map<String, serde_json::Value>>,
) -> Result<Vec<String>, String> {
    let settings = load_app_settings(state).await?;
    let (profile, api_key, saved_override) =
        resolve_provider_and_key(state, &settings, provider_id).await?;

    let mut effective_override = saved_override.unwrap_or_default();
    if let Some(draft_url) = base_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        effective_override.base_url = Some(draft_url);
    }
    if let Some(proto) = api_protocol {
        effective_override.api_protocol = Some(proto);
    }
    if let Some(headers) = custom_headers {
        validate_custom_headers(&headers).map_err(|e| e.to_string())?;
        effective_override.custom_headers = headers;
    } else if !effective_override.custom_headers.is_empty() {
        validate_custom_headers(&effective_override.custom_headers).map_err(|e| e.to_string())?;
    }
    if let Some(extra) = extra_body {
        effective_override.extra_body = Some(extra);
    }

    if profile.protocol == ProviderProtocol::GoogleTranslateFree {
        let probe_url = effective_override
            .base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&profile.base_url);
        translate_via_google_free(
            &state.http,
            probe_url,
            "hello",
            "auto",
            "zh-CN",
            CancellationToken::new(),
        )
        .await
        .map_err(|e| e.to_string())?;
        return Ok(vec![GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string()]);
    }

    if profile.protocol == ProviderProtocol::LocalVlmOcr {
        let vlm_profile = vlm_ocr_profile(&profile.id)
            .ok_or_else(|| format!("未注册本地视觉 OCR 引擎配置：{}", profile.id))?;
        let external = LocalVlmRuntimeManager::external_endpoint_override(
            vlm_profile,
            effective_override.base_url.as_deref(),
        );
        if external.is_some() {
            let gw = build_llm_gateway_with_override(profile, api_key, Some(&effective_override));
            return gw.list_models(&state.http).await.map_err(|e| e.to_string());
        }
        // If Folio's managed local VLM server is already warm, confirm liveness via `/health`
        // and still return clean catalog model IDs (never raw filesystem paths from `/v1/models`).
        let running_url = {
            let mut mgr = state.local_vlm.lock().await;
            mgr.is_running().then(|| mgr.active_base_url()).flatten()
        };
        if let Some(url) = running_url {
            let (healthy, status) = check_llama_server_health(&state.http, &url).await;
            if !healthy {
                return Err(format!(
                    "本地视觉 OCR 进程正在运行但健康检查未通过：{status}"
                ));
            }
        }
        // Verify local binary + GGUF weights and return clean catalog model IDs consistently
        // for both warm and cold managed states.
        let model_dir = expand_user_path(&settings.service_hub.model_dir);
        let default_models = profile.default_models.clone();
        return tokio::task::spawn_blocking(move || {
            if resolve_llama_server_binary().is_none() {
                return Err(
                    "未检测到本机 llama-server 运行时。请先安装 MinerU 运行环境或执行 brew install llama.cpp。"
                        .to_string(),
                );
            }
            let primary = resolve_local_vlm_weights(vlm_profile, None, &model_dir).map_err(|_| {
                format!(
                    "本地尚未下载 {} 权重（需要主模型与 mmproj-bf16 文件）。请点击「一键下载」或在模型目录放入权重后重试。",
                    vlm_profile.model_hub_id
                )
            })?;
            let mut detected = Vec::new();
            for cand in &default_models {
                if let Ok(w) = resolve_local_vlm_weights(vlm_profile, Some(cand), &model_dir) {
                    let stem = w
                        .model_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    let matches_cand = cand
                        .split('-')
                        .next_back()
                        .is_some_and(|q| stem.contains(&q.to_ascii_uppercase()));
                    if matches_cand && !detected.contains(cand) {
                        detected.push(cand.clone());
                    }
                }
            }
            if detected.is_empty() {
                detected.push(primary.active_model_id);
            }
            Ok(detected)
        })
        .await
        .map_err(|e| format!("检查本地视觉 OCR 就绪状态任务失败：{e}"))?;
    }

    let gw = build_llm_gateway_with_override(profile, api_key, Some(&effective_override));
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
    let (profile, api_key, provider_override) =
        resolve_provider_and_key(state, settings, emb_provider_id)
            .await
            .ok()?;
    let gw = build_llm_gateway_with_override(profile, api_key, provider_override.as_ref());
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

struct ResolvedRerankerTarget {
    provider_id: String,
    profile: ProviderProfile,
    api_key: Option<String>,
    provider_override: Option<ProviderOverride>,
    model_id: String,
}

async fn resolve_reranker_target(
    state: &AppState,
    settings: &AppSettings,
) -> Option<ResolvedRerankerTarget> {
    let route = settings.service_hub.routes.iter().find(|r| {
        r.capability == CapabilityId::Reranker && r.enabled && r.target != RouteTargetKind::Disabled
    })?;
    let Some(provider_id) = route
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        tracing::warn!("Reranker 路由已启用但未指定供应商，回退至 RRF 顺序");
        return None;
    };
    let (profile, api_key, provider_override) = match resolve_provider_and_key(
        state,
        settings,
        provider_id,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            tracing::warn!(provider = %provider_id, error = %err, "加载 Reranker 供应商失败，回退至 RRF 顺序");
            return None;
        }
    };
    let offline_locked = settings.service_hub.offline_lock || state.http.is_offline_locked();
    if profile.kind == ProviderKind::Cloud {
        if offline_locked {
            tracing::warn!(provider = %provider_id, "严格离线锁已开启，跳过云端 Reranker 并回退至 RRF 顺序");
            return None;
        }
        if profile.requires_api_key && api_key.is_none() {
            tracing::warn!(provider = %provider_id, "云端 Reranker 缺少 API Key，回退至 RRF 顺序");
            return None;
        }
    }
    let model_id = route
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            profile
                .default_models
                .iter()
                .find(|m| m.to_ascii_lowercase().contains("rerank"))
                .cloned()
        });
    let Some(model_id) = model_id else {
        tracing::warn!(provider = %provider_id, "Reranker 路由未配置模型 ID，回退至 RRF 顺序");
        return None;
    };
    Some(ResolvedRerankerTarget {
        provider_id: provider_id.to_string(),
        profile,
        api_key,
        provider_override,
        model_id,
    })
}

fn renumber_citations(
    mut citations: Vec<CitationCandidate>,
    top_n: usize,
) -> Vec<CitationCandidate> {
    citations.truncate(top_n);
    for (idx, item) in citations.iter_mut().enumerate() {
        item.ref_id = (idx as u32) + 1;
    }
    citations
}

fn apply_rerank_and_renumber(
    candidates: Vec<CitationCandidate>,
    items: &[RerankItem],
    top_n: usize,
) -> Vec<CitationCandidate> {
    if candidates.is_empty() || top_n == 0 {
        return Vec::new();
    }
    let mut ranked = items.to_vec();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(top_n.min(candidates.len()));
    for item in ranked {
        if out.len() >= top_n {
            break;
        }
        if item.index >= candidates.len() || !seen.insert(item.index) {
            continue;
        }
        let mut selected = candidates[item.index].clone();
        selected.score = item.score;
        out.push(selected);
    }
    if out.is_empty() {
        return renumber_citations(candidates, top_n);
    }
    renumber_citations(out, top_n)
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
        None,
    )
    .await?
    .ok_or_else(|| "尚未配置对话模型或密钥，请前往「设置 → 服务与模型」配置。".to_string())?;
    let ResolvedGenerationTarget {
        provider_id,
        profile,
        api_key,
        provider_override,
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

    const FINAL_CITATION_TOP_K: usize = 6;
    const RERANK_COARSE_POOL_K: usize = 18;
    let reranker = resolve_reranker_target(&state, &settings).await;
    let coarse_k = if reranker.is_some() {
        RERANK_COARSE_POOL_K
    } else {
        FINAL_CITATION_TOP_K
    };
    let raw_citations = hybrid_retrieve(
        &db,
        args.book_id.clone(),
        &retrieval_query,
        emb_ref,
        coarse_k,
    )
    .await
    .map_err(|e| e.to_string())?;

    let citations = if let Some(rr) = reranker {
        if raw_citations.len() > 1 {
            let docs: Vec<String> = raw_citations.iter().map(|c| c.snippet.clone()).collect();
            let rr_gw = build_llm_gateway_with_override(
                rr.profile,
                rr.api_key,
                rr.provider_override.as_ref(),
            );
            match rr_gw
                .rerank(
                    &rr.model_id,
                    &retrieval_query,
                    &docs,
                    FINAL_CITATION_TOP_K,
                    &state.http,
                )
                .await
            {
                Ok(items) => apply_rerank_and_renumber(raw_citations, &items, FINAL_CITATION_TOP_K),
                Err(err) => {
                    tracing::warn!(
                        provider = %rr.provider_id,
                        model = %rr.model_id,
                        error = %err,
                        "Reranker 重排失败，回退至 RRF 顺序"
                    );
                    renumber_citations(raw_citations, FINAL_CITATION_TOP_K)
                }
            }
        } else {
            renumber_citations(raw_citations, FINAL_CITATION_TOP_K)
        }
    } else {
        renumber_citations(raw_citations, FINAL_CITATION_TOP_K)
    };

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
        let history = db
            .list_messages(conv_id.clone())
            .await
            .map_err(|e| format!("读取会话历史消息失败：{e}"))?;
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
    let effective_ov = provider_override
        .as_ref()
        .or_else(|| settings.service_hub.provider_overrides.get(&provider_id));
    if let Some(ov) = effective_ov {
        req.clear_thinking = ov.clear_thinking_enabled;
        req.provider_pin = ov.provider_pin.clone();
    }
    req.reasoning_level =
        folio_core::providers::llm::resolve_effective_reasoning_level(req.thinking, effective_ov);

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

    let gw = build_llm_gateway_with_override(profile, api_key, provider_override.as_ref());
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

    db.insert_message(MessageRecord {
        id: format!("msg_{}", folio_core::new_uuid()),
        conversation_id: conv_id.clone(),
        role: "user".into(),
        content: args.question,
        reasoning_content: None,
        citations_json: "[]".into(),
        created_at: now,
    })
    .await
    .map_err(|e| format!("保存用户消息失败：{e}"))?;

    let reply_id = format!("msg_{}", folio_core::new_uuid());
    let citations_json = serde_json::to_string(&citations).unwrap_or_else(|_| "[]".into());
    db.insert_message(MessageRecord {
        id: reply_id.clone(),
        conversation_id: conv_id.clone(),
        role: "assistant".into(),
        content: validated.sanitized_text.clone(),
        reasoning_content: resp.reasoning_content.clone(),
        citations_json,
        created_at: now + 1,
    })
    .await
    .map_err(|e| format!("保存助手回复失败：{e}"))?;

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
    translate_blocks_inner(
        &state,
        book_id,
        blocks,
        source_lang,
        target_lang,
        glossary_hash,
    )
    .await
}

pub(crate) async fn translate_blocks_inner(
    state: &AppState,
    book_id: Option<String>,
    blocks: Vec<TranslateBlockInput>,
    source_lang: String,
    target_lang: String,
    glossary_hash: Option<String>,
) -> Result<Vec<TranslateBlockResult>, String> {
    let db = state.db_handle().await?;
    let settings = load_app_settings(state).await?;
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

    let effective_target_lang = if target_lang.trim().is_empty() {
        settings.service_hub.translation_target_lang.clone()
    } else {
        target_lang
    };

    // Route explicitly configured to keyless Google Translate runs directly via HttpClient.
    if let Some(route) = effective {
        if route.enabled
            && route.target != RouteTargetKind::Disabled
            && route.provider_id.as_deref() == Some("google_translate")
        {
            let base_url = settings
                .service_hub
                .provider_overrides
                .get("google_translate")
                .and_then(|o| o.base_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(GOOGLE_TRANSLATE_FREE_BASE_URL);
            return translate_blocks_google_free_cached(
                &db,
                &state.http,
                base_url,
                book_id.as_deref(),
                &source_lang,
                &effective_target_lang,
                glossary_hash.as_deref().unwrap_or(""),
                settings.service_hub.latex_shield_enabled,
                blocks,
                CancellationToken::new(),
            )
            .await
            .map_err(|e| e.to_string());
        }
    }

    let resolved = resolve_generation_target(
        state,
        &settings,
        CapabilityId::Translation,
        effective,
        None,
        None,
        false,
        None,
    )
    .await?
    .ok_or_else(|| "未配置翻译模型，请前往「设置 → 服务与模型」设置。".to_string())?;
    let ResolvedGenerationTarget {
        provider_id,
        profile,
        api_key,
        provider_override,
        model_id,
    } = resolved;

    if profile.protocol == ProviderProtocol::GoogleTranslateFree {
        let base_url = provider_override
            .as_ref()
            .and_then(|o| o.base_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&profile.base_url);
        return translate_blocks_google_free_cached(
            &db,
            &state.http,
            base_url,
            book_id.as_deref(),
            &source_lang,
            &effective_target_lang,
            glossary_hash.as_deref().unwrap_or(""),
            settings.service_hub.latex_shield_enabled,
            blocks,
            CancellationToken::new(),
        )
        .await
        .map_err(|e| e.to_string());
    }

    let inner_gw = build_llm_gateway_with_override(profile, api_key, provider_override.as_ref());
    let ov = provider_override
        .as_ref()
        .or_else(|| settings.service_hub.provider_overrides.get(&provider_id));
    let gw = OverrideLlmGateway {
        inner: inner_gw,
        clear_thinking: ov.and_then(|o| o.clear_thinking_enabled),
        provider_pin: ov.and_then(|o| o.provider_pin.clone()),
        reasoning_level: ov.and_then(|o| o.reasoning_level),
    };

    translate_blocks_cached(
        &db,
        &gw,
        &state.http,
        book_id.as_deref(),
        &model_id,
        &source_lang,
        &effective_target_lang,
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

fn render_excerpts_markdown(items: &[ExcerptRecord]) -> String {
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
    out
}

#[tauri::command]
pub async fn export_excerpts_markdown(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<String, String> {
    let db = state.db_handle().await?;
    let items = db.list_excerpts(book_id).await.map_err(|e| e.to_string())?;
    Ok(render_excerpts_markdown(&items))
}

#[tauri::command]
pub async fn export_excerpts_to_file(
    state: State<'_, AppState>,
    book_id: Option<String>,
    output_path: String,
) -> Result<usize, String> {
    export_excerpts_to_file_inner(&state, book_id, &output_path).await
}

pub(crate) async fn export_excerpts_to_file_inner(
    state: &AppState,
    book_id: Option<String>,
    output_path: &str,
) -> Result<usize, String> {
    let trimmed = output_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("导出文件路径无效。".to_string());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() || path.file_name().is_none() {
        return Err("导出路径必须是完整的本地文件路径。".to_string());
    }
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err("导出路径缺少有效的父目录。".to_string());
    };
    let parent_buf = parent.to_path_buf();

    let db = state.db_handle().await?;
    let items = db.list_excerpts(book_id).await.map_err(|e| e.to_string())?;
    let count = items.len();
    let md = render_excerpts_markdown(&items);

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        use std::io::Write;
        if !parent_buf.is_dir() {
            return Err("导出目标的父目录不存在。".to_string());
        }
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                return Err("出于安全限制，拒绝覆盖符号链接目标。".to_string());
            }
            if meta.is_dir() {
                return Err("导出目标路径是目录而非文件。".to_string());
            }
        }
        let tmp_path = parent_buf.join(format!(".folio_excerpts_{}.tmp", folio_core::new_uuid()));
        let write_res = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(md.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&tmp_path, &path)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("写入摘录文件失败：{err}"));
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("写入摘录文件任务失败：{e}"))??;

    Ok(count)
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
    let dict = tokio::task::spawn_blocking(move || -> Result<Arc<MdxDictionary>, String> {
        if !p.is_file() {
            return Err("未找到指定的 .mdx 词典文件。".to_string());
        }
        MdxDictionary::open(&p)
            .map(Arc::new)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("加载词典任务失败：{e}"))??;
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
    lookup_word_inner(&state, &word).await
}

pub async fn lookup_word_inner(
    state: &AppState,
    word: &str,
) -> Result<Option<DictLookupHit>, String> {
    let db = state.db_handle().await?;
    let dicts: Vec<DictionaryRecord> = db
        .list_dictionaries()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|d| d.enabled)
        .collect();
    if dicts.is_empty() {
        return Ok(None);
    }
    let dict_cache = Arc::clone(&state.dict_cache);
    let query = word.to_string();
    tokio::task::spawn_blocking(move || -> Option<DictLookupHit> {
        for d in dicts {
            let cached = {
                dict_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&d.file_path)
                    .cloned()
            };
            let loaded = if let Some(hit) = cached {
                hit
            } else {
                match MdxDictionary::open(Path::new(&d.file_path)) {
                    Ok(dict) => {
                        let opened = Arc::new(dict);
                        dict_cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(d.file_path.clone(), Arc::clone(&opened));
                        opened
                    }
                    Err(err) => {
                        tracing::warn!(
                            dict_id = %d.id,
                            dict_name = %d.name,
                            path = %d.file_path,
                            error = %err,
                            "词典文件缺失或损坏，跳过并继续查询后续已启用词典"
                        );
                        continue;
                    }
                }
            };
            match loaded.lookup(&query) {
                Ok(Some(entry)) => {
                    return Some(DictLookupHit {
                        word: entry.word,
                        resolved_word: entry.resolved_word,
                        dict_name: d.name,
                        html: entry.html,
                    });
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(
                        dict_id = %d.id,
                        dict_name = %d.name,
                        path = %d.file_path,
                        error = %err,
                        "词典查询失败，跳过并继续查询后续已启用词典"
                    );
                    dict_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&d.file_path);
                }
            }
        }
        None
    })
    .await
    .map_err(|e| format!("查词任务失败：{e}"))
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
pub async fn export_backup(
    state: State<'_, AppState>,
    output_path: String,
) -> Result<BackupManifest, String> {
    export_backup_inner(&state, Path::new(&output_path)).await
}

pub async fn export_backup_inner(
    state: &AppState,
    output_path: &Path,
) -> Result<BackupManifest, String> {
    let db_path = state.data_dir.join("folio.db");
    let asset_root = state.asset_root.clone();
    let out_path = output_path.to_path_buf();
    tokio::task::spawn_blocking(move || export_library_backup(&db_path, &asset_root, &out_path))
        .await
        .map_err(|e| format!("备份导出任务失败：{e}"))?
        .map_err(|e| e.to_string())
}

fn remap_restored_book_path(asset_root: &Path, book: &BookRecord) -> PathBuf {
    let ext = book.file_format.trim().to_ascii_lowercase();
    if !ext.is_empty() && validate_doc_id(&book.id).is_ok() {
        let canonical = asset_root.join(&book.id).join(format!("source.{ext}"));
        if canonical.is_file() || !Path::new(&book.file_path).is_file() {
            return canonical;
        }
    }
    PathBuf::from(&book.file_path)
}

fn swap_asset_root_atomic(
    staged_lib: &Path,
    asset_root: &Path,
    pre_lib: &Path,
) -> Result<(), std::io::Error> {
    if !staged_lib.exists() {
        std::fs::create_dir_all(staged_lib)?;
    }
    if pre_lib.exists() {
        std::fs::remove_dir_all(pre_lib)?;
    }
    let moved_old = if asset_root.exists() {
        std::fs::rename(asset_root, pre_lib)?;
        true
    } else {
        false
    };
    if let Err(err) = std::fs::rename(staged_lib, asset_root) {
        if moved_old && pre_lib.exists() {
            let _ = std::fs::rename(pre_lib, asset_root);
        }
        return Err(err);
    }
    Ok(())
}

fn remove_sqlite_sidecars(db_path: &Path) {
    let Some(file_name) = db_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let Some(parent) = db_path.parent() else {
        return;
    };
    for suffix in ["-wal", "-shm"] {
        let sidecar = parent.join(format!("{file_name}{suffix}"));
        if sidecar.exists() {
            let _ = std::fs::remove_file(&sidecar);
        }
    }
}

async fn rollback_db_after_restore_failure(
    state: &AppState,
    db_guard: &mut Option<DbHandle>,
    reopened: Option<DbHandle>,
    pre_backup: &Path,
    db_path: &Path,
    stage_dir: &Path,
    prev_book_paths: HashMap<String, PathBuf>,
) {
    if let Some(handle) = reopened {
        handle.close().await;
        drop(handle);
    }
    // Forcefully delete any WAL/SHM sidecars from the aborted restore BEFORE moving the
    // original DB back into place so SQLite cannot replay mismatched WAL frames.
    remove_sqlite_sidecars(db_path);
    if pre_backup.is_file() {
        if let Err(err) = std::fs::rename(pre_backup, db_path) {
            tracing::error!(error = %err, "回滚原数据库文件失败");
        }
    }
    remove_sqlite_sidecars(db_path);
    if let Ok(old) = DbHandle::open(db_path) {
        state.secrets.replace_db(old.clone()).await;
        *db_guard = Some(old);
    }
    *state.book_paths.lock().unwrap_or_else(|e| e.into_inner()) = prev_book_paths;
    let _ = std::fs::remove_dir_all(stage_dir);
}

#[tauri::command]
pub async fn restore_backup(
    state: State<'_, AppState>,
    zip_path: String,
) -> Result<BackupManifest, String> {
    restore_backup_inner(&state, Path::new(&zip_path)).await
}

pub async fn restore_backup_inner(
    state: &AppState,
    zip_path: &Path,
) -> Result<BackupManifest, String> {
    restore_backup_with_hook(state, zip_path, |_| Box::pin(async {})).await
}

async fn restore_backup_with_hook<F>(
    state: &AppState,
    zip_path: &Path,
    after_reopen: F,
) -> Result<BackupManifest, String>
where
    F: FnOnce(&DbHandle) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
{
    let stage_dir = state
        .data_dir
        .join(format!(".restore_stage_{}", folio_core::new_uuid()));
    let zip_buf = zip_path.to_path_buf();
    let stage_for_extract = stage_dir.clone();
    let manifest = tokio::task::spawn_blocking(move || {
        restore_library_backup_staged(&zip_buf, &stage_for_extract)
    })
    .await
    .map_err(|e| {
        let _ = std::fs::remove_dir_all(&stage_dir);
        format!("备份解压任务失败：{e}")
    })?
    .map_err(|e| {
        let _ = std::fs::remove_dir_all(&stage_dir);
        e.to_string()
    })?;

    // Stop previous MCP listener before swapping the SQLite DB handle and library files.
    if let Some(prev_mcp) = state.mcp_server.lock().await.take() {
        prev_mcp.stop();
    }

    // Clear `book_paths` BEFORE closing open PDF handles so concurrent `folio://tile`
    // opener callbacks cannot reopen old PDFs during directory swap.
    let prev_book_paths =
        std::mem::take(&mut *state.book_paths.lock().unwrap_or_else(|e| e.into_inner()));

    // Close every open PDF handle (including books unique to the old library) and clear caches
    // BEFORE modifying `asset_root` or `folio.db`.
    if let Err(err) = state.pdf_backend.close_all_documents() {
        tracing::warn!(error = %err, "恢复备份前关闭全部 PDF 句柄返回警告");
    }
    *state.source_bytes.lock().unwrap_or_else(|e| e.into_inner()) = None;
    state
        .dict_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    state.tile_cache.clear();

    let db_path = state.data_dir.join("folio.db");
    let pre_backup = state.data_dir.join("folio.db.pre_restore");
    let pre_lib = state.data_dir.join(".library.pre_restore");
    let staged_db = stage_dir.join("folio.db");
    let staged_lib = stage_dir.join("library");

    let mut db_guard = state.db.write().await;
    if let Some(old_db) = db_guard.take() {
        // Deterministically checkpoint WAL, drop SQLite connection, and terminate the actor
        // thread so even cloned handles (e.g. SecretVault) release all file descriptors.
        old_db.close().await;
        drop(old_db);
    }

    let db_path_for_swap = db_path.clone();
    let pre_backup_for_swap = pre_backup.clone();
    let staged_db_for_swap = staged_db.clone();
    let db_swap_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        remove_sqlite_sidecars(&db_path_for_swap);
        if staged_db_for_swap.is_file() {
            if pre_backup_for_swap.is_file() {
                let _ = std::fs::remove_file(&pre_backup_for_swap);
            }
            if db_path_for_swap.is_file() {
                std::fs::rename(&db_path_for_swap, &pre_backup_for_swap)
                    .map_err(|e| format!("备份原数据库失败：{e}"))?;
            }
            remove_sqlite_sidecars(&db_path_for_swap);
            if let Err(err) = std::fs::rename(&staged_db_for_swap, &db_path_for_swap) {
                if pre_backup_for_swap.is_file() {
                    let _ = std::fs::rename(&pre_backup_for_swap, &db_path_for_swap);
                }
                return Err(format!("替换数据库失败：{err}"));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("数据库替换任务失败：{e}"))
    .and_then(|res| res);

    if let Err(err) = db_swap_res {
        rollback_db_after_restore_failure(
            state,
            &mut db_guard,
            None,
            &pre_backup,
            &db_path,
            &stage_dir,
            prev_book_paths,
        )
        .await;
        return Err(err);
    }

    let reopened = match DbHandle::open(&db_path) {
        Ok(handle) => handle,
        Err(err) => {
            rollback_db_after_restore_failure(
                state,
                &mut db_guard,
                None,
                &pre_backup,
                &db_path,
                &stage_dir,
                prev_book_paths,
            )
            .await;
            return Err(format!("打开恢复后的数据库失败，已回滚：{err}"));
        }
    };

    after_reopen(&reopened).await;

    // Atomically swap `asset_root` via `.library.pre_restore` with rollback on failure.
    let staged_lib_for_swap = staged_lib.clone();
    let asset_root_for_swap = state.asset_root.clone();
    let pre_lib_for_swap = pre_lib.clone();
    let lib_swap_res = tokio::task::spawn_blocking(move || {
        swap_asset_root_atomic(
            &staged_lib_for_swap,
            &asset_root_for_swap,
            &pre_lib_for_swap,
        )
    })
    .await
    .map_err(|e| format!("书库目录切换任务失败：{e}"))
    .and_then(|res| res.map_err(|e| format!("恢复书库文件失败，已回滚：{e}")));

    if let Err(err) = lib_swap_res {
        rollback_db_after_restore_failure(
            state,
            &mut db_guard,
            Some(reopened),
            &pre_backup,
            &db_path,
            &stage_dir,
            prev_book_paths,
        )
        .await;
        return Err(err);
    }

    // Remap restored book paths to local `asset_root/<id>/source.<ext>` BEFORE deleting
    // rollback backups so any DB failure here cleanly restores both `asset_root` and `folio.db`.
    let remap_res: Result<HashMap<String, PathBuf>, String> = async {
        let list = reopened
            .list_books()
            .await
            .map_err(|e| format!("读取恢复后的书库列表失败：{e}"))?;
        let mut next_paths = HashMap::with_capacity(list.len());
        for mut b in list {
            let mapped = remap_restored_book_path(&state.asset_root, &b);
            let mapped_str = mapped.to_string_lossy().into_owned();
            if b.file_path != mapped_str {
                b.file_path = mapped_str;
                reopened
                    .upsert_book(b.clone())
                    .await
                    .map_err(|e| format!("重映射恢复书籍路径失败（{}）：{e}", b.id))?;
            }
            next_paths.insert(b.id, mapped);
        }
        Ok(next_paths)
    }
    .await;

    let next_paths = match remap_res {
        Ok(paths) => paths,
        Err(err) => {
            let asset_root_rb = state.asset_root.clone();
            let pre_lib_rb = pre_lib.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if pre_lib_rb.exists() {
                    let _ = std::fs::remove_dir_all(&asset_root_rb);
                    let _ = std::fs::rename(&pre_lib_rb, &asset_root_rb);
                }
            })
            .await;
            rollback_db_after_restore_failure(
                state,
                &mut db_guard,
                Some(reopened),
                &pre_backup,
                &db_path,
                &stage_dir,
                prev_book_paths,
            )
            .await;
            return Err(format!("{err}，已回滚原数据库与书库目录"));
        }
    };
    *state.book_paths.lock().unwrap_or_else(|e| e.into_inner()) = next_paths;

    // DB, asset_root, and path remapping all succeeded — clean up rollback backups and staging dir.
    let pre_backup_clean = pre_backup.clone();
    let pre_lib_clean = pre_lib.clone();
    let stage_clean = stage_dir.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = std::fs::remove_file(&pre_backup_clean);
        let _ = std::fs::remove_dir_all(&pre_lib_clean);
        let _ = std::fs::remove_dir_all(&stage_clean);
    })
    .await;

    // Sync offline lock state, proxy settings, & runtime settings from restored DB,
    // and update SecretVault handle.
    let restored_settings = match reopened.get_setting(SETTINGS_DB_KEY.to_string()).await {
        Ok(Some(raw)) => serde_json::from_str::<AppSettings>(&raw).ok(),
        _ => None,
    };
    if let Some(ref s) = restored_settings {
        state.http.set_offline_lock(s.service_hub.offline_lock);
    }
    state.secrets.replace_db(reopened.clone()).await;
    *db_guard = Some(reopened.clone());
    drop(db_guard);

    if let Some(ref s) = restored_settings {
        let _ = reload_http_proxy_from_settings(state, &s.proxy, true).await;
        apply_runtime_settings(state, s).await;
        if s.service_hub.offline_lock {
            super::restart_running_mineru_if_active(state).await;
        }
    } else {
        let _ =
            reload_http_proxy_from_settings(state, &folio_core::ProxyConfig::default(), true).await;
    }

    // Restore MCP config and restart loopback MCP listener when enabled.
    let restored_mcp = match reopened.get_setting(MCP_CONFIG_DB_KEY.to_string()).await {
        Ok(Some(raw)) => serde_json::from_str::<McpServerConfig>(&raw).ok(),
        _ => None,
    };
    if let Some(cfg) = restored_mcp {
        if folio_core::is_loopback_bind_addr(&cfg.bind_addr) {
            let enforced = McpServerConfig {
                read_only: true,
                ..cfg
            };
            *state.mcp_config.lock().unwrap_or_else(|e| e.into_inner()) = enforced.clone();
            if enforced.enabled {
                match start_mcp_http_server(reopened, enforced).await {
                    Ok(handle) => {
                        *state.mcp_server.lock().await = Some(handle);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "恢复备份后重启本机只读 MCP 监听失败");
                    }
                }
            }
        }
    } else {
        *state.mcp_config.lock().unwrap_or_else(|e| e.into_inner()) = McpServerConfig::default();
    }

    Ok(manifest)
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
    use folio_core::provider_presets;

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
        assert_eq!(resolve_generation_model_id(None, None, &profile), None);
        assert_eq!(
            resolve_generation_model_id(Some("embeddinggemma-2".into()), None, &profile),
            None
        );
        assert_eq!(
            resolve_generation_model_id(Some("qwen3-chat".into()), None, &profile).as_deref(),
            Some("qwen3-chat")
        );
        let custom_ov = ProviderOverride {
            default_model: Some("qwen3-custom-gw".into()),
            ..ProviderOverride::default()
        };
        assert_eq!(
            resolve_generation_model_id(None, Some(&custom_ov), &profile).as_deref(),
            Some("qwen3-custom-gw")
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
        let empty_overrides = BTreeMap::new();
        let mut keys = HashSet::new();
        keys.insert("deepseek".to_string());
        keys.insert("dashscope".to_string());
        keys.insert("moonshot".to_string());

        // Offline lock blocks all cloud fallback.
        assert!(pick_fallback_cloud_provider(
            CapabilityId::Chat,
            &providers,
            &empty_overrides,
            &keys,
            true
        )
        .is_none());

        // Saved DeepSeek key serves Chat and Translation, skipping non-generation defaults.
        let (chat_provider, chat_model) = pick_fallback_cloud_provider(
            CapabilityId::Chat,
            &providers,
            &empty_overrides,
            &keys,
            false,
        )
        .expect("deepseek chat fallback");
        assert_eq!(chat_provider.id, "deepseek");
        assert_eq!(chat_model, "deepseek-v4-pro");

        // Vision Q&A skips text-only DeepSeek and OCR/embed/rerank models.
        assert!(pick_fallback_cloud_provider(
            CapabilityId::VisionQa,
            &providers,
            &empty_overrides,
            &keys,
            false
        )
        .is_none());
        keys.insert("openai".to_string());
        let (vision_provider, vision_model) = pick_fallback_cloud_provider(
            CapabilityId::VisionQa,
            &providers,
            &empty_overrides,
            &keys,
            false,
        )
        .expect("openai vision fallback");
        assert_eq!(vision_provider.id, "openai");
        assert_eq!(vision_model, "gpt-6.3-astra");

        // Custom cloud gateway with empty default_models uses provider_overrides.default_model
        let mut hub = folio_core::default_service_hub_config();
        hub.custom_cloud_gateways
            .push(folio_core::core::types::CustomCloudGateway {
                id: "custom_cloud_only".into(),
                name: "Custom Only".into(),
                protocol: ProviderProtocol::OpenaiCompat,
                base_url: "https://custom.example.com/v1".into(),
                capabilities: vec![CapabilityId::Chat],
                default_models: vec![],
                notes: String::new(),
                secret_key_id: None,
            });
        let mut custom_overrides = BTreeMap::new();
        custom_overrides.insert(
            "custom_cloud_only".to_string(),
            ProviderOverride {
                default_model: Some("custom-chat-v1".into()),
                ..ProviderOverride::default()
            },
        );
        let mut custom_keys = HashSet::new();
        custom_keys.insert("custom_cloud_only_api_key".to_string());
        let (custom_p, custom_m) = pick_fallback_cloud_provider(
            CapabilityId::Chat,
            &hub.resolved_providers(),
            &custom_overrides,
            &custom_keys,
            false,
        )
        .expect("custom cloud gateway with override default_model should be eligible");
        assert_eq!(custom_p.id, "custom_cloud_only");
        assert_eq!(custom_m, "custom-chat-v1");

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
        // OvisOCR / OvisOCR3 models must never be selected for chat generation.
        assert!(!is_auto_generation_candidate("OvisOCR3-Q4_K_M"));
        assert!(!is_auto_generation_candidate("OvisOCR3-Q8_0"));
        assert!(!is_auto_generation_candidate("OvisOCR3-0.8B"));
        assert_eq!(
            pick_first_generation_model(&[
                "OvisOCR3-Q4_K_M".into(),
                "OvisOCR3-Q8_0".into(),
                "qwen3-chat".into()
            ])
            .as_deref(),
            Some("qwen3-chat")
        );
    }

    #[test]
    fn searchable_text_requires_a_real_ocr_span() {
        let empty = folio_core::ParsedDocument {
            schema_version: "2.0".into(),
            doc_id: "doc".into(),
            tier: folio_core::ParseTier::Basic,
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
    fn unavailable_standard_tier_falls_back_through_basic_before_flash() {
        assert_eq!(
            tier_fallback_chain(ParseTier::Standard),
            vec![ParseTier::Standard, ParseTier::Basic, ParseTier::Flash]
        );
        assert_eq!(
            tier_fallback_chain(ParseTier::Advanced),
            vec![
                ParseTier::Advanced,
                ParseTier::Standard,
                ParseTier::Basic,
                ParseTier::Flash
            ]
        );
        let advertised = vec!["flash".to_string(), "basic".to_string()];
        let chosen: Vec<_> = tier_fallback_chain(ParseTier::Standard)
            .into_iter()
            .filter(|tier| tier_is_advertised(*tier, &advertised))
            .collect();
        assert_eq!(chosen, vec![ParseTier::Basic, ParseTier::Flash]);
    }

    #[test]
    fn mistral_ocr_routing_and_cross_provider_model_override_isolation() {
        assert_eq!(
            structured_ocr_kind_for_provider("mistral"),
            Some(StructuredOcrKind::MistralOcr41)
        );
        assert_eq!(
            structured_ocr_kind_for_provider("mistral_ocr"),
            Some(StructuredOcrKind::MistralOcr41)
        );
        assert_eq!(canonical_ocr_provider_id("mistral_ocr"), "mistral");

        let providers = provider_presets();
        let mistral = providers
            .iter()
            .find(|p| p.id == "mistral")
            .expect("mistral preset");
        let mineru_cloud = providers
            .iter()
            .find(|p| p.id == "mineru_cloud")
            .expect("mineru_cloud preset");

        let local_route = CapabilityRoute {
            capability: CapabilityId::Ocr,
            target: RouteTargetKind::Local,
            provider_id: Some("mineru_local".into()),
            model_id: Some("MinerU-4.5-standard".into()),
            fallback_policy: folio_core::FallbackPolicy::NeverEscalateToCloud,
            enabled: true,
        };
        // Cross-provider call MUST NOT leak MinerU-4.5-standard into Mistral or MinerU Cloud.
        assert_eq!(
            resolve_ocr_model_override("mistral", Some(&local_route), mistral).as_deref(),
            Some("mistral-ocr-4-1")
        );
        assert_eq!(
            resolve_ocr_model_override("mineru_cloud", Some(&local_route), mineru_cloud).as_deref(),
            Some("vlm")
        );

        // Same-provider call inherits configured route model_id.
        let mistral_route = CapabilityRoute {
            capability: CapabilityId::Ocr,
            target: RouteTargetKind::Cloud,
            provider_id: Some("mistral".into()),
            model_id: Some("mistral-ocr-latest".into()),
            fallback_policy: folio_core::FallbackPolicy::NeverEscalateToCloud,
            enabled: true,
        };
        assert_eq!(
            resolve_ocr_model_override("mistral", Some(&mistral_route), mistral).as_deref(),
            Some("mistral-ocr-latest")
        );
    }

    #[test]
    fn single_page_block_ids_are_namespaced_and_book_tier_does_not_regress_in_background() {
        let mut doc = folio_core::ParsedDocument {
            schema_version: "2.0".into(),
            doc_id: "bk_1".into(),
            tier: ParseTier::Standard,
            parse_mode: ParseMode::Ocr,
            engine_id: "openai".into(),
            pages: vec![folio_core::ParsedPage {
                page_idx: 0,
                width_pt: None,
                height_pt: None,
                blocks: vec![
                    folio_core::DocumentBlock {
                        id: "vocr-0-0".into(),
                        page_idx: 0,
                        index: 0,
                        block_type: folio_core::BlockType::Text,
                        bbox: folio_core::NormalizedRect::new(0.0, 0.0, 1.0, 0.5).unwrap(),
                        content_html: None,
                        text: "hello".into(),
                        latex: None,
                        image_path: None,
                        level: None,
                        rotation_deg: 0.0,
                        spans: Vec::new(),
                    },
                    folio_core::DocumentBlock {
                        id: "vocr-0-1".into(),
                        page_idx: 0,
                        index: 1,
                        block_type: folio_core::BlockType::Text,
                        bbox: folio_core::NormalizedRect::new(0.0, 0.5, 1.0, 1.0).unwrap(),
                        content_html: None,
                        text: "world".into(),
                        latex: None,
                        image_path: None,
                        level: None,
                        rotation_deg: 0.0,
                        spans: Vec::new(),
                    },
                ],
            }],
        };

        normalize_single_page_blocks(&mut doc, "bk_1", 3);
        assert_eq!(doc.pages[0].page_idx, 3);
        assert_eq!(doc.pages[0].blocks[0].id, "bk_1-p3-b0");
        assert_eq!(doc.pages[0].blocks[0].page_idx, 3);
        assert_eq!(doc.pages[0].blocks[1].id, "bk_1-p3-b1");
        assert_eq!(doc.pages[0].blocks[1].page_idx, 3);

        // Background flash must NOT downgrade an already-refined standard/advanced book.
        assert_eq!(
            next_book_parse_tier("standard", ParseTier::Flash, false),
            ParseTier::Standard
        );
        assert_eq!(
            next_book_parse_tier("advanced", ParseTier::Basic, false),
            ParseTier::Advanced
        );
        // Background upgrade is allowed.
        assert_eq!(
            next_book_parse_tier("flash", ParseTier::Standard, false),
            ParseTier::Standard
        );
        // Explicit user manual reparse honors requested tier.
        assert_eq!(
            next_book_parse_tier("standard", ParseTier::Flash, true),
            ParseTier::Flash
        );
    }

    #[test]
    fn rerank_reorders_truncates_and_renumbers_ref_ids_contiguously() {
        let candidates: Vec<CitationCandidate> = (0..10)
            .map(|i| CitationCandidate {
                ref_id: (i as u32) + 1,
                book_id: "bk_1".into(),
                page_idx: i as u32,
                block_id: format!("blk_{i}"),
                snippet: format!("snippet {i}"),
                bbox_json: "{}".into(),
                score: 1.0 / ((i + 1) as f32),
            })
            .collect();
        let reranked = vec![
            RerankItem {
                index: 7,
                score: 0.99,
            },
            RerankItem {
                index: 2,
                score: 0.95,
            },
            RerankItem {
                index: 7, // duplicate must be ignored
                score: 0.90,
            },
            RerankItem {
                index: 99, // out of bounds must be ignored
                score: 0.88,
            },
            RerankItem {
                index: 5,
                score: 0.80,
            },
            RerankItem {
                index: 0,
                score: 0.70,
            },
            RerankItem {
                index: 9,
                score: 0.60,
            },
            RerankItem {
                index: 4,
                score: 0.50,
            },
            RerankItem {
                index: 1,
                score: 0.40,
            },
        ];

        let out = apply_rerank_and_renumber(candidates.clone(), &reranked, 6);
        assert_eq!(out.len(), 6);
        let block_ids: Vec<&str> = out.iter().map(|c| c.block_id.as_str()).collect();
        assert_eq!(
            block_ids,
            vec!["blk_7", "blk_2", "blk_5", "blk_0", "blk_9", "blk_4"]
        );
        let ref_ids: Vec<u32> = out.iter().map(|c| c.ref_id).collect();
        assert_eq!(ref_ids, vec![1, 2, 3, 4, 5, 6]);

        // Empty rerank response falls back to RRF top 6 with contiguous ref_ids.
        let fallback = apply_rerank_and_renumber(candidates, &[], 6);
        assert_eq!(fallback.len(), 6);
        assert_eq!(fallback[0].block_id, "blk_0");
        assert_eq!(
            fallback.iter().map(|c| c.ref_id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5, 6]
        );
    }

    struct SpyPdfBackend {
        close_all_calls: std::sync::atomic::AtomicUsize,
    }

    impl folio_core::NativePdfBackend for SpyPdfBackend {
        fn is_available(&self) -> bool {
            true
        }
        fn open_document(
            &self,
            _doc_id: &str,
            _file_path: &Path,
        ) -> Result<u32, folio_core::PdfNativeError> {
            Ok(1)
        }
        fn close_document(&self, _doc_id: &str) {}
        fn close_all_documents(&self) -> Result<(), String> {
            self.close_all_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        fn page_count(&self, _doc_id: &str) -> Result<u32, folio_core::PdfNativeError> {
            Ok(1)
        }
        fn page_info(
            &self,
            page_doc: &str,
            page_idx: u32,
        ) -> Result<PdfPageInfo, folio_core::PdfNativeError> {
            let _ = page_doc;
            Ok(PdfPageInfo {
                page_idx,
                width_pt: 100.0,
                height_pt: 100.0,
                rotation_deg: 0,
            })
        }
        fn render_tile(
            &self,
            _req: &TileRequest,
        ) -> Result<folio_core::TileResult, folio_core::PdfNativeError> {
            Err(folio_core::PdfNativeError::UnsupportedPlatform)
        }
        fn extract_line_rects(
            &self,
            _doc_id: &str,
            _page_idx: u32,
        ) -> Result<Vec<folio_core::NativeLineRect>, folio_core::PdfNativeError> {
            Ok(Vec::new())
        }
        fn extract_toc(
            &self,
            _doc_id: &str,
        ) -> Result<Vec<PdfTocEntry>, folio_core::PdfNativeError> {
            Ok(Vec::new())
        }
    }

    fn build_test_app_state(data_dir: &Path, spy_pdf: Arc<SpyPdfBackend>) -> AppState {
        super::super::tests::build_isolated_test_state(data_dir, spy_pdf)
    }

    #[tokio::test]
    async fn restore_backup_closes_pdfs_clears_caches_remaps_paths_and_restarts_mcp() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("restore_test_{}", folio_core::new_uuid()));
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        // Populate source app state with one book (with a cross-machine file_path) + enabled MCP config.
        let src_spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let src_state = build_test_app_state(&src_dir, src_spy);
        let src_book_dir = src_state.asset_root.join("bk_crossmachine01");
        std::fs::create_dir_all(&src_book_dir).unwrap();
        std::fs::write(src_book_dir.join("source.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();

        let src_db = src_state.db_handle().await.unwrap();
        src_db
            .upsert_book(BookRecord {
                id: "bk_crossmachine01".into(),
                title: "Cross Machine Book".into(),
                authors_json: "[]".into(),
                file_path: "/Users/other_host/library/bk_crossmachine01/source.pdf".into(),
                file_sha256: "abc123".into(),
                file_format: "pdf".into(),
                page_count: 1,
                last_page_idx: 0,
                parse_tier: "standard".into(),
                parse_mode: "auto".into(),
                engine_id: Some("mineru_local".into()),
                added_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
        let mcp_cfg = McpServerConfig {
            enabled: true,
            bind_addr: "127.0.0.1:0".into(),
            read_only: true,
        };
        src_db
            .set_setting(
                MCP_CONFIG_DB_KEY.to_string(),
                serde_json::to_string(&mcp_cfg).unwrap(),
            )
            .await
            .unwrap();

        let backup_zip = root.join("backup.zip");
        export_backup_inner(&src_state, &backup_zip).await.unwrap();

        // Populate destination state with a stale source_bytes entry and an old orphan book file.
        let dst_spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let dst_state = build_test_app_state(&dst_dir, Arc::clone(&dst_spy));
        let orphan_dir = dst_state.asset_root.join("bk_old_only");
        std::fs::create_dir_all(&orphan_dir).unwrap();
        std::fs::write(orphan_dir.join("source.pdf"), b"old").unwrap();
        *dst_state.source_bytes.lock().unwrap() = Some(super::super::SourceBytesCache {
            path: orphan_dir.join("source.pdf"),
            mtime_secs: 1,
            len: 3,
            bytes: Arc::new(b"old".to_vec()),
        });

        restore_backup_inner(&dst_state, &backup_zip).await.unwrap();

        // 1) close_all_documents was invoked before swapping files.
        assert_eq!(
            dst_spy
                .close_all_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        // 2) source_bytes cache was cleared.
        assert!(dst_state.source_bytes.lock().unwrap().is_none());
        // 3) Old orphan file removed and `.library.pre_restore` cleaned up.
        assert!(!dst_state.asset_root.join("bk_old_only").exists());
        assert!(!dst_dir.join(".library.pre_restore").exists());
        let expected_local_path = dst_state
            .asset_root
            .join("bk_crossmachine01")
            .join("source.pdf");
        assert!(expected_local_path.is_file());
        // 4) Restored book file_path remapped to local asset_root/<id>/source.<ext>.
        let dst_db = dst_state.db_handle().await.unwrap();
        let restored_book = dst_db
            .get_book("bk_crossmachine01".into())
            .await
            .unwrap()
            .expect("restored book");
        assert_eq!(
            restored_book.file_path,
            expected_local_path.to_string_lossy()
        );
        // 5) Loopback MCP listener was restarted cleanly.
        let mcp_handle = dst_state.mcp_server.lock().await.take();
        assert!(mcp_handle.is_some());
        if let Some(h) = mcp_handle {
            h.stop();
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn restore_backup_wal_rollback_preserves_original_db_integrity_and_state() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("restore_wal_rollback_{}", folio_core::new_uuid()));
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        // 1) Build a real backup ZIP from a distinct source DB + library.
        let src_spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let src_state = build_test_app_state(&src_dir, src_spy);
        let src_book_dir = src_state.asset_root.join("bk_backup_01");
        std::fs::create_dir_all(&src_book_dir).unwrap();
        std::fs::write(
            src_book_dir.join("source.pdf"),
            b"%PDF-1.4\nbackup\n%%EOF\n",
        )
        .unwrap();
        let src_db = src_state.db_handle().await.unwrap();
        src_db
            .upsert_book(BookRecord {
                id: "bk_backup_01".into(),
                title: "Backup Book".into(),
                authors_json: "[]".into(),
                file_path: src_book_dir
                    .join("source.pdf")
                    .to_string_lossy()
                    .into_owned(),
                file_sha256: "backup_sha".into(),
                file_format: "pdf".into(),
                page_count: 2,
                last_page_idx: 0,
                parse_tier: "standard".into(),
                parse_mode: "auto".into(),
                engine_id: Some("mineru_local".into()),
                added_at: 10,
                updated_at: 10,
            })
            .await
            .unwrap();
        src_db
            .set_setting("backup_marker".into(), "from_backup".into())
            .await
            .unwrap();
        let backup_zip = root.join("backup.zip");
        export_backup_inner(&src_state, &backup_zip).await.unwrap();

        // 2) Populate real original SQLite DB with books, settings, secrets, and asset file.
        let dst_spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let dst_state = build_test_app_state(&dst_dir, Arc::clone(&dst_spy));
        let orig_book_dir = dst_state.asset_root.join("bk_orig_01");
        std::fs::create_dir_all(&orig_book_dir).unwrap();
        let orig_pdf_path = orig_book_dir.join("source.pdf");
        std::fs::write(&orig_pdf_path, b"%PDF-1.4\norig\n%%EOF\n").unwrap();

        let orig_db = dst_state.db_handle().await.unwrap();
        orig_db
            .upsert_book(BookRecord {
                id: "bk_orig_01".into(),
                title: "Original Book One".into(),
                authors_json: "[\"Alice\"]".into(),
                file_path: orig_pdf_path.to_string_lossy().into_owned(),
                file_sha256: "orig_sha_1".into(),
                file_format: "pdf".into(),
                page_count: 5,
                last_page_idx: 2,
                parse_tier: "standard".into(),
                parse_mode: "auto".into(),
                engine_id: Some("mineru_local".into()),
                added_at: 100,
                updated_at: 200,
            })
            .await
            .unwrap();
        orig_db
            .upsert_book(BookRecord {
                id: "bk_orig_02".into(),
                title: "Original Book Two".into(),
                authors_json: "[\"Bob\"]".into(),
                file_path: orig_pdf_path.to_string_lossy().into_owned(),
                file_sha256: "orig_sha_2".into(),
                file_format: "pdf".into(),
                page_count: 3,
                last_page_idx: 1,
                parse_tier: "basic".into(),
                parse_mode: "auto".into(),
                engine_id: Some("mineru_local".into()),
                added_at: 101,
                updated_at: 201,
            })
            .await
            .unwrap();
        orig_db
            .set_setting("orig_marker".into(), "intact_original_value".into())
            .await
            .unwrap();
        let mut orig_settings = folio_core::default_app_settings();
        orig_settings.service_hub.offline_lock = false;
        orig_settings.typography.font_size_px = 19;
        orig_db
            .set_setting(
                SETTINGS_DB_KEY.to_string(),
                serde_json::to_string(&orig_settings).unwrap(),
            )
            .await
            .unwrap();
        dst_state
            .secrets
            .set_key("deepseek", "sk-orig-secret-123")
            .await
            .unwrap();
        dst_state
            .book_paths
            .lock()
            .unwrap()
            .insert("bk_orig_01".into(), orig_pdf_path.clone());

        // 3) Place a regular file at `.library.pre_restore` so real `swap_asset_root_atomic`
        //    fails deterministically with ENOTDIR during `remove_dir_all(pre_lib)`.
        std::fs::write(dst_dir.join(".library.pre_restore"), b"blocker").unwrap();

        // 4) Run restore with a hook that writes active WAL frames into the reopened restored DB
        //    right before `swap_asset_root_atomic` fails and rolls back.
        let dst_dir_hook = dst_dir.clone();
        let err = restore_backup_with_hook(&dst_state, &backup_zip, move |reopened| {
            Box::pin(async move {
                reopened
                    .upsert_book(BookRecord {
                        id: "bk_wal_injected".into(),
                        title: "WAL Dirty Book".into(),
                        authors_json: "[]".into(),
                        file_path: "/tmp/wal.pdf".into(),
                        file_sha256: "wal_sha".into(),
                        file_format: "pdf".into(),
                        page_count: 1,
                        last_page_idx: 0,
                        parse_tier: "flash".into(),
                        parse_mode: "auto".into(),
                        engine_id: None,
                        added_at: 999,
                        updated_at: 999,
                    })
                    .await
                    .unwrap();
                reopened
                    .set_setting("wal_payload".into(), "x".repeat(32_768))
                    .await
                    .unwrap();
                let wal_path = dst_dir_hook.join("folio.db-wal");
                assert!(wal_path.is_file(), "restored DB must have active WAL file");
                assert!(
                    std::fs::metadata(&wal_path).unwrap().len() > 0,
                    "restored DB WAL must be non-empty before rollback"
                );
            })
        })
        .await
        .unwrap_err();
        assert!(
            err.contains("已回滚"),
            "expected rollback error, got: {err}"
        );

        // 5) Verify live AppState was completely restored (DB handle, SecretVault, book_paths, files).
        assert!(!dst_dir.join("folio.db.pre_restore").exists());
        assert_eq!(
            dst_state
                .secrets
                .get_key("deepseek")
                .await
                .unwrap()
                .as_deref(),
            Some("sk-orig-secret-123")
        );
        assert_eq!(
            dst_state
                .book_paths
                .lock()
                .unwrap()
                .get("bk_orig_01")
                .cloned(),
            Some(orig_pdf_path.clone())
        );
        assert_eq!(
            std::fs::read(&orig_pdf_path).unwrap(),
            b"%PDF-1.4\norig\n%%EOF\n"
        );

        // 6) Close live DB handle and cold-reopen `folio.db` from disk; assert PRAGMA integrity_check == "ok"
        //    and 100% of original books and settings survived without any backup/WAL corruption.
        let rolled_back_db = dst_state.db_handle().await.unwrap();
        rolled_back_db.close().await;
        drop(rolled_back_db);

        let fresh = DbHandle::open(dst_dir.join("folio.db")).unwrap();
        let integrity: String = fresh
            .call(|conn| {
                let res: String = conn.query_row("PRAGMA integrity_check;", [], |r| r.get(0))?;
                Ok(res)
            })
            .await
            .unwrap();
        assert_eq!(integrity, "ok");

        let books = fresh.list_books().await.unwrap();
        let ids: HashSet<String> = books.iter().map(|b| b.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains("bk_orig_01"));
        assert!(ids.contains("bk_orig_02"));
        assert!(!ids.contains("bk_backup_01"));
        assert!(!ids.contains("bk_wal_injected"));

        assert_eq!(
            fresh
                .get_setting("orig_marker".into())
                .await
                .unwrap()
                .as_deref(),
            Some("intact_original_value")
        );
        assert_eq!(
            fresh.get_setting("backup_marker".into()).await.unwrap(),
            None
        );
        assert_eq!(fresh.get_setting("wal_payload".into()).await.unwrap(), None);
        let restored_orig_settings: AppSettings = serde_json::from_str(
            &fresh
                .get_setting(SETTINGS_DB_KEY.to_string())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(restored_orig_settings.typography.font_size_px, 19);

        fresh.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn lookup_word_skips_missing_or_corrupt_dictionaries_without_aborting() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("dict_skip_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();
        let corrupt_path = root.join("broken.mdx");
        std::fs::write(&corrupt_path, b"not a valid mdx file").unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let db = state.db_handle().await.unwrap();
        db.upsert_dictionary(DictionaryRecord {
            id: "dict_missing".into(),
            name: "Missing Dict".into(),
            file_path: root
                .join("does_not_exist.mdx")
                .to_string_lossy()
                .into_owned(),
            format_version: "2.0".into(),
            entry_count: 10,
            enabled: true,
            priority: 0,
            added_at: 1,
        })
        .await
        .unwrap();
        db.upsert_dictionary(DictionaryRecord {
            id: "dict_corrupt".into(),
            name: "Corrupt Dict".into(),
            file_path: corrupt_path.to_string_lossy().into_owned(),
            format_version: "2.0".into(),
            entry_count: 10,
            enabled: true,
            priority: 1,
            added_at: 2,
        })
        .await
        .unwrap();

        // Must log warn and skip both broken dictionaries, returning Ok(None) rather than Err.
        let hit = lookup_word_inner(&state, "hello").await.unwrap();
        assert!(hit.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ensure_epub_indexed_skips_full_rebuild_when_pages_already_indexed() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("epub_skip_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let db = state.db_handle().await.unwrap();

        // Point book.file_path at a non-existent EPUB: if ensure_epub_indexed tried to
        // re-extract the archive, it would error out. Because page 0 is already indexed,
        // it must return immediately without touching disk.
        let book = BookRecord {
            id: "bk_epub_cached".into(),
            title: "Cached EPUB".into(),
            authors_json: "[]".into(),
            file_path: root.join("missing.epub").to_string_lossy().into_owned(),
            file_sha256: "deadbeef".into(),
            file_format: "epub".into(),
            page_count: 3,
            last_page_idx: 0,
            parse_tier: "flash".into(),
            parse_mode: "auto".into(),
            engine_id: None,
            added_at: 1,
            updated_at: 1,
        };
        db.upsert_book(book.clone()).await.unwrap();
        db.replace_page_blocks(
            book.id.clone(),
            0,
            vec![ParsedBlockRow {
                id: "bk_epub_cached-epub-0".into(),
                book_id: book.id.clone(),
                page_idx: 0,
                block_index: 0,
                block_type: "paragraph".into(),
                bbox_json: "{}".into(),
                tokenized_text: "chapter one".into(),
                text: "Chapter One".into(),
                content_html: Some("<p>Chapter One</p>".into()),
                latex: None,
                image_path: None,
                level: Some(1),
                rotation_deg: 0.0,
            }],
        )
        .await
        .unwrap();

        let res = ensure_epub_indexed(&state, &book).await.unwrap();
        assert_eq!(res.page_count, 3);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn delete_book_clears_matching_source_bytes_cache_only() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("del_cache_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let bk_a_path = state.asset_root.join("bk_a").join("source.pdf");
        let bk_b_path = state.asset_root.join("bk_b").join("source.pdf");

        *state.source_bytes.lock().unwrap() = Some(super::super::SourceBytesCache {
            path: bk_a_path.clone(),
            mtime_secs: 1,
            len: 4,
            bytes: Arc::new(b"test".to_vec()),
        });
        // Deleting bk_b must not evict bk_a's cached bytes.
        clear_source_bytes_for_book(&state, "bk_b", Some(&bk_b_path));
        assert!(state.source_bytes.lock().unwrap().is_some());
        // Deleting bk_a clears bk_a's cached bytes.
        clear_source_bytes_for_book(&state, "bk_a", Some(&bk_a_path));
        assert!(state.source_bytes.lock().unwrap().is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn reparse_page_inner_honors_cancellation_token_before_work() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("cancel_reparse_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let token = CancellationToken::new();
        token.cancel();

        let err = reparse_page_inner(
            &state,
            "bk_any".into(),
            0,
            ParseTier::Standard,
            None,
            None,
            token,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err, folio_core::OcrError::Canceled.to_string());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ensure_local_mineru_for_tier_blocks_manual_vlm_without_vlm_pack_or_remote_terms() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("b3_tier_guard_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let model_dir = root.join("models");
        let entry = folio_core::find_model_entry("MinerU-4.5_models_onnx").unwrap();
        let pack_dir = model_dir.join(&entry.id);
        for spec in &entry.default_files {
            let p = pack_dir.join(&spec.filename);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::File::create(&p)
                .unwrap()
                .set_len(spec.size_bytes.unwrap_or(2048))
                .unwrap();
        }

        // Case 1: SmallOnly without VLM rejects manual `standard` without crashing or restarting.
        let mut small_settings = folio_core::default_app_settings();
        small_settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        small_settings.setup.pack_choice = folio_core::MinerUPackChoice::SmallOnly;
        let err_small =
            ensure_local_mineru_for_tier(&state, &small_settings, ParseTier::Standard, true)
                .await
                .unwrap_err();
        assert!(err_small.contains("视觉模型"), "err: {err_small}");
        assert!(
            !err_small.contains("远程"),
            "excluded term leaked: {err_small}"
        );

        // Case 2: Strict offline_lock without local VLM rejects manual `advanced`.
        let mut offline_settings = folio_core::default_app_settings();
        offline_settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        offline_settings.service_hub.offline_lock = true;
        let err_offline =
            ensure_local_mineru_for_tier(&state, &offline_settings, ParseTier::Advanced, true)
                .await
                .unwrap_err();
        assert!(err_offline.contains("离线锁"), "err: {err_offline}");
        assert!(
            !err_offline.contains("远程"),
            "excluded term leaked: {err_offline}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn export_excerpts_to_file_filters_by_book_id_and_writes_markdown() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("b7_export_excerpts_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let db = state.db_handle().await.unwrap();
        for (book_id, title) in [("bk_alpha", "Alpha Book"), ("bk_beta", "Beta Book")] {
            db.upsert_book(BookRecord {
                id: book_id.into(),
                title: title.into(),
                authors_json: "[]".into(),
                file_path: root
                    .join(format!("{book_id}.pdf"))
                    .to_string_lossy()
                    .into_owned(),
                file_sha256: format!("sha_{book_id}"),
                file_format: "pdf".into(),
                page_count: 1,
                last_page_idx: 0,
                parse_tier: "flash".into(),
                parse_mode: "auto".into(),
                engine_id: None,
                added_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
        }
        for (id, book_id, quote, note) in [
            ("exc_1", "bk_alpha", "Alpha quote", "Alpha note"),
            ("exc_2", "bk_beta", "Beta quote", ""),
        ] {
            db.upsert_excerpt(ExcerptRecord {
                id: id.into(),
                book_id: book_id.into(),
                page_idx: 0,
                block_id: None,
                bbox_json: "{}".into(),
                quote_text: quote.into(),
                note_text: note.into(),
                color: "amber".into(),
                created_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
        }

        let nested_dir = root.join("nested");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let single_out = nested_dir.join("alpha.md");
        let single_cnt = export_excerpts_to_file_inner(
            &state,
            Some("bk_alpha".into()),
            &single_out.to_string_lossy(),
        )
        .await
        .unwrap();
        assert_eq!(single_cnt, 1);
        let single_text = std::fs::read_to_string(&single_out).unwrap();
        assert!(single_text.contains("Alpha quote"));
        assert!(single_text.contains("Alpha note"));
        assert!(!single_text.contains("Beta quote"));

        // Reject invalid export targets: directory, missing parent, relative path, NUL, symlink (M4).
        assert!(
            export_excerpts_to_file_inner(&state, None, &nested_dir.to_string_lossy())
                .await
                .is_err()
        );
        assert!(export_excerpts_to_file_inner(
            &state,
            None,
            &root.join("no_such_parent/out.md").to_string_lossy(),
        )
        .await
        .is_err());
        assert!(export_excerpts_to_file_inner(&state, None, "relative.md")
            .await
            .is_err());
        assert!(export_excerpts_to_file_inner(
            &state,
            None,
            &format!("{}/bad\0.md", root.display()),
        )
        .await
        .is_err());
        #[cfg(unix)]
        {
            let link_out = root.join("link.md");
            std::os::unix::fs::symlink(&single_out, &link_out).unwrap();
            assert!(
                export_excerpts_to_file_inner(&state, None, &link_out.to_string_lossy())
                    .await
                    .is_err()
            );
        }

        let all_out = root.join("all.md");
        let all_cnt = export_excerpts_to_file_inner(&state, None, &all_out.to_string_lossy())
            .await
            .unwrap();
        assert_eq!(all_cnt, 2);
        let all_text = std::fs::read_to_string(&all_out).unwrap();
        assert!(all_text.contains("Alpha quote"));
        assert!(all_text.contains("Beta quote"));
        // Verify atomic write left zero `.folio_excerpts_*.tmp` temp files behind.
        let leftover_tmp = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".folio_excerpts_"));
        assert!(!leftover_tmp);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn reimport_of_already_indexed_pdf_skips_redundant_scheduler_enqueue() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("s7_reimport_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();
        let src_pdf = root.join("sample.pdf");
        std::fs::write(&src_pdf, b"%PDF-1.4\n%%EOF\n").unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);

        // First import enqueues missing page 0.
        let rec = import_book_inner(&state, &src_pdf.to_string_lossy())
            .await
            .unwrap();
        assert!(!state.scheduler.list_jobs().is_empty());

        // Cancel existing queued jobs and mark page 0 indexed in SQLite.
        state.scheduler.cancel_book(&rec.id);
        let jobs_before = state.scheduler.list_jobs().len();
        let db = state.db_handle().await.unwrap();
        db.replace_page_blocks(
            rec.id.clone(),
            0,
            vec![ParsedBlockRow {
                id: format!("{}-p0-b0", rec.id),
                book_id: rec.id.clone(),
                page_idx: 0,
                block_index: 0,
                block_type: "paragraph".into(),
                bbox_json: "{}".into(),
                tokenized_text: "indexed text".into(),
                text: "indexed text".into(),
                content_html: None,
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
            }],
        )
        .await
        .unwrap();

        // Re-importing the already-indexed PDF must NOT enqueue new parse jobs (S7).
        let _ = import_book_inner(&state, &src_pdf.to_string_lossy())
            .await
            .unwrap();
        assert_eq!(state.scheduler.list_jobs().len(), jobs_before);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn google_translate_is_excluded_from_cloud_fallback_escalation() {
        let providers = provider_presets();
        let empty_overrides = BTreeMap::new();
        let empty_keys = HashSet::new();
        assert!(
            pick_fallback_cloud_provider(
                CapabilityId::Translation,
                &providers,
                &empty_overrides,
                &empty_keys,
                false
            )
            .is_none(),
            "keyless google_translate must never be auto-selected by cloud fallback"
        );
    }

    #[tokio::test]
    async fn proxy_secret_hot_reload_and_backup_restore_reloads_http_proxy() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_proxy_lifecycle_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);

        // 1. Save Custom SOCKS5 proxy + set_secret("proxy_password") hot-reloads subprocess env
        let mut settings = folio_core::default_app_settings();
        settings.service_hub.model_dir = root.join("models").to_string_lossy().into_owned();
        settings.proxy = folio_core::ProxyConfig {
            mode: folio_core::ProxyMode::Custom,
            protocol: folio_core::CustomProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 10808,
            username: Some("alice".into()),
        };
        super::super::save_settings_inner(&state, settings.clone())
            .await
            .unwrap();
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::Custom
        );

        super::super::set_secret_inner(&state, folio_core::PROXY_PASSWORD_SECRET_ID, "pw@1")
            .await
            .unwrap();
        let env_with_pw = state.http.subprocess_proxy_env();
        assert!(env_with_pw
            .set_vars
            .iter()
            .any(|(k, v)| k == "ALL_PROXY" && v == "socks5h://alice:pw%401@127.0.0.1:10808"));
        // Verify MinerU launch config also picked up proxy env
        assert!(state
            .mineru
            .lock()
            .await
            .config()
            .proxy_env
            .set_vars
            .iter()
            .any(|(k, v)| k == "ALL_PROXY" && v == "socks5h://alice:pw%401@127.0.0.1:10808"));

        // Export backup while proxy is Custom SOCKS5 + password saved
        let zip_path = root.join("backup_proxy.zip");
        export_backup_inner(&state, &zip_path).await.unwrap();

        // Delete proxy password -> hot-reloads without password
        super::super::delete_secret_inner(&state, folio_core::PROXY_PASSWORD_SECRET_ID)
            .await
            .unwrap();
        let env_no_pw = state.http.subprocess_proxy_env();
        assert!(env_no_pw
            .set_vars
            .iter()
            .any(|(k, v)| k == "ALL_PROXY" && v == "socks5h://alice@127.0.0.1:10808"));

        // Switch live settings to Direct mode
        let mut direct_settings = settings;
        direct_settings.proxy = folio_core::ProxyConfig {
            mode: folio_core::ProxyMode::Direct,
            ..folio_core::ProxyConfig::default()
        };
        super::super::save_settings_inner(&state, direct_settings)
            .await
            .unwrap();
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::Direct
        );
        assert_eq!(
            state.http.subprocess_proxy_env().remove_vars,
            folio_core::PROXY_ENV_VARS.to_vec()
        );

        // Restore backup -> HttpClient MUST reload Custom SOCKS5 proxy from restored DB (with password stripped)
        restore_backup_inner(&state, &zip_path).await.unwrap();
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::Custom
        );
        assert_eq!(state.http.proxy_config().port, 10808);
        assert!(state
            .http
            .subprocess_proxy_env()
            .set_vars
            .iter()
            .any(|(k, v)| k == "ALL_PROXY" && v == "socks5h://alice@127.0.0.1:10808"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_provider_connection_and_translate_blocks_work_for_custom_gateway_and_google_free()
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_ipc_gw_tr_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_headers = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_bg = Arc::clone(&seen_headers);

        let srv = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                seen_bg.lock().unwrap().push(req.clone());
                let body = if req.starts_with("GET /v1/models ") {
                    r#"{"data":[{"id":"draft-model-1"}]}"#.to_string()
                } else {
                    r#"[[["你好世界","Hello world",null,null,1]],null,"en"]"#.to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        // 1. Draft custom_headers on test_provider_connection("custom_local", ...)
        let mut draft_headers = BTreeMap::new();
        draft_headers.insert("X-Draft-Probe".into(), "probe-ok".into());
        let models = test_provider_connection_inner(
            &state,
            "custom_local",
            Some(format!("http://{addr}/v1")),
            Some(CustomGatewayProtocol::Responses),
            Some(draft_headers),
            None,
        )
        .await
        .unwrap();
        assert_eq!(models, vec!["draft-model-1"]);

        // 2. test_provider_connection("google_translate", ...) probes free endpoint
        let gt_models = test_provider_connection_inner(
            &state,
            "google_translate",
            Some(format!("http://{addr}/translate_a/single")),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(gt_models, vec!["google-translate-free"]);

        // 3. Route translation to google_translate and call translate_blocks_inner
        let mut settings = folio_core::default_app_settings();
        settings.service_hub.model_dir = root.join("models").to_string_lossy().into_owned();
        settings.service_hub.provider_overrides.insert(
            "google_translate".into(),
            ProviderOverride {
                base_url: Some(format!("http://{addr}/translate_a/single")),
                ..ProviderOverride::default()
            },
        );
        for r in &mut settings.service_hub.routes {
            if r.capability == CapabilityId::Translation {
                r.enabled = true;
                r.target = RouteTargetKind::Cloud;
                r.provider_id = Some("google_translate".into());
                r.model_id = Some("google-translate-free".into());
            }
        }
        super::super::save_settings_inner(&state, settings)
            .await
            .unwrap();

        let translated = translate_blocks_inner(
            &state,
            None,
            vec![TranslateBlockInput {
                block_id: "b1".into(),
                page_idx: 0,
                text: "Hello world".into(),
            }],
            "auto".into(),
            "auto".into(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(translated.len(), 1);
        assert_eq!(translated[0].translated_text, "你好世界");
        assert_eq!(translated[0].detected_source_lang.as_deref(), Some("en"));
        assert_eq!(translated[0].resolved_target_lang.as_deref(), Some("zh-CN"));

        srv.await.unwrap();
        let reqs = seen_headers.lock().unwrap();
        assert!(
            reqs[0]
                .to_ascii_lowercase()
                .contains("x-draft-probe: probe-ok"),
            "draft header missing from request: {}",
            reqs[0]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_flash_fast_path_clusters_two_columns_and_rejects_sparse_scans() {
        // Sparse scan (< 40 alnum chars) returns None so OCR engine always runs.
        let sparse = vec![NativeLineRect {
            text: "Page 1".into(),
            bbox: NormalizedRect::new(0.4, 0.9, 0.6, 0.95).unwrap(),
        }];
        assert!(build_native_flash_document("bk_scan", 0, "ovis_ocr3", &sparse).is_none());

        // Two-column born-digital PDF produces column-ordered merged paragraphs.
        let lines = vec![
            NativeLineRect {
                text: "Title Banner Across Both Columns".into(),
                bbox: NormalizedRect::new(0.1, 0.05, 0.9, 0.09).unwrap(),
            },
            NativeLineRect {
                text: "Right column first sentence here.".into(),
                bbox: NormalizedRect::new(0.55, 0.18, 0.92, 0.21).unwrap(),
            },
            NativeLineRect {
                text: "Left column first sentence here.".into(),
                bbox: NormalizedRect::new(0.08, 0.18, 0.45, 0.21).unwrap(),
            },
            NativeLineRect {
                text: "Left column second line continues.".into(),
                bbox: NormalizedRect::new(0.08, 0.22, 0.45, 0.25).unwrap(),
            },
            NativeLineRect {
                text: "Left column third line finishes.".into(),
                bbox: NormalizedRect::new(0.08, 0.26, 0.45, 0.29).unwrap(),
            },
            NativeLineRect {
                text: "Right column second line continues.".into(),
                bbox: NormalizedRect::new(0.55, 0.22, 0.92, 0.25).unwrap(),
            },
            NativeLineRect {
                text: "Right column third line finishes.".into(),
                bbox: NormalizedRect::new(0.55, 0.26, 0.92, 0.29).unwrap(),
            },
        ];
        let doc = build_native_flash_document("bk_2col", 0, "ovis_ocr3", &lines)
            .expect("native flash doc");
        assert_eq!(doc.schema_version, "pdfkit-native-1.0");
        assert_eq!(doc.tier, ParseTier::Flash);
        let blocks = &doc.pages[0].blocks;
        assert!(blocks.len() >= 3);
        assert!(blocks[0].text.contains("Title Banner"));
        let left_pos = blocks
            .iter()
            .position(|b| b.text.contains("Left column"))
            .unwrap();
        let right_pos = blocks
            .iter()
            .position(|b| b.text.contains("Right column"))
            .unwrap();
        assert!(
            left_pos < right_pos,
            "left column must precede right column"
        );
    }

    #[test]
    fn native_flash_fast_path_preserves_order_for_table_and_concluding_paragraph() {
        // Challenger 2 regression: single-column intro + 4-row 2-column table (`Metric | Score`)
        // + full-width concluding paragraph below must NEVER place the conclusion before table cells,
        // and table rows must remain coherent row-by-row.
        let lines = vec![
            NativeLineRect {
                text: "Introduction paragraph spanning full width of the page.".into(),
                bbox: NormalizedRect::new(0.08, 0.08, 0.90, 0.12).unwrap(),
            },
            NativeLineRect {
                text: "Metric".into(),
                bbox: NormalizedRect::new(0.12, 0.28, 0.28, 0.31).unwrap(),
            },
            NativeLineRect {
                text: "Score".into(),
                bbox: NormalizedRect::new(0.56, 0.28, 0.70, 0.31).unwrap(),
            },
            NativeLineRect {
                text: "Accuracy".into(),
                bbox: NormalizedRect::new(0.12, 0.33, 0.29, 0.36).unwrap(),
            },
            NativeLineRect {
                text: "99.3%".into(),
                bbox: NormalizedRect::new(0.56, 0.33, 0.68, 0.36).unwrap(),
            },
            NativeLineRect {
                text: "Table F1".into(),
                bbox: NormalizedRect::new(0.12, 0.38, 0.29, 0.41).unwrap(),
            },
            NativeLineRect {
                text: "1.000".into(),
                bbox: NormalizedRect::new(0.56, 0.38, 0.68, 0.41).unwrap(),
            },
            NativeLineRect {
                text: "Formula".into(),
                bbox: NormalizedRect::new(0.12, 0.43, 0.28, 0.46).unwrap(),
            },
            NativeLineRect {
                text: "0.975".into(),
                bbox: NormalizedRect::new(0.56, 0.43, 0.68, 0.46).unwrap(),
            },
            NativeLineRect {
                text: "Concluding paragraph below the table spanning the full page width.".into(),
                bbox: NormalizedRect::new(0.08, 0.55, 0.90, 0.59).unwrap(),
            },
        ];
        let doc = build_native_flash_document("bk_table_conc", 0, "ovis_ocr3", &lines)
            .expect("native flash doc");
        let blocks = &doc.pages[0].blocks;
        assert!(blocks.first().unwrap().text.contains("Introduction"));
        assert!(
            blocks.last().unwrap().text.contains("Concluding paragraph"),
            "concluding paragraph must remain last, got blocks: {:?}",
            blocks.iter().map(|b| &b.text).collect::<Vec<_>>()
        );
        // Row-by-row coherence: Metric precedes Score, which precedes Accuracy and 99.3%,
        // and all table cells precede the concluding paragraph.
        let pos = |needle: &str| {
            blocks
                .iter()
                .position(|b| b.text.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle} in blocks"))
        };
        assert!(pos("Metric") <= pos("Score"));
        assert!(pos("Score") < pos("Accuracy"));
        assert!(pos("Accuracy") <= pos("99.3%"));
        assert!(pos("99.3%") < pos("Table F1"));
        assert!(pos("Formula") <= pos("0.975"));
        assert!(pos("0.975") < pos("Concluding paragraph"));
    }

    #[test]
    fn native_flash_fast_path_guard_enforces_scope() {
        // Allowed only for background auto Flash on PDFs with native lines.
        assert!(should_use_native_flash_fast_path(
            false,
            ParseTier::Flash,
            ParseMode::Auto,
            "pdf",
            true
        ));
        // Blocked for explicit manual reparse, ParseMode::Ocr, non-Flash tiers, non-PDFs, or no lines.
        assert!(!should_use_native_flash_fast_path(
            true,
            ParseTier::Flash,
            ParseMode::Auto,
            "pdf",
            true
        ));
        assert!(!should_use_native_flash_fast_path(
            false,
            ParseTier::Flash,
            ParseMode::Ocr,
            "pdf",
            true
        ));
        assert!(!should_use_native_flash_fast_path(
            false,
            ParseTier::Standard,
            ParseMode::Auto,
            "pdf",
            true
        ));
        assert!(!should_use_native_flash_fast_path(
            false,
            ParseTier::Basic,
            ParseMode::Auto,
            "pdf",
            true
        ));
        assert!(!should_use_native_flash_fast_path(
            false,
            ParseTier::Flash,
            ParseMode::Auto,
            "png",
            true
        ));
        assert!(!should_use_native_flash_fast_path(
            false,
            ParseTier::Flash,
            ParseMode::Auto,
            "pdf",
            false
        ));
    }

    #[tokio::test]
    async fn test_provider_connection_for_ovis_ocr3_checks_cold_readiness_without_connection_refused(
    ) {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("ovis_conn_test_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        let model_dir = root.join("models");
        std::fs::create_dir_all(&model_dir).unwrap();

        let mut settings = folio_core::default_app_settings();
        settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        super::super::save_settings_inner(&state, settings)
            .await
            .unwrap();

        // Missing weights gives a clear Chinese actionable message (never Connection refused).
        let err = test_provider_connection_inner(&state, "ovis_ocr3", None, None, None, None)
            .await
            .unwrap_err();
        assert!(
            !err.contains("Connection refused"),
            "cold probe must not fail with Connection refused: {err}"
        );

        // Once GGUF + mmproj exist (and host has llama-server), cold probe returns Ok(models).
        let pack_dir = model_dir.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&pack_dir).unwrap();
        std::fs::write(pack_dir.join("OvisOCR3.Q4_K_M.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(pack_dir.join("OvisOCR3.mmproj-bf16.gguf"), vec![2u8; 2048]).unwrap();

        let res = test_provider_connection_inner(&state, "ovis_ocr3", None, None, None, None).await;
        if resolve_llama_server_binary().is_some() {
            let models =
                res.expect("cold ovis_ocr3 probe should succeed when binary+weights exist");
            assert!(
                models.iter().any(|m| m == "OvisOCR3-Q4_K_M"),
                "models: {models:?}"
            );
        } else {
            let msg = res.unwrap_err();
            assert!(msg.contains("llama-server"), "unexpected msg: {msg}");
        }

        // Custom base_url override probes `/v1/models` directly.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"data":[{"id":"OvisOCR3-Q8_0"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let custom_models = test_provider_connection_inner(
            &state,
            "ovis_ocr3",
            Some(format!("http://{addr}/v1")),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(custom_models, vec!["OvisOCR3-Q8_0"]);
        srv.await.unwrap();

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore]
    async fn live_ovisocr3_desktop_pdf_jpeg_e2e() {
        use std::time::Instant;

        let model_dir = std::env::var("FOLIO_MODEL_DIR")
            .ok()
            .map(|s| expand_user_path(s.trim()))
            .unwrap_or_else(folio_core::default_folio_model_dir);

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("live_ovis_desktop_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let bridge = Arc::new(crate::pdf_bridge::MacOsPdfBridge::default());
        let state = super::super::tests::build_isolated_test_state(&root, bridge);
        let mut settings = folio_core::default_app_settings();
        settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        settings.service_hub.offline_lock = true;
        for r in &mut settings.service_hub.routes {
            if r.capability == CapabilityId::Ocr {
                r.enabled = true;
                r.target = RouteTargetKind::Local;
                r.provider_id = Some("ovis_ocr3".into());
                r.model_id = Some("OvisOCR3-Q4_K_M".into());
            }
        }
        super::super::save_settings_inner(&state, settings)
            .await
            .unwrap();

        let ocr_cases = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/ocr_cases");
        let pdf_cases = [
            (
                "01_en_two_col_academic",
                "inputs/01_en_two_col_academic.pdf",
                1u32,
            ),
            ("02_zh_en_bilingual", "inputs/02_zh_en_bilingual.pdf", 1u32),
            (
                "03_scanned_en_zh_raster",
                "inputs/03_scanned_en_zh_raster.pdf",
                1u32,
            ),
            (
                "04_multipage_reading_order",
                "inputs/04_multipage_reading_order.pdf",
                3u32,
            ),
        ];

        let run_result: Result<(), String> = async {
            let db = state.db_handle().await?;
            for (case_id, rel_pdf, expected_pages) in pdf_cases {
                let pdf_path = ocr_cases.join(rel_pdf);
                let book = import_book_inner(&state, &pdf_path.to_string_lossy()).await?;
                assert_eq!(book.page_count, expected_pages, "page_count mismatch for {case_id}");
                let gt: serde_json::Value = serde_json::from_str(
                    &std::fs::read_to_string(ocr_cases.join("gt").join(format!("{case_id}.json")))
                        .map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;

                for page_idx in 0..book.page_count {
                    let t0 = Instant::now();
                    let res = reparse_page_inner(
                        &state,
                        book.id.clone(),
                        page_idx,
                        ParseTier::Standard,
                        Some(ParseMode::Ocr),
                        Some("ovis_ocr3".into()),
                        CancellationToken::new(),
                        true,
                    )
                    .await?;
                    let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;
                    assert!(!res.blocks.is_empty(), "empty blocks for {case_id} p{page_idx}");
                    for row in &res.blocks {
                        let rect: NormalizedRect = serde_json::from_str(&row.bbox_json)
                            .map_err(|e| format!("invalid bbox in {case_id} p{page_idx}: {e}"))?;
                        assert!(rect.x1 > rect.x0 && rect.y1 > rect.y0);
                        if res.blocks.len() > 1 {
                            assert!(
                                !is_placeholder_bbox(rect),
                                "placeholder bbox [0.05,0.05,0.95,0.95] leaked in {case_id} p{page_idx}: {rect:?}"
                            );
                        }
                        if let Some(ref rel_img) = row.image_path {
                            assert!(
                                state.asset_root.join(&book.id).join(rel_img).is_file(),
                                "dangling image_path {rel_img} in {case_id}"
                            );
                        }
                    }
                    println!(
                        "[LIVE-DESKTOP-OVIS] case={case_id} page={page_idx} blocks={} elapsed_ms={elapsed_ms:.1}",
                        res.blocks.len()
                    );
                }

                if let Some(term) = gt["expected_key_terms"]
                    .as_array()
                    .and_then(|arr| arr.iter().find_map(|v| v.as_str()))
                {
                    let hits = hybrid_retrieve(&db, Some(book.id.clone()), term, None, 5)
                        .await
                        .map_err(|e| e.to_string())?;
                    assert!(
                        !hits.is_empty(),
                        "FTS5 hybrid_retrieve missed key term {term:?} in {case_id}"
                    );
                }
            }
            Ok(())
        }
        .await;

        super::super::shutdown_app_state(&state).await;
        let _ = std::fs::remove_dir_all(&root);
        run_result.unwrap();
    }
}
