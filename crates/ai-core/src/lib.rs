use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

pub mod chat;
pub mod discovery;
pub mod providers;

pub use chat::{
    extract_claude_sse_text, extract_gemini_sse_text, extract_openai_sse_text, stream_chat_async,
    AiChatRequest, AiMessage, AiRole, SseEventParser, SseLineBuffer,
};
pub use discovery::{
    discover_models_async, parse_claude_models_json, parse_gemini_models_json,
    parse_openai_models_json, DiscoveredModel,
};
pub use providers::{mask_api_key, validate_base_url, AiProviderKind};

/// Errors produced by `ai-core` configuration, model discovery, and streaming operations.
#[derive(Debug, Error)]
pub enum AiError {
    #[error("invalid base URL: {0}")]
    InvalidBaseUrl(String),

    #[error("unknown AI provider: {0}")]
    InvalidProvider(String),

    #[error("API key is required for non-loopback provider endpoints")]
    MissingApiKey,

    #[error("model name must not be empty")]
    MissingModel,

    #[error("authentication failed (HTTP {status}): {message}")]
    AuthFailed { status: u16, message: String },

    #[error("provider returned HTTP {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("network request failed: {0}")]
    Network(#[from] reqwest::Error),

    #[error("failed to parse JSON payload: {0}")]
    Json(#[from] serde_json::Error),

    #[error("UTF-8 decoding error: {0}")]
    Utf8(String),

    #[error("provider stream error: {0}")]
    Stream(String),

    #[error("request cancelled")]
    Cancelled,

    #[error("failed to initialize async runtime: {0}")]
    Runtime(String),
}

/// Thread-safe BYOK AI client owning a Tokio runtime and configured `reqwest::Client`.
pub struct AiClient {
    runtime: tokio::runtime::Runtime,
    http: reqwest::Client,
}

impl AiClient {
    /// Creates a new `AiClient` with safe HTTP timeouts and `redirect::Policy::none()`.
    pub fn new() -> Result<Self, AiError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ai-core-tokio")
            .enable_all()
            .build()
            .map_err(|err| AiError::Runtime(err.to_string()))?;

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("BrowserRust-AI/4.0")
            .build()?;

        Ok(Self { runtime, http })
    }

    /// Returns a reference to the underlying `reqwest::Client`.
    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Returns a reference to the underlying Tokio runtime.
    pub fn runtime(&self) -> &tokio::runtime::Runtime {
        &self.runtime
    }

    /// Synchronously discovers available chat models for a provider.
    pub fn discover_models(
        &self,
        provider: AiProviderKind,
        base_url: &str,
        api_key: &str,
    ) -> Result<Vec<DiscoveredModel>, AiError> {
        self.runtime.block_on(discover_models_async(
            &self.http, provider, base_url, api_key,
        ))
    }

    /// Synchronously streams a chat completion, blocking until completion or cancellation.
    pub fn stream_chat<F>(
        &self,
        req: &AiChatRequest,
        cancel: Arc<AtomicBool>,
        on_chunk: F,
    ) -> Result<(), AiError>
    where
        F: FnMut(&str),
    {
        self.runtime
            .block_on(stream_chat_async(&self.http, req, cancel, on_chunk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_client_constructs_and_enforces_pre_request_guards_offline() {
        let client = AiClient::new().expect("AiClient::new should succeed");

        let bad_url = client.discover_models(
            AiProviderKind::OpenAi,
            "http://example.com/v1",
            "sk-1234567890",
        );
        assert!(matches!(bad_url, Err(AiError::InvalidBaseUrl(_))));

        let missing_key = client.discover_models(
            AiProviderKind::OpenAi,
            AiProviderKind::OpenAi.default_base_url(),
            "",
        );
        assert!(matches!(missing_key, Err(AiError::MissingApiKey)));

        let cancel = Arc::new(AtomicBool::new(true));
        let req = AiChatRequest {
            provider: AiProviderKind::Gemini,
            base_url: AiProviderKind::Gemini.default_base_url().to_string(),
            api_key: "AIzaTestKey123456789".to_string(),
            model: "gemini-2.5-flash".to_string(),
            messages: vec![AiMessage {
                role: AiRole::User,
                content: "Hello".to_string(),
            }],
            system_prompt: None,
        };
        let cancelled = client.stream_chat(&req, cancel, |_| {});
        assert!(matches!(cancelled, Err(AiError::Cancelled)));
    }
}
