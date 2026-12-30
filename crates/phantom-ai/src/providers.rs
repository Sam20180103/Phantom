use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub const KEYRING_SERVICE: &str = "terax-ai";
pub const COMPAT_MODEL_PREFIX: &str = "compat-";
pub const DEFAULT_MODEL_ID: &str = "gpt-5.4-mini";
pub const DEFAULT_CONTEXT_LIMIT: u32 = 128_000;

pub const OPENAI_DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
pub const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";
pub const GOOGLE_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const XAI_DEFAULT_BASE_URL: &str = "https://api.x.ai/v1";
pub const CEREBRAS_DEFAULT_BASE_URL: &str = "https://api.cerebras.ai/v1";
pub const GROQ_DEFAULT_BASE_URL: &str = "https://api.groq.com/openai/v1";
pub const DEEPSEEK_DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
pub const MISTRAL_DEFAULT_BASE_URL: &str = "https://api.mistral.ai/v1";
pub const OPENROUTER_DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";
pub const OPENAI_COMPATIBLE_DEFAULT_BASE_URL: &str = "";
pub const LMSTUDIO_DEFAULT_BASE_URL: &str = "http://localhost:1234/v1";
pub const MLX_DEFAULT_BASE_URL: &str = "http://127.0.0.1:8080/v1";
pub const OLLAMA_DEFAULT_BASE_URL: &str = "http://localhost:11434/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderId {
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "google")]
    Google,
    #[serde(rename = "xai")]
    Xai,
    #[serde(rename = "cerebras")]
    Cerebras,
    #[serde(rename = "groq")]
    Groq,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "mistral")]
    Mistral,
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
    #[serde(rename = "lmstudio")]
    LmStudio,
    #[serde(rename = "mlx")]
    Mlx,
    #[serde(rename = "ollama")]
    Ollama,
}

impl ProviderId {
    pub const ALL: &'static [ProviderId] = &[
        ProviderId::OpenAi,
        ProviderId::Anthropic,
        ProviderId::Google,
        ProviderId::Xai,
        ProviderId::Cerebras,
        ProviderId::Groq,
        ProviderId::DeepSeek,
        ProviderId::Mistral,
        ProviderId::OpenRouter,
        ProviderId::OpenAiCompatible,
        ProviderId::LmStudio,
        ProviderId::Mlx,
        ProviderId::Ollama,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Google => "google",
            Self::Xai => "xai",
            Self::Cerebras => "cerebras",
            Self::Groq => "groq",
            Self::DeepSeek => "deepseek",
            Self::Mistral => "mistral",
            Self::OpenRouter => "openrouter",
            Self::OpenAiCompatible => "openai-compatible",
            Self::LmStudio => "lmstudio",
            Self::Mlx => "mlx",
            Self::Ollama => "ollama",
        }
    }

    pub const fn spec(self) -> &'static ProviderSpec {
        provider_spec(self)
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProviderId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "openai" => Ok(Self::OpenAi),
            "anthropic" => Ok(Self::Anthropic),
            "google" => Ok(Self::Google),
            "xai" => Ok(Self::Xai),
            "cerebras" => Ok(Self::Cerebras),
            "groq" => Ok(Self::Groq),
            "deepseek" => Ok(Self::DeepSeek),
            "mistral" => Ok(Self::Mistral),
            "openrouter" => Ok(Self::OpenRouter),
            "openai-compatible" => Ok(Self::OpenAiCompatible),
            "lmstudio" => Ok(Self::LmStudio),
            "mlx" => Ok(Self::Mlx),
            "ollama" => Ok(Self::Ollama),
            _ => Err(format!("unknown provider: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderLocality {
    Cloud,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyPolicy {
    Required,
    Optional,
    NotUsed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProviderSpec {
    pub id: ProviderId,
    pub label: &'static str,
    pub locality: ProviderLocality,
    pub keyring_account: &'static str,
    pub key_prefix: Option<&'static str>,
    pub key_policy: KeyPolicy,
    pub default_base_url: &'static str,
    pub default_model_id: &'static str,
    pub console_url: &'static str,
    pub freeform_model_id: bool,
    pub allow_private_network: bool,
}

impl ProviderSpec {
    pub const fn requires_api_key(&self) -> bool {
        matches!(self.key_policy, KeyPolicy::Required)
    }

    pub const fn supports_api_key(&self) -> bool {
        !matches!(self.key_policy, KeyPolicy::NotUsed)
    }

    pub const fn is_local(&self) -> bool {
        matches!(self.locality, ProviderLocality::Local)
    }
}

pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: ProviderId::OpenAi,
        label: "OpenAI",
        locality: ProviderLocality::Cloud,
        keyring_account: "openai-api-key",
        key_prefix: Some("sk-"),
        key_policy: KeyPolicy::Required,
        default_base_url: OPENAI_DEFAULT_BASE_URL,
        default_model_id: "gpt-5.4-mini",
        console_url: "https://platform.openai.com/api-keys",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::Anthropic,
        label: "Anthropic",
        locality: ProviderLocality::Cloud,
        keyring_account: "anthropic-api-key",
        key_prefix: Some("sk-ant-"),
        key_policy: KeyPolicy::Required,
        default_base_url: ANTHROPIC_DEFAULT_BASE_URL,
        default_model_id: "claude-sonnet-5",
        console_url: "https://console.anthropic.com/settings/keys",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::Google,
        label: "Google",
        locality: ProviderLocality::Cloud,
        keyring_account: "google-api-key",
        key_prefix: None,
        key_policy: KeyPolicy::Required,
        default_base_url: GOOGLE_DEFAULT_BASE_URL,
        default_model_id: "gemini-3.5-flash",
        console_url: "https://aistudio.google.com/apikey",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::Xai,
        label: "xAI",
        locality: ProviderLocality::Cloud,
        keyring_account: "xai-api-key",
        key_prefix: Some("xai-"),
        key_policy: KeyPolicy::Required,
        default_base_url: XAI_DEFAULT_BASE_URL,
        default_model_id: "grok-4.5",
        console_url: "https://console.x.ai/",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::Cerebras,
        label: "Cerebras",
        locality: ProviderLocality::Cloud,
        keyring_account: "cerebras-api-key",
        key_prefix: Some("csk-"),
        key_policy: KeyPolicy::Required,
        default_base_url: CEREBRAS_DEFAULT_BASE_URL,
        default_model_id: "gpt-oss-120b",
        console_url: "https://cloud.cerebras.ai/",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::Groq,
        label: "Groq",
        locality: ProviderLocality::Cloud,
        keyring_account: "groq-api-key",
        key_prefix: Some("gsk_"),
        key_policy: KeyPolicy::Required,
        default_base_url: GROQ_DEFAULT_BASE_URL,
        default_model_id: "llama-3.3-70b-versatile",
        console_url: "https://console.groq.com/keys",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::DeepSeek,
        label: "DeepSeek",
        locality: ProviderLocality::Cloud,
        keyring_account: "deepseek-api-key",
        key_prefix: Some("sk-"),
        key_policy: KeyPolicy::Required,
        default_base_url: DEEPSEEK_DEFAULT_BASE_URL,
        default_model_id: "deepseek-v4-pro",
        console_url: "https://platform.deepseek.com/api_keys",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::Mistral,
        label: "Mistral",
        locality: ProviderLocality::Cloud,
        keyring_account: "mistral-api-key",
        key_prefix: None,
        key_policy: KeyPolicy::Required,
        default_base_url: MISTRAL_DEFAULT_BASE_URL,
        default_model_id: "mistral-large-latest",
        console_url: "https://console.mistral.ai/api-keys/",
        freeform_model_id: false,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::OpenRouter,
        label: "OpenRouter",
        locality: ProviderLocality::Cloud,
        keyring_account: "openrouter-api-key",
        key_prefix: Some("sk-or-"),
        key_policy: KeyPolicy::Required,
        default_base_url: OPENROUTER_DEFAULT_BASE_URL,
        default_model_id: "openrouter-custom",
        console_url: "https://openrouter.ai/keys",
        freeform_model_id: true,
        allow_private_network: false,
    },
    ProviderSpec {
        id: ProviderId::OpenAiCompatible,
        label: "OpenAI Compatible",
        locality: ProviderLocality::Cloud,
        keyring_account: "openai-compatible-api-key",
        key_prefix: None,
        key_policy: KeyPolicy::Optional,
        default_base_url: OPENAI_COMPATIBLE_DEFAULT_BASE_URL,
        default_model_id: "openai-compatible-custom",
        console_url: "https://platform.openai.com/docs/api-reference",
        freeform_model_id: true,
        allow_private_network: true,
    },
    ProviderSpec {
        id: ProviderId::LmStudio,
        label: "LM Studio",
        locality: ProviderLocality::Local,
        keyring_account: "",
        key_prefix: None,
        key_policy: KeyPolicy::NotUsed,
        default_base_url: LMSTUDIO_DEFAULT_BASE_URL,
        default_model_id: "lmstudio-local",
        console_url: "https://lmstudio.ai/docs/basics/server",
        freeform_model_id: true,
        allow_private_network: true,
    },
    ProviderSpec {
        id: ProviderId::Mlx,
        label: "MLX",
        locality: ProviderLocality::Local,
        keyring_account: "",
        key_prefix: None,
        key_policy: KeyPolicy::NotUsed,
        default_base_url: MLX_DEFAULT_BASE_URL,
        default_model_id: "mlx-local",
        console_url: "https://github.com/ml-explore/mlx-lm/blob/main/mlx_lm/SERVER.md",
        freeform_model_id: true,
        allow_private_network: true,
    },
    ProviderSpec {
        id: ProviderId::Ollama,
        label: "Ollama",
        locality: ProviderLocality::Local,
        keyring_account: "",
        key_prefix: None,
        key_policy: KeyPolicy::NotUsed,
        default_base_url: OLLAMA_DEFAULT_BASE_URL,
        default_model_id: "ollama-local",
        console_url: "https://ollama.com/download",
        freeform_model_id: true,
        allow_private_network: true,
    },
];

pub const fn provider_spec(id: ProviderId) -> &'static ProviderSpec {
    match id {
        ProviderId::OpenAi => &PROVIDERS[0],
        ProviderId::Anthropic => &PROVIDERS[1],
        ProviderId::Google => &PROVIDERS[2],
        ProviderId::Xai => &PROVIDERS[3],
        ProviderId::Cerebras => &PROVIDERS[4],
        ProviderId::Groq => &PROVIDERS[5],
        ProviderId::DeepSeek => &PROVIDERS[6],
        ProviderId::Mistral => &PROVIDERS[7],
        ProviderId::OpenRouter => &PROVIDERS[8],
        ProviderId::OpenAiCompatible => &PROVIDERS[9],
        ProviderId::LmStudio => &PROVIDERS[10],
        ProviderId::Mlx => &PROVIDERS[11],
        ProviderId::Ollama => &PROVIDERS[12],
    }
}

pub const fn all_providers() -> &'static [ProviderSpec] {
    PROVIDERS
}

pub fn cloud_providers() -> impl Iterator<Item = &'static ProviderSpec> {
    PROVIDERS
        .iter()
        .filter(|spec| matches!(spec.locality, ProviderLocality::Cloud))
}

pub fn local_providers() -> impl Iterator<Item = &'static ProviderSpec> {
    PROVIDERS
        .iter()
        .filter(|spec| matches!(spec.locality, ProviderLocality::Local))
}

pub const fn provider_needs_key(id: ProviderId) -> bool {
    provider_spec(id).requires_api_key()
}

pub const fn provider_supports_key(id: ProviderId) -> bool {
    provider_spec(id).supports_api_key()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model_id: String,
    pub context_limit: u32,
}

pub fn compat_model_id(endpoint_id: &str) -> String {
    format!("{COMPAT_MODEL_PREFIX}{endpoint_id}")
}

pub fn is_compat_model_id(model_id: &str) -> bool {
    model_id.starts_with(COMPAT_MODEL_PREFIX)
}

pub fn endpoint_id_from_compat_model(model_id: &str) -> Option<&str> {
    model_id.strip_prefix(COMPAT_MODEL_PREFIX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ModelSpec {
    pub id: &'static str,
    pub provider: ProviderId,
    pub context_limit: u32,
    pub supports_temperature: bool,
    pub is_reasoning: bool,
}

pub const MODELS: &[ModelSpec] = &[
    ModelSpec { id: "gpt-5.6", provider: ProviderId::OpenAi, context_limit: 1_050_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "gpt-5.6-terra", provider: ProviderId::OpenAi, context_limit: 1_050_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "gpt-5.6-luna", provider: ProviderId::OpenAi, context_limit: 1_050_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "gpt-5.5", provider: ProviderId::OpenAi, context_limit: 1_050_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "gpt-5.5-pro", provider: ProviderId::OpenAi, context_limit: 1_050_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "gpt-5.4-mini", provider: ProviderId::OpenAi, context_limit: 400_000, supports_temperature: false, is_reasoning: false },
    ModelSpec { id: "gpt-5.4-nano", provider: ProviderId::OpenAi, context_limit: 400_000, supports_temperature: false, is_reasoning: false },
    ModelSpec { id: "gpt-5.3-codex", provider: ProviderId::OpenAi, context_limit: 400_000, supports_temperature: false, is_reasoning: false },
    ModelSpec { id: "gpt-4.1-mini", provider: ProviderId::OpenAi, context_limit: 128_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "claude-fable-5", provider: ProviderId::Anthropic, context_limit: 1_000_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "claude-sonnet-5", provider: ProviderId::Anthropic, context_limit: 1_000_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "claude-opus-4-8", provider: ProviderId::Anthropic, context_limit: 1_000_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "claude-opus-4-7", provider: ProviderId::Anthropic, context_limit: 1_000_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "claude-sonnet-4-6", provider: ProviderId::Anthropic, context_limit: 1_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "claude-haiku-4-5", provider: ProviderId::Anthropic, context_limit: 200_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "claude-opus-4-6", provider: ProviderId::Anthropic, context_limit: 1_000_000, supports_temperature: false, is_reasoning: true },
    ModelSpec { id: "gemini-3.5-flash", provider: ProviderId::Google, context_limit: 1_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "gemini-3.1-flash-lite", provider: ProviderId::Google, context_limit: 1_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "gemini-3.1-pro-preview", provider: ProviderId::Google, context_limit: 1_000_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "gemini-3-flash-preview", provider: ProviderId::Google, context_limit: 1_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "gemini-2.5-pro", provider: ProviderId::Google, context_limit: 1_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "gemini-2.5-flash", provider: ProviderId::Google, context_limit: 1_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "grok-4.5", provider: ProviderId::Xai, context_limit: 500_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "grok-4.20-reasoning", provider: ProviderId::Xai, context_limit: 2_000_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "grok-4.20-non-reasoning", provider: ProviderId::Xai, context_limit: 2_000_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "grok-4-fast-reasoning", provider: ProviderId::Xai, context_limit: 2_000_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "grok-4.3", provider: ProviderId::Xai, context_limit: 1_000_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "grok-build-0.1", provider: ProviderId::Xai, context_limit: 256_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "deepseek-v4-pro", provider: ProviderId::DeepSeek, context_limit: 1_000_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "deepseek-v4-flash", provider: ProviderId::DeepSeek, context_limit: 1_000_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "deepseek-reasoner", provider: ProviderId::DeepSeek, context_limit: 128_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "mistral-large-latest", provider: ProviderId::Mistral, context_limit: 131_072, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "mistral-medium-latest", provider: ProviderId::Mistral, context_limit: 32_768, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "codestral-latest", provider: ProviderId::Mistral, context_limit: 256_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "gpt-oss-120b", provider: ProviderId::Cerebras, context_limit: 128_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "llama3.3-70b", provider: ProviderId::Cerebras, context_limit: 128_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "qwen-3-32b", provider: ProviderId::Cerebras, context_limit: 32_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "openai/gpt-oss-20b", provider: ProviderId::Groq, context_limit: 128_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "llama-3.3-70b-versatile", provider: ProviderId::Groq, context_limit: 128_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "deepseek-r1-distill-llama-70b", provider: ProviderId::Groq, context_limit: 128_000, supports_temperature: true, is_reasoning: true },
    ModelSpec { id: "openrouter-custom", provider: ProviderId::OpenRouter, context_limit: 256_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "openai-compatible-custom", provider: ProviderId::OpenAiCompatible, context_limit: 128_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "lmstudio-local", provider: ProviderId::LmStudio, context_limit: 32_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "mlx-local", provider: ProviderId::Mlx, context_limit: 32_000, supports_temperature: true, is_reasoning: false },
    ModelSpec { id: "ollama-local", provider: ProviderId::Ollama, context_limit: 32_000, supports_temperature: true, is_reasoning: false },
];

pub fn find_model(model_id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|m| m.id == model_id)
}

pub fn resolve_provider_for_model(model_id: &str) -> Option<ProviderId> {
    if is_compat_model_id(model_id) {
        return Some(ProviderId::OpenAiCompatible);
    }
    find_model(model_id).map(|m| m.provider)
}

pub fn model_context_limit(model_id: &str, compat_override: Option<u32>) -> u32 {
    if is_compat_model_id(model_id) {
        return compat_override.unwrap_or(DEFAULT_CONTEXT_LIMIT);
    }
    if model_id == "openai-compatible-custom" {
        if let Some(limit) = compat_override {
            return limit;
        }
    }
    find_model(model_id)
        .map(|m| m.context_limit)
        .unwrap_or(DEFAULT_CONTEXT_LIMIT)
}

pub fn model_supports_temperature(provider: ProviderId, model_id: &str) -> bool {
    MODELS
        .iter()
        .find(|m| m.provider == provider && m.id == model_id)
        .map(|m| m.supports_temperature)
        .unwrap_or(true)
}

pub fn model_uses_reasoning_tokens(provider: ProviderId, model_id: &str) -> bool {
    if MODELS
        .iter()
        .find(|m| m.provider == provider && m.id == model_id)
        .is_some_and(|m| m.is_reasoning)
    {
        return true;
    }
    if provider == ProviderId::OpenAi {
        if let Some(rest) = model_id.strip_prefix("gpt-5") {
            if rest.is_empty() || rest.starts_with('.') || rest.starts_with('-') {
                return true;
            }
        }
    }
    contains_ascii_word_ignore_case(model_id, "gpt-oss")
}

fn contains_ascii_word_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    for start in 0..=(h.len() - n.len()) {
        let matches = h[start..start + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b));
        if !matches {
            continue;
        }
        let left_ok = start == 0 || !is_word_byte(h[start - 1]);
        let right_idx = start + n.len();
        let right_ok = right_idx == h.len() || !is_word_byte(h[right_idx]);
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseUrlError {
    Missing,
    ControlOrWhitespace,
    UnsupportedScheme,
    InsecureSchemeNotAllowed,
    UserInfoNotAllowed,
    QueryOrFragmentNotAllowed,
    MissingHost,
    InvalidHost,
    InvalidPort,
    MetadataHostDenied,
}

impl fmt::Display for BaseUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::Missing => "base URL is required",
            Self::ControlOrWhitespace => "base URL must not contain whitespace or control bytes",
            Self::UnsupportedScheme => "base URL must use http:// or https://",
            Self::InsecureSchemeNotAllowed => "cloud provider base URL must use https://",
            Self::UserInfoNotAllowed => "base URL must not embed credentials",
            Self::QueryOrFragmentNotAllowed => "base URL must not include query or fragment",
            Self::MissingHost => "base URL must include a host",
            Self::InvalidHost => "base URL host is invalid",
            Self::InvalidPort => "base URL port must be in 1..=65535",
            Self::MetadataHostDenied => "cloud metadata endpoints are denied",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for BaseUrlError {}

pub fn validate_base_url(provider: ProviderId, raw: &str) -> Result<String, BaseUrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BaseUrlError::Missing);
    }
    if trimmed
        .bytes()
        .any(|b| b <= 0x20 || b == 0x7f || b == b'\\')
    {
        return Err(BaseUrlError::ControlOrWhitespace);
    }

    let (scheme, rest) = if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "https://") {
        ("https", rest)
    } else if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "http://") {
        ("http", rest)
    } else {
        return Err(BaseUrlError::UnsupportedScheme);
    };

    let spec = provider_spec(provider);
    if scheme == "http" && !spec.allow_private_network {
        return Err(BaseUrlError::InsecureSchemeNotAllowed);
    }

    if rest.contains('?') || rest.contains('#') {
        return Err(BaseUrlError::QueryOrFragmentNotAllowed);
    }

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };

    if authority.is_empty() {
        return Err(BaseUrlError::MissingHost);
    }
    if authority.contains('@') {
        return Err(BaseUrlError::UserInfoNotAllowed);
    }

    let (host, port) = parse_authority(authority)?;
    if is_metadata_host(host) {
        return Err(BaseUrlError::MetadataHostDenied);
    }

    let normalized_path = path.trim_end_matches('/');
    let mut normalized = String::with_capacity(trimmed.len());
    normalized.push_str(scheme);
    normalized.push_str("://");
    normalized.push_str(&host.to_ascii_lowercase());
    if let Some(p) = port {
        normalized.push(':');
        normalized.push_str(&p.to_string());
    }
    normalized.push_str(normalized_path);
    Ok(normalized)
}

pub fn resolve_effective_base_url(
    provider: ProviderId,
    override_url: Option<&str>,
) -> Result<String, BaseUrlError> {
    if let Some(raw) = override_url {
        if !raw.trim().is_empty() {
            return validate_base_url(provider, raw);
        }
    }
    validate_base_url(provider, provider_spec(provider).default_base_url)
}

fn strip_ascii_prefix_ignore_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = input.as_bytes();
    let p = prefix.as_bytes();
    if bytes.len() < p.len() {
        return None;
    }
    if bytes[..p.len()]
        .iter()
        .zip(p.iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        Some(&input[p.len()..])
    } else {
        None
    }
}

fn parse_authority(authority: &str) -> Result<(&str, Option<u16>), BaseUrlError> {
    if authority.starts_with('[') {
        let end = authority.find(']').ok_or(BaseUrlError::InvalidHost)?;
        let inside = &authority[1..end];
        if inside.is_empty()
            || !inside
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err(BaseUrlError::InvalidHost);
        }
        let host = &authority[..=end];
        let after = &authority[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(port_str) = after.strip_prefix(':') {
            Some(parse_port(port_str)?)
        } else {
            return Err(BaseUrlError::InvalidHost);
        };
        return Ok((host, port));
    }

    let (host, port) = match authority.rfind(':') {
        Some(idx) => {
            if authority[..idx].contains(':') {
                return Err(BaseUrlError::InvalidHost);
            }
            (&authority[..idx], Some(parse_port(&authority[idx + 1..])?))
        }
        None => (authority, None),
    };

    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(BaseUrlError::InvalidHost);
    }

    Ok((host, port))
}

fn parse_port(raw: &str) -> Result<u16, BaseUrlError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BaseUrlError::InvalidPort);
    }
    let port: u16 = raw.parse().map_err(|_| BaseUrlError::InvalidPort)?;
    if port == 0 {
        return Err(BaseUrlError::InvalidPort);
    }
    Ok(port)
}

fn is_metadata_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    let bare = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    matches!(
        bare,
        "169.254.169.254"
            | "100.100.100.200"
            | "metadata.google.internal"
            | "metadata.goog"
            | "fd00:ec2::254"
            | "::ffff:169.254.169.254"
            | "::ffff:a9fe:a9fe"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_covers_all_thirteen_providers_in_order() {
        assert_eq!(all_providers().len(), 13);
        assert_eq!(ProviderId::ALL.len(), 13);
        for (idx, id) in ProviderId::ALL.iter().enumerate() {
            let spec = provider_spec(*id);
            assert_eq!(spec.id, *id);
            assert_eq!(PROVIDERS[idx].id, *id);
            assert_eq!(ProviderId::from_str(id.as_str()).unwrap(), *id);
            assert!(!spec.default_model_id.is_empty());
            assert!(find_model(spec.default_model_id).is_some());
        }
    }

    #[test]
    fn cloud_and_local_provider_splits_and_key_policies_match_phantom() {
        let clouds: Vec<ProviderId> = cloud_providers().map(|p| p.id).collect();
        let locals: Vec<ProviderId> = local_providers().map(|p| p.id).collect();
        assert_eq!(clouds.len(), 10);
        assert_eq!(locals, vec![ProviderId::LmStudio, ProviderId::Mlx, ProviderId::Ollama]);

        for id in [
            ProviderId::OpenAi,
            ProviderId::Anthropic,
            ProviderId::Google,
            ProviderId::Xai,
            ProviderId::Cerebras,
            ProviderId::Groq,
            ProviderId::DeepSeek,
            ProviderId::Mistral,
            ProviderId::OpenRouter,
        ] {
            assert!(provider_needs_key(id), "{id} must require key");
            assert!(provider_supports_key(id), "{id} must support key");
            assert!(!provider_spec(id).keyring_account.is_empty());
        }

        assert!(!provider_needs_key(ProviderId::OpenAiCompatible));
        assert!(provider_supports_key(ProviderId::OpenAiCompatible));

        for id in [ProviderId::LmStudio, ProviderId::Mlx, ProviderId::Ollama] {
            assert!(!provider_needs_key(id), "{id} must not require key");
            assert!(!provider_supports_key(id), "{id} must not support key");
            assert!(provider_spec(id).keyring_account.is_empty());
            assert!(provider_spec(id).is_local());
        }
    }

    #[test]
    fn default_base_urls_validate_for_every_provider_except_compat() {
        for spec in all_providers() {
            if spec.id == ProviderId::OpenAiCompatible {
                assert_eq!(
                    resolve_effective_base_url(spec.id, None),
                    Err(BaseUrlError::Missing)
                );
            } else {
                let resolved = resolve_effective_base_url(spec.id, None)
                    .unwrap_or_else(|e| panic!("{} default URL failed: {e}", spec.id));
                assert_eq!(resolved, spec.default_base_url);
            }
        }
    }

    #[test]
    fn base_url_validation_enforces_scheme_host_port_and_ssrf_metadata_guards() {
        assert_eq!(
            validate_base_url(ProviderId::OpenAi, "https://API.OpenAI.com/v1/"),
            Ok("https://api.openai.com/v1".to_string())
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAi, "http://api.openai.com/v1"),
            Err(BaseUrlError::InsecureSchemeNotAllowed)
        );
        assert_eq!(
            validate_base_url(ProviderId::Ollama, "http://127.0.0.1:11434/v1/"),
            Ok("http://127.0.0.1:11434/v1".to_string())
        );
        assert_eq!(
            validate_base_url(ProviderId::LmStudio, "http://[::1]:1234/v1"),
            Ok("http://[::1]:1234/v1".to_string())
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "http://192.168.1.5:8000/v1"),
            Ok("http://192.168.1.5:8000/v1".to_string())
        );

        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "file:///etc/passwd"),
            Err(BaseUrlError::UnsupportedScheme)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "https://user:pass@example.com/v1"),
            Err(BaseUrlError::UserInfoNotAllowed)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "https://example.com/v1?key=1"),
            Err(BaseUrlError::QueryOrFragmentNotAllowed)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "https://example.com:0/v1"),
            Err(BaseUrlError::InvalidPort)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "http://169.254.169.254/latest/meta-data"),
            Err(BaseUrlError::MetadataHostDenied)
        );
        assert_eq!(
            validate_base_url(ProviderId::LmStudio, "http://metadata.google.internal/v1"),
            Err(BaseUrlError::MetadataHostDenied)
        );
        assert_eq!(
            validate_base_url(ProviderId::Mlx, "http://[fd00:ec2::254]/v1"),
            Err(BaseUrlError::MetadataHostDenied)
        );
        assert_eq!(
            validate_base_url(
                ProviderId::OpenAiCompatible,
                "http://[::ffff:169.254.169.254]/v1"
            ),
            Err(BaseUrlError::MetadataHostDenied)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "http://100.100.100.200/v1"),
            Err(BaseUrlError::MetadataHostDenied)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAi, "https://api.openai.com/v1\n"),
            Ok("https://api.openai.com/v1".to_string())
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAi, "https://api.openai.com/v1\nX-Inject: 1"),
            Err(BaseUrlError::ControlOrWhitespace)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "http://[::1/v1"),
            Err(BaseUrlError::InvalidHost)
        );
        assert_eq!(
            validate_base_url(ProviderId::OpenAiCompatible, "http://localhost:70000/v1"),
            Err(BaseUrlError::InvalidPort)
        );
        assert_eq!(
            resolve_effective_base_url(ProviderId::Ollama, Some("   ")),
            Ok(OLLAMA_DEFAULT_BASE_URL.to_string())
        );
    }

    #[test]
    fn compat_model_ids_and_model_capabilities_match_config_ts() {
        let mid = compat_model_id("ep1");
        assert!(is_compat_model_id(&mid));
        assert_eq!(endpoint_id_from_compat_model(&mid), Some("ep1"));
        assert_eq!(resolve_provider_for_model(&mid), Some(ProviderId::OpenAiCompatible));
        assert_eq!(model_context_limit(&mid, Some(64_000)), 64_000);
        assert_eq!(model_context_limit("gpt-5.6", None), 1_050_000);
        assert!(!model_supports_temperature(ProviderId::OpenAi, "gpt-5.6"));
        assert!(model_supports_temperature(ProviderId::OpenAi, "gpt-4.1-mini"));
        assert!(model_uses_reasoning_tokens(ProviderId::OpenAi, "gpt-5.4-nano"));
        assert!(model_uses_reasoning_tokens(ProviderId::Groq, "openai/gpt-oss-20b"));
    }

    #[test]
    fn provider_id_serde_round_trip_uses_exact_wire_names() {
        for id in ProviderId::ALL {
            let json = serde_json::to_string(id).unwrap();
            assert_eq!(json, format!("\"{}\"", id.as_str()));
            let parsed: ProviderId = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, *id);
        }
    }
}
