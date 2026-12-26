pub mod core;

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
    ParsedPage, PresetId, ProviderKind, ProviderProfile, ProviderProtocol, ProviderRegion,
    ReaderTypography, RectError, RouteTargetKind, ServiceHubConfig, ThemeMode, ViewMode,
};
