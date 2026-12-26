pub mod core;

pub use core::db::{
    DbError, DbHandle, DbPragmaStatus, EmbeddingRecord, ParseSnapshotRecord, ParsedBlockRow,
    SchemaMigration, CURRENT_SCHEMA_VERSION,
};
pub use core::http::{
    check_outbound_allowed, is_loopback_or_unix_url, HttpClient, HttpError,
};
pub use core::presets::{
    active_cloud_count, default_app_settings, default_service_hub_config, local_runtime_presets,
    provider_presets, scene_preset_config,
};
pub use core::protocol_util::{
    guess_mime_type, parse_range_header, resolve_safe_path, ByteRange, ProtocolUtilError,
    RangeParseError,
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
