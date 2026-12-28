use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use folio_core::{
    build_llm_gateway_with_options, compare_backends, enqueue_flash_then_refine,
    export_library_backup, extract_epub_chapter_at, extract_epub_chapters, handle_mcp_jsonrpc,
    hybrid_retrieve, list_mineru_tiers_endpoint, normalize_google_lang,
    parse_mineru_profile_stages, persist_parsed_document, provider_presets,
    repair_parsed_document_from_native, repair_parsed_document_ocr_text,
    restore_library_backup_staged, start_mcp_http_server, tokenize_for_fts,
    translate_blocks_cached, translate_blocks_with_google_free_cached, unix_now_ms,
    validate_citations, validate_custom_headers, validate_doc_id, AppSettings,
    BackendBenchmarkReport, BackupManifest, BenchmarkComparison, BookRecord, CapabilityId,
    CapabilityRoute, ChatMessage, ChatRequest, ChatRole, CitationCandidate, ConversationRecord,
    CustomGatewayProtocol, CustomHeadersMap, DbHandle, DictionaryRecord, DocumentParser,
    EmbeddingSpace, ExcerptRecord, GoogleTranslateFreeClient, LlmError, LlmGatewayOptions,
    McpServerConfig, MdxDictionary, MessageRecord, MinerUV1Driver, OcrRequest, OverrideLlmGateway,
    ParseMode, ParseSnapshotRecord, ParseTier, ParsedBlockRow, PdfPageInfo, PdfTocEntry,
    ProviderKind, ProviderOverride, ProviderProfile, ProviderProtocol, RerankItem, RouteTargetKind,
    SnapshotMeta, StageTiming, StreamEvent, StructuredDocApiDriver, StructuredOcrKind,
    ThinkingMode, TileRequest, TranslateBlockInput, TranslateBlockResult, VisionLlmOcrDriver,
    GOOGLE_TRANSLATE_FREE_MODEL_ID,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{
    apply_runtime_settings, compute_effective_mineru_ceiling, load_app_settings,
    restart_mineru_and_wait, start_mineru_and_wait, AppState, MCP_CONFIG_DB_KEY, SETTINGS_DB_KEY,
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
}

fn resolve_generation_model_id(
    route_model: Option<String>,
    override_default_model: Option<&str>,
    profile: &ProviderProfile,
) -> Option<String> {
    if let Some(model_id) = route_model
        .map(|s| s.trim().to_string())
        .filter(|id| !id.is_empty())
    {
        return (!is_embedding_model_id(&model_id)).then_some(model_id);
    }
    if let Some(default_model) = override_default_model
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return (!is_embedding_model_id(default_model)).then_some(default_model.to_string());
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
        if profile.kind != ProviderKind::Cloud
            || profile.protocol == ProviderProtocol::GoogleTranslateFree
            || !profile.capabilities.contains(&capability)
        {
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
    let provider_override = settings.service_hub.provider_overrides.get(&profile.id);
    let base_override = provider_override.and_then(|o| o.base_url.clone());
    let gw = build_llm_gateway_with_options(
        profile.clone(),
        api_key.clone(),
        LlmGatewayOptions::from_override(provider_override),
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
    preloaded_cloud_keys: Option<&HashSet<String>>,
) -> Result<Option<ResolvedGenerationTarget>, String> {
    let providers = provider_presets();
    let offline_locked = settings.service_hub.offline_lock || state.http.is_offline_locked();

    // Honor explicit caller overrides (still refusing embedding models).
    if explicit_provider.is_some() || explicit_model.is_some() {
        let provider_id = explicit_provider
            .or_else(|| effective_route.and_then(|r| r.provider_id.clone()))
            .unwrap_or_else(|| "omlx".to_string());
        let (profile, api_key, base_override) =
            resolve_provider_and_key(state, settings, &provider_id).await?;
        let override_default = settings
            .service_hub
            .provider_overrides
            .get(&provider_id)
            .and_then(|o| o.default_model.as_deref());
        let Some(model_id) = resolve_generation_model_id(
            explicit_model.or_else(|| effective_route.and_then(|r| r.model_id.clone())),
            override_default,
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
    let override_default_model = settings
        .service_hub
        .provider_overrides
        .get(&configured_provider_id)
        .and_then(|o| o.default_model.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    let configured_model = effective_route
        .and_then(|r| r.model_id.clone())
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .or(override_default_model);

    // Refuse an explicitly configured embedding model.
    if configured_model
        .as_deref()
        .is_some_and(is_embedding_model_id)
    {
        return Ok(None);
    }

    if let Ok((profile, api_key, base_override)) =
        resolve_provider_and_key(state, settings, &configured_provider_id).await
    {
        if let Some(model_id) = configured_model {
            if profile.kind == ProviderKind::Cloud {
                if offline_locked || (profile.requires_api_key && api_key.is_none()) {
                    return Ok(None);
                }
            } else if probe_configured_local {
                if configured_provider_id == "custom_local" {
                    let effective_base = base_override
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(profile.base_url.trim());
                    if effective_base.is_empty()
                        || state.http.parse_and_check(effective_base).is_err()
                    {
                        return Ok(None);
                    }
                    // When `custom_local` has an explicit saved model ID and valid non-empty
                    // `base_url`, treat it as configured even if `/v1/models` returns 404/405/501
                    // or has not yet returned a model list.
                } else {
                    let gw = build_llm_gateway_with_options(
                        profile.clone(),
                        api_key.clone(),
                        LlmGatewayOptions::from_override(
                            settings
                                .service_hub
                                .provider_overrides
                                .get(&configured_provider_id),
                        ),
                    );
                    if !matches!(
                        tokio::time::timeout(LOCAL_PROBE_TIMEOUT, gw.list_models(&state.http))
                            .await,
                        Ok(Ok(_))
                    ) {
                        return Ok(None);
                    }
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
        let mut configured_local_probed = false;
        if let Some(model_id) = resolve_generation_model_id(None, None, &profile) {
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
                configured_local_probed = true;
                let gw = build_llm_gateway_with_options(
                    profile.clone(),
                    api_key.clone(),
                    LlmGatewayOptions::from_override(
                        settings
                            .service_hub
                            .provider_overrides
                            .get(&configured_provider_id),
                    ),
                );
                if matches!(
                    tokio::time::timeout(LOCAL_PROBE_TIMEOUT, gw.list_models(&state.http)).await,
                    Ok(Ok(_))
                ) {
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
        if let Some((profile, model_id)) =
            pick_fallback_cloud_provider(capability, &providers, configured_keys, false)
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
        let base_override = provider_override.as_ref().and_then(|o| o.base_url.clone());
        let http = state.http.clone();
        let profile_owned = profile.clone();
        let idx = priority_idx;
        priority_idx += 1;
        probe_tasks.spawn(async move {
            let gw = build_llm_gateway_with_options(
                profile_owned.clone(),
                api_key.clone(),
                LlmGatewayOptions::from_override(provider_override.as_ref()),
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
                    base_override,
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
    check_chat_readiness_inner(&state).await
}

pub(crate) async fn check_chat_readiness_inner(
    state: &AppState,
) -> Result<ChatReadinessStatus, String> {
    let settings = load_app_settings(state).await?;
    let providers = provider_presets();
    let cloud_keys = configured_cloud_key_ids(state, &providers).await;
    let has_cloud_key = !cloud_keys.is_empty();
    let chat_route = settings
        .service_hub
        .routes
        .iter()
        .find(|r| r.capability == CapabilityId::Chat);
    let target = resolve_generation_target(
        state,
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

fn canonical_ocr_provider_id(provider_id: &str) -> &str {
    match provider_id {
        "mistral_ocr" => "mistral",
        other => other,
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
    let lower = model_id.to_ascii_lowercase();
    !lower.trim().is_empty() && !lower.contains("embed") && !lower.contains("rerank")
}

fn resolve_ocr_model_override(
    chosen_provider: &str,
    ocr_route: Option<&CapabilityRoute>,
    profile: &ProviderProfile,
) -> Option<String> {
    let chosen_canon = canonical_ocr_provider_id(chosen_provider);
    let same_provider = ocr_route
        .and_then(|r| r.provider_id.as_deref())
        .is_some_and(|route_pid| canonical_ocr_provider_id(route_pid) == chosen_canon);
    if same_provider {
        if let Some(model_id) = ocr_route
            .and_then(|r| r.model_id.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            return Some(model_id.to_string());
        }
    }
    profile
        .default_models
        .iter()
        .find(|id| {
            let lower = id.to_ascii_lowercase();
            lower.contains("ocr") && is_ocr_capable_default_model(id)
        })
        .or_else(|| {
            profile
                .default_models
                .iter()
                .find(|id| is_ocr_capable_default_model(id))
        })
        .cloned()
}

fn normalize_single_page_blocks(
    parsed: &mut folio_core::ParsedDocument,
    book_id: &str,
    page_idx: u32,
) {
    if parsed.pages.len() == 1 {
        let p = &mut parsed.pages[0];
        p.page_idx = page_idx;
        for blk in &mut p.blocks {
            blk.page_idx = page_idx;
            blk.id = format!("{book_id}-p{page_idx}-b{}", blk.index);
        }
    }
}

fn next_book_parse_tier(
    existing_tier: &str,
    page_tier: ParseTier,
    explicit_manual: bool,
) -> ParseTier {
    if explicit_manual {
        return page_tier;
    }
    match ParseTier::from_mineru_wire(existing_tier) {
        Some(current) if page_tier < current => current,
        _ => page_tier,
    }
}

fn tier_fallback_chain(requested: ParseTier) -> Vec<ParseTier> {
    match requested {
        ParseTier::Advanced => vec![
            ParseTier::Advanced,
            ParseTier::Standard,
            ParseTier::Basic,
            ParseTier::Flash,
        ],
        ParseTier::Standard => vec![ParseTier::Standard, ParseTier::Basic, ParseTier::Flash],
        ParseTier::Basic => vec![ParseTier::Basic, ParseTier::Flash],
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
    restart_mineru_and_wait(
        state,
        None,
        Duration::from_secs(90),
        "MinerU 健康检查未通过",
    )
    .await
    .map(|_| ())
}

async fn ensure_local_mineru_for_tier(
    state: &AppState,
    settings: &AppSettings,
    requested_tier: ParseTier,
    explicit_manual: bool,
) -> Result<Vec<String>, String> {
    let (max_ceiling, small_installed, vlm_installed, _has_external_vlm) =
        compute_effective_mineru_ceiling(state, settings, requested_tier).await;
    if explicit_manual && requested_tier > max_ceiling {
        let offline_lock = settings.service_hub.offline_lock || state.http.is_offline_locked();
        if !small_installed {
            return Err(format!(
                "本地尚未安装 MinerU 模型包，当前仅支持 flash 档。请先在「设置 → 服务与模型」下载所需模型包后再使用 {} 档。",
                requested_tier.as_str()
            ));
        }
        if offline_lock && !vlm_installed {
            return Err(format!(
                "严格离线锁已开启且本地尚未安装视觉模型（VLM）包，无法在离线状态下启动 {} 档。请先关闭离线锁并在「设置 → 服务与模型」下载视觉模型，或改选 flash / basic 档。",
                requested_tier.as_str()
            ));
        }
        return Err(format!(
            "当前仅安装了小模型包（未包含视觉模型），不支持 {} 档。请前往「设置 → 服务与模型」切换为推荐模型包并下载视觉模型，或改选 flash / basic 档。",
            requested_tier.as_str()
        ));
    }

    let (is_running, current_ceiling, current_cfg) = {
        let mut mgr = state.mineru.lock().await;
        let running = mgr.is_running();
        let cfg = mgr.config().clone();
        (running, cfg.tier_ceiling, cfg)
    };
    let mut restarted = false;

    if explicit_manual && requested_tier > current_ceiling {
        let mut next_cfg = current_cfg;
        next_cfg.tier_ceiling = requested_tier.min(max_ceiling);
        next_cfg.tier = requested_tier.min(max_ceiling);
        restart_mineru_and_wait(
            state,
            Some(next_cfg),
            Duration::from_secs(90),
            "MinerU 升档重启健康检查未通过",
        )
        .await?;
        restarted = true;
    } else if !is_running {
        apply_runtime_settings(state, settings).await;
        start_mineru_and_wait(state, Duration::from_secs(90), "MinerU 健康检查未通过").await?;
        restarted = true;
    }

    let base_url = state.mineru_base_url();
    let mut advertised = list_mineru_tiers_endpoint(&state.http, &base_url).await;
    if explicit_manual && !advertised.is_empty() && !tier_is_advertised(requested_tier, &advertised)
    {
        if !restarted {
            let mut next_cfg = { state.mineru.lock().await.config().clone() };
            let target_ceiling = next_cfg.tier_ceiling.max(requested_tier).min(max_ceiling);
            next_cfg.tier_ceiling = target_ceiling;
            next_cfg.tier = requested_tier.min(target_ceiling);
            restart_mineru_and_wait(
                state,
                Some(next_cfg),
                Duration::from_secs(90),
                "MinerU 升档重启健康检查未通过",
            )
            .await?;
            let next_base = state.mineru_base_url();
            advertised = list_mineru_tiers_endpoint(&state.http, &next_base).await;
        }
        if !advertised.is_empty() && !tier_is_advertised(requested_tier, &advertised) {
            return Err(format!(
                "本地 MinerU 当前未开放 {} 档（已开放：{}）。请先在「设置 → 服务与模型」确认对应模型包已下载完整，或改选可用档位。",
                requested_tier.as_str(),
                advertised.join(", ")
            ));
        }
    }

    Ok(advertised)
}

#[allow(clippy::too_many_arguments)]
fn build_file_ocr_request(
    book_id: &str,
    book_format: &str,
    file_bytes: Arc<Vec<u8>>,
    tier: ParseTier,
    parse_mode: ParseMode,
    page_idx: u32,
    dpi: u32,
    model_override: Option<String>,
) -> OcrRequest {
    OcrRequest {
        doc_id: book_id.to_string(),
        file_name: format!("source.{book_format}"),
        file_bytes,
        mime_type: mime_for_book_format(book_format),
        tier,
        parse_mode,
        page_range: if book_format == "pdf" {
            Some(format!("{}", page_idx + 1))
        } else {
            None
        },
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
    explicit_manual: bool,
    advertised: Vec<String>,
    cancel: CancellationToken,
) -> Result<
    (
        folio_core::ParsedDocument,
        folio_core::ExtractedMinerUZip,
        ParseTier,
    ),
    String,
> {
    if cancel.is_cancelled() {
        return Err(folio_core::OcrError::Canceled.to_string());
    }
    let mut chain: Vec<ParseTier> = if local && explicit_manual {
        if !advertised.is_empty() && !tier_is_advertised(req.tier, &advertised) {
            return Err(format!(
                "本地 MinerU 当前未开放 {} 档（已开放：{}）。请先安装对应模型包并重启 MinerU，或改选可用档位。",
                req.tier.as_str(),
                advertised.join(", ")
            ));
        }
        vec![req.tier]
    } else {
        tier_fallback_chain(req.tier)
            .into_iter()
            .filter(|tier| tier_is_advertised(*tier, &advertised))
            .collect()
    };
    if chain.is_empty() {
        chain.push(ParseTier::Flash);
    }

    let mut last_error = None;
    for tier in chain {
        if cancel.is_cancelled() {
            return Err(folio_core::OcrError::Canceled.to_string());
        }
        let mut attempt = req.clone();
        attempt.tier = tier;
        let mut result = drv
            .parse_with_assets(attempt.clone(), &state.http, cancel.clone())
            .await;
        if local
            && !cancel.is_cancelled()
            && result
                .as_ref()
                .err()
                .is_some_and(|err| mineru_error_broken_pipe(&err.to_string()))
        {
            restart_local_mineru(state).await?;
            result = drv
                .parse_with_assets(attempt, &state.http, cancel.clone())
                .await;
        }
        match result {
            Ok((doc, extracted))
                if tier == ParseTier::Flash || parsed_has_searchable_text(&doc) =>
            {
                return Ok((doc, extracted, tier));
            }
            Ok((doc, extracted)) if local && explicit_manual => {
                // Keep explicitly requested tier output even on sparse/image-only pages rather than failing silently.
                return Ok((doc, extracted, tier));
            }
            Ok(_) => {
                last_error = Some(format!("MinerU {} 档没有返回可检索文本。", tier.as_str()));
            }
            Err(err) if mineru_error_unavailable(&err.to_string()) => {
                if local && explicit_manual {
                    return Err(format!(
                        "本地 MinerU 无法执行 {} 档重排：{err}。请确认对应模型包已安装并检查引擎配置。",
                        tier.as_str()
                    ));
                }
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
            enqueue_flash_then_refine(
                &state.scheduler,
                &book_id,
                pages,
                &visible,
                settings.service_hub.default_parse_tier,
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
    let raw_provider = provider_id
        .or_else(|| ocr_route.and_then(|r| r.provider_id.clone()))
        .unwrap_or_else(|| "mineru_local".to_string());
    let chosen_provider = canonical_ocr_provider_id(&raw_provider).to_string();
    let (profile, api_key, base_override) =
        resolve_provider_and_key(state, &settings, &chosen_provider).await?;

    let meta = tokio::fs::metadata(&book.file_path)
        .await
        .map_err(|e| format!("读取原文元数据失败：{e}"))?;
    if meta.len() > MAX_REPARSE_FILE_BYTES {
        return Err("文档体积超过 200 MiB 上传上限，请先拆分或使用本地页级渲染。".to_string());
    }

    let mode = parse_mode.unwrap_or(settings.service_hub.default_parse_mode);
    let model_override = resolve_ocr_model_override(&chosen_provider, ocr_route, &profile);
    let base_url = base_override
        .clone()
        .unwrap_or_else(|| profile.base_url.clone());

    let advertised_tiers = if chosen_provider == "mineru_local" {
        ensure_local_mineru_for_tier(state, &settings, tier, explicit_manual).await?
    } else {
        Vec::new()
    };

    let (mut parsed, raw_snapshot_bytes) =
        if matches!(chosen_provider.as_str(), "mineru_local" | "mineru_cloud") {
            let file_bytes = read_source_bytes(state, &book.file_path).await?;
            let req = build_file_ocr_request(
                &book_id,
                &book.file_format,
                file_bytes,
                tier,
                mode,
                page_idx,
                settings.service_hub.memory_budget.pdf_render_dpi,
                model_override,
            );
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
            let (doc, extracted, used_tier) = parse_mineru_best_available(
                state,
                &drv,
                req,
                chosen_provider == "mineru_local",
                explicit_manual,
                advertised_tiers,
                cancel.clone(),
            )
            .await?;
            persist_extracted_images(&state.asset_root, &book_id, &extracted.images).await?;
            let mut doc = doc;
            doc.tier = used_tier;
            (doc, extracted.middle_json)
        } else if let Some(kind) = structured_ocr_kind_for_provider(&chosen_provider) {
            let file_bytes = read_source_bytes(state, &book.file_path).await?;
            let req = build_file_ocr_request(
                &book_id,
                &book.file_format,
                file_bytes,
                tier,
                mode,
                page_idx,
                settings.service_hub.memory_budget.pdf_render_dpi,
                model_override,
            );
            let app_id = if kind == StructuredOcrKind::TextInXParse {
                state.secrets.get_key("textin_app_id").await.ok().flatten()
            } else {
                None
            };
            let drv = StructuredDocApiDriver::new(kind, base_url, api_key, app_id);
            let doc = drv
                .parse(req, &state.http, cancel.clone())
                .await
                .map_err(|e| e.to_string())?;
            let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
            (doc, raw)
        } else if profile.capabilities.contains(&CapabilityId::VisionQa)
            || profile.capabilities.contains(&CapabilityId::Ocr)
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
                let pdf_backend = Arc::clone(&state.pdf_backend);
                let tile_req = TileRequest::full_page(book_id.clone(), page_idx, 2.0, false);
                let tile = tokio::task::spawn_blocking(move || pdf_backend.render_tile(&tile_req))
                    .await
                    .map_err(|e| format!("渲染 PDF 页面任务失败：{e}"))?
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
            let gw = build_llm_gateway_with_options(
                profile,
                api_key,
                LlmGatewayOptions::from_override(
                    settings
                        .service_hub
                        .provider_overrides
                        .get(&chosen_provider),
                ),
            );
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
                .parse(req, &state.http, cancel.clone())
                .await
                .map_err(|e| e.to_string())?;
            let raw = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
            (doc, raw)
        } else {
            return Err(format!(
                "暂不支持直接使用 {chosen_provider} 作为页级 PDF 解析引擎。"
            ));
        };

    if cancel.is_cancelled() {
        return Err(folio_core::OcrError::Canceled.to_string());
    }

    // Align single-page extraction results to the requested `page_idx` and normalize
    // block IDs so multi-page VisionLlmOcrDriver outputs never collide on `blocks.id`.
    normalize_single_page_blocks(&mut parsed, &book_id, page_idx);
    // Keep the tier that actually produced this page. A background standard/advanced
    // run may have fallen back to basic or flash on this host.
    if book.file_format == "pdf"
        && state.pdf_backend.is_available()
        && ensure_pdf_open(state, &book_id).await.is_ok()
    {
        let page_indices: Vec<u32> = parsed.pages.iter().map(|p| p.page_idx).collect();
        let pdf_backend = Arc::clone(&state.pdf_backend);
        let id_for_native = book_id.clone();
        let native_by_page = tokio::task::spawn_blocking(move || {
            let mut map = HashMap::new();
            for p_idx in page_indices {
                if let Ok(lines) = pdf_backend.extract_line_rects(&id_for_native, p_idx) {
                    let native = lines
                        .into_iter()
                        .map(|line| line.text)
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !native.trim().is_empty() {
                        map.insert(p_idx, native);
                    }
                }
            }
            map
        })
        .await
        .unwrap_or_default();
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

    let latest_tier = db
        .get_book(book_id.clone())
        .await
        .ok()
        .flatten()
        .map(|b| b.parse_tier)
        .unwrap_or(book.parse_tier);
    let effective_book_tier = next_book_parse_tier(&latest_tier, parsed.tier, explicit_manual);
    let tier_str = effective_book_tier.as_str().to_string();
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
) -> Result<(ProviderProfile, Option<String>, Option<String>), String> {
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

fn redact_secret_from_error(
    mut msg: String,
    secret: Option<&str>,
    custom_headers: &CustomHeadersMap,
) -> String {
    if let Some(secret) = secret.map(str::trim).filter(|s| s.len() >= 4) {
        if msg.contains(secret) {
            msg = msg.replace(secret, "[REDACTED]");
        }
    }
    for val in custom_headers.values() {
        let trimmed = val.trim();
        if trimmed.len() >= 4 && msg.contains(trimmed) {
            msg = msg.replace(trimmed, "[REDACTED]");
        }
    }
    msg
}

/// Unsaved draft overrides passed from the provider editor when probing a gateway.
/// Uses comma-free field types so static IPC parameter parsers stay unambiguous.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProviderProbeDraft {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub gateway_protocol: Option<CustomGatewayProtocol>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub custom_headers: Option<CustomHeadersMap>,
    #[serde(default)]
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

#[tauri::command]
pub async fn list_provider_models(
    state: State<'_, AppState>,
    provider_id: String,
    base_url: Option<String>,
    api_key: Option<String>,
    custom_headers: Option<CustomHeadersMap>,
) -> Result<Vec<String>, String> {
    list_provider_models_inner(&state, &provider_id, base_url, api_key, custom_headers).await
}

pub(crate) async fn list_provider_models_inner(
    state: &AppState,
    provider_id: &str,
    base_url: Option<String>,
    api_key: Option<String>,
    custom_headers: Option<CustomHeadersMap>,
) -> Result<Vec<String>, String> {
    let settings = load_app_settings(state).await?;
    let (profile, saved_api_key, base_override) =
        resolve_provider_and_key(state, &settings, provider_id).await?;
    match profile.protocol {
        ProviderProtocol::GoogleTranslateFree => {
            return Ok(vec![GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string()]);
        }
        ProviderProtocol::LocalMdx => {
            return Ok(Vec::new());
        }
        _ => {}
    }

    let draft_base = base_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let draft_key = api_key
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let effective_key = draft_key.or(saved_api_key);
    let key_for_redact = effective_key.clone();

    let saved_override = settings.service_hub.provider_overrides.get(provider_id);
    let mut opts = LlmGatewayOptions::from_override(saved_override);
    opts.base_url_override = draft_base.or(base_override);
    if let Some(headers) = custom_headers {
        validate_custom_headers(&headers).map_err(|e| e.to_string())?;
        opts.custom_headers = headers;
    }
    let headers_for_redact = opts.custom_headers.clone();

    let gw = build_llm_gateway_with_options(profile, effective_key, opts);
    gw.list_models(&state.http).await.map_err(|e| {
        redact_secret_from_error(
            e.to_string(),
            key_for_redact.as_deref(),
            &headers_for_redact,
        )
    })
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    provider_id: String,
    base_url: Option<String>,
    draft: Option<ProviderProbeDraft>,
) -> Result<Vec<String>, String> {
    test_provider_connection_inner(&state, &provider_id, base_url, draft).await
}

pub(crate) async fn test_provider_connection_inner(
    state: &AppState,
    provider_id: &str,
    base_url: Option<String>,
    draft: Option<ProviderProbeDraft>,
) -> Result<Vec<String>, String> {
    let settings = load_app_settings(state).await?;
    let (profile, saved_api_key, base_override) =
        resolve_provider_and_key(state, &settings, provider_id).await?;
    let draft_base = base_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let effective_base = draft_base.or(base_override);

    if profile.protocol == ProviderProtocol::GoogleTranslateFree {
        let client = GoogleTranslateFreeClient::new(effective_base.as_deref());
        client
            .translate_text(
                &state.http,
                "hello",
                "en",
                "zh-CN",
                CancellationToken::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        return Ok(vec![GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string()]);
    }

    let saved_override: Option<&ProviderOverride> =
        settings.service_hub.provider_overrides.get(provider_id);
    let mut opts = LlmGatewayOptions::from_override(saved_override);
    opts.base_url_override = effective_base;

    let draft_key = draft
        .as_ref()
        .and_then(|d| d.api_key.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let effective_key = draft_key.or(saved_api_key);

    if let Some(ref d) = draft {
        if let Some(proto) = d.gateway_protocol {
            opts.gateway_protocol = proto;
        }
        if let Some(ref headers) = d.custom_headers {
            validate_custom_headers(headers).map_err(|e| e.to_string())?;
            opts.custom_headers = headers.clone();
        }
        if let Some(ref extra) = d.extra_body {
            opts.extra_body = Some(extra.clone());
        }
    }

    let probe_model = draft
        .as_ref()
        .and_then(|d| d.default_model.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            saved_override
                .and_then(|o| o.default_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let key_for_redact = effective_key.clone();
    let headers_for_redact = opts.custom_headers.clone();
    let gw = build_llm_gateway_with_options(profile, effective_key, opts);

    match gw.list_models(&state.http).await {
        Ok(models) => Ok(models),
        Err(LlmError::ApiStatus { status, .. })
            if provider_id == "custom_local" && matches!(status, 404 | 405 | 501) =>
        {
            if let Some(model_id) = probe_model {
                let mut req = ChatRequest::simple(
                    model_id.clone(),
                    vec![ChatMessage::text(ChatRole::User, "ping")],
                );
                req.max_tokens = Some(1);
                req.stream = false;
                gw.complete(req, &state.http, CancellationToken::new())
                    .await
                    .map_err(|e| {
                        redact_secret_from_error(
                            e.to_string(),
                            key_for_redact.as_deref(),
                            &headers_for_redact,
                        )
                    })?;
                Ok(vec![model_id])
            } else {
                Err(redact_secret_from_error(
                    format!("服务端不支持 /models 列表接口（HTTP {status}），请先填写默认模型 ID 后再测试连接。"),
                    key_for_redact.as_deref(),
                    &headers_for_redact,
                ))
            }
        }
        Err(err) => Err(redact_secret_from_error(
            err.to_string(),
            key_for_redact.as_deref(),
            &headers_for_redact,
        )),
    }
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
    let (profile, api_key, _base_override) =
        resolve_provider_and_key(state, settings, emb_provider_id)
            .await
            .ok()?;
    let gw = build_llm_gateway_with_options(
        profile,
        api_key,
        LlmGatewayOptions::from_override(
            settings.service_hub.provider_overrides.get(emb_provider_id),
        ),
    );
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
    let (profile, api_key, _base_override) = match resolve_provider_and_key(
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
        base_override: _,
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
            let rr_gw = build_llm_gateway_with_options(
                rr.profile,
                rr.api_key,
                LlmGatewayOptions::from_override(
                    settings.service_hub.provider_overrides.get(&rr.provider_id),
                ),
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

    let gw_opts =
        LlmGatewayOptions::from_override(settings.service_hub.provider_overrides.get(&provider_id));
    let key_for_redact = api_key.clone();
    let headers_for_redact = gw_opts.custom_headers.clone();
    let gw = build_llm_gateway_with_options(profile, api_key, gw_opts);
    let resp_res = gw
        .stream_chat(req, &state.http, tx, CancellationToken::new())
        .await;
    let _ = forwarder.await;
    let resp = resp_res.map_err(|e| {
        let msg = redact_secret_from_error(
            e.to_string(),
            key_for_redact.as_deref(),
            &headers_for_redact,
        );
        localize_model_runtime_error(&provider_id, msg)
    })?;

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

    let norm_source = normalize_google_lang(&source_lang);
    let norm_target = normalize_google_lang(&target_lang);
    let glossary = glossary_hash.as_deref().unwrap_or("");

    let explicit_google_free = effective.is_some_and(|route| {
        route.enabled
            && route.target != RouteTargetKind::Disabled
            && route.provider_id.as_deref() == Some("google_translate_free")
    });
    if explicit_google_free {
        let base_override = settings
            .service_hub
            .provider_overrides
            .get("google_translate_free")
            .and_then(|o| o.base_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let client = GoogleTranslateFreeClient::new(base_override);
        return translate_blocks_with_google_free_cached(
            &db,
            &client,
            &state.http,
            book_id.as_deref(),
            &norm_source,
            &norm_target,
            glossary,
            settings.service_hub.latex_shield_enabled,
            blocks,
            CancellationToken::new(),
        )
        .await
        .map_err(|e| e.to_string());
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
        base_override,
        model_id,
    } = resolved;

    if profile.protocol == ProviderProtocol::GoogleTranslateFree {
        let client = GoogleTranslateFreeClient::new(base_override.as_deref());
        return translate_blocks_with_google_free_cached(
            &db,
            &client,
            &state.http,
            book_id.as_deref(),
            &norm_source,
            &norm_target,
            glossary,
            settings.service_hub.latex_shield_enabled,
            blocks,
            CancellationToken::new(),
        )
        .await
        .map_err(|e| e.to_string());
    }

    let ov = settings.service_hub.provider_overrides.get(&provider_id);
    let gw_opts = LlmGatewayOptions::from_override(ov);
    let key_for_redact = api_key.clone();
    let headers_for_redact = gw_opts.custom_headers.clone();
    let inner_gw = build_llm_gateway_with_options(profile, api_key, gw_opts);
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
        &norm_source,
        &norm_target,
        glossary,
        settings.service_hub.latex_shield_enabled,
        blocks,
        CancellationToken::new(),
    )
    .await
    .map_err(|e| {
        let msg = redact_secret_from_error(
            e.to_string(),
            key_for_redact.as_deref(),
            &headers_for_redact,
        );
        localize_model_runtime_error(&provider_id, msg)
    })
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

    // Sync offline lock state & runtime settings from restored DB, update SecretVault handle.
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
        apply_runtime_settings(state, s).await;
        if s.service_hub.offline_lock {
            super::restart_running_mineru_if_active(state).await;
        }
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
            resolve_generation_model_id(None, Some("text-embedding-3-small"), &profile),
            None
        );
        assert_eq!(
            resolve_generation_model_id(None, Some("qwen3-custom"), &profile).as_deref(),
            Some("qwen3-custom")
        );
        assert_eq!(
            resolve_generation_model_id(Some("qwen3-chat".into()), Some("other"), &profile)
                .as_deref(),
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

    #[tokio::test]
    async fn custom_local_list_models_draft_auth_and_default_model_readiness() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("custom_local_models_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();
        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);

        // 1. Mock gateway requiring Authorization header and returning `models[]` shape.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.contains("Bearer sk-draft-secret-999") {
                    let body = r#"{"models":[{"id":"qwen3-32b"},{"name":"deepseek-r1"},{"id":"qwen3-32b"}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    let body = r#"{"error":"unauthorized sk-bad-secret-777"}"#;
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        // Draft base_url + draft api_key fetches models without persisting key first.
        let models = list_provider_models_inner(
            &state,
            "custom_local",
            Some(format!("http://{addr}/v1")),
            Some("sk-draft-secret-999".into()),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            models,
            vec!["qwen3-32b".to_string(), "deepseek-r1".to_string()]
        );

        // Error path must NEVER leak the api_key in the returned message.
        let err = list_provider_models_inner(
            &state,
            "custom_local",
            Some(format!("http://{addr}/v1")),
            Some("sk-bad-secret-777".into()),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            !err.contains("sk-bad-secret-777"),
            "secret leaked in error: {err}"
        );

        // 2. Built-in Google Translate Free returns static model without hitting network.
        assert_eq!(
            list_provider_models_inner(&state, "google_translate_free", None, None, None)
                .await
                .unwrap(),
            vec![GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string()]
        );

        // 3. `custom_local` with saved `default_model` and `/v1/models` returning 404 is still
        //    considered ready by `check_chat_readiness` and `resolve_generation_target`.
        let listener404 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr404 = listener404.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener404.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });

        let mut settings = folio_core::default_app_settings();
        settings.service_hub.model_dir = root.join("models").to_string_lossy().into_owned();
        for route in &mut settings.service_hub.routes {
            if route.capability == CapabilityId::Chat {
                route.enabled = true;
                route.target = RouteTargetKind::Local;
                route.provider_id = Some("custom_local".into());
                route.model_id = None;
            }
        }
        settings.service_hub.provider_overrides.insert(
            "custom_local".into(),
            folio_core::ProviderOverride {
                base_url: Some(format!("http://{addr404}/v1")),
                default_model: Some("my-custom-chat-model".into()),
                ..Default::default()
            },
        );
        super::super::save_settings_inner(&state, settings.clone())
            .await
            .unwrap();

        let readiness = check_chat_readiness_inner(&state).await.unwrap();
        assert!(readiness.configured);
        assert_eq!(readiness.provider_id.as_deref(), Some("custom_local"));
        assert_eq!(readiness.model_id.as_deref(), Some("my-custom-chat-model"));

        // Embedding model saved as default_model must still be rejected.
        let mut bad_emb = settings;
        bad_emb
            .service_hub
            .provider_overrides
            .get_mut("custom_local")
            .unwrap()
            .default_model = Some("bge-m3-embedding".into());
        super::super::save_settings_inner(&state, bad_emb)
            .await
            .unwrap();
        let bad_readiness = check_chat_readiness_inner(&state).await.unwrap();
        assert!(!bad_readiness.configured);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn translate_blocks_routes_google_free_without_silent_fallback_and_honors_offline_lock() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("google_free_ipc_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();
        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);

        // 1. Default hybrid_fast (no API keys, translation=follow_chat) must NOT silently
        //    escalate to cloud `google_translate_free`.
        assert!(pick_fallback_cloud_provider(
            CapabilityId::Translation,
            &provider_presets(),
            &HashSet::new(),
            false
        )
        .is_none());

        // 2. Explicit `google_translate_free` route works with zero API keys, honors base_url
        //    override, probes cleanly via `test_provider_connection`, and caches target langs.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut content_len: usize = 0;
                loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&raw[..pos]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let head_end = header_end.unwrap_or(raw.len());
                let head_str = String::from_utf8_lossy(&raw[..head_end]);
                let path_query = head_str
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let tl = path_query
                    .split_once('?')
                    .map(|(_, qs)| qs)
                    .unwrap_or("")
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(k, _)| *k == "tl")
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default();
                let body_str = String::from_utf8_lossy(&raw[head_end..]);
                let raw_q = body_str
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(k, _)| *k == "q")
                    .map(|(_, v)| v.replace('+', " "))
                    .unwrap_or_default();
                let q = folio_core::percent_decode(&raw_q).into_owned();

                let (sl_out, translated) = if q.contains("中文") {
                    let out = if tl == "fr" {
                        "Texte chinois"
                    } else {
                        "Chinese text"
                    };
                    ("zh-CN", out)
                } else {
                    let out = if tl == "ja" {
                        "こんにちは"
                    } else {
                        "你好"
                    };
                    ("en", out)
                };
                let body =
                    serde_json::json!([[[translated, q, null, null, 1]], null, sl_out]).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let mut settings = folio_core::default_app_settings();
        settings.service_hub.model_dir = root.join("models").to_string_lossy().into_owned();
        for route in &mut settings.service_hub.routes {
            if route.capability == CapabilityId::Translation {
                route.enabled = true;
                route.target = RouteTargetKind::Cloud;
                route.provider_id = Some("google_translate_free".into());
                route.model_id = Some(GOOGLE_TRANSLATE_FREE_MODEL_ID.into());
            }
        }
        let mock_endpoint = format!("http://{addr}/translate_a/single");
        settings.service_hub.provider_overrides.insert(
            "google_translate_free".into(),
            folio_core::ProviderOverride {
                base_url: Some(mock_endpoint.clone()),
                ..Default::default()
            },
        );
        super::super::save_settings_inner(&state, settings.clone())
            .await
            .unwrap();

        let probe = test_provider_connection_inner(
            &state,
            "google_translate_free",
            Some(mock_endpoint),
            None,
        )
        .await
        .unwrap();
        assert_eq!(probe, vec![GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string()]);

        let zh_out = translate_blocks_inner(
            &state,
            Some("bk_1".into()),
            vec![TranslateBlockInput {
                block_id: "b1".into(),
                page_idx: 0,
                text: "这是一段中文".into(),
            }],
            "auto".into(),
            "auto".into(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(zh_out[0].translated_text, "Chinese text");
        assert_eq!(zh_out[0].detected_source_lang.as_deref(), Some("zh-CN"));
        assert_eq!(zh_out[0].resolved_target_lang.as_deref(), Some("en"));

        let fr_out = translate_blocks_inner(
            &state,
            Some("bk_1".into()),
            vec![TranslateBlockInput {
                block_id: "b1".into(),
                page_idx: 0,
                text: "这是一段中文".into(),
            }],
            "auto".into(),
            "fr".into(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(fr_out[0].translated_text, "Texte chinois");
        assert_eq!(fr_out[0].resolved_target_lang.as_deref(), Some("fr"));

        // 3. Offline lock blocks public default Google endpoint cleanly.
        let mut locked = settings;
        locked.service_hub.offline_lock = true;
        locked
            .service_hub
            .provider_overrides
            .remove("google_translate_free");
        super::super::save_settings_inner(&state, locked)
            .await
            .unwrap();
        let locked_err = translate_blocks_inner(
            &state,
            Some("bk_1".into()),
            vec![TranslateBlockInput {
                block_id: "b2".into(),
                page_idx: 0,
                text: "Hello from offline".into(),
            }],
            "auto".into(),
            "auto".into(),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            locked_err.contains("离线锁") && locked_err.contains("translate.googleapis.com"),
            "unexpected offline lock err: {locked_err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
