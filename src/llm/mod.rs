pub mod anthropic;
pub mod gemini;
pub mod openai;
pub mod pricing;

use crate::crypto::SecretApiKey;
use reqwest::{Client, RequestBuilder, Response};
use std::error::Error as StdError;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Gemini,
    OpenAi,
    Anthropic,
    OpenRouter,
    OpenAiCompat,
}

impl Provider {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "gemini" | "google" => Some(Self::Gemini),
            "openai" | "gpt" => Some(Self::OpenAi),
            "anthropic" | "claude" => Some(Self::Anthropic),
            "openrouter" => Some(Self::OpenRouter),
            "openai_compat" | "openai-compat" | "compat" | "custom" => Some(Self::OpenAiCompat),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::OpenRouter => "openrouter",
            Self::OpenAiCompat => "openai_compat",
        }
    }

    pub fn short_code(&self) -> &'static str {
        match self {
            Self::Gemini => "g",
            Self::OpenAi => "o",
            Self::Anthropic => "a",
            Self::OpenRouter => "r",
            Self::OpenAiCompat => "c",
        }
    }

    pub fn from_short_code(code: &str) -> Option<Self> {
        match code {
            "g" => Some(Self::Gemini),
            "o" => Some(Self::OpenAi),
            "a" => Some(Self::Anthropic),
            "r" => Some(Self::OpenRouter),
            "c" => Some(Self::OpenAiCompat),
            _ => None,
        }
    }

    pub fn default_model(&self) -> &'static str {
        match self {
            Self::Gemini => "gemini-2.5-flash",
            Self::OpenAi => "gpt-4o-mini",
            Self::Anthropic => "claude-sonnet-4-20250514",
            Self::OpenRouter => "google/gemini-2.5-flash",
            Self::OpenAiCompat => "gpt-4o-mini",
        }
    }

    pub fn suggested_models(&self) -> &'static [&'static str] {
        match self {
            Self::Gemini => &[
                "gemini-2.5-flash",
                "gemini-2.5-pro",
                "gemini-2.5-flash-lite",
                "gemini-2.0-flash",
            ],
            Self::OpenAi => &["gpt-4o-mini", "gpt-4.1-mini", "gpt-4.1", "o3-mini"],
            Self::Anthropic => &[
                "claude-sonnet-4-20250514",
                "claude-3-5-haiku-latest",
                "claude-3-7-sonnet-latest",
            ],
            Self::OpenRouter => &[
                "google/gemini-2.5-flash",
                "anthropic/claude-sonnet-4",
                "openai/gpt-4o-mini",
            ],
            Self::OpenAiCompat => &["gpt-4o-mini", "llama-3.3-70b-versatile"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
pub struct ChatTurn {
    pub role: Role,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub system_prompt: String,
    pub messages: Vec<ChatTurn>,
    pub temperature: f32,
    pub max_output_tokens: u32,
    pub json_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub text: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("API key was rejected by {provider} (HTTP 401/403). Please check or rotate it with /setkey in DM.")]
    InvalidApiKey { provider: String },

    #[error("Rate limited by {provider} (HTTP 429). Please wait a moment and try again.")]
    RateLimited { provider: String },

    #[error("Model '{model}' was not found on {provider}. Switch models with /setmodel in DM.")]
    ModelNotFound { provider: String, model: String },

    #[error("{provider} returned HTTP {status}: {message}")]
    ProviderError {
        provider: String,
        status: u16,
        message: String,
    },

    #[error("Network error calling LLM provider: {0}")]
    Network(String),

    #[error("{provider} returned an empty response")]
    EmptyResponse { provider: String },
}

impl LlmError {
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidApiKey { .. } => "invalid_api_key",
            Self::RateLimited { .. } => "rate_limited",
            Self::ModelNotFound { .. } => "model_not_found",
            Self::ProviderError { .. } => "provider_error",
            Self::Network(_) => "network_error",
            Self::EmptyResponse { .. } => "empty_response",
        }
    }
}

#[derive(Clone)]
pub struct LlmClient {
    http: Client,
}

impl Default for LlmClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LlmClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(15))
            .pool_idle_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(2)
            .tcp_keepalive(Duration::from_secs(30))
            .http2_keep_alive_interval(Duration::from_secs(20))
            .http2_keep_alive_while_idle(true)
            .user_agent("cicerone-telegram-bot/0.1")
            .build()
            .expect("Failed to build reqwest client");
        Self { http }
    }

    pub async fn complete(
        &self,
        provider: Provider,
        api_key: &SecretApiKey,
        model: &str,
        custom_base_url: Option<&str>,
        req: &LlmRequest,
    ) -> Result<LlmResponse, LlmError> {
        match provider {
            Provider::Gemini => {
                let base = custom_base_url
                    .unwrap_or("https://generativelanguage.googleapis.com")
                    .trim_end_matches('/');
                gemini::complete(&self.http, base, api_key.expose(), model, req).await
            }
            Provider::OpenAi => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                openai::complete(&self.http, "openai", base, api_key.expose(), model, req, false)
                    .await
            }
            Provider::OpenRouter => {
                let base = custom_base_url
                    .unwrap_or("https://openrouter.ai/api/v1")
                    .trim_end_matches('/');
                openai::complete(
                    &self.http,
                    "openrouter",
                    base,
                    api_key.expose(),
                    model,
                    req,
                    true,
                )
                .await
            }
            Provider::OpenAiCompat => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                openai::complete(
                    &self.http,
                    "openai_compat",
                    base,
                    api_key.expose(),
                    model,
                    req,
                    false,
                )
                .await
            }
            Provider::Anthropic => {
                let base = custom_base_url
                    .unwrap_or("https://api.anthropic.com")
                    .trim_end_matches('/');
                anthropic::complete(&self.http, base, api_key.expose(), model, req).await
            }
        }
    }

    /// Streams tokens via SSE, forwarding text deltas over `delta_tx` as they arrive
    /// and returning the full assembled text + final provider token usage.
    pub async fn complete_stream(
        &self,
        provider: Provider,
        api_key: &SecretApiKey,
        model: &str,
        custom_base_url: Option<&str>,
        req: &LlmRequest,
        delta_tx: UnboundedSender<String>,
    ) -> Result<LlmResponse, LlmError> {
        match provider {
            Provider::Gemini => {
                let base = custom_base_url
                    .unwrap_or("https://generativelanguage.googleapis.com")
                    .trim_end_matches('/');
                gemini::complete_stream(&self.http, base, api_key.expose(), model, req, delta_tx)
                    .await
            }
            Provider::OpenAi => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                openai::complete_stream(
                    &self.http,
                    "openai",
                    base,
                    api_key.expose(),
                    model,
                    req,
                    false,
                    true,
                    delta_tx,
                )
                .await
            }
            Provider::OpenRouter => {
                let base = custom_base_url
                    .unwrap_or("https://openrouter.ai/api/v1")
                    .trim_end_matches('/');
                openai::complete_stream(
                    &self.http,
                    "openrouter",
                    base,
                    api_key.expose(),
                    model,
                    req,
                    true,
                    true,
                    delta_tx,
                )
                .await
            }
            Provider::OpenAiCompat => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                match openai::complete_stream(
                    &self.http,
                    "openai_compat",
                    base,
                    api_key.expose(),
                    model,
                    req,
                    false,
                    false,
                    delta_tx.clone(),
                )
                .await
                {
                    Ok(resp) => Ok(resp),
                    Err(LlmError::ProviderError { status: 400, .. }) => {
                        // Graceful fallback if custom OpenAI-compatible server doesn't support SSE streaming
                        let resp = openai::complete(
                            &self.http,
                            "openai_compat",
                            base,
                            api_key.expose(),
                            model,
                            req,
                            false,
                        )
                        .await?;
                        let _ = delta_tx.send(resp.text.clone());
                        Ok(resp)
                    }
                    Err(err) => Err(err),
                }
            }
            Provider::Anthropic => {
                let base = custom_base_url
                    .unwrap_or("https://api.anthropic.com")
                    .trim_end_matches('/');
                anthropic::complete_stream(
                    &self.http,
                    base,
                    api_key.expose(),
                    model,
                    req,
                    delta_tx,
                )
                .await
            }
        }
    }

    /// Queries the provider's live Models API using the user's API key.
    pub async fn list_models(
        &self,
        provider: Provider,
        api_key: &SecretApiKey,
        custom_base_url: Option<&str>,
    ) -> Result<Vec<ModelInfo>, LlmError> {
        match provider {
            Provider::Gemini => {
                let base = custom_base_url
                    .unwrap_or("https://generativelanguage.googleapis.com")
                    .trim_end_matches('/');
                gemini::list_models(&self.http, base, api_key.expose()).await
            }
            Provider::OpenAi => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                openai::list_models(&self.http, "openai", base, api_key.expose(), true).await
            }
            Provider::OpenRouter => {
                let base = custom_base_url
                    .unwrap_or("https://openrouter.ai/api/v1")
                    .trim_end_matches('/');
                openai::list_models(&self.http, "openrouter", base, api_key.expose(), false).await
            }
            Provider::OpenAiCompat => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                openai::list_models(&self.http, "openai_compat", base, api_key.expose(), false)
                    .await
            }
            Provider::Anthropic => {
                let base = custom_base_url
                    .unwrap_or("https://api.anthropic.com")
                    .trim_end_matches('/');
                anthropic::list_models(&self.http, base, api_key.expose()).await
            }
        }
    }

    /// Lightweight zero-token API key validation ping.
    pub async fn validate_key(
        &self,
        provider: Provider,
        raw_api_key: &str,
        custom_base_url: Option<&str>,
    ) -> Result<(), LlmError> {
        match provider {
            Provider::Gemini => {
                let base = custom_base_url
                    .unwrap_or("https://generativelanguage.googleapis.com")
                    .trim_end_matches('/');
                gemini::validate_key(&self.http, base, raw_api_key).await
            }
            Provider::OpenAi => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                openai::validate_key(&self.http, "openai", base, raw_api_key).await
            }
            Provider::OpenRouter => {
                let base = custom_base_url
                    .unwrap_or("https://openrouter.ai/api/v1")
                    .trim_end_matches('/');
                openai::validate_key(&self.http, "openrouter", base, raw_api_key).await
            }
            Provider::OpenAiCompat => {
                let base = custom_base_url
                    .unwrap_or("https://api.openai.com/v1")
                    .trim_end_matches('/');
                // Some custom OpenAI-compatible servers don't expose /models; only fail on 401/403
                match openai::validate_key(&self.http, "openai_compat", base, raw_api_key).await {
                    Ok(()) => Ok(()),
                    Err(e @ LlmError::InvalidApiKey { .. }) => Err(e),
                    Err(e @ LlmError::Network(_)) => Err(e),
                    Err(_) => Ok(()),
                }
            }
            Provider::Anthropic => {
                let base = custom_base_url
                    .unwrap_or("https://api.anthropic.com")
                    .trim_end_matches('/');
                anthropic::validate_key(&self.http, base, raw_api_key).await
            }
        }
    }
}

pub(crate) fn format_reqwest_error(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut current: Option<&(dyn StdError + 'static)> = err.source();
    while let Some(src) = current {
        let s = src.to_string();
        if !parts.last().map(|p| p == &s).unwrap_or(false) {
            parts.push(s);
        }
        current = src.source();
    }
    if err.is_timeout() && !parts.iter().any(|p| p.to_lowercase().contains("timed out")) {
        parts.push("request timed out".to_string());
    }
    parts.join(" -> ")
}

/// Sends an HTTP request with one automatic retry on transient connection / stale-socket errors.
pub(crate) async fn send_with_retry<F>(build_req: F) -> Result<Response, LlmError>
where
    F: Fn() -> RequestBuilder,
{
    match build_req().send().await {
        Ok(resp) => Ok(resp),
        Err(first_err) => {
            let should_retry = !first_err.is_timeout()
                && (first_err.is_connect() || first_err.is_request() || first_err.is_body());
            if !should_retry {
                return Err(LlmError::Network(format_reqwest_error(&first_err)));
            }
            tracing::warn!(
                error = %format_reqwest_error(&first_err),
                "Transient LLM connection error; retrying once on a fresh connection"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
            build_req()
                .send()
                .await
                .map_err(|e| LlmError::Network(format_reqwest_error(&e)))
        }
    }
}

/// Reads Server-Sent Events (`data: ...` lines) incrementally from a `reqwest::Response`,
/// invoking `on_data` for every complete `data:` payload.
pub(crate) async fn read_sse_stream<F>(mut resp: Response, mut on_data: F) -> Result<(), LlmError>
where
    F: FnMut(&str),
{
    let mut buf: Vec<u8> = Vec::with_capacity(4096);

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| LlmError::Network(format_reqwest_error(&e)))?
    {
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if let Some(payload) = trimmed.strip_prefix("data:") {
                let data = payload.trim();
                if !data.is_empty() {
                    on_data(data);
                }
            }
        }
    }

    if !buf.is_empty() {
        let line = String::from_utf8_lossy(&buf);
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(payload) = trimmed.strip_prefix("data:") {
            let data = payload.trim();
            if !data.is_empty() {
                on_data(data);
            }
        }
    }

    Ok(())
}

pub(crate) fn map_http_error(provider: &str, model: &str, status: u16, body: &str) -> LlmError {
    match status {
        401 | 403 => LlmError::InvalidApiKey {
            provider: provider.to_string(),
        },
        404 => LlmError::ModelNotFound {
            provider: provider.to_string(),
            model: model.to_string(),
        },
        429 => LlmError::RateLimited {
            provider: provider.to_string(),
        },
        _ => {
            let truncated: String = body.chars().take(240).collect();
            LlmError::ProviderError {
                provider: provider.to_string(),
                status,
                message: truncated,
            }
        }
    }
}
