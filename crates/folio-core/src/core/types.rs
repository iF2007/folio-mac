use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum RectError {
    #[error("坐标包含非有限值: [{x0}, {y0}, {x1}, {y1}]")]
    NonFinite { x0: f32, y0: f32, x1: f32, y1: f32 },
    #[error("坐标超出归一化范围 [0, 1]: [{x0}, {y0}, {x1}, {y1}]")]
    OutOfRange { x0: f32, y0: f32, x1: f32, y1: f32 },
    #[error("矩形尺寸无效（须满足 x1 > x0 且 y1 > y0）: [{x0}, {y0}, {x1}, {y1}]")]
    Degenerate { x0: f32, y0: f32, x1: f32, y1: f32 },
}

#[derive(Deserialize)]
struct RawNormalizedRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawNormalizedRect")]
pub struct NormalizedRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl TryFrom<RawNormalizedRect> for NormalizedRect {
    type Error = RectError;
    fn try_from(r: RawNormalizedRect) -> Result<Self, Self::Error> {
        Self::new(r.x0, r.y0, r.x1, r.y1)
    }
}

impl NormalizedRect {
    fn from_checked(x0: f32, y0: f32, x1: f32, y1: f32, clamp: bool) -> Result<Self, RectError> {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return Err(RectError::NonFinite { x0, y0, x1, y1 });
        }
        let n = |v: f32| {
            let v = if clamp { v.clamp(0.0, 1.0) } else { v };
            if v == 0.0 {
                0.0
            } else {
                v
            }
        };
        let (x0, y0, x1, y1) = (n(x0), n(y0), n(x1), n(y1));
        if !clamp && [x0, y0, x1, y1].iter().any(|v| !(0.0..=1.0).contains(v)) {
            return Err(RectError::OutOfRange { x0, y0, x1, y1 });
        }
        if !(x1 > x0 && y1 > y0) {
            return Err(RectError::Degenerate { x0, y0, x1, y1 });
        }
        Ok(Self { x0, y0, x1, y1 })
    }
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Result<Self, RectError> {
        Self::from_checked(x0, y0, x1, y1, false)
    }
    pub fn clamped(x0: f32, y0: f32, x1: f32, y1: f32) -> Result<Self, RectError> {
        Self::from_checked(x0, y0, x1, y1, true)
    }
    #[inline]
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }
    #[inline]
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }
    #[inline]
    pub fn center(&self) -> (f32, f32) {
        ((self.x0 + self.x1) * 0.5, (self.y0 + self.y1) * 0.5)
    }
    #[inline]
    pub fn intersects(&self, o: &Self) -> bool {
        self.x0 < o.x1 && self.x1 > o.x0 && self.y0 < o.y1 && self.y1 > o.y0
    }
}

macro_rules! wire_enum {
    ($name:ident { $($var:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($var),+ }
    };
    ($name:ident default { $($body:tt)+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($body)+ }
    };
    (str $name:ident { $($var:ident => $str:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($var),+ }
        impl $name {
            pub const fn as_str(self) -> &'static str { match self { $(Self::$var => $str),+ } }
        }
    };
}

wire_enum!(str BlockType {
    Image => "image", Table => "table", Chart => "chart", Text => "text",
    Equation => "equation", List => "list", Index => "index", Code => "code",
    RefText => "ref_text", Header => "header", Footer => "footer", PageNumber => "page_number",
    AsideText => "aside_text", PageFootnote => "page_footnote", DocTitle => "doc_title", ParagraphTitle => "paragraph_title",
    ImageBody => "image_body", ImageCaption => "image_caption", ImageFootnote => "image_footnote",
    TableBody => "table_body", TableCaption => "table_caption", TableFootnote => "table_footnote",
    ChartBody => "chart_body", ChartCaption => "chart_caption", ChartFootnote => "chart_footnote",
    CodeBody => "code_body", AlgorithmBody => "algorithm_body", CodeCaption => "code_caption", CodeFootnote => "code_footnote",
});
impl BlockType {
    pub fn is_top_level(self) -> bool {
        (self as u8) <= (Self::ParagraphTitle as u8)
    }
}

wire_enum!(str CapabilityId {
    Ocr => "ocr", Chat => "chat", VisionQa => "vision_qa", Translation => "translation",
    Embedding => "embedding", Reranker => "reranker", Dictionary => "dictionary", Postprocess => "postprocess",
});
impl CapabilityId {
    pub const ALL: [CapabilityId; 8] = [
        Self::Ocr,
        Self::Chat,
        Self::VisionQa,
        Self::Translation,
        Self::Embedding,
        Self::Reranker,
        Self::Dictionary,
        Self::Postprocess,
    ];
}

wire_enum!(str ModelSource { Huggingface => "huggingface", HfMirror => "hf_mirror", Modelscope => "modelscope", Local => "local" });
wire_enum!(ParseMode { Auto, Txt, Ocr });
wire_enum!(PresetId {
    LocalOffline,
    HybridFast,
    CloudLite,
    Custom
});
wire_enum!(ProviderKind { Local, Cloud });
wire_enum!(ProviderRegion {
    Local,
    Cn,
    Us,
    Custom
});
wire_enum!(ProviderProtocol {
    MineruLocalV1,
    MineruCloudV4,
    LocalVlmOcr,
    OpenaiCompat,
    AnthropicMessages,
    StructuredOcrApi,
    LocalMdx,
    Ollama,
    GoogleTranslateFree
});
wire_enum!(RouteTargetKind {
    Local,
    Cloud,
    FollowChat,
    Disabled
});
wire_enum!(ReasoningLevel {
    Off,
    Low,
    Medium,
    High,
    Xhigh,
    Max
});
wire_enum!(FallbackPolicy default { #[default] NeverEscalateToCloud, AskBeforeCloud });
wire_enum!(CustomGatewayProtocol default { #[default] ChatCompletions, Responses });
wire_enum!(ProxyMode default { Direct, #[default] System, Custom });
wire_enum!(CustomProxyProtocol default { #[default] Http, Socks5 });
wire_enum!(ThemeMode default { #[default] Dark, Light, System });
wire_enum!(ViewMode default { #[default] Split, Reflow, Original, Pip });
wire_enum!(MinerUSetupChoice default { #[default] Local, Later });
wire_enum!(MinerUPackChoice default { #[default] Recommended, SmallOnly, Later });

impl ReasoningLevel {
    pub const fn as_effort_str(self) -> &'static str {
        match self {
            Self::Off => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PypiMirror {
    #[default]
    Aliyun,
    Tsinghua,
    Official,
}
impl PypiMirror {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aliyun => "aliyun",
            Self::Tsinghua => "tsinghua",
            Self::Official => "official",
        }
    }
    pub const fn index_url(self) -> &'static str {
        match self {
            Self::Aliyun => "https://mirrors.aliyun.com/pypi/simple",
            Self::Tsinghua => "https://pypi.tuna.tsinghua.edu.cn/simple",
            Self::Official => "https://pypi.org/simple",
        }
    }
    pub const fn host(self) -> &'static str {
        match self {
            Self::Aliyun => "mirrors.aliyun.com",
            Self::Tsinghua => "pypi.tuna.tsinghua.edu.cn",
            Self::Official => "pypi.org",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParseTier {
    Flash,
    Basic,
    Standard,
    Advanced,
}

impl<'de> Deserialize<'de> for ParseTier {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        Self::from_mineru_wire(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown parse tier `{raw}` (expected flash/basic/standard/advanced)"
            ))
        })
    }
}

impl ParseTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Basic => "basic",
            Self::Standard => "standard",
            Self::Advanced => "advanced",
        }
    }
    pub const fn mineru_tier(self) -> &'static str {
        self.as_str()
    }
    pub const fn as_mineru_tier(self) -> &'static str {
        self.as_str()
    }
    pub fn from_mineru_wire(val: &str) -> Option<Self> {
        match val.trim().to_ascii_lowercase().as_str() {
            "flash" => Some(Self::Flash),
            "basic" | "medium" => Some(Self::Basic),
            "standard" | "high" => Some(Self::Standard),
            "advanced" | "xhigh" => Some(Self::Advanced),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InlineSpan {
    Text {
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        styles: Vec<String>,
    },
    EquationInline {
        content: String,
    },
    CodeInline {
        content: String,
    },
    Hyperlink {
        url: String,
        #[serde(default)]
        content: Vec<InlineSpan>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentBlock {
    pub id: String,
    pub page_idx: u32,
    pub index: u32,
    pub block_type: BlockType,
    pub bbox: NormalizedRect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_html: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    #[serde(default)]
    pub rotation_deg: f32,
    #[serde(default)]
    pub spans: Vec<InlineSpan>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedPage {
    pub page_idx: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_pt: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_pt: Option<f32>,
    pub blocks: Vec<DocumentBlock>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedDocument {
    pub schema_version: String,
    pub doc_id: String,
    pub tier: ParseTier,
    pub parse_mode: ParseMode,
    pub engine_id: String,
    pub pages: Vec<ParsedPage>,
}

pub const PROXY_PASSWORD_SECRET_ID: &str = "proxy_password";
pub const fn default_custom_cloud_protocol() -> ProviderProtocol {
    ProviderProtocol::OpenaiCompat
}
pub const fn default_proxy_port() -> u16 {
    7890
}
pub fn default_translation_target_lang() -> String {
    "auto".into()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCloudGateway {
    pub id: String,
    pub name: String,
    #[serde(default = "default_custom_cloud_protocol")]
    pub protocol: ProviderProtocol,
    pub base_url: String,
    #[serde(default)]
    pub capabilities: Vec<CapabilityId>,
    #[serde(default)]
    pub default_models: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key_id: Option<String>,
}
impl CustomCloudGateway {
    pub fn effective_secret_key_id(&self) -> String {
        self.secret_key_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}_api_key", self.id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfig {
    #[serde(default)]
    pub mode: ProxyMode,
    #[serde(default)]
    pub protocol: CustomProxyProtocol,
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_proxy_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}
impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mode: ProxyMode::System,
            protocol: CustomProxyProtocol::Http,
            host: String::new(),
            port: default_proxy_port(),
            username: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub region: ProviderRegion,
    pub protocol: ProviderProtocol,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank_url: Option<String>,
    pub capabilities: Vec<CapabilityId>,
    #[serde(default)]
    pub default_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key_id: Option<String>,
    #[serde(default)]
    pub requires_api_key: bool,
    #[serde(default)]
    pub estimated_memory_mb: u32,
    #[serde(default)]
    pub supports_clear_thinking: bool,
    #[serde(default)]
    pub rejects_thinking_disabled: bool,
    #[serde(default)]
    pub supports_provider_pin: bool,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityRoute {
    pub capability: CapabilityId,
    pub enabled: bool,
    pub target: RouteTargetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default)]
    pub fallback_policy: FallbackPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryBudget {
    pub device_profile: String,
    pub total_unified_memory_mb: u32,
    pub app_safe_limit_mb: u32,
    pub estimated_active_mb: u32,
    pub vlm_idle_unload_secs: u32,
    pub processing_window_size: u32,
    pub max_concurrent_windows: u32,
    pub llama_parallel: u32,
    pub pdf_render_dpi: u32,
    pub auto_upscale: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_thinking_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_protocol: Option<CustomGatewayProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_level: Option<ReasoningLevel>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceHubConfig {
    pub preset: PresetId,
    pub offline_lock: bool,
    pub model_dir: String,
    pub model_source: ModelSource,
    #[serde(default)]
    pub pypi_mirror: PypiMirror,
    #[serde(default = "default_translation_target_lang")]
    pub translation_target_lang: String,
    pub default_parse_tier: ParseTier,
    pub default_parse_mode: ParseMode,
    pub image_analysis_enabled: bool,
    pub citation_validation_enabled: bool,
    pub latex_shield_enabled: bool,
    pub fallback_policy: FallbackPolicy,
    pub memory_budget: MemoryBudget,
    pub routes: Vec<CapabilityRoute>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_overrides: BTreeMap<String, ProviderOverride>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_cloud_gateways: Vec<CustomCloudGateway>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReaderTypography {
    pub font_family: String,
    pub font_size_px: u8,
    pub line_height: f32,
    pub measure_ch: u8,
    pub preload_pages: u8,
    pub original_dark_invert: bool,
    pub view_mode: ViewMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupPreferences {
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub deferred: bool,
    #[serde(default = "default_true")]
    pub auto_start_mineru: bool,
    #[serde(default)]
    pub mineru_choice: MinerUSetupChoice,
    #[serde(default)]
    pub pack_choice: MinerUPackChoice,
}
impl Default for SetupPreferences {
    fn default() -> Self {
        Self {
            completed: false,
            deferred: false,
            auto_start_mineru: true,
            mineru_choice: MinerUSetupChoice::Local,
            pack_choice: MinerUPackChoice::Recommended,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreferences {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub auto_update: bool,
}
impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_update: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub locale: String,
    pub typography: ReaderTypography,
    pub service_hub: ServiceHubConfig,
    #[serde(default)]
    pub setup: SetupPreferences,
    #[serde(default)]
    pub proxy: ProxyConfig,
    #[serde(default)]
    pub updates: UpdatePreferences,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_settings_without_setup_loads_defaults() {
        let raw = r#"{
            "theme":"dark",
            "locale":"zh-CN",
            "typography":{
                "font_family":"sans",
                "font_size_px":16,
                "line_height":1.75,
                "measure_ch":68,
                "preload_pages":2,
                "original_dark_invert":false,
                "view_mode":"split"
            },
            "service_hub":{
                "preset":"hybrid_fast",
                "offline_lock":false,
                "model_dir":"~/Library/Application Support/Folio/models",
                "model_source":"huggingface",
                "default_parse_tier":"high",
                "default_parse_mode":"auto",
                "image_analysis_enabled":true,
                "citation_validation_enabled":true,
                "latex_shield_enabled":true,
                "fallback_policy":"never_escalate_to_cloud",
                "memory_budget":{
                    "device_profile":"M1 Pro 16GB",
                    "total_unified_memory_mb":16384,
                    "app_safe_limit_mb":8704,
                    "estimated_active_mb":4180,
                    "vlm_idle_unload_secs":90,
                    "processing_window_size":16,
                    "max_concurrent_windows":1,
                    "llama_parallel":2,
                    "pdf_render_dpi":168,
                    "auto_upscale":true
                },
                "routes":[]
            }
        }"#;
        let settings: AppSettings = serde_json::from_str(raw).unwrap();
        assert!(!settings.setup.completed);
        assert!(settings.setup.auto_start_mineru);
        assert_eq!(settings.setup.pack_choice, MinerUPackChoice::Recommended);
        assert_eq!(settings.service_hub.default_parse_tier, ParseTier::Standard);
        assert_eq!(settings.service_hub.pypi_mirror, PypiMirror::Aliyun);
        assert_eq!(settings.service_hub.translation_target_lang, "auto");
        assert_eq!(settings.proxy, ProxyConfig::default());
        assert_eq!(settings.proxy.mode, ProxyMode::System);
        assert_eq!(settings.proxy.protocol, CustomProxyProtocol::Http);
        assert_eq!(settings.proxy.port, 7890);
        assert_eq!(settings.proxy.username, None);
        assert_eq!(
            settings.updates,
            UpdatePreferences {
                auto_check: true,
                auto_update: false
            }
        );
    }

    #[test]
    fn provider_override_and_proxy_wire_contracts_preserve_defaults() {
        let legacy_ov: ProviderOverride =
            serde_json::from_str(r#"{"base_url":"http://127.0.0.1:1234/v1"}"#).unwrap();
        assert_eq!(legacy_ov.api_protocol, None);
        assert_eq!(legacy_ov.default_model, None);
        assert_eq!(legacy_ov.reasoning_level, None);
        assert!(legacy_ov.custom_headers.is_empty());
        assert_eq!(legacy_ov.extra_body, None);

        let full_ov: ProviderOverride = serde_json::from_str(
            r#"{
                "base_url":"http://127.0.0.1:1234/v1",
                "api_protocol":"responses",
                "default_model":"qwen3-8b",
                "reasoning_level":"xhigh",
                "custom_headers":{"X-Custom":"val"},
                "extra_body":{"top_p":0.9,"reasoning":{"effort":"medium"}}
            }"#,
        )
        .unwrap();
        assert_eq!(full_ov.api_protocol, Some(CustomGatewayProtocol::Responses));
        assert_eq!(full_ov.default_model.as_deref(), Some("qwen3-8b"));
        assert_eq!(full_ov.reasoning_level, Some(ReasoningLevel::Xhigh));
        for (level, wire) in [
            (ReasoningLevel::Off, "\"off\""),
            (ReasoningLevel::Low, "\"low\""),
            (ReasoningLevel::Medium, "\"medium\""),
            (ReasoningLevel::High, "\"high\""),
            (ReasoningLevel::Xhigh, "\"xhigh\""),
            (ReasoningLevel::Max, "\"max\""),
        ] {
            assert_eq!(serde_json::to_string(&level).unwrap(), wire);
            assert_eq!(serde_json::from_str::<ReasoningLevel>(wire).unwrap(), level);
        }

        let gw: CustomCloudGateway = serde_json::from_str(
            r#"{
                "id":"custom_cloud_lab",
                "name":"Lab Gateway",
                "base_url":"https://gw.example.com/v1",
                "capabilities":["chat","translation"]
            }"#,
        )
        .unwrap();
        assert_eq!(gw.protocol, ProviderProtocol::OpenaiCompat);
        assert_eq!(gw.effective_secret_key_id(), "custom_cloud_lab_api_key");
        let migrated_gw = CustomCloudGateway {
            secret_key_id: Some("siliconflow".into()),
            ..gw
        };
        assert_eq!(migrated_gw.effective_secret_key_id(), "siliconflow");
        assert_eq!(
            full_ov.custom_headers.get("X-Custom").map(String::as_str),
            Some("val")
        );
        assert_eq!(
            full_ov
                .extra_body
                .as_ref()
                .and_then(|m| m.get("reasoning"))
                .and_then(|v| v.get("effort"))
                .and_then(|v| v.as_str()),
            Some("medium")
        );

        let proxy_json = serde_json::to_value(ProxyConfig {
            mode: ProxyMode::Custom,
            protocol: CustomProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            username: Some("alice".into()),
        })
        .unwrap();
        assert_eq!(proxy_json["mode"], "custom");
        assert_eq!(proxy_json["protocol"], "socks5");
        assert_eq!(proxy_json["host"], "127.0.0.1");
        assert_eq!(proxy_json["port"], 1080);
        assert_eq!(proxy_json["username"], "alice");
        assert!(proxy_json.get("password").is_none());
    }

    #[test]
    fn pypi_mirror_serde_and_urls_match_contract() {
        assert_eq!(PypiMirror::default(), PypiMirror::Aliyun);
        for (mirror, wire, url, host) in [
            (
                PypiMirror::Aliyun,
                "\"aliyun\"",
                "https://mirrors.aliyun.com/pypi/simple",
                "mirrors.aliyun.com",
            ),
            (
                PypiMirror::Tsinghua,
                "\"tsinghua\"",
                "https://pypi.tuna.tsinghua.edu.cn/simple",
                "pypi.tuna.tsinghua.edu.cn",
            ),
            (
                PypiMirror::Official,
                "\"official\"",
                "https://pypi.org/simple",
                "pypi.org",
            ),
        ] {
            assert_eq!(serde_json::to_string(&mirror).unwrap(), wire);
            assert_eq!(serde_json::from_str::<PypiMirror>(wire).unwrap(), mirror);
            assert_eq!(mirror.as_str(), wire.trim_matches('"'));
            assert_eq!(mirror.index_url(), url);
            assert_eq!(mirror.host(), host);
        }
    }

    #[test]
    fn parse_tier_serializes_canonical_names_and_accepts_legacy_aliases() {
        assert_eq!(
            serde_json::to_string(&ParseTier::Flash).unwrap(),
            "\"flash\""
        );
        assert_eq!(
            serde_json::to_string(&ParseTier::Basic).unwrap(),
            "\"basic\""
        );
        assert_eq!(
            serde_json::to_string(&ParseTier::Standard).unwrap(),
            "\"standard\""
        );
        assert_eq!(
            serde_json::to_string(&ParseTier::Advanced).unwrap(),
            "\"advanced\""
        );

        assert_eq!(
            serde_json::from_str::<ParseTier>("\"medium\"").unwrap(),
            ParseTier::Basic
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"high\"").unwrap(),
            ParseTier::Standard
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"xhigh\"").unwrap(),
            ParseTier::Advanced
        );
        // Case-insensitive and whitespace-trimmed parsing for legacy and canonical names
        for (raw, expected) in [
            ("High", ParseTier::Standard),
            ("HIGH", ParseTier::Standard),
            (" high ", ParseTier::Standard),
            ("Medium", ParseTier::Basic),
            ("MEDIUM", ParseTier::Basic),
            ("XHigh", ParseTier::Advanced),
            ("  xHigh\t", ParseTier::Advanced),
            ("FLASH", ParseTier::Flash),
            (" Basic ", ParseTier::Basic),
            ("Standard", ParseTier::Standard),
            ("ADVANCED", ParseTier::Advanced),
        ] {
            assert_eq!(
                ParseTier::from_mineru_wire(raw),
                Some(expected),
                "from_mineru_wire({raw:?})"
            );
            let json = serde_json::to_string(raw).unwrap();
            assert_eq!(
                serde_json::from_str::<ParseTier>(&json).unwrap(),
                expected,
                "serde deserialize({raw:?})"
            );
        }
        assert!(ParseTier::Flash < ParseTier::Basic);
        assert!(ParseTier::Basic < ParseTier::Standard);
        assert!(ParseTier::Standard < ParseTier::Advanced);
    }

    #[test]
    fn normalized_rect_accepts_valid_bounds() {
        let r = NormalizedRect::new(0.1, 0.2, 0.8, 0.9).unwrap();
        assert!((r.width() - 0.7).abs() < 1e-6);
        assert!((r.height() - 0.7).abs() < 1e-6);
        let (cx, cy) = r.center();
        assert!((cx - 0.45).abs() < 1e-6);
        assert!((cy - 0.55).abs() < 1e-6);
    }

    #[test]
    fn normalized_rect_rejects_nan_inf_out_of_range_and_degenerate() {
        assert!(matches!(
            NormalizedRect::new(f32::NAN, 0.0, 0.5, 0.5),
            Err(RectError::NonFinite { .. })
        ));
        assert!(matches!(
            NormalizedRect::new(0.0, f32::INFINITY, 0.5, 0.5),
            Err(RectError::NonFinite { .. })
        ));
        assert!(matches!(
            NormalizedRect::new(-0.01, 0.0, 0.5, 0.5),
            Err(RectError::OutOfRange { .. })
        ));
        assert!(matches!(
            NormalizedRect::new(0.0, 0.0, 1.01, 0.5),
            Err(RectError::OutOfRange { .. })
        ));
        assert!(matches!(
            NormalizedRect::new(0.5, 0.1, 0.5, 0.9),
            Err(RectError::Degenerate { .. })
        ));
        assert!(matches!(
            NormalizedRect::new(0.2, 0.8, 0.9, 0.3),
            Err(RectError::Degenerate { .. })
        ));
    }

    #[test]
    fn normalized_rect_clamped_handles_edge_values() {
        let r = NormalizedRect::clamped(-0.1, -0.2, 1.2, 1.1).unwrap();
        assert_eq!(r.x0, 0.0);
        assert_eq!(r.y0, 0.0);
        assert_eq!(r.x1, 1.0);
        assert_eq!(r.y1, 1.0);
        assert!(matches!(
            NormalizedRect::clamped(1.2, 0.0, 1.5, 0.5),
            Err(RectError::Degenerate { .. })
        ));
    }

    #[test]
    fn block_type_counts_match_docvortex_spec() {
        let all_top = [
            BlockType::Image,
            BlockType::Table,
            BlockType::Chart,
            BlockType::Text,
            BlockType::Equation,
            BlockType::List,
            BlockType::Index,
            BlockType::Code,
            BlockType::RefText,
            BlockType::Header,
            BlockType::Footer,
            BlockType::PageNumber,
            BlockType::AsideText,
            BlockType::PageFootnote,
            BlockType::DocTitle,
            BlockType::ParagraphTitle,
        ];
        assert_eq!(all_top.len(), 16);
        assert!(all_top.iter().all(|b| b.is_top_level()));
        assert!(!BlockType::TableBody.is_top_level());
    }

    #[test]
    fn capability_id_has_all_eight_capabilities() {
        assert_eq!(CapabilityId::ALL.len(), 8);
        assert_eq!(CapabilityId::Ocr.as_str(), "ocr");
        assert_eq!(CapabilityId::Postprocess.as_str(), "postprocess");
    }

    #[test]
    fn normalized_rect_serde_enforces_invariants_and_normalizes_neg_zero() {
        let bad_payloads = [
            r#"{"x0":-5.0,"y0":2.0,"x1":0.1,"y1":0.1}"#,
            r#"{"x0":0.8,"y0":0.1,"x1":0.2,"y1":0.9}"#,
            r#"{"x0":0.2,"y0":0.5,"x1":0.8,"y1":0.5}"#,
            r#"{"x0":0.0,"y0":0.0,"x1":1.5,"y1":0.5}"#,
            r#"{"x0":"NaN","y0":0.0,"x1":0.5,"y1":0.5}"#,
        ];
        for raw in bad_payloads {
            assert!(
                serde_json::from_str::<NormalizedRect>(raw).is_err(),
                "serde_json must reject {raw}"
            );
        }

        let valid = r#"{"x0":-0.0,"y0":-0.0,"x1":1.0,"y1":1.0}"#;
        let r1: NormalizedRect = serde_json::from_str(valid).unwrap();
        assert!(!r1.x0.is_sign_negative() && !r1.y0.is_sign_negative());

        let r3 = NormalizedRect::new(-0.0, -0.0, 0.5, 0.5).unwrap();
        assert!(!r3.x0.is_sign_negative() && !r3.y0.is_sign_negative());
    }
}
