use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use folio_core::engine::scheduler::{enqueue_missing_pages, persist_parse_result, ParseCommit};
use folio_core::engine::translate::{translate_blocks_cached_with, TranslationBackend};
use folio_core::providers::llm::resolve_effective_reasoning_level;
use folio_core::*;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::*;

const MAX_REPARSE_FILE_BYTES: u64 = 200 * 1024 * 1024;
const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const ERR_MAX_UPLOAD: &str = "文档体积超过 200 MiB 上传上限，请先拆分或使用本地页级渲染。";
const ERR_OCR_DISABLED: &str = "OCR 解析路由已禁用，请先在「设置 → 服务与模型」启用 OCR 引擎。";

fn non_empty_owned(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}
fn is_embedding_model_id(id: &str) -> bool {
    id.to_ascii_lowercase().contains("embed")
}
fn is_auto_generation_candidate(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    !l.trim().is_empty()
        && !["embed", "rerank", "-ocr", "ocr-", "ovisocr", "moom"]
            .iter()
            .any(|k| l.contains(k))
}
fn pick_first_generation_model(ms: &[String]) -> Option<String> {
    ms.iter()
        .map(|s| s.trim())
        .find(|s| is_auto_generation_candidate(s))
        .map(str::to_string)
}
fn resolve_generation_model_id(
    route_model: Option<String>,
    ov: Option<&ProviderOverride>,
    p: &ProviderProfile,
) -> Option<String> {
    route_model
        .filter(|s| !s.trim().is_empty())
        .or_else(|| non_empty_owned(ov.and_then(|o| o.default_model.as_deref())))
        .map_or_else(
            || pick_first_generation_model(&p.default_models),
            |id| (!is_embedding_model_id(&id)).then_some(id),
        )
}
fn pick_fallback_cloud_provider(
    cap: CapabilityId,
    ps: &[ProviderProfile],
    ovs: &BTreeMap<String, ProviderOverride>,
    keys: &HashSet<String>,
    off: bool,
) -> Option<(ProviderProfile, String)> {
    if off {
        return None;
    }
    ps.iter().find_map(|p| {
        let kid = p.secret_key_id.as_deref().unwrap_or(&p.id);
        let ok = p.protocol != ProviderProtocol::GoogleTranslateFree
            && p.kind == ProviderKind::Cloud
            && p.capabilities.contains(&cap)
            && accepts_generation_credentials(p, ovs.get(&p.id), keys.contains(kid));
        ok.then(|| resolve_generation_model_id(None, ovs.get(&p.id), p).map(|m| (p.clone(), m)))
            .flatten()
    })
}

fn accepts_generation_credentials(
    p: &ProviderProfile,
    ov: Option<&ProviderOverride>,
    has_key: bool,
) -> bool {
    !p.requires_api_key
        || has_key
        || (p.id.starts_with("custom_cloud_") && ov.is_some_and(|v| !v.custom_headers.is_empty()))
}

struct ResolvedGen(
    ProviderProfile,
    Option<String>,
    Option<ProviderOverride>,
    String,
);
fn llm_gw(
    p: ProviderProfile,
    k: Option<String>,
    ov: Option<&ProviderOverride>,
) -> Box<dyn LlmGateway> {
    build_llm_gateway_with_override(p, k, ov)
}
fn eff_ov<'a>(
    s: &'a AppSettings,
    pid: &str,
    loaded: Option<&'a ProviderOverride>,
) -> Option<&'a ProviderOverride> {
    loaded.or_else(|| s.service_hub.provider_overrides.get(pid))
}
fn wrap_override_gw(
    s: &AppSettings,
    pid: &str,
    p: ProviderProfile,
    k: Option<String>,
    ov: Option<&ProviderOverride>,
) -> OverrideLlmGateway {
    let inner = llm_gw(p, k, ov);
    let ov = eff_ov(s, pid, ov);
    OverrideLlmGateway {
        inner,
        clear_thinking: ov.and_then(|o| o.clear_thinking_enabled),
        provider_pin: ov.and_then(|o| o.provider_pin.clone()),
        reasoning_level: ov.and_then(|o| o.reasoning_level),
    }
}
fn effective_route_for(s: &AppSettings, cap: CapabilityId) -> Option<&CapabilityRoute> {
    let r = find_route(s, cap);
    if !r.is_some_and(|r| !r.enabled)
        && matches!(
            r.map(|x| x.target),
            Some(RouteTargetKind::FollowChat) | None
        )
    {
        find_route(s, CapabilityId::Chat)
    } else {
        r
    }
}
fn override_base_url<'a>(ov: Option<&'a ProviderOverride>, fb: &'a str) -> &'a str {
    ov.and_then(|o| o.base_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fb)
}
async fn opt_secret(st: &AppState, kid: Option<&str>) -> Option<String> {
    st.secrets.get_key(kid?).await.ok().flatten()
}
async fn book_and_db(st: &AppState, id: &str) -> Result<(DbHandle, BookRecord), String> {
    let db = book_db(st, id).await?;
    let b = db
        .get_book(id.into())
        .await
        .map_err(to_err)?
        .ok_or("未找到该文档记录。")?;
    Ok((db, b))
}
async fn book_db(st: &AppState, id: &str) -> Result<DbHandle, String> {
    validate_doc_id(id).map_err(to_err)?;
    st.db_handle().await
}
async fn read_json_setting<T: serde::de::DeserializeOwned>(db: &DbHandle, key: &str) -> Option<T> {
    serde_json::from_str(&db.get_setting(key.into()).await.ok()??).ok()
}
async fn check_size(path: &Path, msg: &str) -> Result<(), String> {
    ensure(
        tokio::fs::metadata(path)
            .await
            .map_err(ec("读取原文元数据失败"))?
            .len()
            <= MAX_REPARSE_FILE_BYTES,
        msg,
    )
}
async fn probe_local(
    http: &HttpClient,
    p: &ProviderProfile,
    k: Option<String>,
    ov: Option<&ProviderOverride>,
) -> Option<Vec<String>> {
    tokio::time::timeout(
        LOCAL_PROBE_TIMEOUT,
        llm_gw(p.clone(), k, ov).list_models(http),
    )
    .await
    .ok()?
    .ok()
}
async fn cloud_key_ids(st: &AppState, ps: &[ProviderProfile]) -> HashSet<String> {
    let ks: Vec<_> = ps
        .iter()
        .filter(|p| p.kind == ProviderKind::Cloud)
        .filter_map(|p| p.secret_key_id.clone())
        .collect();
    if ks.is_empty() {
        return HashSet::new();
    }
    let Ok(list) = st.secrets.key_status(&ks).await else {
        return HashSet::new();
    };
    list.into_iter()
        .filter(|s| s.configured)
        .map(|s| s.key_id)
        .collect()
}
fn text_row(
    book_id: String,
    page_idx: u32,
    block_index: u32,
    bbox_json: String,
    text: String,
    content_html: Option<String>,
) -> ParsedBlockRow {
    let (id, level) = if content_html.is_some() {
        (format!("{book_id}-epub-{page_idx}"), Some(1))
    } else {
        (format!("{book_id}-native-{page_idx}-{block_index}"), None)
    };
    let tokenized_text = tokenize_for_fts(&text);
    ParsedBlockRow {
        id,
        book_id,
        page_idx,
        block_index,
        block_type: "paragraph".into(),
        bbox_json,
        text,
        tokenized_text,
        content_html,
        latex: None,
        image_path: None,
        level,
        rotation_deg: 0.0,
    }
}
fn write_book_images(dir: &Path, items: Vec<(PathBuf, Vec<u8>)>) -> Result<Vec<PathBuf>, String> {
    let mut made = HashSet::new();
    let mut ok = Vec::with_capacity(items.len());
    for (rel, bytes) in items {
        let target = dir.join(&rel);
        if let Some(p) = target.parent().filter(|p| made.insert(p.to_path_buf())) {
            std::fs::create_dir_all(p).map_err(ec("创建图片切片目录失败"))?;
        }
        if !target.is_file() {
            let part = target.with_extension(format!("{}.part", new_uuid()));
            std::fs::write(&part, bytes)
                .and_then(|()| std::fs::rename(&part, &target))
                .inspect_err(|_| {
                    let _ = std::fs::remove_file(&part);
                })
                .map_err(ec("写入图片切片失败"))?;
        }
        ok.push(rel);
    }
    Ok(ok)
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatReadinessStatus {
    pub configured: bool,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub has_cloud_key: bool,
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
    pub request_id: Option<String>,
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
#[derive(Debug, Clone, Deserialize)]
pub struct AskCompanionArgs {
    pub book_id: Option<String>,
    pub conversation_id: Option<String>,
    pub request_id: Option<String>,
    pub question: String,
    pub selected_text: Option<String>,
    pub image_base64: Option<String>,
    pub image_media_type: Option<String>,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub thinking_mode: Option<ThinkingMode>,
}

enum GenerationUse<'a> {
    Readiness(&'a HashSet<String>),
    Request(Option<&'a tauri::AppHandle>),
}

fn cloud_fallback_message(cap: CapabilityId, provider_name: &str) -> String {
    let content = match cap {
        CapabilityId::Chat => "问题、近期对话和相关原文",
        CapabilityId::VisionQa => "问题、截图、近期对话和相关原文",
        CapabilityId::Translation => "待译文字",
        _ => "请求所需的内容",
    };
    format!("本地模型不可用。本次可能向 {provider_name} 发送{content}。")
}

async fn await_cloud_fallback_consent(
    response: tokio::sync::oneshot::Receiver<bool>,
    http: &HttpClient,
) -> Result<(), &'static str> {
    if !response.await.unwrap_or(false) {
        return Err("FOLIO_CANCELLED");
    }
    if http.is_offline_locked() {
        return Err("严格离线锁已开启，已阻止本次云端请求。");
    }
    Ok(())
}

async fn resolve_gen(
    st: &AppState,
    s: &AppSettings,
    cap: CapabilityId,
    route: Option<&CapabilityRoute>,
    (exp_pid, exp_mid): (Option<String>, Option<String>),
    usage: GenerationUse<'_>,
) -> Result<Option<ResolvedGen>, String> {
    let ps = s.service_hub.resolved_providers();
    let off = s.service_hub.offline_lock || st.http.is_offline_locked();
    let ovs = &s.service_hub.provider_overrides;
    if exp_pid.is_some() || exp_mid.is_some() {
        let r_pid = route.and_then(|r| r.provider_id.clone());
        let pid = exp_pid.or(r_pid).unwrap_or_else(|| "omlx".into());
        let (p, k, ov) = resolve_provider_and_key(st, s, &pid).await?;
        if !p.capabilities.contains(&cap)
            || (p.kind == ProviderKind::Cloud
                && (off || !accepts_generation_credentials(&p, ov.as_ref(), k.is_some())))
        {
            return Ok(None);
        }
        let mid = exp_mid.or_else(|| route.and_then(|r| r.model_id.clone()));
        let m = resolve_generation_model_id(mid, ov.as_ref(), &p);
        return Ok(m.map(|m| ResolvedGen(p, k, ov, m)));
    }
    if route.is_some_and(|r| !r.enabled || r.target == RouteTargetKind::Disabled) {
        return Ok(None);
    }
    let cfg_pid = route
        .and_then(|r| r.provider_id.clone())
        .unwrap_or_else(|| "omlx".into());
    let cfg_m = non_empty_owned(route.and_then(|r| r.model_id.as_deref()));
    if cfg_m.as_deref().is_some_and(is_embedding_model_id) {
        return Ok(None);
    }
    if let Ok((p, k, ov)) = resolve_provider_and_key(st, s, &cfg_pid).await {
        let cloud = p.kind == ProviderKind::Cloud;
        let permitted = p.capabilities.contains(&cap)
            && (!cloud
                || (!off
                    && route.is_some_and(|r| r.target == RouteTargetKind::Cloud)
                    && accepts_generation_credentials(&p, ov.as_ref(), k.is_some())));
        let cand = cfg_m.or_else(|| resolve_generation_model_id(None, ov.as_ref(), &p));
        let picked = if !permitted {
            None
        } else if cloud || (matches!(usage, GenerationUse::Request(_)) && cand.is_some()) {
            cand
        } else {
            let ms = probe_local(&st.http, &p, k.clone(), ov.as_ref()).await;
            ms.and_then(|ms| cand.or_else(|| pick_first_generation_model(&ms)))
        };
        if let Some(m) = picked {
            return Ok(Some(ResolvedGen(p, k, ov, m)));
        }
        if cloud && find_route(s, cap).is_some_and(|r| r.target == RouteTargetKind::Cloud) {
            return Ok(None);
        }
    }
    let mut js = tokio::task::JoinSet::new();
    let locals = ["omlx", "ollama", "llama_cpp", "mlx_lm", "custom_local"];
    for (idx, cid) in locals.into_iter().filter(|&id| id != cfg_pid).enumerate() {
        let found = ps.iter().find(|p| {
            p.id == cid && p.kind == ProviderKind::Local && p.capabilities.contains(&cap)
        });
        let Some(p) = found.cloned() else { continue };
        let k = opt_secret(st, p.secret_key_id.as_deref()).await;
        let (ov, http) = (ovs.get(&p.id).cloned(), st.http.clone());
        js.spawn(async move {
            let ms = probe_local(&http, &p, k.clone(), ov.as_ref()).await?;
            let m = pick_first_generation_model(&ms)?;
            Some((idx, ResolvedGen(p, k, ov, m)))
        });
    }
    let mut best: Option<(usize, ResolvedGen)> = None;
    while let Some(result) = js.join_next().await {
        let Ok(Some((idx, t))) = result else { continue };
        if best.as_ref().is_none_or(|(b, _)| idx < *b) {
            best = Some((idx, t));
            if idx == 0 {
                js.abort_all();
                break;
            }
        }
    }
    if let Some((_, t)) = best {
        return Ok(Some(t));
    }
    if off || s.service_hub.fallback_policy != FallbackPolicy::AskBeforeCloud {
        return Ok(None);
    }
    let keys;
    let keys = match usage {
        GenerationUse::Readiness(keys) => keys,
        GenerationUse::Request(None) => return Ok(None),
        GenerationUse::Request(Some(_)) => {
            keys = cloud_key_ids(st, &ps).await;
            &keys
        }
    };
    let Some((p, m)) = pick_fallback_cloud_provider(cap, &ps, ovs, keys, false) else {
        return Ok(None);
    };
    if let GenerationUse::Request(Some(app)) = usage {
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.dialog()
            .message(cloud_fallback_message(cap, &p.name))
            .title("确认使用云服务")
            .buttons(MessageDialogButtons::OkCancelCustom(
                "仅本次发送".into(),
                "取消".into(),
            ))
            .show(move |accepted| {
                let _ = tx.send(accepted);
            });
        await_cloud_fallback_consent(rx, &st.http).await?;
    }
    let (k, ov) = (
        opt_secret(st, p.secret_key_id.as_deref()).await,
        ovs.get(&p.id),
    );
    Ok(accepts_generation_credentials(&p, ov, k.is_some())
        .then(|| ResolvedGen(p, k, ov.cloned(), m)))
}
#[tauri::command]
pub async fn check_chat_readiness(
    state: State<'_, AppState>,
) -> Result<ChatReadinessStatus, String> {
    let s = load_app_settings_cached(&state).await?;
    let ks = cloud_key_ids(&state, &s.service_hub.resolved_providers()).await;
    let (cap, r) = (CapabilityId::Chat, find_route(&s, CapabilityId::Chat));
    let t = resolve_gen(
        &state,
        &s,
        cap,
        r,
        (None, None),
        GenerationUse::Readiness(&ks),
    )
    .await?;
    let (configured, has_cloud_key) = (t.is_some(), !ks.is_empty());
    let (provider_id, model_id) = (t.as_ref().map(|r| r.0.id.clone()), t.map(|r| r.3));
    Ok(ChatReadinessStatus {
        configured,
        provider_id,
        model_id,
        has_cloud_key,
    })
}

fn localize_model_runtime_error(
    pid: &str,
    provider_kind: ProviderKind,
    err: impl std::fmt::Display,
) -> String {
    let m = err.to_string();
    let ks = [
        "error sending request",
        "Connection refused",
        "tcp connect",
        "dns error",
    ];
    if ks.iter().any(|k| m.contains(k)) {
        match provider_kind {
            ProviderKind::Local => format!("本地模型服务 {pid} 未启动或不可达。请启动服务，或检查「设置 → 服务与模型」中的服务地址。"),
            ProviderKind::Cloud => format!("无法连接云端供应商 {pid}。请检查网络、代理或服务地址。"),
        }
    } else {
        m
    }
}
async fn read_book_src(
    st: &AppState,
    b: &BookRecord,
) -> Result<(Arc<Vec<u8>>, String, String), String> {
    let path = PathBuf::from(&b.file_path);
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(ec("读取原文文件失败"))?;
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let len = meta.len();
    let hit = lock_unpoison(&st.source_bytes)
        .as_ref()
        .filter(|c| c.path == path && c.mtime_secs == mtime_secs && c.len == len)
        .map(|c| Arc::clone(&c.bytes));
    let bytes = if let Some(b) = hit {
        b
    } else {
        let d = Arc::new(
            tokio::fs::read(&path)
                .await
                .map_err(ec("读取原文文件失败"))?,
        );
        let c = SourceBytesCache {
            path,
            mtime_secs,
            len,
            bytes: Arc::clone(&d),
        };
        *lock_unpoison(&st.source_bytes) = Some(c);
        d
    };
    Ok((
        bytes,
        format!("source.{}", b.file_format),
        mime_for_book_format(&b.file_format),
    ))
}

async fn read_cloud_ocr_source(
    st: &AppState,
    book: &BookRecord,
    first: u32,
    count: u32,
) -> Result<(Arc<Vec<u8>>, String, String), String> {
    if book.file_format != "pdf" {
        return read_book_src(st, book).await;
    }
    #[cfg(target_os = "macos")]
    if let Some(bridge) = st.macos_pdf.as_ref() {
        ensure_pdf_open(st, &book.id).await?;
        let (pdf, id) = (Arc::clone(bridge), book.id.clone());
        let bytes = run_blocking_res("提取待上传的 PDF 页面失败", move || {
            pdf.copy_pages(&id, first, count)
        })
        .await?;
        ensure(bytes.len() as u64 <= MAX_REPARSE_FILE_BYTES, ERR_MAX_UPLOAD)?;
        return Ok((
            Arc::new(bytes),
            "source.pdf".into(),
            "application/pdf".into(),
        ));
    }
    let _ = (first, count);
    Err("页级云 OCR 需要 macOS 原生 PDF 桥接。".into())
}

pub fn is_supported_import_ext(ext: &str) -> bool {
    matches!(ext, "pdf" | "epub" | "png" | "jpg" | "jpeg" | "webp")
}
pub fn is_image_format(fmt: &str) -> bool {
    matches!(fmt, "png" | "jpg" | "jpeg" | "webp")
}
pub fn mime_for_book_format(fmt: &str) -> String {
    match fmt {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "epub" => "application/epub+zip",
        _ => "application/octet-stream",
    }
    .into()
}
fn has_n_alnum(cs: impl Iterator<Item = char>, n: usize) -> bool {
    cs.filter(|c| c.is_alphanumeric()).take(n).count() >= n
}
fn parsed_has_searchable_text(doc: &ParsedDocument) -> bool {
    doc.pages
        .iter()
        .flat_map(|p| &p.blocks)
        .any(|b| has_n_alnum(b.text.chars(), 8))
}
pub(crate) fn canonical_ocr_provider_id(id: &str) -> &str {
    if id == "mistral_ocr" {
        "mistral"
    } else {
        id
    }
}
pub(crate) fn structured_ocr_kind_for_provider(id: &str) -> Option<StructuredOcrKind> {
    Some(match id {
        "paddleocr_vl" => StructuredOcrKind::PaddleOcrVl,
        "textin" => StructuredOcrKind::TextInXParse,
        "llamaparse" => StructuredOcrKind::LlamaParseV2,
        "mistral" | "mistral_ocr" => StructuredOcrKind::MistralOcr41,
        "reducto" => StructuredOcrKind::Reducto,
        "azure_doc_intel" => StructuredOcrKind::AzureDocIntelV4,
        _ => return None,
    })
}
fn resolve_ocr_model_override(
    chosen: &str,
    route: Option<&CapabilityRoute>,
    p: &ProviderProfile,
) -> Option<String> {
    let ok = |id: &str| {
        let l = id.to_ascii_lowercase();
        !l.trim().is_empty() && !l.contains("embed") && !l.contains("rerank")
    };
    let canon = canonical_ocr_provider_id(chosen);
    let r = route.filter(|r| {
        r.provider_id
            .as_deref()
            .is_some_and(|id| canonical_ocr_provider_id(id) == canon)
    });
    if let Some(m) = r.and_then(|r| non_empty_owned(r.model_id.as_deref())) {
        return Some(m);
    }
    let ms = &p.default_models;
    ms.iter()
        .find(|id| id.to_ascii_lowercase().contains("ocr") && ok(id))
        .or_else(|| ms.iter().find(|id| ok(id)))
        .cloned()
}
fn normalize_single_page_blocks(doc: &mut ParsedDocument, bid: &str, pidx: u32) {
    if let [p] = doc.pages.as_mut_slice() {
        p.page_idx = pidx;
        p.blocks.iter_mut().for_each(|b| {
            b.page_idx = pidx;
            b.id = format!("{bid}-p{pidx}-b{}", b.index);
        });
    }
}
fn next_book_parse_tier(cur: &str, page_tier: ParseTier, manual: bool) -> ParseTier {
    if manual {
        page_tier
    } else {
        ParseTier::from_mineru_wire(cur).map_or(page_tier, |c| c.max(page_tier))
    }
}
fn tier_fallback_chain(req: ParseTier) -> Vec<ParseTier> {
    [
        ParseTier::Advanced,
        ParseTier::Standard,
        ParseTier::Basic,
        ParseTier::Flash,
    ]
    .into_iter()
    .filter(|&t| t <= req)
    .collect()
}
fn tier_is_advertised(tier: ParseTier, adv: &[String]) -> bool {
    adv.is_empty()
        || adv
            .iter()
            .any(|x| x == tier.mineru_tier() || x == tier.as_str())
}
async fn refresh_mineru_tiers(st: &AppState) -> Vec<String> {
    let adv = list_mineru_tiers_endpoint(&st.http, &st.mineru_base_url()).await;
    if !adv.is_empty() {
        *lock_unpoison(&st.mineru_tiers_cache) = Some((
            st.mineru_lifecycle_epoch.load(Ordering::SeqCst),
            adv.clone(),
        ));
    }
    adv
}
async fn restart_mineru_for_tier(
    st: &AppState,
    mut cfg: MinerULaunchConfig,
    ceil: ParseTier,
    tier: ParseTier,
) -> Result<MinerUHealthStatus, String> {
    cfg.tier_ceiling = ceil;
    cfg.tier = tier;
    restart_mineru_and_wait(
        st,
        Some(cfg),
        Duration::from_secs(90),
        "MinerU 升档重启健康检查未通过",
    )
    .await
}
async fn ensure_local_mineru_for_tier(
    st: &AppState,
    s: &AppSettings,
    tier: ParseTier,
    manual: bool,
) -> Result<Vec<String>, String> {
    let (max_ceil, small_ok, vlm_ok, _) = compute_effective_mineru_ceiling(st, s, tier).await;
    if manual && tier > max_ceil {
        let off = s.service_hub.offline_lock || st.http.is_offline_locked();
        let t = tier.as_str();
        return Err(if !small_ok {
            format!("本地尚未安装 MinerU 模型包，当前仅支持 flash 档。请先在「设置 → 服务与模型」下载所需模型包后再使用 {t} 档。")
        } else if off && !vlm_ok {
            format!("严格离线锁已开启且本地尚未安装视觉模型（VLM）包，无法在离线状态下启动 {t} 档。请先关闭离线锁并在「设置 → 服务与模型」下载视觉模型，或改选 flash / basic 档。")
        } else {
            format!("当前仅安装了小模型包（未包含视觉模型），不支持 {t} 档。请前往「设置 → 服务与模型」切换为推荐模型包并下载视觉模型，或改选 flash / basic 档。")
        });
    }
    let (running, cfg) = {
        let mut m = st.mineru.lock().await;
        (m.is_running(), m.config().clone())
    };
    let mut restarted = true;
    if manual && tier > cfg.tier_ceiling {
        let ceil = tier.min(max_ceil);
        restart_mineru_for_tier(st, cfg, ceil, ceil).await?;
    } else if !running {
        apply_runtime_settings(st, s).await;
        start_mineru_and_wait(st, Duration::from_secs(90), "MinerU 健康检查未通过").await?;
    } else {
        restarted = false;
    }
    let ep = st.mineru_lifecycle_epoch.load(Ordering::SeqCst);
    let mut adv = if restarted {
        Vec::new()
    } else {
        let g = lock_unpoison(&st.mineru_tiers_cache);
        g.as_ref()
            .filter(|(e, t)| *e == ep && !t.is_empty())
            .map(|(_, t)| t.clone())
            .unwrap_or_default()
    };
    if adv.is_empty() {
        adv = refresh_mineru_tiers(st).await;
    }
    if manual && !restarted && !adv.is_empty() && !tier_is_advertised(tier, &adv) {
        let next = st.mineru.lock().await.config().clone();
        let ceil = next.tier_ceiling.max(tier).min(max_ceil);
        restart_mineru_for_tier(st, next, ceil, tier.min(ceil)).await?;
        adv = refresh_mineru_tiers(st).await;
    }
    ensure(!(manual && !adv.is_empty() && !tier_is_advertised(tier, &adv)), format!("本地 MinerU 当前未开放 {} 档（已开放：{}）。请先在「设置 → 服务与模型」确认对应模型包已下载完整，或改选可用档位。", tier.as_str(), adv.join(", ")))?;
    Ok(adv)
}

async fn mineru_local_target(
    st: &AppState,
    s: &AppSettings,
    tier: ParseTier,
    manual: bool,
    ov: Option<&ProviderOverride>,
) -> Result<(String, Vec<String>), String> {
    if let Some(url) = non_empty_owned(ov.and_then(|o| o.base_url.as_deref())) {
        if url.trim_end_matches('/') != st.mineru_base_url().trim_end_matches('/') {
            let adv = list_mineru_tiers_endpoint(&st.http, &url).await;
            return Ok((url, adv));
        }
    }
    let adv = ensure_local_mineru_for_tier(st, s, tier, manual).await?;
    Ok((st.mineru_base_url(), adv))
}

async fn parse_structured(
    st: &AppState,
    kind: StructuredOcrKind,
    base_url: String,
    key: Option<String>,
    req: OcrRequest,
    cancel: CancellationToken,
) -> Result<ParsedDocument, String> {
    let app_id = if kind == StructuredOcrKind::TextInXParse {
        opt_secret(st, Some("textin_app_id")).await
    } else {
        None
    };
    StructuredDocApiDriver::new(kind, base_url, key, app_id)
        .parse(req, &st.http, cancel)
        .await
        .map_err(to_err)
}
fn make_ocr_req(
    b: &BookRecord,
    page: u32,
    tier: ParseTier,
    parse_mode: ParseMode,
    dpi: u32,
    (file_bytes, file_name, mime_type): (Arc<Vec<u8>>, String, String),
    model_override: Option<String>,
) -> OcrRequest {
    let page_range = (b.file_format == "pdf").then(|| (page + 1).to_string());
    OcrRequest {
        doc_id: b.id.clone(),
        file_bytes,
        file_name,
        mime_type,
        tier,
        parse_mode,
        page_range,
        dpi: Some(dpi),
        model_override,
        version_override: None,
    }
}
async fn parse_mineru(
    st: &AppState,
    drv: &MinerUV1Driver,
    req: OcrRequest,
    local: bool,
    manual: bool,
    adv: Vec<String>,
    cancel: CancellationToken,
) -> Result<(ParsedDocument, ExtractedMinerUZip, ParseTier), String> {
    ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
    let mut chain: Vec<_> = if local && manual {
        ensure(adv.is_empty() || tier_is_advertised(req.tier, &adv), format!("本地 MinerU 当前未开放 {} 档（已开放：{}）。请先安装对应模型包并重启 MinerU，或改选可用档位。", req.tier.as_str(), adv.join(", ")))?;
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
        ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
        let att = OcrRequest {
            tier,
            ..req.clone()
        };
        let mut res = drv
            .parse_with_assets(att.clone(), &st.http, cancel.clone())
            .await;
        let broken = res
            .as_ref()
            .err()
            .is_some_and(|e| e.to_string().to_ascii_lowercase().contains("broken pipe"));
        if local
            && !cancel.is_cancelled()
            && broken
            && drv.base_url.trim_end_matches('/') == st.mineru_base_url().trim_end_matches('/')
        {
            restart_mineru_and_wait(st, None, Duration::from_secs(90), "MinerU 健康检查未通过")
                .await?;
            res = drv.parse_with_assets(att, &st.http, cancel.clone()).await;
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
                ensure(!(local && manual), format!("本地 MinerU 无法执行 {} 档重排：{e}。请确认对应模型包已安装并检查引擎配置。", tier.as_str()))?;
                last_err = Some(e.to_string());
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(last_err.unwrap_or_else(|| "MinerU 解析失败。".into()))
}

fn should_use_native_flash_fast_path(
    manual: bool,
    tier: ParseTier,
    mode: ParseMode,
    fmt: &str,
    has_lines: bool,
) -> bool {
    !manual && tier == ParseTier::Flash && mode != ParseMode::Ocr && fmt == "pdf" && has_lines
}
fn union_bbox(a: NormalizedRect, b: NormalizedRect) -> NormalizedRect {
    NormalizedRect::clamped(
        a.x0.min(b.x0),
        a.y0.min(b.y0),
        a.x1.max(b.x1),
        a.y1.max(b.y1),
    )
    .unwrap_or(a)
}
fn rows_overlap(a: &NormalizedRect, b: &NormalizedRect) -> bool {
    (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0) >= a.height().min(b.height()).max(1e-4) * 0.45
}
fn cmp_yx(a: &NativeLineRect, b: &NativeLineRect) -> std::cmp::Ordering {
    a.bbox
        .y0
        .total_cmp(&b.bbox.y0)
        .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
}
pub(crate) fn is_two_column_prose_band(band: &[&NativeLineRect]) -> bool {
    let mut ly = (f32::INFINITY, f32::NEG_INFINITY);
    let mut ry = ly;
    let mut lw = Vec::new();
    let mut rw = Vec::new();
    for l in band.iter().filter(|l| l.bbox.width() < 0.48) {
        if l.bbox.x1 <= 0.52 {
            ly = (ly.0.min(l.bbox.y0), ly.1.max(l.bbox.y1));
            lw.push(l.bbox.width());
        } else if l.bbox.x0 >= 0.48 {
            ry = (ry.0.min(l.bbox.y0), ry.1.max(l.bbox.y1));
            rw.push(l.bbox.width());
        }
    }
    let ov = (ly.1.min(ry.1) - ly.0.max(ry.0)).max(0.0);
    let span = (ly.1.max(ry.1) - ly.0.min(ry.0)).max(1e-4);
    let avg = |ws: &[f32]| ws.iter().sum::<f32>() / ws.len() as f32;
    lw.len() >= 3
        && rw.len() >= 3
        && (ov >= 0.20 || ov / span >= 0.55)
        && avg(&lw).max(avg(&rw)) >= 0.22
}
fn is_cjk_tight_char(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF
    )
}
fn ends_with_sentence_punct(s: &str) -> bool {
    let t = s.trim_end();
    let Some(last) = t.chars().last() else {
        return false;
    };
    if !matches!(
        last,
        '.' | '!' | '?' | '。' | '！' | '？' | '”' | '’' | '」' | '』' | ':' | '：'
    ) {
        return false;
    }
    if last == '.' {
        let lower = t
            .rsplit_once(char::is_whitespace)
            .map_or(t, |(_, w)| w)
            .to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "e.g."
                | "i.e."
                | "fig."
                | "eq."
                | "sec."
                | "dr."
                | "mr."
                | "mrs."
                | "ms."
                | "vs."
                | "et"
                | "al."
                | "no."
                | "ref."
        ) {
            return false;
        }
    }
    true
}
fn starts_with_list_marker(s: &str) -> bool {
    let t = s.trim_start();
    matches!(
        t.chars().next(),
        Some('•' | '·' | '▪' | '◦' | '●' | '○' | '–' | '—')
    ) || t.starts_with("- ")
        || t.starts_with("* ")
}
fn estimate_max_gap_ratio(ordered: &[&NativeLineRect]) -> f32 {
    let mut ratios = Vec::new();
    for pair in ordered.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.bbox.width() < 0.25 || curr.bbox.width() < 0.20 {
            continue;
        }
        let lh = prev.bbox.height().min(curr.bbox.height()).max(0.008);
        let h_ratio = prev.bbox.height().max(curr.bbox.height()) / lh;
        let x_ov = prev.bbox.x1.min(curr.bbox.x1) - prev.bbox.x0.max(curr.bbox.x0);
        let gap = curr.bbox.y0 - prev.bbox.y1;
        let ratio = gap / lh;
        if (prev.bbox.x0 - curr.bbox.x0).abs() <= 0.04
            && h_ratio <= 1.18
            && x_ov > 0.05
            && (-0.25..=1.35).contains(&ratio)
        {
            ratios.push(ratio.max(0.0));
        }
    }
    let mut tight: Vec<f32> = ratios.iter().copied().filter(|&r| r <= 0.60).collect();
    if !tight.is_empty() {
        tight.sort_by(f32::total_cmp);
        let base = tight[tight.len() / 2];
        return (base * 1.35 + 0.12).clamp(0.24, 0.68);
    }
    if ratios.len() < 2 {
        return 0.57;
    }
    ratios.sort_by(f32::total_cmp);
    let base = ratios[ratios.len() / 4];
    if (0.75..=1.15).contains(&base) {
        (base + 0.22).min(1.35)
    } else {
        0.57
    }
}
fn column_max_right(ordered: &[&NativeLineRect], left_x0: f32, two_col: bool) -> f32 {
    let right_limit = if two_col && left_x0 < 0.48 { 0.52 } else { 1.0 };
    let left_floor = if two_col {
        left_x0 - 0.06
    } else {
        (left_x0 - 0.12).max(0.0)
    };
    ordered
        .iter()
        .filter(|l| {
            l.bbox.x0 >= left_floor
                && l.bbox.x0 <= left_x0 + 0.04
                && l.bbox.x1 <= right_limit
                && l.bbox.width() >= 0.25
        })
        .map(|l| l.bbox.x1)
        .fold(0.0_f32, f32::max)
}
pub(crate) fn build_native_flash_document(
    bid: &str,
    page_idx: u32,
    eid: &str,
    lines: &[NativeLineRect],
) -> Option<ParsedDocument> {
    if !has_n_alnum(lines.iter().flat_map(|l| l.text.chars()), 40) {
        return None;
    }
    let tight = |c: char| is_cjk_tight_char(c) || "_-/.「」（）()".contains(c);
    let mut raw: Vec<_> = lines
        .iter()
        .filter(|l| !l.text.trim().is_empty())
        .cloned()
        .collect();
    raw.sort_by(cmp_yx);
    let mut rows: Vec<Vec<NativeLineRect>> = Vec::new();
    for it in raw {
        let hit = rows
            .iter_mut()
            .rev()
            .take(4)
            .find(|r| rows_overlap(&r[0].bbox, &it.bbox));
        if let Some(r) = hit {
            r.push(it);
        } else {
            rows.push(vec![it]);
        }
    }
    let mut merged = Vec::with_capacity(lines.len());
    for mut row in rows {
        row.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
        for f in row {
            let txt = f.text.trim();
            if let Some(p) = merged.last_mut().filter(|p: &&mut NativeLineRect| {
                rows_overlap(&p.bbox, &f.bbox)
                    && (-0.015..=0.022).contains(&(f.bbox.x0 - p.bbox.x1))
            }) {
                let tight_join = f.bbox.x0 - p.bbox.x1 <= 0.005
                    || p.text.chars().last().is_some_and(tight)
                    || txt.chars().next().is_some_and(tight);
                if !tight_join {
                    p.text.push(' ');
                }
                p.text.push_str(txt);
                p.bbox = union_bbox(p.bbox, f.bbox);
            } else {
                merged.push(NativeLineRect {
                    text: txt.into(),
                    bbox: f.bbox,
                });
            }
        }
    }
    merged.sort_by(cmp_yx);
    fn flush<'a>(band: &mut Vec<&'a NativeLineRect>, out: &mut Vec<&'a NativeLineRect>) {
        if band.is_empty() {
            return;
        }
        if is_two_column_prose_band(band) {
            let col = |l: &&NativeLineRect| u8::from(l.bbox.center().0 >= 0.5);
            band.sort_by(|a, b| col(a).cmp(&col(b)).then_with(|| cmp_yx(a, b)));
            out.append(band);
            return;
        }
        let (mut row, mut ry, mut rh) = (Vec::<&'a NativeLineRect>::new(), 0.0_f32, 0.0_f32);
        let mut emit = |r: &mut Vec<&'a NativeLineRect>| {
            r.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
            out.append(r);
        };
        for l in band.drain(..) {
            if !row.is_empty() && (l.bbox.y0 - ry).abs() > rh.max(l.bbox.height()).max(0.01) * 0.6 {
                emit(&mut row);
            }
            if row.is_empty() {
                (ry, rh) = (l.bbox.y0, l.bbox.height());
            }
            row.push(l);
        }
        emit(&mut row);
    }
    let (mut blocks, mut narrow, mut ordered) = (
        Vec::<DocumentBlock>::new(),
        Vec::new(),
        Vec::with_capacity(merged.len()),
    );
    let mut saw_two_col = false;
    for l in &merged {
        if l.bbox.width() >= 0.55 || (l.bbox.x0 < 0.46 && l.bbox.x1 > 0.54) {
            saw_two_col |= is_two_column_prose_band(&narrow);
            flush(&mut narrow, &mut ordered);
            ordered.push(l);
        } else {
            narrow.push(l);
        }
    }
    saw_two_col |= is_two_column_prose_band(&narrow);
    flush(&mut narrow, &mut ordered);
    let max_gap_ratio = estimate_max_gap_ratio(&ordered);
    let mut last_state: Option<(NormalizedRect, &str, f32, usize)> = None;
    for &l in &ordered {
        let txt = l.text.trim();
        let should_join = last_state
            .filter(|&(prev_bbox, prev_txt, para_min_x0, para_lines)| {
                let lh = prev_bbox.height().min(l.bbox.height()).max(0.008);
                let h_ok = prev_bbox.height().max(l.bbox.height()) <= lh * 1.20;
                let x_ov = prev_bbox.x1.min(l.bbox.x1) - prev_bbox.x0.max(l.bbox.x0);
                let indent_ok = if para_lines >= 2 {
                    l.bbox.x0 - para_min_x0 <= 0.018 && para_min_x0 - l.bbox.x0 <= 0.04
                } else {
                    l.bbox.x0 - prev_bbox.x0 <= 0.018 && prev_bbox.x0 - l.bbox.x0 <= 0.06
                };
                let gap = l.bbox.y0 - prev_bbox.y1;
                let gap_ok = (-lh * 0.4..=lh * max_gap_ratio).contains(&gap);
                let col_right = column_max_right(&ordered, para_min_x0, saw_two_col);
                let col_width = (col_right - para_min_x0).max(0.0);
                let short_sentence_end = col_width >= 0.25
                    && (col_right - prev_bbox.x1) > col_width * 0.16
                    && ends_with_sentence_punct(prev_txt);
                h_ok && x_ov > 0.015
                    && indent_ok
                    && gap_ok
                    && !starts_with_list_marker(txt)
                    && !short_sentence_end
            })
            .is_some();
        if should_join {
            if let Some(p) = blocks.last_mut() {
                let prev_last = p.text.chars().last();
                let prev_prev = p.text.chars().rev().nth(1);
                let next_first = txt.chars().next();
                if prev_last == Some('-')
                    && prev_prev.is_some_and(|c| c.is_ascii_alphanumeric())
                    && next_first.is_some_and(|c| c.is_ascii_lowercase())
                {
                    p.text.pop();
                } else if !(prev_last.is_some_and(is_cjk_tight_char)
                    || next_first.is_some_and(is_cjk_tight_char))
                {
                    p.text.push(' ');
                }
                p.text.push_str(txt);
                p.bbox = union_bbox(p.bbox, l.bbox);
            }
            if let Some((prev_bbox, prev_txt, para_min_x0, para_lines)) = last_state.as_mut() {
                *prev_bbox = l.bbox;
                *prev_txt = txt;
                *para_min_x0 = (*para_min_x0).min(l.bbox.x0);
                *para_lines += 1;
            }
        } else {
            let index = blocks.len() as u32;
            let (id, block_type, bbox, text, spans) = (
                format!("{bid}-p{page_idx}-b{index}"),
                BlockType::Text,
                l.bbox,
                txt.into(),
                Vec::new(),
            );
            blocks.push(DocumentBlock {
                id,
                page_idx,
                index,
                block_type,
                bbox,
                content_html: None,
                text,
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans,
            });
            last_state = Some((l.bbox, txt, l.bbox.x0, 1));
        }
    }
    let page = ParsedPage {
        page_idx,
        width_pt: None,
        height_pt: None,
        blocks,
    };
    (!page.blocks.is_empty()).then(|| ParsedDocument {
        schema_version: "pdfkit-native-1.0".into(),
        doc_id: bid.into(),
        tier: ParseTier::Flash,
        parse_mode: ParseMode::Auto,
        engine_id: eid.into(),
        pages: vec![page],
    })
}

struct VlmPageImage {
    source: (Arc<Vec<u8>>, String, String),
    crop: Option<[f32; 4]>,
}

async fn render_page_for_vlm(
    st: &AppState,
    b: &BookRecord,
    page: u32,
    dpi: u32,
    max_edge: u32,
    crop: bool,
    recognize_vision: bool,
) -> Result<VlmPageImage, String> {
    #[cfg(not(target_os = "macos"))]
    let _ = (crop, recognize_vision);
    if b.file_format != "pdf" {
        check_size(
            Path::new(&b.file_path),
            "图像体积超过 200 MiB 处理上限，请先压缩后再试。",
        )
        .await?;
        return Ok(VlmPageImage {
            source: read_book_src(st, b).await?,
            crop: None,
        });
    }
    ensure(
        st.pdf_backend.is_available(),
        "使用视觉 OCR 进行页级 PDF 解析需要原生 PDF 渲染桥接（macOS）。",
    )?;
    ensure_pdf_open(st, &b.id).await?;
    let id = b.id.clone();
    #[cfg(target_os = "macos")]
    if let Some(br) = st.macos_pdf.as_ref().map(Arc::clone) {
        let f = move || {
            br.render_page_cropped_jpeg(&id, page, dpi, max_edge, 0.85, crop, recognize_vision)
        };
        let r = run_blocking_res("渲染 PDF 页面任务失败", f)
            .await
            .map_err(ec("渲染 PDF 页面失败"))?;
        return Ok(VlmPageImage {
            source: (
                Arc::new(r.jpeg),
                format!("page_{page}.jpg"),
                "image/jpeg".into(),
            ),
            crop: r.was_cropped.then_some(r.crop_rect),
        });
    }
    let pdf = Arc::clone(&st.pdf_backend);
    let img = run_blocking_res("渲染 PDF 页面任务失败", move || {
        pdf.render_page_jpeg(&id, page, dpi, max_edge)
    })
    .await
    .map_err(ec("渲染 PDF 页面失败"))?;
    let ext = if img.mime_type == "image/jpeg" {
        "jpg"
    } else {
        "png"
    };
    Ok(VlmPageImage {
        source: (
            Arc::new(img.bytes),
            format!("page_{page}.{ext}"),
            img.mime_type,
        ),
        crop: None,
    })
}
async fn crop_vlm_image_blocks(st: &AppState, bid: &str, pidx: u32, doc: &mut ParsedDocument) {
    let Some(page) = doc.pages.first_mut() else {
        return;
    };
    let mut jobs = Vec::new();
    for blk in &mut page.blocks {
        if !matches!(blk.block_type, BlockType::Image | BlockType::Chart) {
            continue;
        }
        blk.image_path = None;
        let b = blk.bbox;
        let (width, height, x, y) = (b.width(), b.height(), b.x0, b.y0);
        if width < 0.02 || height < 0.02 || (width > 0.96 && height > 0.96) {
            continue;
        }
        let (doc_id, page_idx, scale, dark_mode_preserve_images) = (bid.into(), pidx, 1.5, false);
        jobs.push((
            blk.index,
            TileRequest {
                doc_id,
                page_idx,
                x,
                y,
                width,
                height,
                scale,
                dark_mode_preserve_images,
            },
        ));
    }
    if jobs.is_empty() {
        return;
    }
    let (pdf, dir) = (Arc::clone(&st.pdf_backend), st.asset_root.join(bid));
    let saved = tokio::task::spawn_blocking(move || {
        let (mut items, mut idxs) = (Vec::new(), Vec::new());
        for (idx, req) in jobs {
            if let Ok(t) = pdf.render_tile(&req) {
                idxs.push(idx);
                items.push((
                    PathBuf::from(format!("images/{}.png", sha256_hex(&t.png_bytes))),
                    t.png_bytes,
                ));
            }
        }
        let rels = write_book_images(&dir, items).ok()?;
        Some(idxs.into_iter().zip(rels).collect::<HashMap<_, _>>())
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    for b in &mut page.blocks {
        if let Some(rel) = saved.get(&b.index) {
            b.image_path = Some(rel.to_string_lossy().into_owned());
        }
    }
}

#[tauri::command]
pub fn get_native_pdf_available(state: State<'_, AppState>) -> bool {
    state.pdf_backend.is_available()
}
#[tauri::command]
pub async fn list_books(state: State<'_, AppState>) -> Result<Vec<BookRecord>, String> {
    state.db_handle().await?.list_books().await.map_err(to_err)
}

pub(crate) fn current_ocr_provider(s: &AppSettings) -> Option<&str> {
    find_enabled_route(s, CapabilityId::Ocr)
        .map(|r| canonical_ocr_provider_id(r.provider_id.as_deref().unwrap_or("mineru_local")))
}

pub(crate) fn ocr_settings_key(s: &AppSettings, engine: &str) -> String {
    let h = &s.service_hub;
    let model = find_enabled_route(s, CapabilityId::Ocr).and_then(|r| r.model_id.as_deref());
    let base_url = h
        .provider_overrides
        .get(engine)
        .and_then(|o| o.base_url.as_deref());
    sha256_hex(
        &serde_json::to_vec(&(
            engine,
            model,
            base_url,
            h.default_parse_mode,
            h.model_dir.as_str(),
            h.memory_budget.pdf_render_dpi,
            h.image_analysis_enabled,
        ))
        .expect("OCR settings are serializable"),
    )
}

pub(crate) async fn enqueue_book_ocr(
    st: &AppState,
    db: &DbHandle,
    book: &BookRecord,
    s: &AppSettings,
) -> Result<(), String> {
    let fmt = book.file_format.as_str();
    let Some(engine) = current_ocr_provider(s).filter(|_| fmt == "pdf" || is_image_format(fmt))
    else {
        return Ok(());
    };
    let count = book.page_count.max(1);
    let target = normalize_tier_for_engine(engine, s.service_hub.default_parse_tier);
    let bid = book.id.clone();
    let key = serde_json::to_string(&ocr_settings_key(s, engine)).map_err(to_err)?;
    let saved_engine = engine.to_owned();
    let completed = db.call(move |conn| {
        let mut completed = HashMap::<u32, ParseTier>::new();
        // A legacy page with only blocks has no saved tier. Keep it usable without re-OCR.
        let mut old = conn.prepare_cached("SELECT page_idx, tier FROM parse_snapshots WHERE book_id = ?1 AND page_idx < ?2 AND engine_id = ?3 UNION ALL SELECT DISTINCT b.page_idx, NULL FROM blocks b WHERE b.book_id = ?1 AND b.page_idx < ?2 AND NOT EXISTS (SELECT 1 FROM parse_snapshots p WHERE p.book_id = b.book_id AND p.page_idx = b.page_idx)")?;
        for item in old.query_map((&bid, count, saved_engine), |r| Ok((r.get::<_, u32>(0)?, r.get::<_, Option<String>>(1)?)))? {
            let (idx, tier) = item?;
            let tier = tier.as_deref().and_then(ParseTier::from_mineru_wire).unwrap_or(ParseTier::Advanced);
            let current = completed.entry(idx).or_insert(tier);
            *current = (*current).max(tier);
        }
        let mut jobs = conn.prepare_cached("SELECT page_idx, status FROM tasks WHERE book_id = ?1 AND kind = 'ocr_completion' AND (status = 'manual' OR payload_json = ?2)")?;
        for item in jobs.query_map((&bid, &key), |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))? {
            let (idx, status) = item?;
            let tier = ParseTier::from_mineru_wire(&status).unwrap_or(ParseTier::Advanced);
            let current = completed.entry(idx).or_insert(tier);
            *current = (*current).max(tier);
        }
        Ok(completed)
    }).await.map_err(to_err)?;
    enqueue_missing_pages(
        &st.scheduler,
        &book.id,
        count,
        &[book.last_page_idx.min(count - 1)],
        target,
        engine,
        fmt == "pdf",
        |tier, idx| completed.get(&idx).is_none_or(|&done| done < tier),
    );
    Ok(())
}

#[tauri::command]
pub async fn import_book(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<BookRecord, String> {
    import_book_inner(&state, &file_path).await
}
pub(crate) async fn import_book_inner(
    st: &AppState,
    file_path: &str,
) -> Result<BookRecord, String> {
    let _library = st.library_ops.read().await;
    let db = st.db_handle().await?;
    let src = PathBuf::from(file_path);
    ensure(src.is_file(), "未找到指定文档文件。")?;
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure(
        is_supported_import_ext(&ext),
        format!("不支持的文档格式：.{ext}（支持 PDF、EPUB、PNG、JPG、WEBP）。"),
    )?;
    check_size(&src, ERR_MAX_UPLOAD).await?;
    let sh = src.clone();
    let sha = run_blocking("哈希任务失败", move || sha256_file_hex(&sh))
        .await?
        .map_err(ec("读取文档失败"))?;
    let bid = format!("bk_{}", &sha[..16]);
    validate_doc_id(&bid).map_err(to_err)?;
    let dir = st.asset_root.join(&bid);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(ec("创建资源库目录失败"))?;
    let dest = dir.join(format!("source.{ext}"));
    if !matches!((std::fs::canonicalize(&src), std::fs::canonicalize(&dest)), (Ok(a), Ok(b)) if a == b)
    {
        tokio::fs::copy(&src, &dest)
            .await
            .map_err(ec("复制资源库文件失败"))?;
    }
    let pages = if ext == "pdf" && st.pdf_backend.is_available() {
        let (pdf, id, f) = (Arc::clone(&st.pdf_backend), bid.clone(), dest.clone());
        let res = tokio::task::spawn_blocking(move || pdf.open_document(&id, &f)).await;
        res.ok().and_then(Result::ok).unwrap_or(0)
    } else {
        u32::from(is_image_format(&ext))
    };
    let s = load_app_settings(st).await?;
    let now = unix_now_ms();
    let enabled_ocr = find_enabled_route(&s, CapabilityId::Ocr);
    let r_pid = enabled_ocr
        .or_else(|| find_route(&s, CapabilityId::Ocr))
        .and_then(|r| r.provider_id.clone());
    let ocr_pid = r_pid.unwrap_or_else(|| "mineru_local".into());
    let existing = db.get_book(bid.clone()).await.map_err(to_err)?;
    let mut rec = existing.unwrap_or_else(|| BookRecord {
        id: bid.clone(),
        title: String::new(),
        authors_json: "[]".into(),
        file_path: String::new(),
        file_sha256: String::new(),
        file_format: String::new(),
        page_count: 0,
        last_page_idx: 0,
        parse_tier: "flash".into(),
        parse_mode: format!("{:?}", s.service_hub.default_parse_mode).to_lowercase(),
        engine_id: Some(ocr_pid.clone()),
        added_at: now,
        updated_at: now,
    });
    rec.title = src
        .file_stem()
        .and_then(|x| x.to_str())
        .unwrap_or("未命名文档")
        .into();
    rec.file_path = dest.to_string_lossy().into_owned();
    rec.file_sha256 = sha;
    rec.file_format = ext.clone();
    rec.page_count = pages;
    rec.updated_at = now;
    rec.engine_id.get_or_insert_with(|| ocr_pid.clone());
    db.upsert_book(rec.clone()).await.map_err(to_err)?;
    lock_unpoison(&st.book_paths).insert(bid.clone(), dest);
    if ext == "epub" {
        return ensure_epub_indexed(st, &rec).await;
    }
    enqueue_book_ocr(st, &db, &rec, &s).await?;
    Ok(rec)
}

fn clear_source_bytes_for_book(st: &AppState, bid: &str, removed: Option<&Path>) {
    let dir = st.asset_root.join(bid);
    let mut cache = lock_unpoison(&st.source_bytes);
    let hit = cache
        .as_ref()
        .is_some_and(|c| removed == Some(c.path.as_path()) || c.path.starts_with(&dir));
    if hit {
        *cache = None;
    }
}
#[tauri::command]
pub async fn delete_book(state: State<'_, AppState>, book_id: String) -> Result<bool, String> {
    state.scheduler.cancel_book(&book_id);
    let _library = state.library_ops.write().await;
    let db = book_db(&state, &book_id).await?;
    state.scheduler.cancel_book(&book_id);
    state.pdf_backend.close_document(&book_id);
    state.tile_cache.invalidate_doc(&book_id);
    let removed = lock_unpoison(&state.book_paths).remove(&book_id);
    clear_source_bytes_for_book(&state, &book_id, removed.as_deref());
    let dir = state.asset_root.join(&book_id);
    if dir.is_dir() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    db.delete_book(book_id).await.map_err(to_err)
}
#[tauri::command]
pub async fn update_book_progress(
    state: State<'_, AppState>,
    book_id: String,
    last_page_idx: u32,
) -> Result<(), String> {
    let db = book_db(&state, &book_id).await?;
    db.update_book_progress(book_id, last_page_idx)
        .await
        .map_err(to_err)
}
#[tauri::command]
pub async fn get_book_blocks(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: Option<u32>,
) -> Result<Vec<ParsedBlockRow>, String> {
    let db = book_db(&state, &book_id).await?;
    db.list_book_blocks_slim(book_id, page_idx)
        .await
        .map_err(to_err)
}
#[tauri::command]
pub async fn list_page_snapshots(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<Vec<SnapshotMeta>, String> {
    let db = book_db(&state, &book_id).await?;
    db.list_page_snapshots_for_page(book_id, page_idx)
        .await
        .map_err(to_err)
}
#[tauri::command]
pub async fn get_snapshot_payload(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
    tier: String,
    engine_id: String,
) -> Result<Option<String>, String> {
    let db = book_db(&state, &book_id).await?;
    let snap = db
        .get_parse_snapshot(book_id, page_idx, tier, engine_id)
        .await
        .map_err(to_err)?;
    Ok(snap.map(|s| String::from_utf8_lossy(&s.payload_json).into_owned()))
}

fn validate_safe_rel_image_path(rel: &str) -> Option<PathBuf> {
    let norm = rel.strip_prefix("./").unwrap_or(rel);
    if !norm.starts_with("images/") || norm.contains('\\') || norm.contains('\0') {
        return None;
    }
    let out: PathBuf = Path::new(norm)
        .components()
        .map(|c| match c {
            Component::Normal(p) => Some(p),
            _ => None,
        })
        .collect::<Option<_>>()?;
    (!out.as_os_str().is_empty()).then_some(out)
}
async fn persist_extracted_images(
    asset_root: &Path,
    bid: &str,
    pages: &mut [ParsedPage],
    mut images: HashMap<String, Vec<u8>>,
) -> Result<(), String> {
    if images.is_empty() {
        return Ok(());
    }
    let (mut paths, mut items) = (HashMap::new(), Vec::new());
    for path in pages
        .iter_mut()
        .flat_map(|p| p.blocks.iter_mut())
        .filter_map(|b| b.image_path.as_mut())
    {
        let key = path.strip_prefix("./").unwrap_or(path);
        if let Some(relative) = validate_safe_rel_image_path(key) {
            if let Some(bytes) = images.remove(key) {
                let ext = relative
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("png");
                let name = format!("images/{}.{}", sha256_hex(&bytes), ext);
                items.push((PathBuf::from(&name), bytes));
                paths.insert(key.to_owned(), name);
            }
            if let Some(name) = paths.get(key) {
                *path = name.clone();
            }
        }
    }
    let dir = asset_root.join(bid);
    run_blocking_res("写入图片切片任务失败", move || {
        write_book_images(&dir, items).map(|_| ())
    })
    .await
}
async fn update_book_tier(
    db: &DbHandle,
    id: String,
    used: ParseTier,
    mode: ParseMode,
    eng: &str,
    manual: bool,
) {
    let (mode, engine) = (format!("{mode:?}").to_lowercase(), eng.to_owned());
    let _ = db.call(move |conn| {
        let cur: String = conn.query_row("SELECT parse_tier FROM books WHERE id = ?1", [&id], |r| r.get(0))?;
        let next = next_book_parse_tier(&cur, used, manual);
        if manual || next.as_str() != cur {
            conn.execute("UPDATE books SET parse_tier = ?2, parse_mode = ?3, engine_id = ?4, updated_at = ?5 WHERE id = ?1",
                (id, next.as_str(), mode, engine, unix_now_ms()))?;
        }
        Ok(())
    }).await;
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
    state.scheduler.cancel_page_jobs(&book_id, page_idx);
    let tok = CancellationToken::new();
    reparse_page_inner(
        &state,
        book_id,
        page_idx,
        tier,
        parse_mode,
        provider_id,
        tok,
        true,
    )
    .await
}
pub(crate) async fn reparse_batch_inner(
    st: &AppState,
    bid: &str,
    pages: &[(u32, CancellationToken)],
    tier: ParseTier,
    engine: &str,
    cancel: CancellationToken,
) -> Result<Option<Vec<u32>>, String> {
    let _library = st.library_ops.read().await;
    let (db, book) = book_and_db(st, bid).await?;
    let s = load_app_settings_cached(st).await?;
    if current_ocr_provider(&s) != Some(engine) || cancel.is_cancelled() {
        return Err(OcrError::Canceled.to_string());
    }
    if book.file_format != "pdf" || pages.is_empty() || tier == ParseTier::Flash {
        return Ok(None);
    }
    let mode = s.service_hub.default_parse_mode;
    // Mixed PDFs still take the existing native/hybrid path for their digital pages.
    if mode != ParseMode::Ocr && st.pdf_backend.is_available() {
        ensure_pdf_open(st, bid).await?;
        let (pdf, id) = (Arc::clone(&st.pdf_backend), bid.to_owned());
        let indexes: Vec<_> = pages.iter().map(|(page, _)| *page).collect();
        if run_blocking("检查批量 OCR 页面失败", move || {
            indexes.into_iter().any(|idx| {
                pdf.extract_line_rects(&id, idx)
                    .is_ok_and(|lines| !lines.is_empty())
            })
        })
        .await?
        {
            return Ok(None);
        }
    }
    let (profile, key, ov) = resolve_provider_and_key(st, &s, engine).await?;
    let route = find_route(&s, CapabilityId::Ocr);
    let tier = normalize_tier_for_engine(engine, tier);
    let first = pages[0].0;
    let dpi = s.service_hub.memory_budget.pdf_render_dpi;
    let source = if engine == "mineru_local" {
        read_book_src(st, &book).await?
    } else {
        read_cloud_ocr_source(st, &book, first, pages.len() as u32).await?
    };
    let mut req = make_ocr_req(
        &book,
        first,
        tier,
        mode,
        normalize_dpi_for_engine(engine, dpi),
        source,
        resolve_ocr_model_override(engine, route, &profile),
    );
    let doc = if engine == "mineru_local" {
        let _permit = tokio::select! {
            p = st.mineru_sem.acquire() => p.ok(),
            () = cancel.cancelled() => return Err(OcrError::Canceled.to_string()),
        };
        let (base, adv) = mineru_local_target(st, &s, tier, false, ov.as_ref()).await?;
        let indexes: Vec<_> = pages.iter().map(|(page, _)| *page).collect();
        req.page_range = MinerUV1Driver::format_contiguous_page_range(&indexes);
        let drv = MinerUV1Driver::local(base, key);
        let (mut doc, ext, used) =
            parse_mineru(st, &drv, req, true, false, adv, cancel.clone()).await?;
        ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
        doc.pages.retain(|p| {
            pages
                .iter()
                .any(|(idx, token)| *idx == p.page_idx && !token.is_cancelled())
        });
        persist_extracted_images(&st.asset_root, bid, &mut doc.pages, ext.images).await?;
        doc.tier = used;
        doc
    } else if let Some(kind) = structured_ocr_kind_for_provider(engine) {
        let base = override_base_url(ov.as_ref(), &profile.base_url).to_owned();
        req.page_range = None;
        let mut doc = parse_structured(st, kind, base, key, req, cancel.clone()).await?;
        doc.pages.retain(|p| p.page_idx < pages.len() as u32);
        for page in &mut doc.pages {
            page.page_idx += first;
        }
        doc
    } else {
        return Ok(None);
    };
    let mut doc = doc;
    let mut by_page: HashMap<_, _> = std::mem::take(&mut doc.pages)
        .into_iter()
        .map(|p| (p.page_idx, p))
        .collect();
    let mut done = Vec::new();
    let settings_key = ocr_settings_key(&s, engine);
    for (page, token) in pages {
        if token.is_cancelled() {
            continue;
        }
        let Some(result) = by_page.remove(page) else {
            continue;
        };
        let mut single = ParsedDocument {
            pages: vec![result],
            ..doc.clone()
        };
        normalize_single_page_blocks(&mut single, bid, *page);
        repair_parsed_document_ocr_text(&mut single);
        let raw = serde_json::to_vec(&single).map_err(to_err)?;
        let check = ParseCommit {
            cancel: token.clone(),
            settings_key: settings_key.clone(),
            requested_tier: tier,
            manual: false,
        };
        if persist_parse_result(&db, &single, &raw, Some(check))
            .await
            .map_err(to_err)?
            .is_some()
        {
            done.push(*page);
        }
    }
    if !done.is_empty() {
        update_book_tier(&db, bid.to_owned(), doc.tier, mode, engine, false).await;
    }
    Ok(Some(done))
}

#[allow(clippy::too_many_arguments)]
pub async fn reparse_page_inner(
    st: &AppState,
    bid: String,
    pidx: u32,
    tier: ParseTier,
    parse_mode: Option<ParseMode>,
    provider_id: Option<String>,
    cancel: CancellationToken,
    manual: bool,
) -> Result<ReparsePageResult, String> {
    ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
    let _library = st.library_ops.read().await;
    ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
    let (db, book) = book_and_db(st, &bid).await?;
    ensure(
        book.file_format != "epub",
        "EPUB 使用本地章节抽取，无需页级 OCR 重排。",
    )?;
    let s = if manual {
        load_app_settings(st).await?
    } else {
        load_app_settings_cached(st).await?
    };
    let route = find_route(&s, CapabilityId::Ocr);
    let disabled = route.is_some_and(|r| !r.enabled || r.target == RouteTargetKind::Disabled);
    ensure(
        !(disabled && (provider_id.is_none() || !manual)),
        ERR_OCR_DISABLED,
    )?;
    let r_pid = route.and_then(|r| r.provider_id.clone());
    let chosen = canonical_ocr_provider_id(
        &provider_id
            .or(r_pid)
            .unwrap_or_else(|| "mineru_local".into()),
    )
    .to_string();
    ensure(
        manual || current_ocr_provider(&s) == Some(chosen.as_str()),
        OcrError::Canceled.to_string(),
    )?;
    let mode = parse_mode.unwrap_or(s.service_hub.default_parse_mode);
    let fmt = &book.file_format;
    let ins = ocr_accel::inspect_pdf_page_once(
        st,
        &bid,
        pidx,
        fmt == "pdf" && mode != ParseMode::Ocr,
        tier != ParseTier::Advanced,
    )
    .await;
    let use_fast =
        should_use_native_flash_fast_path(manual, tier, mode, fmt, !ins.native_lines.is_empty());
    let fast = use_fast
        .then(|| build_native_flash_document(&bid, pidx, &chosen, &ins.native_lines))
        .flatten();
    let (tier, ch, tok) = (
        normalize_tier_for_engine(&chosen, tier),
        chosen.as_str(),
        cancel.clone(),
    );
    let (mut doc, snap) = match fast {
        Some(d) => (d, None),
        None => {
            parse_via_provider(
                st, &s, &book, route, ch, pidx, tier, mode, manual, &ins, tok,
            )
            .await?
        }
    };
    ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
    normalize_single_page_blocks(&mut doc, &bid, pidx);
    if !matches!(
        doc.schema_version.as_str(),
        "pdfkit-native-1.0" | "folio-native-digital-1.0"
    ) {
        let nt = ins
            .native_lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !nt.trim().is_empty() {
            repair_parsed_document_from_native(&mut doc, &HashMap::from([(pidx, nt)]));
        }
        repair_parsed_document_ocr_text(&mut doc);
    }
    let snap = match snap {
        Some(raw) => raw,
        None => serde_json::to_vec(&doc).map_err(to_err)?,
    };
    let check = ParseCommit {
        cancel,
        settings_key: ocr_settings_key(&s, ch),
        requested_tier: tier,
        manual,
    };
    let written = persist_parse_result(&db, &doc, &snap, Some(check))
        .await
        .map_err(to_err)?;
    ensure(written.is_some(), OcrError::Canceled.to_string())?;
    update_book_tier(&db, bid.clone(), doc.tier, mode, ch, manual).await;
    let (mut blocks, mut snapshots) = (Vec::new(), Vec::new());
    if manual {
        blocks = db
            .list_book_blocks(bid.clone(), Some(pidx))
            .await
            .map_err(to_err)?;
        snapshots = db
            .list_page_snapshots_for_page(bid, pidx)
            .await
            .map_err(to_err)?;
    }
    Ok(ReparsePageResult {
        blocks,
        snapshots,
        engine_id: chosen,
        tier: doc.tier,
    })
}
#[allow(clippy::too_many_arguments)]
async fn parse_via_provider(
    st: &AppState,
    s: &AppSettings,
    b: &BookRecord,
    route: Option<&CapabilityRoute>,
    chosen: &str,
    page: u32,
    tier: ParseTier,
    mode: ParseMode,
    manual: bool,
    ins: &ocr_accel::PageInspectionBundle,
    cancel: CancellationToken,
) -> Result<(ParsedDocument, Option<Vec<u8>>), String> {
    let req = |m, d, f, o| make_ocr_req(b, page, tier, m, d, f, o);
    let (profile, key, ov) = resolve_provider_and_key(st, s, chosen).await?;
    let base_ov = ov.as_ref().and_then(|o| o.base_url.clone());
    let model_ov = resolve_ocr_model_override(chosen, route, &profile);
    let base_url = base_ov.clone().unwrap_or_else(|| profile.base_url.clone());
    let (m_ref, b_ref, is_pdf) = (
        model_ov.as_deref(),
        base_ov.as_deref(),
        b.file_format == "pdf",
    );
    let vlm_p = (profile.protocol == ProviderProtocol::LocalVlmOcr)
        .then(|| vlm_ocr_profile(&profile.id))
        .flatten();
    #[cfg(target_os = "macos")]
    {
        let (pr, k, tok) = (profile.protocol, key.clone(), cancel.clone());
        if let Some(hy) = ocr_accel::try_hybrid_born_digital_parse(
            st, s, b, page, tier, mode, chosen, pr, vlm_p, m_ref, b_ref, k, ins, tok,
        )
        .await
        {
            return Ok((hy, None));
        }
        // Hoist Stage 1 Vision ANE ahead of engine branch so both local VLM and MinerU benefit.
        let img_bytes_opt = if is_pdf {
            None
        } else {
            read_book_src(st, b).await.ok().map(|(bytes, _, _)| bytes)
        };
        if let Some(ane) = ocr_accel::try_vision_ane_fast_path(
            st,
            Some(s),
            &b.id,
            page,
            tier,
            mode,
            chosen,
            is_pdf,
            img_bytes_opt,
            vlm_p,
            m_ref,
            b_ref,
            key.clone(),
            cancel.clone(),
        )
        .await
        {
            return Ok((ane, None));
        }
    }
    if profile.protocol == ProviderProtocol::LocalVlmOcr {
        let vp = vlm_p.ok_or_else(|| format!("未注册本地视觉 OCR 引擎配置：{}", profile.id))?;
        let managed = LocalVlmRuntimeManager::external_endpoint_override(vp, b_ref).is_none();
        let edge = vp.max_edge_px.min(MAX_TILE_EDGE_PX);
        let VlmPageImage {
            source: (img, name, mime),
            crop,
        } = render_page_for_vlm(st, b, page, vp.default_dpi, edge, true, false).await?;
        let skip_bbox =
            !matches!(tier, ParseTier::Advanced) && is_pdf && !ins.native_lines.is_empty();
        let md = expand_user_path(&s.service_hub.model_dir);
        let tmo = Duration::from_secs(90);
        let _permit = st.local_vlm_sem.acquire().await.ok();
        let running = {
            let mut m = st.local_vlm.lock().await;
            m.set_network_policy(s.service_hub.offline_lock, st.http.subprocess_proxy_env());
            m.set_parallel_override(Some(s.service_hub.memory_budget.llama_parallel));
            m.is_running()
        };
        if managed && !running {
            stop_idle_mineru_for_16gb(st).await;
        }
        let v_req = req(
            ParseMode::Ocr,
            vp.default_dpi,
            (Arc::clone(&img), name, mime),
            None,
        );
        let (lm, h) = (&st.local_vlm, &st.http);
        let run = |tok: CancellationToken| async {
            let r = ensure_local_vlm_ready(lm, vp, m_ref, b_ref, &md, h, tmo, tok.clone());
            let (ep, w, _vlm_guard) = r.await.map_err(|e| (false, e.to_string()))?;
            let drv = VlmOcrDriver::local_endpoint(*vp, ep, w.active_model_id, key.clone());
            let p = drv.parse_page_image(v_req.clone(), h, tok, crop, skip_bbox);
            p.await
                .map_err(|e| (matches!(e, OcrError::Http(_)), e.to_string()))
        };
        let mut doc = match run(cancel.clone()).await {
            Ok(d) => d,
            Err((true, _)) if managed && !cancel.is_cancelled() => {
                st.local_vlm.lock().await.invalidate_fast_path();
                run(cancel).await.map_err(|(_, m)| m)?
            }
            Err((_, m)) => return Err(m),
        };
        drop(_permit);
        if let (true, Some(p)) = (skip_bbox, doc.pages.first_mut()) {
            let _ = BboxAligner::align_blocks(&mut p.blocks, &ins.native_lines);
            let flags: Vec<_> = p
                .blocks
                .iter()
                .map(|b| !is_placeholder_rect(b.bbox))
                .collect();
            if flags.iter().any(|&ok| ok) && flags.iter().any(|&ok| !ok) {
                interpolate_unaligned_bboxes(&mut p.blocks, &flags);
            }
        }
        if is_pdf && st.pdf_backend.is_available() {
            crop_vlm_image_blocks(st, &b.id, page, &mut doc).await;
        }
        return Ok((doc, None));
    }
    check_size(Path::new(&b.file_path), ERR_MAX_UPLOAD).await?;
    let dpi = s.service_hub.memory_budget.pdf_render_dpi;
    if matches!(chosen, "mineru_local" | "mineru_cloud") {
        let local = chosen == "mineru_local";
        let _p = if local {
            tokio::select! {
                p = st.mineru_sem.acquire() => p.ok(),
                () = cancel.cancelled() => return Err(OcrError::Canceled.to_string()),
            }
        } else {
            None
        };
        let source = if local && !is_pdf {
            read_book_src(st, b).await?
        } else {
            read_cloud_ocr_source(st, b, page, 1).await?
        };
        let mut m_req = req(mode, dpi, source, model_ov);
        if is_pdf {
            m_req.page_range = Some("1".into());
        }
        let (drv, adv) = if local {
            let (base, adv) = mineru_local_target(st, s, tier, manual, ov.as_ref()).await?;
            (MinerUV1Driver::local(base, key), adv)
        } else {
            let mut d = MinerUV1Driver::cloud(key.ok_or("未配置 MinerU 云端 API Key。")?);
            if let Some(u) = base_ov.filter(|x| !x.trim().is_empty()) {
                d.base_url = u.trim_end_matches('/').into();
            }
            (d, Vec::new())
        };
        let (mut doc, ext, used) =
            parse_mineru(st, &drv, m_req, local, manual, adv, cancel.clone()).await?;
        doc.pages.retain(|p| p.page_idx == 0);
        ensure(!doc.pages.is_empty(), "MinerU OCR 响应未包含目标页。")?;
        ensure(!cancel.is_cancelled(), OcrError::Canceled.to_string())?;
        persist_extracted_images(&st.asset_root, &b.id, &mut doc.pages, ext.images).await?;
        doc.tier = used;
        return Ok((doc, Some(ext.middle_json)));
    }
    if let Some(kind) = structured_ocr_kind_for_provider(chosen) {
        let edpi = normalize_dpi_for_engine(chosen, dpi);
        let mut s_req = req(
            mode,
            edpi,
            read_cloud_ocr_source(st, b, page, 1).await?,
            model_ov,
        );
        s_req.page_range = None;
        let mut doc = parse_structured(st, kind, base_url, key, s_req, cancel).await?;
        doc.pages.retain(|p| p.page_idx == 0);
        ensure(!doc.pages.is_empty(), "OCR 响应未包含目标页。")?;
        return Ok((doc, None));
    }
    if profile.capabilities.contains(&CapabilityId::VisionQa)
        || profile.capabilities.contains(&CapabilityId::Ocr)
    {
        let model = model_ov.ok_or_else(|| format!("供应商 {chosen} 未配置视觉 OCR 模型 ID。"))?;
        let f = render_page_for_vlm(st, b, page, dpi, MAX_TILE_EDGE_PX, false, false).await?;
        let gw = Box::new(wrap_override_gw(s, chosen, profile, key, ov.as_ref()));
        let v_req = req(ParseMode::Ocr, dpi, f.source, None);
        let drv = VisionLlmOcrDriver::new(gw, model, chosen);
        return Ok((
            drv.parse(v_req, &st.http, cancel).await.map_err(to_err)?,
            None,
        ));
    }
    Err(format!("暂不支持直接使用 {chosen} 作为页级 PDF 解析引擎。"))
}

#[tauri::command]
pub async fn get_book_native_blocks(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: Option<u32>,
) -> Result<Vec<ParsedBlockRow>, String> {
    validate_doc_id(&book_id).map_err(to_err)?;
    if !state.pdf_backend.is_available() {
        return Ok(Vec::new());
    }
    ensure_pdf_open(&state, &book_id).await?;
    let pdf = Arc::clone(&state.pdf_backend);
    run_blocking_res(
        "提取 PDF 原生文本块任务失败",
        move || -> Result<Vec<ParsedBlockRow>, String> {
            let n = pdf.page_count(&book_id).map_err(to_err)?;
            let range = match page_idx {
                Some(p) if p < n => p..p + 1,
                Some(_) => return Ok(Vec::new()),
                None => 0..n,
            };
            let mut out = Vec::new();
            for p in range {
                for (i, l) in pdf
                    .extract_line_rects(&book_id, p)
                    .map_err(to_err)?
                    .into_iter()
                    .enumerate()
                {
                    let text = l.text.trim().to_string();
                    if !text.is_empty() {
                        let bbox = serde_json::to_string(&l.bbox).unwrap_or_else(|_| "{}".into());
                        out.push(text_row(book_id.clone(), p, i as u32, bbox, text, None));
                    }
                }
            }
            Ok(out)
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn crop_image_region_jpeg_inner(
    state: &AppState,
    book_id: &str,
    nx: f32,
    ny: f32,
    nw: f32,
    nh: f32,
    max_edge_px: u32,
    quality: f32,
) -> Result<Vec<u8>, String> {
    validate_doc_id(book_id).map_err(to_err)?;
    let db = state.db_handle().await?;
    let book = db
        .get_book(book_id.to_string())
        .await
        .map_err(to_err)?
        .ok_or_else(|| format!("未找到书籍记录：{book_id}"))?;
    let (bytes, _, _) = read_book_src(state, &book).await?;
    let (_, _, jpeg) = run_blocking_res("裁切图像区域任务失败", move || {
        crate::pdf_bridge::crop_image_region_jpeg(&bytes, nx, ny, nw, nh, max_edge_px, quality)
    })
    .await?;
    Ok(jpeg)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn crop_image_region_jpeg(
    state: State<'_, AppState>,
    book_id: String,
    nx: f32,
    ny: f32,
    nw: f32,
    nh: f32,
    max_edge_px: Option<u32>,
    quality: Option<f32>,
) -> Result<Vec<u8>, String> {
    crop_image_region_jpeg_inner(
        &state,
        &book_id,
        nx,
        ny,
        nw,
        nh,
        max_edge_px.unwrap_or(1024),
        quality.unwrap_or(0.85),
    )
    .await
}
#[tauri::command]
pub async fn get_book_toc(
    state: State<'_, AppState>,
    book_id: String,
) -> Result<Vec<PdfTocEntry>, String> {
    let (_, book) = book_and_db(&state, &book_id).await?;
    if book.file_format == "epub" {
        let ep = PathBuf::from(&book.file_path);
        return run_blocking_res("EPUB 目录抽取任务失败", move || {
            extract_epub_toc_fast(&ep)
        })
        .await;
    }
    if !state.pdf_backend.is_available() {
        return Ok(Vec::new());
    }
    ensure_pdf_open(&state, &book_id).await?;
    let pdf = Arc::clone(&state.pdf_backend);
    run_blocking_res("提取 PDF 目录任务失败", move || {
        pdf.extract_toc(&book_id)
    })
    .await
}
#[tauri::command]
pub async fn get_epub_chapter(
    state: State<'_, AppState>,
    book_id: String,
    page_idx: u32,
) -> Result<EpubChapterPayload, String> {
    let _library = state.library_ops.read().await;
    let (_, book) = book_and_db(&state, &book_id).await?;
    ensure(book.file_format == "epub", "当前文档不是 EPUB。")?;
    let indexed = ensure_epub_indexed(&state, &book).await?;
    let ep = PathBuf::from(&indexed.file_path);
    let ch = run_blocking_res("EPUB 章节抽取任务失败", move || {
        extract_epub_chapter_at(&ep, page_idx)
    })
    .await?;
    let page_count = indexed.page_count.max(ch.index + 1);
    let (index, title, html, text) = (ch.index, ch.title, ch.html, ch.text);
    Ok(EpubChapterPayload {
        index,
        title,
        html,
        text,
        page_count,
    })
}
pub async fn ensure_epub_indexed(st: &AppState, book: &BookRecord) -> Result<BookRecord, String> {
    let db = st.db_handle().await?;
    let idx = db
        .list_indexed_pages(book.id.clone())
        .await
        .map_err(to_err)?;
    if !idx.is_empty() {
        let mut u = book.clone();
        if u.page_count == 0 {
            u.page_count = idx.len() as u32;
            u.updated_at = unix_now_ms();
            db.upsert_book(u.clone()).await.map_err(to_err)?;
        }
        return Ok(u);
    }
    let (path, bid) = (PathBuf::from(&book.file_path), book.id.clone());
    let (n, batch) = run_blocking_res("EPUB 抽取任务失败", move || {
        let chs = extract_epub_chapters(&path)?;
        let len = chs.len() as u32;
        let batch = chs
            .into_iter()
            .map(|c| {
                let r = text_row(bid.clone(), c.index, 0, "{}".into(), c.text, Some(c.html));
                (c.index, vec![r])
            })
            .collect();
        Ok::<_, EpubError>((len, batch))
    })
    .await?;
    db.replace_book_blocks_batch(book.id.clone(), batch)
        .await
        .map_err(to_err)?;
    let mut u = book.clone();
    u.page_count = n;
    u.parse_tier = "flash".into();
    u.updated_at = unix_now_ms();
    db.upsert_book(u.clone()).await.map_err(to_err)?;
    Ok(u)
}
pub(crate) async fn ensure_pdf_open(st: &AppState, bid: &str) -> Result<(), String> {
    let (p, id) = (Arc::clone(&st.pdf_backend), bid.to_string());
    if tokio::task::spawn_blocking(move || p.page_count(&id).is_ok())
        .await
        .unwrap_or(false)
    {
        return Ok(());
    }
    let (db, mut book) = book_and_db(st, bid).await?;
    let (pdf, id, fp) = (
        Arc::clone(&st.pdf_backend),
        bid.to_string(),
        PathBuf::from(&book.file_path),
    );
    let cnt = run_blocking_res("打开 PDF 文档任务失败", move || {
        pdf.open_document(&id, &fp)
    })
    .await?;
    lock_unpoison(&st.book_paths).insert(bid.into(), PathBuf::from(&book.file_path));
    if cnt > 0 && book.page_count != cnt {
        book.page_count = cnt;
        let _ = db.upsert_book(book).await;
    }
    Ok(())
}

async fn resolve_provider_and_key(
    st: &AppState,
    s: &AppSettings,
    pid: &str,
) -> Result<(ProviderProfile, Option<String>, Option<ProviderOverride>), String> {
    let p = s
        .service_hub
        .resolved_providers()
        .into_iter()
        .find(|p| p.id == pid)
        .ok_or_else(|| format!("未知供应商：{pid}。"))?;
    let k = match p.secret_key_id {
        Some(ref kid) => st.secrets.get_key(kid).await.map_err(to_err)?,
        None => None,
    };
    Ok((p, k, s.service_hub.provider_overrides.get(pid).cloned()))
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
    let (pid, bu, ap, ch, eb) = (
        &provider_id,
        base_url,
        api_protocol,
        custom_headers,
        extra_body,
    );
    test_provider_connection_inner(&state, pid, bu, ap, ch, eb).await
}
pub(crate) async fn test_provider_connection_inner(
    st: &AppState,
    pid: &str,
    base_url: Option<String>,
    api_protocol: Option<CustomGatewayProtocol>,
    custom_headers: Option<BTreeMap<String, String>>,
    extra_body: Option<serde_json::Map<String, serde_json::Value>>,
) -> Result<Vec<String>, String> {
    let s = load_app_settings(st).await?;
    let (p, k, saved) = resolve_provider_and_key(st, &s, pid).await?;
    let mut ov = saved.unwrap_or_default();
    if let Some(u) = non_empty_owned(base_url.as_deref()) {
        ov.base_url = Some(u);
    }
    ov.api_protocol = api_protocol.or(ov.api_protocol);
    ov.extra_body = extra_body.or(ov.extra_body);
    if let Some(h) = custom_headers {
        ov.custom_headers = h;
    }
    if !ov.custom_headers.is_empty() {
        validate_custom_headers(&ov.custom_headers).map_err(to_err)?;
    }
    if p.protocol == ProviderProtocol::GoogleTranslateFree {
        let base = override_base_url(Some(&ov), &p.base_url);
        let tok = CancellationToken::new();
        translate_via_google_free(&st.http, base, "hello", "auto", "zh-CN", tok)
            .await
            .map_err(to_err)?;
        return Ok(vec![GOOGLE_TRANSLATE_FREE_MODEL_ID.into()]);
    }
    if p.protocol == ProviderProtocol::LocalVlmOcr {
        let vp = vlm_ocr_profile(&p.id)
            .ok_or_else(|| format!("未注册本地视觉 OCR 引擎配置：{}", p.id))?;
        if LocalVlmRuntimeManager::external_endpoint_override(vp, ov.base_url.as_deref()).is_none()
        {
            let run_url = {
                let mut m = st.local_vlm.lock().await;
                m.is_running().then(|| m.active_base_url()).flatten()
            };
            if let Some(u) = run_url {
                let (ok, status) = check_llama_server_health(&st.http, &u).await;
                ensure(
                    ok,
                    format!("本地视觉 OCR 进程正在运行但健康检查未通过：{status}"),
                )?;
            }
            let (md, defaults) = (expand_user_path(&s.service_hub.model_dir), p.default_models);
            return run_blocking_res("检查本地视觉 OCR 就绪状态任务失败", move || {
                ensure(resolve_llama_server_binary().is_some(), "未检测到本机 llama-server 运行时。请先安装 MinerU 运行环境或执行 brew install llama.cpp。")?;
                let pri = resolve_local_vlm_weights(vp, None, &md).map_err(|_| format!("本地尚未下载 {} 权重（需要主模型与 mmproj-Q8_0 文件）。请点击「下载 OvisOCR 3.0」或在模型目录放入权重后重试。", vp.model_hub_id))?;
                let found: Vec<_> = defaults.iter().filter(|c| resolve_local_vlm_weights(vp, Some(c), &md).is_ok_and(|w| {
                    let stem = w.model_path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_uppercase();
                    c.split('-').next_back().is_some_and(|q| stem.contains(&q.to_ascii_uppercase()))
                })).cloned().collect();
                Ok::<_, String>(if found.is_empty() { vec![pri.active_model_id] } else { found })
            }).await;
        }
    }
    llm_gw(p, k, Some(&ov))
        .list_models(&st.http)
        .await
        .map_err(to_err)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalVlmStatus {
    pub provider_id: String,
    pub running: bool,
    pub ready: bool,
    pub can_start: bool,
    pub active_model: Option<String>,
    pub endpoint: Option<String>,
    pub message: String,
}

fn vlm_signature_matches_model(sig_path: &Path, requested: Option<&str>) -> bool {
    let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let stem = sig_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();
    req.split('-')
        .next_back()
        .is_some_and(|q| stem.contains(&q.to_ascii_uppercase()))
}

#[tauri::command]
pub async fn check_local_vlm_status(
    state: State<'_, AppState>,
    provider_id: String,
    model_id: Option<String>,
) -> Result<LocalVlmStatus, String> {
    let s = load_app_settings(&state).await?;
    let (p, _k, saved) = resolve_provider_and_key(&state, &s, &provider_id).await?;
    let vp =
        vlm_ocr_profile(&p.id).ok_or_else(|| format!("未注册本地视觉 OCR 引擎配置：{}", p.id))?;
    let base_ov = saved.as_ref().and_then(|o| o.base_url.as_deref());
    if let Some(ext) = LocalVlmRuntimeManager::external_endpoint_override(vp, base_ov) {
        let (ok, status) = check_llama_server_health(&state.http, &ext).await;
        return Ok(LocalVlmStatus {
            provider_id: p.id,
            running: ok,
            ready: ok,
            can_start: false,
            active_model: model_id.clone(),
            endpoint: Some(ext),
            message: if ok {
                "外部服务已就绪。".into()
            } else {
                format!("外部服务未就绪：{status}")
            },
        });
    }
    let active = {
        let mut m = state.local_vlm.lock().await;
        if m.is_running() {
            m.active_base_url().map(|url| {
                let sig_match = m.active_signature().is_some_and(|sig| {
                    sig.profile_id == vp.id
                        && vlm_signature_matches_model(&sig.model_path, model_id.as_deref())
                });
                let active_name = m
                    .active_signature()
                    .and_then(|sig| sig.model_path.file_stem())
                    .and_then(|n| n.to_str())
                    .map(str::to_string);
                (url, sig_match, active_name)
            })
        } else {
            None
        }
    };
    if let Some((url, sig_match, active_name)) = active {
        let (ok, status) = check_llama_server_health(&state.http, &url).await;
        if ok && sig_match {
            return Ok(LocalVlmStatus {
                provider_id: p.id,
                running: true,
                ready: true,
                can_start: true,
                active_model: active_name.or(model_id),
                endpoint: Some(url),
                message: "本地引擎已启动并就绪。".into(),
            });
        }
        return Ok(LocalVlmStatus {
            provider_id: p.id,
            running: ok,
            ready: false,
            can_start: true,
            active_model: active_name,
            endpoint: Some(url),
            message: if ok {
                "当前运行中的量化模型与所选不同，可重启切换。".into()
            } else {
                format!("本地视觉 OCR 进程健康检查未通过：{status}")
            },
        });
    }
    let (md, req_model) = (expand_user_path(&s.service_hub.model_dir), model_id.clone());
    let hub_id = vp.model_hub_id;
    let probe = run_blocking_res("检查本地视觉 OCR 状态失败", move || {
        if resolve_llama_server_binary().is_none() {
            return Err("未检测到本机 llama-server 运行时。请先安装 MinerU 运行环境或执行 brew install llama.cpp。".to_string());
        }
        resolve_local_vlm_weights(vp, req_model.as_deref(), &md)
            .map(|w| w.active_model_id)
            .map_err(|_| format!("本地尚未下载 {hub_id} 权重（需要主模型与 mmproj-Q8_0 文件）。"))
    })
    .await;
    match probe {
        Ok(active_id) => Ok(LocalVlmStatus {
            provider_id: p.id,
            running: false,
            ready: false,
            can_start: true,
            active_model: Some(active_id),
            endpoint: None,
            message: "本地引擎尚未启动，可直接启动。".into(),
        }),
        Err(msg) => Ok(LocalVlmStatus {
            provider_id: p.id,
            running: false,
            ready: false,
            can_start: false,
            active_model: None,
            endpoint: None,
            message: msg,
        }),
    }
}

#[tauri::command]
pub async fn start_local_vlm(
    state: State<'_, AppState>,
    provider_id: String,
    model_id: Option<String>,
) -> Result<LocalVlmStatus, String> {
    let s = load_app_settings(&state).await?;
    let (p, _k, saved) = resolve_provider_and_key(&state, &s, &provider_id).await?;
    let vp =
        vlm_ocr_profile(&p.id).ok_or_else(|| format!("未注册本地视觉 OCR 引擎配置：{}", p.id))?;
    let base_ov = saved.as_ref().and_then(|o| o.base_url.as_deref());
    if LocalVlmRuntimeManager::external_endpoint_override(vp, base_ov).is_none() {
        let running = {
            let mut mgr = state.local_vlm.lock().await;
            mgr.set_network_policy(
                s.service_hub.offline_lock,
                state.http.subprocess_proxy_env(),
            );
            mgr.set_parallel_override(Some(s.service_hub.memory_budget.llama_parallel));
            mgr.is_running()
        };
        if !running {
            stop_idle_mineru_for_16gb(&state).await;
        }
    }
    let model_dir = expand_user_path(&s.service_hub.model_dir);
    let (endpoint, weights, _guard) = folio_core::ensure_local_vlm_ready(
        &state.local_vlm,
        vp,
        model_id.as_deref(),
        base_ov,
        &model_dir,
        &state.http,
        Duration::from_secs(90),
        CancellationToken::new(),
    )
    .await
    .map_err(to_err)?;
    Ok(LocalVlmStatus {
        provider_id: p.id,
        running: true,
        ready: true,
        can_start: true,
        active_model: Some(weights.active_model_id),
        endpoint: Some(endpoint),
        message: "本地引擎已启动并就绪。".into(),
    })
}

#[tauri::command]
pub async fn list_conversations(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<Vec<ConversationRecord>, String> {
    let db = state.db_handle().await?;
    db.list_conversations(book_id).await.map_err(to_err)
}
#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<MessageRecord>, String> {
    let db = state.db_handle().await?;
    db.list_messages(conversation_id).await.map_err(to_err)
}
#[tauri::command]
pub async fn delete_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<bool, String> {
    let db = state.db_handle().await?;
    db.delete_conversation(conversation_id)
        .await
        .map_err(to_err)
}

async fn resolve_reranker(st: &AppState, s: &AppSettings) -> Option<ResolvedGen> {
    let r = find_enabled_route(s, CapabilityId::Reranker)?;
    let pid = non_empty_owned(r.provider_id.as_deref())?;
    let (p, k, ov) = resolve_provider_and_key(st, s, &pid).await.map_err(|e| tracing::warn!(provider = %pid, error = %e, "加载 Reranker 供应商失败，回退至 RRF 顺序")).ok()?;
    let blocked = s.service_hub.offline_lock
        || st.http.is_offline_locked()
        || (p.requires_api_key && k.is_none());
    if p.kind == ProviderKind::Cloud && blocked {
        tracing::warn!(provider = %pid, "云端 Reranker 被离线锁拦截或缺少 API Key，回退至 RRF 顺序");
        return None;
    }
    let ms = &p.default_models;
    let fb = || {
        ms.iter()
            .find(|m| m.to_ascii_lowercase().contains("rerank"))
            .cloned()
    };
    let model = non_empty_owned(r.model_id.as_deref()).or_else(fb)?;
    Some(ResolvedGen(p, k, ov, model))
}
fn apply_rerank_and_renumber(
    cands: Vec<CitationCandidate>,
    items: &[RerankItem],
    top_n: usize,
) -> Vec<CitationCandidate> {
    let mut ranked = items.to_vec();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for it in ranked {
        if out.len() >= top_n {
            break;
        }
        if it.index < cands.len() && seen.insert(it.index) {
            let mut c = cands[it.index].clone();
            c.score = it.score;
            out.push(c);
        }
    }
    let mut res = if out.is_empty() { cands } else { out };
    res.truncate(top_n);
    res.iter_mut()
        .enumerate()
        .for_each(|(i, c)| c.ref_id = i as u32 + 1);
    res
}

fn is_english_locale(locale: &str) -> bool {
    locale.trim().to_ascii_lowercase().starts_with("en")
}

fn build_companion_system_prompt(locale: &str, citations: &[CitationCandidate]) -> String {
    if is_english_locale(locale) {
        if citations.is_empty() {
            return "You are an academic reading companion. Answer concisely and accurately; no relevant source passages were retrieved, so state that clearly.".into();
        }
        let body = citations
            .iter()
            .map(|c| format!("[{}] (p. {}) {}", c.ref_id, c.page_idx + 1, c.snippet))
            .collect::<Vec<_>>()
            .join("\n\n");
        return format!(
            "You are an academic reading companion. Answer strictly from the source passages below and cite them with [n] markers at the end of relevant sentences (never invent citation numbers):\n\n{body}"
        );
    }
    if citations.is_empty() {
        "你是学术阅读伴读助手。回答简明准确；当前未检索到相关原文片段，请明确说明。".into()
    } else {
        format!(
            "你是学术阅读伴读助手。仅依据下列原文片段回答，并在句末使用 [n] 标注对应引用编号（禁止编造编号）：\n\n{}",
            citations
                .iter()
                .map(|c| format!("[{}] (第 {} 页) {}", c.ref_id, c.page_idx + 1, c.snippet))
                .collect::<Vec<_>>()
                .join("\n\n")
        )
    }
}

fn build_companion_user_prompt(locale: &str, question: &str, selected: Option<&str>) -> String {
    selected.map_or_else(
        || question.to_string(),
        |x| {
            if is_english_locale(locale) {
                format!("Selected text:\n{x}\n\nQuestion: {question}")
            } else {
                format!("选中原文：\n{x}\n\n问题：{question}")
            }
        },
    )
}

fn register_companion_cancel(
    cancels: &Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
    request_id: Option<&str>,
) -> (Arc<CancellationToken>, Option<SlotGuard>) {
    let cancel = Arc::new(CancellationToken::new());
    let guard = request_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|rid| {
            let key = rid.to_string();
            let _ = lock_unpoison(cancels)
                .insert(key.clone(), Arc::clone(&cancel))
                .map(|prev| prev.cancel());
            SlotGuard::map_remove_if_same(Arc::clone(cancels), key, Arc::clone(&cancel))
        });
    (cancel, guard)
}

fn cancel_companion_by_id(
    cancels: &Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
    request_id: &str,
) -> bool {
    let tok = lock_unpoison(cancels).get(request_id.trim()).cloned();
    if let Some(t) = tok {
        t.cancel();
        true
    } else {
        false
    }
}

struct CompanionPersistCtx {
    citation_validation_enabled: bool,
    citations: Vec<CitationCandidate>,
    existing: Option<ConversationRecord>,
    conversation_id: String,
    book_id: Option<String>,
    pid: String,
    question: String,
    sel: Option<String>,
}

async fn finish_companion_reply_and_persist(
    db: &DbHandle,
    cancel: &CancellationToken,
    ctx: CompanionPersistCtx,
    resp: ChatResponse,
) -> Result<CompanionReply, String> {
    if cancel.is_cancelled() {
        return Err("FOLIO_CANCELLED".into());
    }
    let val = if ctx.citation_validation_enabled {
        let valid: HashSet<_> = ctx.citations.iter().map(|c| c.ref_id).collect();
        validate_citations(&resp.content, &valid)
    } else {
        CitationValidationResult {
            sanitized_text: resp.content.clone(),
            valid_refs: Vec::new(),
            invalid_refs: Vec::new(),
        }
    };
    let now = unix_now_ms();
    let short_q = || ctx.question.chars().take(40).collect();
    let (title, created_at) = ctx
        .existing
        .map_or_else(|| (short_q(), now), |p| (p.title, p.created_at));
    let conv = ConversationRecord {
        id: ctx.conversation_id.clone(),
        book_id: ctx.book_id,
        title,
        provider_id: Some(ctx.pid),
        model_id: Some(resp.model.clone()),
        created_at,
        updated_at: now,
    };
    // Re-check immediately before persisting so end-of-stream cancels leave 0 DB rows.
    if cancel.is_cancelled() {
        return Err("FOLIO_CANCELLED".into());
    }
    db.upsert_conversation(conv).await.map_err(to_err)?;
    let conversation_id = ctx.conversation_id;
    let mk = |role: &str, content, selected_text, reasoning_content, cites: &str, created_at| {
        MessageRecord {
            id: format!("msg_{}", new_uuid()),
            conversation_id: conversation_id.clone(),
            role: role.into(),
            content,
            selected_text,
            reasoning_content,
            citations_json: cites.into(),
            created_at,
        }
    };
    let um = mk("user", ctx.question, ctx.sel, None, "[]", now);
    db.insert_message(um)
        .await
        .map_err(ec("保存用户消息失败"))?;
    let cj = serde_json::to_string(&ctx.citations).unwrap_or_else(|_| "[]".into());
    let (content, reasoning_content) = (val.sanitized_text, resp.reasoning_content);
    let am = mk(
        "assistant",
        content.clone(),
        None,
        reasoning_content.clone(),
        &cj,
        now + 1,
    );
    let message_id = am.id.clone();
    db.insert_message(am)
        .await
        .map_err(ec("保存助手回复失败"))?;
    let (valid_refs, invalid_refs, model) = (val.valid_refs, val.invalid_refs, resp.model);
    Ok(CompanionReply {
        conversation_id,
        message_id,
        content,
        reasoning_content,
        citations: ctx.citations,
        valid_refs,
        invalid_refs,
        model,
    })
}

#[tauri::command]
pub fn cancel_companion(state: State<'_, AppState>, request_id: String) -> bool {
    cancel_companion_by_id(&state.companion_cancels, &request_id)
}

#[tauri::command]
pub async fn ask_companion(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    args: AskCompanionArgs,
) -> Result<CompanionReply, String> {
    let (cancel, _cancel_guard) =
        register_companion_cancel(&state.companion_cancels, args.request_id.as_deref());
    let db = state.db_handle().await?;
    let s = load_app_settings(&state).await?;
    let has_img = args.image_base64.as_deref().is_some_and(|x| !x.is_empty());
    let cap = if has_img {
        CapabilityId::VisionQa
    } else {
        CapabilityId::Chat
    };
    let route = effective_route_for(&s, cap);
    let exp = (args.provider_id, args.model_id);
    let tgt = resolve_gen(
        &state,
        &s,
        cap,
        route,
        exp,
        GenerationUse::Request(Some(&app)),
    )
    .await?;
    if cancel.is_cancelled() {
        return Err("FOLIO_CANCELLED".into());
    }
    let err = "尚未配置对话模型或密钥，请前往「设置 → 服务与模型」配置。";
    let ResolvedGen(profile, api_key, prov_ov, model_id) = tgt.ok_or(err)?;
    let pid = profile.id.clone();
    let provider_kind = profile.kind;
    let sel = args
        .selected_text
        .as_deref()
        .map(str::trim)
        .filter(|x| !x.is_empty());
    let top_k = 6usize;
    let q = match sel {
        Some(x) if args.question.chars().count() < 24 => {
            format!(
                "{} {}",
                args.question,
                x.chars().take(120).collect::<String>()
            )
        }
        _ => args.question.clone(),
    };
    let rr = resolve_reranker(&state, &s).await;
    let k = if rr.is_some() { 18 } else { top_k };
    let raw = hybrid_retrieve(&db, args.book_id.clone(), &q, k)
        .await
        .map_err(to_err)?;
    if cancel.is_cancelled() {
        return Err("FOLIO_CANCELLED".into());
    }
    let items = if let Some(ResolvedGen(rp, rk, rov, rm)) = rr.filter(|_| raw.len() > 1) {
        let rpid = rp.id.clone();
        let docs: Vec<_> = raw.iter().map(|c| c.snippet.clone()).collect();
        llm_gw(rp, rk, rov.as_ref()).rerank(&rm, &q, &docs, top_k, &state.http).await.unwrap_or_else(|e| { tracing::warn!(provider = %rpid, model = %rm, error = %e, "Reranker 重排失败，回退至 RRF 顺序"); Vec::new() })
    } else {
        Vec::new()
    };
    let citations = apply_rerank_and_renumber(raw, &items, top_k);
    let conversation_id = args
        .conversation_id
        .unwrap_or_else(|| format!("conv_{}", new_uuid()));
    let existing = db
        .get_conversation(conversation_id.clone())
        .await
        .map_err(to_err)?;
    let sys = build_companion_system_prompt(&s.locale, &citations);
    let mut msgs = vec![ChatMessage::text(ChatRole::System, sys)];
    if existing.is_some() {
        let h = db
            .list_messages(conversation_id.clone())
            .await
            .map_err(ec("读取会话历史消息失败"))?;
        for m in &h[h.len().saturating_sub(12)..] {
            let role = match m.role.as_str() {
                "assistant" => ChatRole::Assistant,
                "system" => ChatRole::System,
                _ => ChatRole::User,
            };
            msgs.push(ChatMessage::text(role, m.content.clone()));
        }
    }
    let prompt = build_companion_user_prompt(&s.locale, &args.question, sel);
    msgs.push(match (args.image_base64, args.image_media_type) {
        (Some(i), Some(mt)) if !i.is_empty() => ChatMessage::user_with_image(prompt, mt, i),
        _ => ChatMessage::text(ChatRole::User, prompt),
    });
    let mut req = ChatRequest::simple(model_id, msgs);
    let ov = eff_ov(&s, &pid, prov_ov.as_ref());
    req.thinking = args.thinking_mode.unwrap_or(ThinkingMode::Default);
    req.clear_thinking = ov.and_then(|o| o.clear_thinking_enabled);
    req.provider_pin = ov.and_then(|o| o.provider_pin.clone());
    req.reasoning_level = resolve_effective_reasoning_level(req.thinking, ov);
    if cancel.is_cancelled() {
        return Err("FOLIO_CANCELLED".into());
    }
    let (tx, mut rx) = mpsc::channel::<StreamEvent>(64);
    let (cid, fpid, request_id) = (conversation_id.clone(), pid.clone(), args.request_id);
    let fwd = tokio::spawn(async move {
        while let Some(evt) = rx.recv().await {
            let (kind, text, finish_reason) = match evt {
                StreamEvent::Delta { text } => ("delta", Some(text), None),
                StreamEvent::ReasoningDelta { text } => ("reasoning_delta", Some(text), None),
                StreamEvent::Done { finish_reason } => ("done", None, finish_reason),
                StreamEvent::Error { message } => (
                    "error",
                    Some(localize_model_runtime_error(&fpid, provider_kind, message)),
                    None,
                ),
            };
            let ev = CompanionStreamEventPayload {
                conversation_id: cid.clone(),
                request_id: request_id.clone(),
                kind: kind.into(),
                text,
                finish_reason,
            };
            let _ = app.emit("companion-stream", ev);
        }
    });
    let gw = llm_gw(profile, api_key, prov_ov.as_ref());
    let res = gw
        .stream_chat(req, &state.http, tx, (*cancel).clone())
        .await;
    let _ = fwd.await;
    if cancel.is_cancelled() || matches!(res, Err(LlmError::Canceled)) {
        return Err("FOLIO_CANCELLED".into());
    }
    let resp = res.map_err(|e| localize_model_runtime_error(&pid, provider_kind, e))?;
    finish_companion_reply_and_persist(
        &db,
        &cancel,
        CompanionPersistCtx {
            citation_validation_enabled: s.service_hub.citation_validation_enabled,
            citations,
            existing,
            conversation_id,
            book_id: args.book_id,
            pid,
            question: args.question,
            sel: sel.map(str::to_string),
        },
        resp,
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn translate_blocks(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    book_id: Option<String>,
    blocks: Vec<TranslateBlockInput>,
    source_lang: String,
    target_lang: String,
    glossary_hash: Option<String>,
    force: Option<bool>,
) -> Result<Vec<TranslateBlockResult>, String> {
    translate_blocks_inner(
        &state,
        book_id,
        blocks,
        source_lang,
        target_lang,
        glossary_hash,
        (Some(&app), force.unwrap_or(false)),
    )
    .await
}
pub(crate) async fn translate_blocks_inner(
    st: &AppState,
    book_id: Option<String>,
    blocks: Vec<TranslateBlockInput>,
    src: String,
    dst: String,
    glossary: Option<String>,
    (app, force): (Option<&tauri::AppHandle>, bool),
) -> Result<Vec<TranslateBlockResult>, String> {
    let db = st.db_handle().await?;
    let s = load_app_settings(st).await?;
    let eff = effective_route_for(&s, CapabilityId::Translation);
    let dst = if dst.trim().is_empty() {
        s.service_hub.translation_target_lang.clone()
    } else {
        dst
    };
    let (gl, sh, tok) = (
        glossary.as_deref().unwrap_or(""),
        s.service_hub.latex_shield_enabled,
        CancellationToken::new(),
    );
    let (bid, cap) = (book_id.as_deref(), CapabilityId::Translation);
    let exp_g = eff.is_some_and(|r| {
        r.enabled
            && r.target != RouteTargetKind::Disabled
            && r.provider_id.as_deref() == Some("google_translate")
    });
    let llm = if exp_g {
        None
    } else {
        let g = resolve_gen(st, &s, cap, eff, (None, None), GenerationUse::Request(app)).await?;
        Some(g.ok_or("未配置翻译模型，请前往「设置 → 服务与模型」设置。")?)
    };
    let is_g = exp_g
        || llm
            .as_ref()
            .is_some_and(|t| t.0.protocol == ProviderProtocol::GoogleTranslateFree);
    if is_g {
        let g_ov = s.service_hub.provider_overrides.get("google_translate");
        let base = llm.as_ref().map_or_else(
            || override_base_url(g_ov, GOOGLE_TRANSLATE_FREE_BASE_URL),
            |t| override_base_url(t.2.as_ref(), &t.0.base_url),
        );
        return translate_blocks_cached_with(
            &db,
            TranslationBackend::GoogleFree { base_url: base },
            &st.http,
            bid,
            &src,
            &dst,
            gl,
            sh,
            blocks,
            tok,
            force,
        )
        .await
        .map_err(to_err);
    }
    let ResolvedGen(p, k, ov, mid) = llm.unwrap();
    let pid = p.id.clone();
    let provider_kind = p.kind;
    let gw = wrap_override_gw(&s, &pid, p, k, ov.as_ref());
    translate_blocks_cached_with(
        &db,
        TranslationBackend::Llm {
            gateway: &gw,
            model_id: &mid,
        },
        &st.http,
        bid,
        &src,
        &dst,
        gl,
        sh,
        blocks,
        tok,
        force,
    )
    .await
    .map_err(|e| localize_model_runtime_error(&pid, provider_kind, e))
}

#[tauri::command]
pub async fn list_excerpts(
    state: State<'_, AppState>,
    book_id: Option<String>,
) -> Result<Vec<ExcerptRecord>, String> {
    let db = state.db_handle().await?;
    db.list_excerpts(book_id).await.map_err(to_err)
}
#[tauri::command]
pub async fn save_excerpt(
    state: State<'_, AppState>,
    mut excerpt: ExcerptRecord,
) -> Result<ExcerptRecord, String> {
    validate_doc_id(&excerpt.book_id).map_err(to_err)?;
    let now = unix_now_ms();
    if excerpt.id.is_empty() {
        excerpt.id = format!("exc_{}", new_uuid());
        excerpt.created_at = now;
    }
    excerpt.updated_at = now;
    let db = state.db_handle().await?;
    db.upsert_excerpt(excerpt.clone()).await.map_err(to_err)?;
    Ok(excerpt)
}
#[tauri::command]
pub async fn delete_excerpt(
    state: State<'_, AppState>,
    excerpt_id: String,
) -> Result<bool, String> {
    let db = state.db_handle().await?;
    db.delete_excerpt(excerpt_id).await.map_err(to_err)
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
    st: &AppState,
    book_id: Option<String>,
    output_path: &str,
) -> Result<usize, String> {
    let t = output_path.trim();
    ensure(!t.is_empty() && !t.contains('\0'), "导出文件路径无效。")?;
    let path = PathBuf::from(t);
    ensure(
        path.is_absolute() && path.file_name().is_some(),
        "导出路径必须是完整的本地文件路径。",
    )?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("导出路径缺少有效的父目录。")?;
    let parent = parent.to_path_buf();
    let db = st.db_handle().await?;
    let items = db.list_excerpts(book_id).await.map_err(to_err)?;
    let cnt = items.len();
    let mut md = String::from("# Folio 摘录导出\n\n");
    for e in &items {
        let q = e.quote_text.trim().replace('\n', "\n> ");
        md.push_str(&format!("## 第 {} 页\n\n> {q}\n\n", e.page_idx + 1));
        if !e.note_text.trim().is_empty() {
            md.push_str(&format!("{}\n\n", e.note_text.trim()));
        }
        md.push_str("---\n\n");
    }
    run_blocking_res(
        "写入摘录文件任务失败",
        move || -> Result<(), String> {
            use std::{fs, io::Write};
            ensure(parent.is_dir(), "导出目标的父目录不存在。")?;
            if let Ok(m) = fs::symlink_metadata(&path) {
                ensure(
                    !m.file_type().is_symlink(),
                    "出于安全限制，拒绝覆盖符号链接目标。",
                )?;
                ensure(!m.is_dir(), "导出目标路径是目录而非文件。")?;
            }
            let tmp = parent.join(format!(".folio_excerpts_{}.tmp", new_uuid()));
            let write = || -> std::io::Result<()> {
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)?;
                f.write_all(md.as_bytes())?;
                f.sync_all()?;
                fs::rename(&tmp, &path)
            };
            write().map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("写入摘录文件失败：{e}")
            })
        },
    )
    .await?;
    Ok(cnt)
}

#[tauri::command]
pub async fn list_dictionaries(
    state: State<'_, AppState>,
) -> Result<Vec<DictionaryRecord>, String> {
    let db = state.db_handle().await?;
    db.list_dictionaries().await.map_err(to_err)
}
#[tauri::command]
pub async fn add_dictionary(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<DictionaryRecord, String> {
    let db = state.db_handle().await?;
    let p = PathBuf::from(&file_path);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    ensure(
        ext.eq_ignore_ascii_case("mdx"),
        "仅支持 .mdx 格式离线词典文件。",
    )?;
    let dict = run_blocking_res("加载词典任务失败", move || {
        ensure(p.is_file(), "未找到指定的 .mdx 词典文件。")?;
        MdxDictionary::open(&p).map(Arc::new).map_err(to_err)
    })
    .await?;
    let rec = DictionaryRecord {
        id: format!("dict_{}", new_uuid()),
        name: dict.title().into(),
        file_path: file_path.clone(),
        format_version: dict.format_version().into(),
        entry_count: dict.entry_count(),
        enabled: true,
        priority: 0,
        added_at: unix_now_ms(),
    };
    let rec = db.upsert_dictionary(rec).await.map_err(to_err)?;
    lock_unpoison(&state.dict_cache).insert(file_path, dict);
    Ok(rec)
}
#[tauri::command]
pub async fn remove_dictionary(
    state: State<'_, AppState>,
    dict_id: String,
) -> Result<bool, String> {
    let db = state.db_handle().await?;
    if let Ok(ds) = db.list_dictionaries().await {
        if let Some(t) = ds.into_iter().find(|d| d.id == dict_id) {
            lock_unpoison(&state.dict_cache).remove(&t.file_path);
        }
    }
    db.delete_dictionary(dict_id).await.map_err(to_err)
}
#[tauri::command]
pub async fn lookup_word(
    state: State<'_, AppState>,
    word: String,
) -> Result<Option<DictLookupHit>, String> {
    lookup_word_inner(&state, &word).await
}
pub async fn lookup_word_inner(st: &AppState, word: &str) -> Result<Option<DictLookupHit>, String> {
    let db = st.db_handle().await?;
    let ds = db.list_dictionaries().await.map_err(to_err)?;
    let dicts: Vec<_> = ds.into_iter().filter(|d| d.enabled).collect();
    if dicts.is_empty() {
        return Ok(None);
    }
    let (cache, q) = (Arc::clone(&st.dict_cache), word.to_string());
    run_blocking("查词任务失败", move || {
        for d in dicts {
            let hit = lock_unpoison(&cache).get(&d.file_path).cloned();
            let loaded = if let Some(o) = hit { o } else {
                match MdxDictionary::open(Path::new(&d.file_path)) {
                    Ok(dict) => { let o = Arc::new(dict); lock_unpoison(&cache).insert(d.file_path.clone(), Arc::clone(&o)); o }
                    Err(e) => { tracing::warn!(dict_id = %d.id, dict_name = %d.name, path = %d.file_path, error = %e, "词典文件缺失或损坏，跳过并继续查询后续已启用词典"); continue; }
                }
            };
            match loaded.lookup(&q) {
                Ok(Some(e)) => return Some(DictLookupHit { word: e.word, resolved_word: e.resolved_word, dict_name: d.name, html: e.html }),
                Ok(None) => {}
                Err(e) => { tracing::warn!(dict_id = %d.id, dict_name = %d.name, path = %d.file_path, error = %e, "词典查询失败，跳过并继续查询后续已启用词典"); lock_unpoison(&cache).remove(&d.file_path); }
            }
        }
        None
    }).await
}

#[tauri::command]
pub async fn export_backup(
    state: State<'_, AppState>,
    output_path: String,
) -> Result<BackupManifest, String> {
    export_backup_inner(&state, Path::new(&output_path)).await
}
pub async fn export_backup_inner(st: &AppState, out: &Path) -> Result<BackupManifest, String> {
    let _library = st.library_ops.write().await;
    let (db_p, lib, o) = (
        st.data_dir.join("folio.db"),
        st.asset_root.clone(),
        out.to_path_buf(),
    );
    run_blocking_res("备份导出任务失败", move || {
        export_library_backup(&db_p, &lib, &o)
    })
    .await
}

fn remove_sqlite_sidecars(db_path: &Path) -> std::io::Result<()> {
    if let (Some(n), Some(p)) = (
        db_path.file_name().and_then(|x| x.to_str()),
        db_path.parent(),
    ) {
        for s in ["-wal", "-shm"] {
            match std::fs::remove_file(p.join(format!("{n}{s}"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => (),
            }
        }
    }
    Ok(())
}
fn swap_path_atomic(
    stg: &Path,
    dst: &Path,
    bak: &Path,
    is_dir: bool,
) -> Result<(), std::io::Error> {
    if is_dir && !stg.exists() {
        std::fs::create_dir_all(stg)?;
    }
    if bak.exists() {
        let _ = if is_dir {
            std::fs::remove_dir_all(bak)
        } else {
            std::fs::remove_file(bak)
        };
    }
    let moved = dst.exists();
    if moved {
        std::fs::rename(dst, bak)?;
    }
    std::fs::rename(stg, dst).inspect_err(|_| {
        if moved && bak.exists() {
            let _ = std::fs::rename(bak, dst);
        }
    })
}
struct RestorePaths {
    db: PathBuf,
    pre_db: PathBuf,
    pre_lib: PathBuf,
    stage: PathBuf,
    stg_db: PathBuf,
    stg_lib: PathBuf,
}
const RESTORE_PENDING: &str = ".restore_pending";

pub(crate) fn recover_interrupted_restore(data_dir: &Path) -> std::io::Result<()> {
    let pending = data_dir.join(RESTORE_PENDING);
    if !pending.is_file() {
        return Ok(());
    }
    let (db, previous_db, previous_library) = (
        data_dir.join("folio.db"),
        data_dir.join("folio.db.pre_restore"),
        data_dir.join(".library.pre_restore"),
    );
    if previous_library.is_dir() {
        let discarded = data_dir.join(".library.failed_restore");
        swap_path_atomic(
            &previous_library,
            &data_dir.join("library"),
            &discarded,
            true,
        )?;
        let _ = std::fs::remove_dir_all(discarded);
    }
    if previous_db.is_file() {
        remove_sqlite_sidecars(&db)?;
        std::fs::rename(previous_db, db)?;
    }
    let sync = std::fs::File::open(data_dir)?;
    sync.sync_all()?;
    std::fs::remove_file(pending)?;
    sync.sync_all()
}

async fn remap_staged_books(
    st: &AppState,
    rp: &RestorePaths,
) -> Result<HashMap<String, PathBuf>, String> {
    let staged = DbHandle::open(&rp.stg_db).map_err(ec("打开备份数据库失败"))?;
    let result = async {
        let mut paths = HashMap::new();
        let mut changes = Vec::new();
        for b in staged.list_books().await.map_err(to_err)? {
            let ext = b.file_format.trim().to_ascii_lowercase();
            validate_doc_id(&b.id).map_err(to_err)?;
            ensure(is_supported_import_ext(&ext), "备份包含未知文档格式。")?;
            let rel = PathBuf::from(&b.id).join(format!("source.{ext}"));
            let old = PathBuf::from(&b.file_path);
            let path = if rp.stg_lib.join(&rel).is_file() {
                st.asset_root.join(rel)
            } else {
                ensure(
                    old.is_file() && !old.starts_with(&st.asset_root),
                    format!("备份缺少文档原文（{}）。", b.id),
                )?;
                old
            };
            let value = path.to_string_lossy().into_owned();
            if value != b.file_path {
                changes.push((value, b.id.clone()));
            }
            paths.insert(b.id, path);
        }
        staged
            .call(move |conn| {
                let tx = conn.transaction()?;
                {
                    let mut update =
                        tx.prepare_cached("UPDATE books SET file_path = ?1 WHERE id = ?2")?;
                    for change in changes {
                        update.execute(change)?;
                    }
                }
                tx.commit()?;
                Ok(())
            })
            .await
            .map_err(to_err)?;
        Ok(paths)
    }
    .await;
    staged.close().await;
    result
}

async fn rollback_restore(
    st: &AppState,
    dbg: &mut Option<DbHandle>,
    reopened: Option<DbHandle>,
    p: &RestorePaths,
    prev_paths: HashMap<String, PathBuf>,
) -> Result<(), String> {
    if let Some(h) = reopened {
        h.close().await;
    }
    let data_dir = st.data_dir.clone();
    run_blocking_res("恢复原资源库失败", move || {
        recover_interrupted_restore(&data_dir)
    })
    .await?;
    let old = DbHandle::open(&p.db).map_err(ec("重新打开原数据库失败"))?;
    st.secrets.replace_db(old.clone()).await;
    *dbg = Some(old.clone());
    *lock_unpoison(&st.book_paths) = prev_paths;
    let cfg = lock_unpoison(&st.mcp_config).clone();
    let _ = apply_mcp_config(st, old, cfg, false).await;
    let _ = std::fs::remove_dir_all(&p.stage);
    Ok(())
}
#[tauri::command]
pub async fn restore_backup(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    zip_path: String,
) -> Result<BackupManifest, String> {
    let result = restore_backup_inner(&state, Path::new(&zip_path)).await;
    tauri::async_runtime::spawn(
        async move { crate::parse_worker::refresh_library_runtime(&app).await },
    );
    result
}
pub async fn restore_backup_inner(
    st: &AppState,
    zip_path: &Path,
) -> Result<BackupManifest, String> {
    restore_backup_with_hook(st, zip_path, |_| Box::pin(async {})).await
}
async fn restore_backup_with_hook<F>(
    st: &AppState,
    zip_path: &Path,
    after_reopen: F,
) -> Result<BackupManifest, String>
where
    F: FnOnce(&DbHandle) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>,
{
    let stage = st.data_dir.join(format!(".restore_stage_{}", new_uuid()));
    let rp = RestorePaths {
        db: st.data_dir.join("folio.db"),
        pre_db: st.data_dir.join("folio.db.pre_restore"),
        pre_lib: st.data_dir.join(".library.pre_restore"),
        stg_db: stage.join("folio.db"),
        stg_lib: stage.join("library"),
        stage,
    };
    let (zb, se) = (zip_path.to_path_buf(), rp.stage.clone());
    let stg_err = rp.stage.clone();
    let manifest = run_blocking_res("备份解压任务失败", move || {
        restore_library_backup_staged(&zb, &se)
    })
    .await
    .inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&stg_err);
    })?;
    let next_paths = remap_staged_books(st, &rp).await.inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&rp.stage);
    })?;
    st.scheduler.cancel_ocr_jobs();
    let _library = st.library_ops.write().await;
    st.scheduler.cancel_ocr_jobs();
    let pending = st.data_dir.join(RESTORE_PENDING);
    ensure(
        !pending.exists(),
        "上次备份恢复尚未收尾，请重启 Folio 完成回滚。",
    )?;
    if rp.pre_db.is_file() {
        std::fs::remove_file(&rp.pre_db).map_err(ec("清理旧恢复快照失败"))?;
    }
    if rp.pre_lib.is_dir() {
        std::fs::remove_dir_all(&rp.pre_lib).map_err(ec("清理旧资源库快照失败"))?;
    }
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&pending)
        .and_then(|f| f.sync_all())
        .map_err(ec("记录恢复事务失败"))?;
    let restore_dir = std::fs::File::open(&st.data_dir).map_err(ec("打开资源库目录失败"))?;
    restore_dir.sync_all().map_err(ec("记录恢复事务失败"))?;
    let (prev_off, prev_proxy) = (st.http.is_offline_locked(), st.http.proxy_config());
    if let Some(mcp) = st.mcp_server.lock().await.take() {
        mcp.stop().await;
    }
    let prev_paths = std::mem::take(&mut *lock_unpoison(&st.book_paths));
    if let Err(e) = st.pdf_backend.close_all_documents() {
        tracing::warn!(error = %e, "恢复备份前关闭全部 PDF 句柄返回警告");
    }
    *lock_unpoison(&st.source_bytes) = None;
    lock_unpoison(&st.dict_cache).clear();
    st.tile_cache.clear();
    let mut dbg = st.db.write().await;
    if let Some(old) = dbg.take() {
        old.close().await;
        drop(old);
    }
    let (d1, p1, s1) = (rp.db.clone(), rp.pre_db.clone(), rp.stg_db.clone());
    let swap_db = run_blocking_res("数据库替换任务失败", move || {
        match std::fs::metadata(d1.with_file_name("folio.db-wal")) {
            Ok(meta) if meta.is_file() && meta.len() == 0 => (),
            Ok(_) => {
                return Err(std::io::Error::other(
                    "原数据库仍有 WAL 数据，请关闭其他读取连接后重试。",
                ))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            Err(err) => return Err(err),
        }
        remove_sqlite_sidecars(&d1)?;
        swap_path_atomic(&s1, &d1, &p1, false)
    })
    .await;
    if let Err(e) = swap_db {
        rollback_restore(st, &mut dbg, None, &rp, prev_paths).await?;
        return Err(format!("替换数据库失败：{e}"));
    }
    let reopened = match DbHandle::open(&rp.db) {
        Ok(h) => h,
        Err(e) => {
            rollback_restore(st, &mut dbg, None, &rp, prev_paths).await?;
            return Err(format!("打开恢复后的数据库失败，已回滚：{e}"));
        }
    };
    after_reopen(&reopened).await;
    let (sl, al, pl) = (
        rp.stg_lib.clone(),
        st.asset_root.clone(),
        rp.pre_lib.clone(),
    );
    if let Err(e) = run_blocking_res("资源库目录切换任务失败", move || {
        swap_path_atomic(&sl, &al, &pl, true)
    })
    .await
    {
        rollback_restore(st, &mut dbg, Some(reopened), &rp, prev_paths).await?;
        return Err(format!("恢复资源库文件失败，已回滚：{e}"));
    }
    if let Err(e) = restore_dir
        .sync_all()
        .and_then(|()| std::fs::remove_file(&pending))
    {
        rollback_restore(st, &mut dbg, Some(reopened), &rp, prev_paths).await?;
        return Err(format!("提交恢复事务失败：{e}"));
    }
    *lock_unpoison(&st.book_paths) = next_paths;
    let (pb, pl, sc) = (rp.pre_db, rp.pre_lib, rp.stage);
    let durable_commit = restore_dir
        .sync_all()
        .inspect_err(|e| {
            tracing::warn!(error = %e, "同步恢复提交失败，保留旧资源库快照");
        })
        .is_ok();
    let _ = tokio::task::spawn_blocking(move || {
        if durable_commit {
            let _ = std::fs::remove_file(&pb);
            let _ = std::fs::remove_dir_all(&pl);
        }
        let _ = std::fs::remove_dir_all(&sc);
    })
    .await;
    let restored: Option<AppSettings> =
        match read_json_setting::<serde_json::Value>(&reopened, SETTINGS_DB_KEY).await {
            Some(mut val) => {
                let scrubbed = scrub_legacy_postprocess_json(&mut val);
                match serde_json::from_value::<AppSettings>(val) {
                    Ok(s) => {
                        if scrubbed {
                            if let Ok(json) = serde_json::to_string(&s) {
                                if let Err(err) =
                                    reopened.set_setting(SETTINGS_DB_KEY.into(), json).await
                                {
                                    tracing::warn!(
                                        error = %err,
                                        "恢复备份后回写已清洗的旧版设置失败"
                                    );
                                }
                            }
                        }
                        Some(s)
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "恢复备份后的设置 JSON 解析失败，回退为默认运行时策略"
                        );
                        None
                    }
                }
            }
            None => None,
        };
    if let Some(ref s) = restored {
        st.http.set_offline_lock(s.service_hub.offline_lock);
        if s.service_hub.offline_lock {
            st.cancel_mineru_install();
            st.cancel_all_downloads();
        }
    }
    st.secrets.replace_db(reopened.clone()).await;
    *dbg = Some(reopened.clone());
    drop(dbg);
    st.invalidate_settings_cache().await;
    let d_proxy = ProxyConfig::default();
    let proxy = restored.as_ref().map_or(&d_proxy, |s| &s.proxy);
    let _ = reload_http_proxy_from_settings(st, proxy, true).await;
    if let Some(s) = restored.as_ref() {
        apply_runtime_settings(st, s).await;
    }
    let lock_chg = restored
        .as_ref()
        .is_some_and(|s| s.service_hub.offline_lock != prev_off);
    if *proxy != prev_proxy || lock_chg {
        restart_running_mineru_if_active(st).await;
    }
    match read_json_setting::<McpServerConfig>(&reopened, MCP_CONFIG_DB_KEY).await {
        Some(cfg) if is_loopback_bind_addr(&cfg.bind_addr) => {
            if let Err(e) = apply_mcp_config(st, reopened, cfg, false).await {
                tracing::warn!(error = %e, "恢复备份后重启本机只读 MCP 监听失败");
            }
        }
        _ => *lock_unpoison(&st.mcp_config) = McpServerConfig::default(),
    }
    Ok(manifest)
}
pub(crate) async fn apply_mcp_config(
    st: &AppState,
    db: DbHandle,
    cfg: McpServerConfig,
    persist: bool,
) -> Result<McpServerConfig, String> {
    let enf = McpServerConfig {
        read_only: true,
        ..cfg
    };
    let mut server = st.mcp_server.lock().await;
    let reuse = server.is_some() && enf == *lock_unpoison(&st.mcp_config);
    let next = if enf.enabled && !reuse {
        Some(
            start_mcp_http_server(db.clone(), enf.clone())
                .await
                .map_err(ec("启动本机只读 MCP 监听失败"))?,
        )
    } else {
        None
    };
    if persist {
        let json = serde_json::to_string(&enf).map_err(to_err)?;
        if let Err(e) = db.set_setting(MCP_CONFIG_DB_KEY.into(), json).await {
            if let Some(handle) = next {
                handle.stop().await;
            }
            return Err(to_err(e));
        }
    }
    if !reuse {
        if let Some(old) = std::mem::replace(&mut *server, next) {
            old.stop().await;
        }
    }
    *lock_unpoison(&st.mcp_config) = enf.clone();
    Ok(enf)
}
#[tauri::command]
pub fn get_mcp_config(state: State<'_, AppState>) -> Result<McpServerConfig, String> {
    Ok(lock_unpoison(&state.mcp_config).clone())
}
#[tauri::command]
pub async fn set_mcp_config(
    state: State<'_, AppState>,
    config: McpServerConfig,
) -> Result<McpServerConfig, String> {
    ensure(
        is_loopback_bind_addr(&config.bind_addr),
        "MCP 服务仅允许绑定回环地址 127.0.0.1。",
    )?;
    let _library = state.library_ops.read().await;
    let db = state.db_handle().await?;
    apply_mcp_config(&state, db, config, true).await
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
    }

    #[test]
    fn generation_runtime_errors_follow_provider_kind() {
        let network = "HTTP 请求失败: 请求失败: error sending request for url (http://127.0.0.1:8088/v1/chat/completions)";
        let local = localize_model_runtime_error("fixture", ProviderKind::Local, network);
        assert!(
            local.contains("本地模型服务 fixture 未启动或不可达"),
            "{local}"
        );
        assert!(!local.contains("127.0.0.1:8088"), "{local}");
        let cloud = localize_model_runtime_error("fixture", ProviderKind::Cloud, network);
        assert!(
            cloud.contains("云端供应商 fixture") && cloud.contains("代理"),
            "{cloud}"
        );
        assert!(!cloud.contains("本地模型"), "{cloud}");
        let api_error = "服务端错误 (401): invalid API key";
        assert_eq!(
            localize_model_runtime_error("fixture", ProviderKind::Cloud, api_error),
            api_error
        );
    }

    #[test]
    fn generation_cloud_consent_names_provider_and_request_content() {
        for (cap, content) in [
            (CapabilityId::Chat, "问题、近期对话和相关原文"),
            (CapabilityId::VisionQa, "问题、截图、近期对话和相关原文"),
            (CapabilityId::Translation, "待译文字"),
        ] {
            let message = cloud_fallback_message(cap, "Fixture Cloud");
            assert!(
                message.contains("Fixture Cloud") && message.contains(content),
                "{cap:?}: {message}"
            );
        }
    }

    #[tokio::test]
    async fn generation_cloud_consent_reports_cancel() {
        let http = HttpClient::new(Arc::new(false.into())).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(false).unwrap();
        assert_eq!(
            await_cloud_fallback_consent(rx, &http).await,
            Err("FOLIO_CANCELLED")
        );

        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(true).unwrap();
        assert_eq!(await_cloud_fallback_consent(rx, &http).await, Ok(()));
    }

    #[tokio::test]
    async fn generation_cloud_consent_checks_live_offline_lock() {
        let http = HttpClient::new(Arc::new(false.into())).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (result, ()) = tokio::join!(biased; await_cloud_fallback_consent(rx, &http), async {
            tx.send(true).unwrap();
            http.set_offline_lock(true);
        });
        assert_eq!(result, Err("严格离线锁已开启，已阻止本次云端请求。"));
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
        ) -> Result<folio_core::PdfPageInfo, folio_core::PdfNativeError> {
            let _ = page_doc;
            Ok(folio_core::PdfPageInfo {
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
            h.stop().await;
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
        db.replace_book_blocks_batch(
            book.id.clone(),
            vec![(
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
            )],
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
        db.replace_book_blocks_batch(
            rec.id.clone(),
            vec![(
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
            )],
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
    async fn generation_request_discovers_local_first_and_never_implicitly_uses_cloud() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let root = std::env::temp_dir().join(format!("folio_route_{}", new_uuid()));
        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        state
            .secrets
            .set_key("deepseek", "fixture-key")
            .await
            .unwrap();
        let server = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = server.local_addr().unwrap();
        let reply = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut request = [0; 1024];
            let n = socket.read(&mut request).await.unwrap();
            assert!(request[..n].starts_with(b"GET /v1/models "));
            let body = r#"{"data":[{"id":"fixture-local-chat"}]}"#;
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let mut settings = default_app_settings();
        settings.service_hub.offline_lock = false;
        settings.service_hub.provider_overrides.insert(
            "omlx".into(),
            ProviderOverride {
                base_url: Some(format!("http://{address}/v1")),
                ..Default::default()
            },
        );
        let resolve = async |s: &AppSettings| {
            resolve_gen(
                &state,
                s,
                CapabilityId::Chat,
                find_route(s, CapabilityId::Chat),
                (None, None),
                GenerationUse::Request(None),
            )
            .await
        };
        let ResolvedGen(provider, _, _, model) = resolve(&settings).await.unwrap().unwrap();
        assert_eq!(
            (provider.id.as_str(), model.as_str()),
            ("omlx", "fixture-local-chat")
        );
        reply.await.unwrap();

        let unavailable = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let no_reply = format!("http://{}/v1", unavailable.local_addr().unwrap());
        for id in ["omlx", "ollama", "llama_cpp", "mlx_lm", "custom_local"] {
            settings.service_hub.provider_overrides.insert(
                id.into(),
                ProviderOverride {
                    base_url: Some(no_reply.clone()),
                    ..Default::default()
                },
            );
        }
        assert!(resolve(&settings).await.unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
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
            (None, false),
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
    fn native_flash_fast_path_splits_tight_leading_paragraphs_indents_lists_and_cjk() {
        // Mirrors born-digital tight-leading layout (0.00 intra-para gap, 1.0x inter-para gap).
        let mk = |text: &str, x0: f32, y0: f32, x1: f32, y1: f32| NativeLineRect {
            text: text.into(),
            bbox: NormalizedRect::new(x0, y0, x1, y1).unwrap(),
        };
        let tight_pdf = vec![
            mk("Sample PDF", 0.311, 0.061, 0.690, 0.116),
            mk("Created for testing PDFObject", 0.293, 0.134, 0.707, 0.161),
            mk(
                "This PDF is three pages long. Three long pages. Or optimis-",
                0.059,
                0.180,
                0.941,
                0.204,
            ),
            mk("tic short pages.", 0.059, 0.204, 0.328, 0.228),
            mk(
                "I digress. Here is some Latin text filling the first full line.",
                0.059,
                0.246,
                0.941,
                0.264,
            ),
            mk(
                "Curabitur sodales ligula in libero.",
                0.059,
                0.264,
                0.733,
                0.282,
            ),
            mk(
                "Sed dignissim lacinia nunc. Curabitur tortor. Pellentesque nibh.",
                0.059,
                0.300,
                0.941,
                0.319,
            ),
            mk("Aenean quam.", 0.059, 0.319, 0.250, 0.337),
            mk("1", 0.495, 0.937, 0.505, 0.955),
        ];
        let doc = build_native_flash_document("bk_tight", 0, "ovis_ocr3", &tight_pdf).unwrap();
        let texts: Vec<&str> = doc.pages[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(
            texts,
            vec![
                "Sample PDF",
                "Created for testing PDFObject",
                "This PDF is three pages long. Three long pages. Or optimistic short pages.",
                "I digress. Here is some Latin text filling the first full line. Curabitur sodales ligula in libero.",
                "Sed dignissim lacinia nunc. Curabitur tortor. Pellentesque nibh. Aenean quam.",
                "1",
            ]
        );

        // First-line indent splits new paragraphs even with tight gap; continuation joins cleanly.
        let indented = vec![
            mk(
                "First indented paragraph opens here cleanly.",
                0.10,
                0.10,
                0.90,
                0.12,
            ),
            mk(
                "continues flush left on the second line without break.",
                0.06,
                0.124,
                0.90,
                0.144,
            ),
            mk(
                "finishes the first paragraph on line three.",
                0.06,
                0.148,
                0.55,
                0.168,
            ),
            mk(
                "Second indented paragraph starts right away.",
                0.10,
                0.172,
                0.90,
                0.192,
            ),
            mk(
                "wraps flush left on its second line.",
                0.06,
                0.196,
                0.60,
                0.216,
            ),
        ];
        let ind_doc = build_native_flash_document("bk_indent", 0, "ovis_ocr3", &indented).unwrap();
        assert_eq!(ind_doc.pages[0].blocks.len(), 2);
        assert!(ind_doc.pages[0].blocks[0].text.contains("line three."));
        assert!(ind_doc.pages[0].blocks[1]
            .text
            .starts_with("Second indented"));

        // CJK wrapped lines join without spurious ASCII spaces; short sentence-ending list items split.
        let cjk = vec![
            mk(
                "在离线研读场景中，文档解析器需要同时处理中文标点与英文术语以及排版结构。",
                0.08,
                0.10,
                0.92,
                0.115,
            ),
            mk(
                "版面模型会输出归一化坐标并接入全文索引服务。",
                0.08,
                0.122,
                0.62,
                0.137,
            ),
            mk(
                "预览档（flash）：快速提取原生文本层与表格框架。",
                0.11,
                0.160,
                0.58,
                0.175,
            ),
            mk(
                "基础档（basic）：依次执行版面检测、文字识别与公式识别。",
                0.11,
                0.181,
                0.66,
                0.196,
            ),
            mk(
                "标准档（standard）：在局部不确定区域引入视觉语言模型校验。",
                0.11,
                0.202,
                0.63,
                0.217,
            ),
        ];
        let cjk_doc = build_native_flash_document("bk_cjk", 0, "ovis_ocr3", &cjk).unwrap();
        let cjk_texts: Vec<&str> = cjk_doc.pages[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(cjk_texts.len(), 4, "got: {cjk_texts:?}");
        assert!(cjk_texts[0].contains("排版结构。版面模型"));
        assert!(cjk_texts[1].starts_with("预览档"));
        assert!(cjk_texts[2].starts_with("基础档"));
        assert!(cjk_texts[3].starts_with("标准档"));

        // Double-spaced prose keeps intra-paragraph lines together and splits on short sentence end.
        let dbl = vec![
            mk(
                "First double spaced line continues right across the full width",
                0.08,
                0.10,
                0.90,
                0.12,
            ),
            mk(
                "second double spaced line also fills the full column width now",
                0.08,
                0.14,
                0.90,
                0.16,
            ),
            mk(
                "third line ends the paragraph early.",
                0.08,
                0.18,
                0.45,
                0.20,
            ),
            mk(
                "New paragraph starts cleanly after the short closing sentence.",
                0.08,
                0.22,
                0.90,
                0.24,
            ),
        ];
        let dbl_doc = build_native_flash_document("bk_dbl", 0, "ovis_ocr3", &dbl).unwrap();
        assert_eq!(dbl_doc.pages[0].blocks.len(), 2);
        assert!(dbl_doc.pages[0].blocks[0].text.contains("early."));
        assert!(dbl_doc.pages[0].blocks[1].text.starts_with("New paragraph"));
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

    #[test]
    fn native_flash_fast_path_splits_short_sentence_end_on_wide_margin_and_right_col() {
        // Single-column wide margin (x0 = 0.15, outside fixed 0.08 anchor's [0.0, 0.12] window).
        let wide_margin = vec![
            NativeLineRect {
                text: "First paragraph opening line runs across most of the wide margin column."
                    .into(),
                bbox: NormalizedRect::new(0.15, 0.10, 0.88, 0.13).unwrap(),
            },
            NativeLineRect {
                text: "Ends short here.".into(),
                bbox: NormalizedRect::new(0.15, 0.14, 0.40, 0.17).unwrap(),
            },
            NativeLineRect {
                text: "Second paragraph must start in a separate block after the short ending."
                    .into(),
                bbox: NormalizedRect::new(0.15, 0.18, 0.88, 0.21).unwrap(),
            },
        ];
        let single_doc = build_native_flash_document("bk_wide", 0, "ovis_ocr3", &wide_margin)
            .expect("wide margin single-column page must parse");
        let single_blocks = &single_doc.pages[0].blocks;
        assert_eq!(
            single_blocks.len(),
            2,
            "expected short sentence end at x0=0.15 to split paragraphs, got: {single_blocks:?}"
        );
        assert!(single_blocks[0].text.contains("Ends short here."));
        assert!(single_blocks[1].text.starts_with("Second paragraph"));

        // Two-column page with right column starting at x0 = 0.48 (outside fixed 0.55 anchor's [0.49, 0.59] window).
        let two_col_48 = vec![
            NativeLineRect {
                text: "Left column first line fills left column.".into(),
                bbox: NormalizedRect::new(0.06, 0.10, 0.44, 0.13).unwrap(),
            },
            NativeLineRect {
                text: "Left column second line continues text.".into(),
                bbox: NormalizedRect::new(0.06, 0.14, 0.44, 0.17).unwrap(),
            },
            NativeLineRect {
                text: "Left column third line completes band.".into(),
                bbox: NormalizedRect::new(0.06, 0.18, 0.44, 0.21).unwrap(),
            },
            NativeLineRect {
                text: "Right column line spans full column width.".into(),
                bbox: NormalizedRect::new(0.48, 0.10, 0.94, 0.13).unwrap(),
            },
            NativeLineRect {
                text: "Right ends short.".into(),
                bbox: NormalizedRect::new(0.48, 0.14, 0.68, 0.17).unwrap(),
            },
            NativeLineRect {
                text: "Next right paragraph begins right here.".into(),
                bbox: NormalizedRect::new(0.48, 0.18, 0.94, 0.21).unwrap(),
            },
        ];
        let two_col_doc = build_native_flash_document("bk_col48", 0, "ovis_ocr3", &two_col_48)
            .expect("two-column page with right x0=0.48 must parse");
        let two_col_blocks = &two_col_doc.pages[0].blocks;
        assert_eq!(
            two_col_blocks.len(),
            3,
            "expected right column short sentence end at x0=0.48 to split paragraphs, got: {two_col_blocks:?}"
        );
        assert!(two_col_blocks[1].text.contains("Right ends short."));
        assert!(two_col_blocks[2].text.starts_with("Next right paragraph"));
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

        let has_runtime = resolve_llama_server_binary().is_some();
        let err = test_provider_connection_inner(&state, "ovis_ocr3", None, None, None, None)
            .await
            .unwrap_err();
        assert!(
            !err.contains("Connection refused"),
            "cold probe must not fail with Connection refused: {err}"
        );
        if has_runtime {
            assert!(
                err.contains("「下载 OvisOCR 3.0」"),
                "unexpected msg: {err}"
            );
            assert!(err.contains("模型目录放入权重"), "unexpected msg: {err}");
        } else {
            assert!(
                err.contains("安装 MinerU 运行环境或执行 brew install llama.cpp"),
                "unexpected msg: {err}"
            );
        }

        // Once GGUF + mmproj exist (and host has llama-server), cold probe returns Ok(models).
        let pack_dir = model_dir.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&pack_dir).unwrap();
        std::fs::write(pack_dir.join("OvisOCR3.Q4_K_M.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(pack_dir.join("OvisOCR3.mmproj-Q8_0.gguf"), vec![2u8; 2048]).unwrap();

        let res = test_provider_connection_inner(&state, "ovis_ocr3", None, None, None, None).await;
        if has_runtime {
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
        let state = super::super::tests::build_isolated_test_state_macos(&root, bridge);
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
        // Match production `bootstrap_runtime`, which pre-warms Apple Vision ANE on app launch.
        tokio::task::spawn_blocking(crate::pdf_bridge::vision_warmup)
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
                                !is_placeholder_rect(rect),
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
                    let hits = hybrid_retrieve(&db, Some(book.id.clone()), term, 5)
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

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore]
    async fn live_single_pdf_4layer_e2e_benchmark() {
        use std::time::Instant;

        let out_path = std::env::var("FOLIO_BENCH_OUT").unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("folio_4layer_eval.json")
                .to_string_lossy()
                .into_owned()
        });
        let model_dir = std::env::var("FOLIO_MODEL_DIR")
            .ok()
            .map(|s| expand_user_path(s.trim()))
            .unwrap_or_else(folio_core::default_folio_model_dir);

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("live_4layer_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();

        let bridge = Arc::new(crate::pdf_bridge::MacOsPdfBridge::default());
        let state = Arc::new(super::super::tests::build_isolated_test_state_macos(
            &root, bridge,
        ));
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
        // Match production `bootstrap_runtime`, which pre-warms Apple Vision ANE on app launch.
        tokio::task::spawn_blocking(crate::pdf_bridge::vision_warmup)
            .await
            .unwrap();

        let ocr_cases = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/ocr_cases");
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(ocr_cases.join("manifest.json")).unwrap(),
        )
        .unwrap();

        let mut records: Vec<serde_json::Value> = Vec::new();
        for mode in [ParseMode::Auto, ParseMode::Ocr] {
            let mode_name = if mode == ParseMode::Auto {
                "auto"
            } else {
                "ocr"
            };
            for case in manifest["cases"].as_array().unwrap() {
                let cid = case["case_id"].as_str().unwrap().to_string();
                let gt: serde_json::Value = serde_json::from_str(
                    &std::fs::read_to_string(ocr_cases.join("gt").join(format!("{cid}.json")))
                        .unwrap(),
                )
                .unwrap();
                let input_path = ocr_cases.join(gt["input"].as_str().unwrap());
                let book = import_book_inner(&state, &input_path.to_string_lossy())
                    .await
                    .unwrap();
                let pages = book.page_count.max(1);
                let t0 = Instant::now();
                let mut middle_pages = Vec::new();
                let mut schemas = Vec::new();
                // Run pages of a single multi-page PDF concurrently just like parse_worker!
                let mut js = tokio::task::JoinSet::new();
                for pidx in 0..pages {
                    let st = Arc::clone(&state);
                    let bid = book.id.clone();
                    js.spawn(async move {
                        let res = reparse_page_inner(
                            &st,
                            bid.clone(),
                            pidx,
                            ParseTier::Standard,
                            Some(mode),
                            Some("ovis_ocr3".into()),
                            CancellationToken::new(),
                            true,
                        )
                        .await;
                        (pidx, res)
                    });
                }
                let mut per_page: Vec<(u32, ReparsePageResult)> = Vec::new();
                while let Some(joined) = js.join_next().await {
                    let (pidx, res) = joined.unwrap();
                    per_page.push((pidx, res.unwrap()));
                }
                per_page.sort_by_key(|(p, _)| *p);
                let wall_ms = t0.elapsed().as_secs_f64() * 1_000.0;
                let db = state.db_handle().await.unwrap();
                for (pidx, res) in per_page {
                    let snap = db
                        .get_parse_snapshot(
                            book.id.clone(),
                            pidx,
                            "standard".into(),
                            "ovis_ocr3".into(),
                        )
                        .await
                        .ok()
                        .flatten();
                    let schema = snap
                        .as_ref()
                        .and_then(|s| {
                            serde_json::from_slice::<serde_json::Value>(&s.payload_json).ok()
                        })
                        .and_then(|v| v["schema_version"].as_str().map(str::to_string))
                        .unwrap_or_else(|| "unknown".into());
                    schemas.push(schema);
                    let mut mblocks = Vec::new();
                    for b in res.blocks {
                        let bbox: NormalizedRect = serde_json::from_str(&b.bbox_json)
                            .expect("OCR block must have a valid normalized bounding box");
                        let content = if b.block_type == "table" {
                            serde_json::json!([{ "type": "table_body", "content": b.content_html.unwrap_or(b.text) }])
                        } else if b.block_type == "equation" {
                            serde_json::json!(b.latex.unwrap_or(b.text))
                        } else {
                            serde_json::json!(b.text)
                        };
                        mblocks.push(serde_json::json!({
                            "index": b.block_index,
                            "type": b.block_type,
                            "bbox": [bbox.x0, bbox.y0, bbox.x1, bbox.y1],
                            "content": content,
                        }));
                    }
                    middle_pages.push(serde_json::json!({
                        "page_idx": pidx,
                        "blocks": mblocks,
                    }));
                }
                println!(
                    "[4LAYER mode={mode_name:<4}] {cid:<28} pages={pages} wall={wall_ms:7.1}ms ({:6.1}ms/p) schemas={schemas:?}",
                    wall_ms / (pages as f64)
                );
                records.push(serde_json::json!({
                    "mode": mode_name,
                    "case_id": cid,
                    "pages": pages,
                    "wall_ms": wall_ms,
                    "schemas": schemas,
                    "middle": {
                        "schema": "docvortex.middle",
                        "pages": middle_pages,
                    }
                }));
            }
        }

        std::fs::write(&out_path, serde_json::to_string_pretty(&records).unwrap()).unwrap();
        super::super::shutdown_app_state(&state).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn companion_cancel_leaves_zero_db_rows_and_clears_map() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("b2_cancel_{}", new_uuid()));
        let state =
            crate::commands::tests::build_isolated_test_state(&dir, Arc::new(FallbackPdfBackend));
        let db = state.db_handle().await.unwrap();

        // 1) Unknown request_id returns false.
        assert!(!cancel_companion_by_id(&state.companion_cancels, "missing"));

        // 2) Mid-stream / end-of-stream cancel via companion_cancels leaves 0 DB rows & empties map.
        for req_id in ["req-mid", "req-end"] {
            let (cancel, guard) = register_companion_cancel(&state.companion_cancels, Some(req_id));
            assert!(cancel_companion_by_id(&state.companion_cancels, req_id));
            assert!(cancel.is_cancelled());

            let res = finish_companion_reply_and_persist(
                &db,
                &cancel,
                CompanionPersistCtx {
                    citation_validation_enabled: true,
                    citations: Vec::new(),
                    existing: None,
                    conversation_id: format!("conv_{req_id}"),
                    book_id: None,
                    pid: "openai".into(),
                    question: "hello".into(),
                    sel: None,
                },
                ChatResponse {
                    content: "should never persist".into(),
                    reasoning_content: None,
                    model: "gpt-test".into(),
                    prompt_tokens: None,
                    completion_tokens: None,
                },
            )
            .await;
            assert_eq!(res.unwrap_err(), "FOLIO_CANCELLED");
            drop(guard);
            assert!(
                state.companion_cancels.lock().unwrap().is_empty(),
                "companion_cancels must be empty after SlotGuard drop for {req_id}"
            );
        }

        // 3) Replacing a request_id cancels older token and stale guard preserves newer entry.
        let (older, old_guard) =
            register_companion_cancel(&state.companion_cancels, Some("req-same"));
        let (newer, new_guard) =
            register_companion_cancel(&state.companion_cancels, Some("req-same"));
        assert!(older.is_cancelled());
        assert!(!newer.is_cancelled());
        drop(old_guard);
        assert_eq!(state.companion_cancels.lock().unwrap().len(), 1);
        drop(new_guard);
        assert!(state.companion_cancels.lock().unwrap().is_empty());

        assert!(db.list_conversations(None).await.unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn companion_prompt_respects_english_locale() {
        let is_han = |c: char| {
            matches!(
                c as u32,
                0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
            )
        };
        let en_empty = build_companion_system_prompt("en", &[]);
        assert!(
            !en_empty.chars().any(is_han),
            "en empty system prompt contained Han chars: {en_empty}"
        );

        let cites = vec![CitationCandidate {
            ref_id: 1,
            block_id: "b1".into(),
            book_id: "bk1".into(),
            page_idx: 2,
            snippet: "Attention is all you need.".into(),
            bbox_json: "{}".into(),
            score: 1.0,
        }];
        let en_with_cites = build_companion_system_prompt("en-US", &cites);
        assert!(en_with_cites.contains("[1] (p. 3)"));
        assert!(
            !en_with_cites.chars().any(is_han),
            "en cited system prompt contained Han chars: {en_with_cites}"
        );

        let en_user = build_companion_user_prompt("en", "Explain?", Some("Quoted excerpt."));
        assert!(en_user.starts_with("Selected text:\n"));
        assert!(!en_user.chars().any(is_han));

        let zh_with_cites = build_companion_system_prompt("zh-CN", &cites);
        assert!(zh_with_cites.contains("(第 3 页)"));
    }

    #[tokio::test]
    async fn restore_backup_scrubs_v020_postprocess_and_enforces_runtime_settings() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("restore_v020_postprocess_{}", new_uuid()));
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        // 1) Build a real backup ZIP containing v0.2.0 app_settings_v1 JSON with retired
        //    "postprocess" in both service_hub.routes and custom_cloud_gateways[].capabilities,
        //    alongside offline_lock: true, proxy.mode: "custom", and non-default prefs.
        let src_spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let src_state = build_test_app_state(&src_dir, src_spy);
        let mut legacy_json = serde_json::to_value(default_app_settings()).unwrap();
        let expected_route_count = legacy_json["service_hub"]["routes"]
            .as_array()
            .unwrap()
            .len();
        legacy_json["locale"] = serde_json::json!("en");
        legacy_json["typography"]["font_size_px"] = serde_json::json!(21);
        legacy_json["service_hub"]["offline_lock"] = serde_json::json!(true);
        legacy_json["proxy"] = serde_json::json!({
            "mode": "custom",
            "protocol": "http",
            "host": "127.0.0.1",
            "port": 8899
        });
        legacy_json["service_hub"]["routes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "capability": "postprocess",
                "enabled": false,
                "target": "disabled",
                "provider_id": null,
                "model_id": null,
                "fallback_policy": "never_escalate_to_cloud"
            }));
        legacy_json["service_hub"]["custom_cloud_gateways"] = serde_json::json!([
            {
                "id": "custom_cloud_v020",
                "name": "Legacy V020 GW",
                "protocol": "openai_compat",
                "base_url": "https://example.com/v1",
                "capabilities": ["chat", "postprocess", "translation"],
                "default_models": ["gpt-test"],
                "notes": "kept",
                "secret_key_id": "custom_cloud_v020_api_key"
            }
        ]);
        let legacy_raw = serde_json::to_string(&legacy_json).unwrap();
        assert!(
            serde_json::from_str::<AppSettings>(&legacy_raw).is_err(),
            "legacy v0.2.0 JSON must fail raw AppSettings deserialization"
        );
        let src_db = src_state.db_handle().await.unwrap();
        src_db
            .set_setting(SETTINGS_DB_KEY.into(), legacy_raw)
            .await
            .unwrap();
        let backup_zip = root.join("v020_backup.zip");
        export_backup_inner(&src_state, &backup_zip).await.unwrap();

        // 2) Restore into a fresh session with offline_lock=false and System proxy.
        let dst_spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let dst_state = build_test_app_state(&dst_dir, dst_spy);
        assert!(!dst_state.http.is_offline_locked());
        assert_eq!(dst_state.http.proxy_config().mode, ProxyMode::System);

        restore_backup_inner(&dst_state, &backup_zip).await.unwrap();

        // 3) Live runtime policy must be enforced immediately without app restart or reload.
        assert!(
            dst_state.http.is_offline_locked(),
            "restored offline_lock=true must be enforced immediately"
        );
        let live_proxy = dst_state.http.proxy_config();
        assert_eq!(live_proxy.mode, ProxyMode::Custom);
        assert_eq!(live_proxy.protocol, CustomProxyProtocol::Http);
        assert_eq!(live_proxy.host, "127.0.0.1");
        assert_eq!(live_proxy.port, 8899);
        {
            let mineru = dst_state.mineru.lock().await;
            assert!(
                mineru.config().offline_lock,
                "apply_runtime_settings must propagate offline_lock to MinerU config"
            );
            assert_eq!(
                mineru.config().proxy_env,
                dst_state.http.subprocess_proxy_env(),
                "apply_runtime_settings must propagate restored proxy env to MinerU config"
            );
        }

        // 4) Restored DB row must be scrubbed and preserve all non-postprocess fields.
        let dst_db = dst_state.db_handle().await.unwrap();
        let persisted_raw = dst_db
            .get_setting(SETTINGS_DB_KEY.into())
            .await
            .unwrap()
            .expect("restored settings row present");
        assert!(
            !persisted_raw.contains("\"postprocess\""),
            "restored DB settings must not retain postprocess: {persisted_raw}"
        );
        let parsed: AppSettings = serde_json::from_str(&persisted_raw).unwrap();
        assert!(parsed.service_hub.offline_lock);
        assert_eq!(parsed.proxy.mode, ProxyMode::Custom);
        assert_eq!(parsed.proxy.host, "127.0.0.1");
        assert_eq!(parsed.proxy.port, 8899);
        assert_eq!(parsed.locale, "en");
        assert_eq!(parsed.typography.font_size_px, 21);
        assert_eq!(parsed.service_hub.routes.len(), expected_route_count);
        assert_eq!(parsed.service_hub.custom_cloud_gateways.len(), 1);
        assert_eq!(
            parsed.service_hub.custom_cloud_gateways[0].capabilities,
            vec![CapabilityId::Chat, CapabilityId::Translation]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn b8_crop_image_region_jpeg_validates_doc_id_and_uses_platform_stub() {
        let root = std::env::temp_dir().join(format!("folio_b8_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&root).unwrap();
        let spy = Arc::new(SpyPdfBackend {
            close_all_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let state = build_test_app_state(&root, spy);
        assert!(
            crop_image_region_jpeg_inner(&state, "../bad", 0.0, 0.0, 1.0, 1.0, 512, 0.85)
                .await
                .is_err()
        );
        let img_dir = state.asset_root.join("bk_img01");
        std::fs::create_dir_all(&img_dir).unwrap();
        let img_path = img_dir.join("source.png");
        std::fs::write(&img_path, b"\x89PNG\r\n\x1a\n").unwrap();
        state
            .db_handle()
            .await
            .unwrap()
            .upsert_book(BookRecord {
                id: "bk_img01".into(),
                title: "Img".into(),
                authors_json: "[]".into(),
                file_path: img_path.to_string_lossy().into_owned(),
                file_sha256: "deadbeef".into(),
                file_format: "png".into(),
                page_count: 1,
                last_page_idx: 0,
                parse_tier: "standard".into(),
                parse_mode: "auto".into(),
                engine_id: Some("ovis_ocr3".into()),
                added_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
        let res =
            crop_image_region_jpeg_inner(&state, "bk_img01", 0.1, 0.1, 0.5, 0.5, 512, 0.85).await;
        #[cfg(not(target_os = "macos"))]
        assert!(res.unwrap_err().contains("仅在 macOS 上可用"));
        #[cfg(target_os = "macos")]
        let _ = res;
        assert!(
            crate::pdf_bridge::vision_and_ink_image_bytes(b"x").is_err()
                || cfg!(target_os = "macos")
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
