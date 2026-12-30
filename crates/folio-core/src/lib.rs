pub mod core;
pub mod engine;
pub mod providers;

pub use core::db::{
    unix_now_ms, BookRecord, ConversationRecord, DbError, DbHandle, DbPragmaStatus,
    DictionaryRecord, EmbeddingRecord, ExcerptRecord, MessageRecord, ParseSnapshotRecord,
    ParsedBlockRow, SchemaMigration, SearchHit, SnapshotMeta, TranslationCacheRecord,
    CURRENT_SCHEMA_VERSION, MAX_SNAPSHOT_BYTES,
};
pub use core::decode_html_entities;
pub use core::engine_config::{
    default_engine_config_yaml, engine_config_path, load_or_create_engine_config,
    parse_engine_config, save_engine_config, EngineConfigError, FolioEngineConfig,
    MinerUEngineConfig, MinerUSmallBackend, MinerUTierCeiling, MinerUVlmEngine,
    ENGINE_CONFIG_FILENAME,
};
pub use core::http::{
    build_proxy_url, check_outbound_allowed, detect_macos_system_socks_proxy,
    is_loopback_or_unix_url, is_proxy_bypass_url, parse_scutil_socks_proxy,
    redact_proxy_credentials, validate_proxy_config, HttpClient, HttpError, HttpRequest,
    SubprocessProxyEnv, LOOPBACK_NO_PROXY, PROXY_ENV_VARS, SUBPROCESS_NO_PROXY,
};
pub use core::ocr_engine::{
    normalize_dpi_for_engine, normalize_tier_for_engine, ocr_engine_descriptor,
    ocr_engine_descriptor_for, ocr_engine_descriptors, ocr_engine_descriptors_for,
    OcrEngineDescriptor, OcrParseProfileOption,
};
pub use core::presets::{
    active_cloud_count, default_app_settings, default_service_hub_config, local_runtime_presets,
    migrate_legacy_model_id, provider_presets, scene_preset_config,
};
pub use core::protocol_util::{
    guess_mime_type, parse_range_header, percent_decode, plan_protocol_response, resolve_safe_path,
    ByteRange, ProtocolUtilError, RangeParseError, RangeResponsePlan, MAX_PROTOCOL_CHUNK_BYTES,
};
#[cfg(target_os = "macos")]
pub use core::secrets::KeychainDekStore;
pub use core::secrets::{
    DekStore, FileDekStore, InMemoryDekStore, KeyStatus, SecretError, SecretVault,
};
pub use core::setup::{
    inspect_local_runtime, inspect_local_runtime_for_mirror, inspect_local_runtime_with_sync,
    invalidate_runtime_probe_cache, required_mineru_model_ids, resolve_install_command_spec,
    LocalRuntimeStatus, MinerUInstallPlan, SetupDownloadItem,
};
pub use core::types::{
    default_proxy_port, default_translation_target_lang, AppSettings, BlockType, CapabilityId,
    CapabilityRoute, CustomGatewayProtocol, CustomProxyProtocol, DocumentBlock, FallbackPolicy,
    InlineSpan, MemoryBudget, MinerUPackChoice, MinerUSetupChoice, ModelSource, NormalizedRect,
    ParseMode, ParseTier, ParsedDocument, ParsedPage, PresetId, ProviderKind, ProviderOverride,
    ProviderProfile, ProviderProtocol, ProviderRegion, ProxyConfig, ProxyMode, PypiMirror,
    ReaderTypography, RectError, RouteTargetKind, ServiceHubConfig, SetupPreferences, ThemeMode,
    UpdatePreferences, ViewMode, PROXY_PASSWORD_SECRET_ID,
};
pub use core::updater::{
    check_latest_github_release, download_github_release_asset, fetch_github_release_text,
    parse_sha256sums, validate_github_release_url, SemVer, UpdateCheckResult, UpdateProgressEvent,
    DEFAULT_GITHUB_REPO,
};
pub use engine::backup::{
    export_library_backup, restore_library_backup, restore_library_backup_staged,
    scrub_settings_json_for_backup, BackupError, BackupManifest, MAX_BACKUP_ENTRIES,
    MAX_BACKUP_ENTRY_BYTES, MAX_BACKUP_TOTAL_BYTES,
};
pub use engine::bench::{
    compare_backends, pages_per_minute, parse_mineru_profile_stages, BackendBenchmarkReport,
    BenchError, BenchmarkComparison, StageTiming,
};
pub use engine::dict::{adler32, DictEntry, DictError, MdxDictionary, MAX_LINK_DEPTH};
pub use engine::epub::{
    extract_epub_chapter_at, extract_epub_chapters, extract_epub_toc_fast, EpubChapter, EpubError,
    MAX_EPUB_CHAPTER_BYTES,
};
pub use engine::mcp::{
    handle_mcp_jsonrpc, is_loopback_bind_addr, mcp_tools_list, start_mcp_http_server,
    McpServerConfig, McpServerHandle, DEFAULT_MCP_BIND_ADDR, MCP_PROTOCOL_VERSION,
};
pub use engine::memory_guard::{
    classify_pressure, parse_vm_stat, recommended_app_safe_limit_mb, sample_process_tree_rss_mb,
    sample_system_pressure, ActivationPlan, EvictionAction, LoadedModel, MemoryBudgetReport,
    MemoryGuard, MemoryPressureLevel, ModelRole, VmStatSnapshot, DEFAULT_APP_SAFE_LIMIT_MB,
    DEFAULT_TOTAL_UNIFIED_MEMORY_MB, DEFAULT_TRANSLATOR_IDLE_UNLOAD_SECS,
    DEFAULT_VLM_IDLE_UNLOAD_SECS,
};
pub use engine::pdf_native::{
    dark_filter_preserve_images, encode_png_rgba, normalize_pdf_rect_to_top_left, parse_tile_query,
    recommended_tile_cache_bytes, validate_doc_id, FallbackPdfBackend, NativePdfBackend,
    PdfNativeError, PdfPageInfo, PdfTocEntry, RenderedImage, TileCache, TileCacheKey,
    TileCacheStats, TileRequest, TileResult, DEFAULT_TILE_CACHE_BYTES, MAX_TILE_BYTES,
    MAX_TILE_EDGE_PX,
};
pub use engine::rag::{
    binary_hamming_distance, cosine_f32_f16, encode_vector_f16_and_binary, f16_bits_to_f32,
    f32_to_f16_bits, hybrid_retrieve, reciprocal_rank_fusion, search_vectors_two_stage,
    tokenize_for_fts, validate_citations, CitationCandidate, CitationValidationResult,
    EmbeddingSpace, RagError,
};
pub use engine::scheduler::{
    enqueue_flash_then_refine, enqueue_pages_smart, persist_parsed_document, JobHandle, JobKind,
    JobLease, JobPriority, JobSnapshot, JobSpec, JobStatus, PriorityScheduler,
    DEFAULT_MAX_CONCURRENT_JOBS, DOC_SNAPSHOT_PAGE_IDX,
};
pub use engine::translate::{
    chunk_text_for_google_query, detect_language_hint, encoded_query_value_len,
    resolve_target_lang, restore_latex, restore_latex_google, shield_latex, shield_latex_google,
    translate_blocks_cached, translate_blocks_google_free_cached, translate_via_google_free,
    translation_cache_key, GoogleFreeTranslation, ShieldError, TranslateBlockInput,
    TranslateBlockResult, TranslateError, GOOGLE_TRANSLATE_FREE_BASE_URL,
    GOOGLE_TRANSLATE_FREE_MODEL_ID, GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES,
    SUPPORTED_TRANSLATION_TARGET_LANGS,
};
pub use providers::llm::{
    build_llm_gateway_with_override, build_openai_chat_payload, build_openai_responses_payload,
    is_glm_rejecting_thinking_disabled, merge_extra_body, normalize_openai_base_url,
    parse_openai_chat_response, parse_openai_responses_response, parse_rerank_response,
    validate_custom_headers, AnthropicDriver, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, LlmError, LlmGateway, OpenAiCompatDriver, OverrideLlmGateway, RerankItem,
    StreamEvent, ThinkingMode, VisionLlmOcrDriver,
};
pub use providers::local_server::{
    build_llama_server_args, check_llama_server_health, detected_host_memory_mb,
    ensure_local_vlm_ready, probe_llama_server_capabilities, reclaim_listener, recommended_vlm_ctx,
    recommended_vlm_parallel, resolve_llama_server_binary, resolve_local_vlm_weights,
    signal_process_group, wait_vlm_ready_unlocked, LlamaServerCapabilities, LoadedVlmSignature,
    LocalServerError, LocalVlmRuntimeManager, ManagedLocalServer, ResolvedVlmWeights,
    VlmInFlightGuard,
};
pub use providers::mineru::{
    build_mineru_api_args, build_mineru_env, check_mineru_health_endpoint,
    effective_mineru_tier_ceiling, list_mineru_tiers_endpoint, mineru_version_near,
    mineru_version_supported, prepare_mineru_runtime, reclaim_mineru_listener,
    resolve_mineru_api_binary, wait_mineru_ready_unlocked, MinerUError, MinerUHealthStatus,
    MinerULaunchConfig, MinerUManager,
};
pub use providers::model_hub::{
    clear_mineru_deleted_marker, default_folio_model_dir, delete_installed_model,
    download_verified_file, download_verified_file_with_progress, ensure_mineru_complete_manifests,
    existing_download_outcome_checked, expand_user_path, find_model_entry,
    has_mineru_deleted_marker, is_disallowed_reveal_extension, is_mineru_manifest_pack,
    is_mineru_pack, is_model_file_ready, is_model_installed, is_safe_gguf_quant,
    legacy_folio_model_dir, list_model_catalog_status_with_mineru, mineru_deleted_marker_path,
    mineru_home_dir, mineru_models_dir, mirror_env_vars, model_capability_meta, model_registry,
    resolve_download_url, resolve_installed_model_dir, resolve_model_target_path,
    safe_model_dir_name, sync_mineru_packs, sync_mineru_packs_from_sources,
    validate_model_filename, write_mineru_deleted_marker, DeleteModelOutcome, DownloadOutcome,
    LocalInferenceSupport, ModelCatalogStatus, ModelEntry, ModelFileSpec, ModelHubError,
    MINERU_COMPLETE_MARKER,
};
pub use providers::ocr::{
    apply_source_transform_bbox, clean_truncated_repeats, extract_mineru_zip,
    has_uncovered_ink_region, has_visual_table_grid, interpolate_unaligned_bboxes,
    is_placeholder_rect, normalize_azure_v4, normalize_llamaparse_bbox, normalize_llamaparse_v2,
    normalize_mistral_ocr_4_1, normalize_paddleocr_vl, normalize_reducto_parse,
    normalize_textin_xparse, parse_docvortex_middle_json, parse_ovis_markdown_blocks,
    parse_ovis_structured_blocks, repair_inline_math_from_native, repair_ocr_recognition_text,
    repair_parsed_document_from_native, repair_parsed_document_ocr_text,
    validate_llamaparse_tier_version, validate_mineru_filename, validate_mistral_ocr_model,
    validate_textin_dpi, vlm_ocr_profile, BboxAligner, DocumentParser, ExtractedMinerUZip,
    MinerUV1Driver, NativeLineRect, OcrError, OcrRequest, StructuredDocApiDriver,
    StructuredOcrKind, VlmOcrDriver, VlmOcrProfile, VlmOutputFormat, GENERIC_VISION_PROFILE,
    GLM_OCR_PROFILE, OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT, OVIS_OCR3_DOCUMENT_STRUCTURED_PROMPT,
    OVIS_OCR3_PROFILE,
};

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

/// Stream-hash a file in 64 KiB chunks so large PDFs are never loaded entirely into RAM.
pub fn sha256_file_hex(path: &std::path::Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
