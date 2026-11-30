use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::providers::{is_loopback_http, validate_base_url, AiProviderKind};
use crate::AiError;

const ANTHROPIC_VERSION: &str = "2023-06-01";

const NON_CHAT_MODEL_MARKERS: [&str; 15] = [
    "dall-e",
    "whisper",
    "tts-",
    "text-embedding-",
    "embedding",
    "moderation",
    "rerank",
    "babbage",
    "davinci",
    "transcribe",
    "sora",
    "realtime",
    "audio-preview",
    "image",
    "computer-use",
];

/// A discovered chat-capable model returned from a provider's `/models` endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredModel {
    pub id: String,
    pub display_name: String,
    pub provider: AiProviderKind,
}

#[derive(Debug, Deserialize)]
struct GeminiModelsResponse {
    #[serde(default)]
    models: Vec<GeminiModelItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiModelItem {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    supported_generation_methods: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiStyleModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiStyleModelItem>,
}

#[derive(Debug, Deserialize)]
struct OpenAiStyleModelItem {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

fn is_non_chat_openai_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    NON_CHAT_MODEL_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

fn model_sort_priority(id: &str) -> u8 {
    let lower = id.to_ascii_lowercase();
    if lower.contains("2.5-pro")
        || lower.contains("claude-opus-4")
        || lower.contains("claude-sonnet-4")
        || lower.starts_with("gpt-5")
        || lower.starts_with("gpt-4.1")
        || lower.starts_with("gpt-4o")
    {
        0
    } else if lower.contains("2.5-flash")
        || lower.contains("2.0-flash")
        || lower.contains("claude-3-7")
        || lower.contains("claude-3-5")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("o1")
        || lower.starts_with("gpt-4")
    {
        1
    } else if lower.contains("gemini")
        || lower.contains("claude")
        || lower.contains("agnes")
        || lower.contains("gpt")
    {
        2
    } else {
        3
    }
}

fn dedup_and_sort_models(models: Vec<DiscoveredModel>) -> Vec<DiscoveredModel> {
    let mut seen = HashSet::new();
    let mut unique: Vec<DiscoveredModel> = models
        .into_iter()
        .filter(|m| !m.id.trim().is_empty() && seen.insert(m.id.clone()))
        .collect();

    unique.sort_by(|a, b| {
        model_sort_priority(&a.id)
            .cmp(&model_sort_priority(&b.id))
            .then_with(|| a.id.cmp(&b.id))
    });
    unique
}

/// Parses a Gemini `GET /models` JSON response.
///
/// Strips the `"models/"` prefix from `name` and keeps only models whose
/// `supportedGenerationMethods` includes `"generateContent"`.
pub fn parse_gemini_models_json(body: &str) -> Result<Vec<DiscoveredModel>, AiError> {
    let parsed: GeminiModelsResponse = serde_json::from_str(body)?;
    let models = parsed
        .models
        .into_iter()
        .filter(|item| {
            item.supported_generation_methods
                .iter()
                .any(|method| method == "generateContent")
        })
        .map(|item| {
            let trimmed = item.name.trim();
            let id = trimmed.strip_prefix("models/").unwrap_or(trimmed).to_string();
            let display_name = item
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            DiscoveredModel {
                id,
                display_name,
                provider: AiProviderKind::Gemini,
            }
        })
        .collect();

    Ok(dedup_and_sort_models(models))
}

/// Parses an Anthropic Claude `GET /models` JSON response.
pub fn parse_claude_models_json(body: &str) -> Result<Vec<DiscoveredModel>, AiError> {
    let parsed: OpenAiStyleModelsResponse = serde_json::from_str(body)?;
    let models = parsed
        .data
        .into_iter()
        .map(|item| {
            let id = item.id.trim().to_string();
            let display_name = item
                .display_name
                .as_deref()
                .or(item.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            DiscoveredModel {
                id,
                display_name,
                provider: AiProviderKind::Claude,
            }
        })
        .collect();

    Ok(dedup_and_sort_models(models))
}

/// Parses an OpenAI-compatible `GET /models` JSON response (OpenAI & Agnes).
///
/// Filters out non-chat models (`dall-e`, `whisper`, `tts-`, `text-embedding-`,
/// `moderation`, etc.). If filtering removes all entries, falls back to all
/// returned models so custom proxies with non-standard IDs remain usable.
pub fn parse_openai_models_json(
    body: &str,
    provider: AiProviderKind,
) -> Result<Vec<DiscoveredModel>, AiError> {
    let parsed: OpenAiStyleModelsResponse = serde_json::from_str(body)?;
    let all_models: Vec<DiscoveredModel> = parsed
        .data
        .into_iter()
        .map(|item| {
            let id = item.id.trim().to_string();
            let display_name = item
                .display_name
                .as_deref()
                .or(item.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            DiscoveredModel {
                id,
                display_name,
                provider,
            }
        })
        .collect();

    let filtered: Vec<DiscoveredModel> = all_models
        .iter()
        .filter(|m| !is_non_chat_openai_model(&m.id))
        .cloned()
        .collect();

    if filtered.is_empty() {
        Ok(dedup_and_sort_models(all_models))
    } else {
        Ok(dedup_and_sort_models(filtered))
    }
}

/// Queries `{base_url}/models` for the given provider and returns filtered, sorted chat models.
pub async fn discover_models_async(
    client: &reqwest::Client,
    provider: AiProviderKind,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<DiscoveredModel>, AiError> {
    let normalized_base = validate_base_url(base_url)?;
    let parsed_url = Url::parse(&normalized_base)
        .map_err(|err| AiError::InvalidBaseUrl(format!("malformed URL: {err}")))?;
    let trimmed_key = api_key.trim();

    if trimmed_key.is_empty() && !is_loopback_http(&parsed_url) {
        return Err(AiError::MissingApiKey);
    }

    let endpoint = format!("{normalized_base}/models");
    let mut request = client.get(&endpoint);

    request = match provider {
        AiProviderKind::Gemini => {
            if !trimmed_key.is_empty() {
                request.header("x-goog-api-key", trimmed_key)
            } else {
                request
            }
        }
        AiProviderKind::Claude => {
            let req = request.header("anthropic-version", ANTHROPIC_VERSION);
            if !trimmed_key.is_empty() {
                req.header("x-api-key", trimmed_key)
            } else {
                req
            }
        }
        AiProviderKind::Agnes | AiProviderKind::OpenAi => {
            if !trimmed_key.is_empty() {
                request.bearer_auth(trimmed_key)
            } else {
                request
            }
        }
    };

    let response = request.send().await?;
    let status = response.status();
    let body = response.text().await?;

    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(AiError::AuthFailed {
            status: status.as_u16(),
            message: truncate_error_body(&body),
        });
    }

    if provider == AiProviderKind::Agnes
        && (status.as_u16() == 404 || status.as_u16() == 405)
    {
        return Ok(agnes_fallback_models());
    }

    if !status.is_success() {
        return Err(AiError::HttpStatus {
            status: status.as_u16(),
            message: truncate_error_body(&body),
        });
    }

    match provider {
        AiProviderKind::Gemini => parse_gemini_models_json(&body),
        AiProviderKind::Claude => parse_claude_models_json(&body),
        AiProviderKind::Agnes | AiProviderKind::OpenAi => parse_openai_models_json(&body, provider),
    }
}

/// Fallback catalog for Agnes AI endpoints that omit `GET /v1/models`.
pub fn agnes_fallback_models() -> Vec<DiscoveredModel> {
    [
        ("agnes-3.0-flash", "Agnes 3.0 Flash"),
        ("agnes-3.0-pro", "Agnes 3.0 Pro"),
        ("agnes-2.5-flash", "Agnes 2.5 Flash"),
    ]
    .into_iter()
    .map(|(id, name)| DiscoveredModel {
        id: id.to_string(),
        display_name: name.to_string(),
        provider: AiProviderKind::Agnes,
    })
    .collect()
}

pub(crate) fn truncate_error_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "empty response body".to_string();
    }
    let mut out: String = trimmed.chars().take(280).collect();
    if trimmed.chars().count() > 280 {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_gemini_models_strips_prefix_and_filters_generate_content() {
        let json = r#"{
            "models": [
                {
                    "name": "models/embedding-001",
                    "displayName": "Embedding 001",
                    "supportedGenerationMethods": ["embedContent"]
                },
                {
                    "name": "models/gemini-2.5-flash",
                    "displayName": "Gemini 2.5 Flash",
                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                },
                {
                    "name": "models/gemini-2.5-pro",
                    "displayName": "Gemini 2.5 Pro",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.5-flash",
                    "displayName": "Gemini 2.5 Flash Duplicate",
                    "supportedGenerationMethods": ["generateContent"]
                }
            ]
        }"#;

        let models = parse_gemini_models_json(json).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-2.5-pro");
        assert_eq!(models[0].display_name, "Gemini 2.5 Pro");
        assert_eq!(models[0].provider, AiProviderKind::Gemini);
        assert_eq!(models[1].id, "gemini-2.5-flash");
    }

    #[test]
    fn parse_claude_models_extracts_id_and_display_name() {
        let json = r#"{
            "data": [
                { "id": "claude-3-5-haiku-20241022", "display_name": "Claude 3.5 Haiku" },
                { "id": "claude-sonnet-4-20250514", "display_name": "Claude Sonnet 4" },
                { "id": "claude-3-opus-legacy" }
            ]
        }"#;

        let models = parse_claude_models_json(json).unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "claude-sonnet-4-20250514");
        assert_eq!(models[0].display_name, "Claude Sonnet 4");
        assert_eq!(models[0].provider, AiProviderKind::Claude);
        assert_eq!(models[1].id, "claude-3-5-haiku-20241022");
        assert_eq!(models[2].id, "claude-3-opus-legacy");
        assert_eq!(models[2].display_name, "claude-3-opus-legacy");
    }

    #[test]
    fn parse_openai_and_agnes_filters_non_chat_and_falls_back() {
        let json = r#"{
            "data": [
                { "id": "dall-e-3" },
                { "id": "whisper-1" },
                { "id": "tts-1-hd" },
                { "id": "text-embedding-3-large" },
                { "id": "omni-moderation-latest" },
                { "id": "gpt-4o" },
                { "id": "gpt-4o-mini" }
            ]
        }"#;

        let models = parse_openai_models_json(json, AiProviderKind::OpenAi).unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-4o", "gpt-4o-mini"]);
        assert!(models.iter().all(|m| m.provider == AiProviderKind::OpenAi));

        // Fallback to all models if filtering leaves none (custom proxy edge case)
        let fallback_json = r#"{
            "data": [
                { "id": "custom-embedding-chat-proxy" },
                { "id": "custom-image-reasoner" }
            ]
        }"#;
        let agnes_models = parse_openai_models_json(fallback_json, AiProviderKind::Agnes).unwrap();
        assert_eq!(agnes_models.len(), 2);
        assert!(agnes_models
            .iter()
            .all(|m| m.provider == AiProviderKind::Agnes));
    }

    #[test]
    fn agnes_fallback_models_returns_known_models() {
        let models = agnes_fallback_models();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["agnes-3.0-flash", "agnes-3.0-pro", "agnes-2.5-flash"]);
        assert!(models.iter().all(|m| m.provider == AiProviderKind::Agnes));
    }
}
