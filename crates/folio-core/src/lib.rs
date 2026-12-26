pub mod core;
pub mod engine;
pub mod providers;

pub use core::db::{
    DbError, DbHandle, DbPragmaStatus, EmbeddingRecord, ParseSnapshotRecord, ParsedBlockRow,
    SchemaMigration, CURRENT_SCHEMA_VERSION, MAX_SNAPSHOT_BYTES,
};
pub use core::http::{
    check_outbound_allowed, is_loopback_or_unix_url, HttpClient, HttpError, HttpRequest,
};
pub use core::presets::{
    active_cloud_count, default_app_settings, default_service_hub_config, local_runtime_presets,
    provider_presets, scene_preset_config,
};
pub use core::protocol_util::{
    guess_mime_type, parse_range_header, plan_protocol_response, resolve_safe_path, ByteRange,
    ProtocolUtilError, RangeParseError, RangeResponsePlan, MAX_PROTOCOL_CHUNK_BYTES,
};
pub use core::secrets::{
    DekStore, FileDekStore, InMemoryDekStore, KeyStatus, SecretError, SecretVault,
};
#[cfg(target_os = "macos")]
pub use core::secrets::KeychainDekStore;
pub use core::types::{
    AppSettings, BlockType, CapabilityId, CapabilityRoute, DocumentBlock, FallbackPolicy,
    InlineSpan, MemoryBudget, ModelSource, NormalizedRect, ParseMode, ParseTier, ParsedDocument,
    ParsedPage, PresetId, ProviderKind, ProviderOverride, ProviderProfile, ProviderProtocol,
    ProviderRegion, ReaderTypography, RectError, RouteTargetKind, ServiceHubConfig, ThemeMode,
    ViewMode,
};
pub use engine::memory_guard::{
    classify_pressure, parse_vm_stat, sample_system_pressure, ActivationPlan, EvictionAction,
    LoadedModel, MemoryBudgetReport, MemoryGuard, MemoryPressureLevel, ModelRole, VmStatSnapshot,
    DEFAULT_APP_SAFE_LIMIT_MB, DEFAULT_TOTAL_UNIFIED_MEMORY_MB, DEFAULT_TRANSLATOR_IDLE_UNLOAD_SECS,
    DEFAULT_VLM_IDLE_UNLOAD_SECS,
};
pub use engine::scheduler::{
    enqueue_flash_then_refine, persist_parsed_document, JobHandle, JobKind, JobLease, JobPriority,
    JobSnapshot, JobSpec, JobStatus, PriorityScheduler, DEFAULT_MAX_CONCURRENT_JOBS,
    DOC_SNAPSHOT_PAGE_IDX,
};
pub use providers::mineru::{
    build_llama_vlm_args, build_mineru_api_args, build_mineru_env, BlueGreenEnvManager, EnvSlot,
    LlamaCppVlmConfig, MinerUError, MinerUHealthStatus, MinerULaunchConfig, MinerUManager,
};
pub use providers::model_hub::{
    download_verified_file, find_model_entry, is_model_installed, is_safe_gguf_quant,
    list_model_catalog_status, mirror_env_vars, model_registry, resolve_download_url,
    resolve_model_target_path, safe_model_dir_name, validate_model_filename, DownloadOutcome,
    ModelCatalogStatus, ModelEntry, ModelFileSpec, ModelHubError,
};
pub use providers::ocr::{
    extract_mineru_zip, normalize_azure_v4, normalize_llamaparse_bbox, normalize_llamaparse_v2,
    normalize_mistral_ocr_4_1, normalize_paddleocr_vl, normalize_reducto_parse,
    normalize_textin_xparse, parse_docvortex_middle_json, validate_llamaparse_tier_version,
    validate_mineru_filename, validate_mistral_ocr_model, validate_textin_dpi, BboxAligner,
    DocumentParser, ExtractedMinerUZip, MinerUV1Driver, NativeLineRect, OcrError, OcrRequest,
    StructuredDocApiDriver, StructuredOcrKind,
};
