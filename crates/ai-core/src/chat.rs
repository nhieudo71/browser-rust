use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;

use crate::discovery::truncate_error_body;
use crate::providers::{is_loopback_http, validate_base_url, AiProviderKind};
use crate::AiError;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const CLAUDE_DEFAULT_MAX_TOKENS: u32 = 4096;

/// Role of a participant in an AI conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiRole {
    System,
    User,
    Assistant,
}

/// A single message in a multi-turn AI chat request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiMessage {
    pub role: AiRole,
    pub content: String,
}

/// Provider-agnostic chat completion request.
#[derive(Clone, PartialEq, Eq)]
pub struct AiChatRequest {
    pub provider: AiProviderKind,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub messages: Vec<AiMessage>,
    pub system_prompt: Option<String>,
}

impl std::fmt::Debug for AiChatRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiChatRequest")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &if self.api_key.trim().is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("model", &self.model)
            .field("messages", &self.messages)
            .field("system_prompt", &self.system_prompt)
            .finish()
    }
}

/// Incremental UTF-8 line buffer over arbitrary byte chunks.
///
/// Buffers raw bytes in a `Vec<u8>` and decodes UTF-8 only on complete `\n`-terminated
/// lines so multi-byte UTF-8 sequences (such as Vietnamese diacritics or emoji) split
/// across TCP/TLS chunks never corrupt or produce replacement characters.
#[derive(Debug, Default)]
pub struct SseLineBuffer {
    buffer: Vec<u8>,
}

impl SseLineBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a raw byte chunk and returns all complete lines decoded as UTF-8.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Vec<String>, AiError> {
        self.buffer.extend_from_slice(chunk);
        let mut lines = Vec::new();

        while let Some(newline_pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.buffer.drain(..=newline_pos).collect();
            // Pop trailing '\n'
            line_bytes.pop();
            // Strip optional '\r' from CRLF
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8(line_bytes)
                .map_err(|err| AiError::Utf8(format!("invalid UTF-8 in SSE line: {err}")))?;
            lines.push(line);
        }

        Ok(lines)
    }

    /// Flushes any trailing bytes remaining at EOF.
    pub fn finish(&mut self) -> Result<Option<String>, AiError> {
        if self.buffer.is_empty() {
            return Ok(None);
        }
        let mut remaining = std::mem::take(&mut self.buffer);
        if remaining.last() == Some(&b'\r') {
            remaining.pop();
        }
        let line = String::from_utf8(remaining)
            .map_err(|err| AiError::Utf8(format!("invalid UTF-8 at SSE EOF: {err}")))?;
        Ok(Some(line))
    }
}

/// Stateful SSE `data:` frame assembler backed by `SseLineBuffer`.
#[derive(Debug, Default)]
pub struct SseEventParser {
    line_buf: SseLineBuffer,
    data_lines: Vec<String>,
}

impl SseEventParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw bytes from `response.chunk().await` and emits completed `data:` payloads.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Vec<String>, AiError> {
        let lines = self.line_buf.push_chunk(chunk)?;
        let mut events = Vec::new();
        for line in lines {
            self.process_line(&line, &mut events);
        }
        Ok(events)
    }

    /// Flushes any trailing buffered line/event when the stream reaches EOF.
    pub fn finish(&mut self) -> Result<Vec<String>, AiError> {
        let mut events = Vec::new();
        if let Some(last_line) = self.line_buf.finish()? {
            self.process_line(&last_line, &mut events);
        }
        if !self.data_lines.is_empty() {
            events.push(self.data_lines.join("\n"));
            self.data_lines.clear();
        }
        Ok(events)
    }

    fn process_line(&mut self, line: &str, events: &mut Vec<String>) {
        if line.is_empty() {
            if !self.data_lines.is_empty() {
                events.push(self.data_lines.join("\n"));
                self.data_lines.clear();
            }
            return;
        }

        // SSE comment / keepalive line
        if line.starts_with(':') {
            return;
        }

        if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            // If a non-standard proxy omits blank lines between JSON SSE lines,
            // flush the previous complete JSON / [DONE] event before buffering the next.
            if !self.data_lines.is_empty() {
                let current = self.data_lines.join("\n");
                let trimmed = current.trim();
                if trimmed == "[DONE]" || serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
                    events.push(current);
                    self.data_lines.clear();
                }
            }
            self.data_lines.push(payload.to_string());
        }
    }
}

/// Extracts text delta from a Gemini `streamGenerateContent?alt=sse` JSON event payload.
pub fn extract_gemini_sse_text(data: &str) -> Result<Option<String>, AiError> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(None);
    }

    let val: serde_json::Value = serde_json::from_str(trimmed)?;
    if let Some(err_obj) = val.get("error") {
        let msg = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| err_obj.to_string());
        return Err(AiError::Stream(msg));
    }

    let mut combined = String::new();
    if let Some(parts) = val
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| first.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(|parts| parts.as_array())
    {
        for part in parts {
            if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                combined.push_str(text);
            }
        }
    }

    if combined.is_empty() {
        Ok(None)
    } else {
        Ok(Some(combined))
    }
}

/// Extracts text delta from an Anthropic Claude `/messages` SSE JSON event payload.
pub fn extract_claude_sse_text(data: &str) -> Result<Option<String>, AiError> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(None);
    }

    let val: serde_json::Value = serde_json::from_str(trimmed)?;
    let event_type = val.get("type").and_then(|t| t.as_str()).unwrap_or("");

    if event_type == "error" || val.get("error").is_some() {
        let msg = val
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| val.to_string());
        return Err(AiError::Stream(msg));
    }

    if event_type == "content_block_delta" {
        if let Some(delta) = val.get("delta") {
            let delta_type = delta.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if delta_type == "text_delta" || delta_type.is_empty() {
                if let Some(text) = delta.get("text").and_then(|t| t.as_str()) {
                    if !text.is_empty() {
                        return Ok(Some(text.to_string()));
                    }
                }
            }
        }
    }

    Ok(None)
}

/// Extracts text delta from an OpenAI-compatible `/chat/completions` SSE JSON event payload.
pub fn extract_openai_sse_text(data: &str) -> Result<Option<String>, AiError> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(None);
    }

    let val: serde_json::Value = serde_json::from_str(trimmed)?;
    if let Some(err_obj) = val.get("error") {
        let msg = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| err_obj.to_string());
        return Err(AiError::Stream(msg));
    }

    let choice = val
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first());

    if let Some(choice) = choice {
        if let Some(text) = choice
            .get("delta")
            .and_then(|d| d.get("content"))
            .and_then(|c| c.as_str())
        {
            if !text.is_empty() {
                return Ok(Some(text.to_string()));
            }
        }
        if let Some(text) = choice
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
        {
            if !text.is_empty() {
                return Ok(Some(text.to_string()));
            }
        }
    }

    Ok(None)
}

fn collect_system_prompt(req: &AiChatRequest) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(sys) = req.system_prompt.as_deref().map(str::trim) {
        if !sys.is_empty() {
            parts.push(sys.to_string());
        }
    }
    for msg in &req.messages {
        if msg.role == AiRole::System {
            let trimmed = msg.content.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn build_gemini_body(req: &AiChatRequest) -> serde_json::Value {
    let contents: Vec<serde_json::Value> = req
        .messages
        .iter()
        .filter(|m| m.role != AiRole::System)
        .map(|m| {
            let role = match m.role {
                AiRole::User => "user",
                AiRole::Assistant => "model",
                AiRole::System => "user",
            };
            json!({
                "role": role,
                "parts": [{ "text": m.content }]
            })
        })
        .collect();

    let mut body = json!({ "contents": contents });
    if let Some(system_text) = collect_system_prompt(req) {
        body["systemInstruction"] = json!({
            "parts": [{ "text": system_text }]
        });
    }
    body
}

fn build_claude_body(req: &AiChatRequest, model: &str) -> serde_json::Value {
    let messages: Vec<serde_json::Value> = req
        .messages
        .iter()
        .filter(|m| m.role != AiRole::System)
        .map(|m| {
            let role = match m.role {
                AiRole::User => "user",
                AiRole::Assistant => "assistant",
                AiRole::System => "user",
            };
            json!({
                "role": role,
                "content": m.content
            })
        })
        .collect();

    let mut body = json!({
        "model": model,
        "max_tokens": CLAUDE_DEFAULT_MAX_TOKENS,
        "stream": true,
        "messages": messages,
    });
    if let Some(system_text) = collect_system_prompt(req) {
        body["system"] = json!(system_text);
    }
    body
}

fn build_openai_body(req: &AiChatRequest, model: &str) -> serde_json::Value {
    let mut messages = Vec::new();
    if let Some(sys) = req.system_prompt.as_deref().map(str::trim) {
        if !sys.is_empty() {
            messages.push(json!({
                "role": "system",
                "content": sys
            }));
        }
    }
    for msg in &req.messages {
        messages.push(json!({
            "role": msg.role,
            "content": msg.content
        }));
    }
    json!({
        "model": model,
        "stream": true,
        "messages": messages,
    })
}

fn is_claude_message_stop(data: &str) -> bool {
    let trimmed = data.trim();
    if trimmed == "[DONE]" {
        return true;
    }
    serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(|t| t == "message_stop"))
        .unwrap_or(false)
}

/// Streams a chat completion response from the selected BYOK provider, invoking `on_chunk`
/// with each decoded text delta and aborting promptly when `cancel` is set to `true`.
pub async fn stream_chat_async<F>(
    client: &reqwest::Client,
    req: &AiChatRequest,
    cancel: Arc<AtomicBool>,
    mut on_chunk: F,
) -> Result<(), AiError>
where
    F: FnMut(&str),
{
    if cancel.load(Ordering::Acquire) {
        return Err(AiError::Cancelled);
    }

    let normalized_base = validate_base_url(&req.base_url)?;
    let parsed_url = Url::parse(&normalized_base)
        .map_err(|err| AiError::InvalidBaseUrl(format!("malformed URL: {err}")))?;
    let trimmed_key = req.api_key.trim();
    if trimmed_key.is_empty() && !is_loopback_http(&parsed_url) {
        return Err(AiError::MissingApiKey);
    }

    let raw_model = req.model.trim();
    if raw_model.is_empty() {
        return Err(AiError::MissingModel);
    }

    let request = match req.provider {
        AiProviderKind::Gemini => {
            let model_id = raw_model.strip_prefix("models/").unwrap_or(raw_model);
            if model_id.is_empty()
                || model_id.contains('/')
                || model_id.contains('?')
                || model_id.contains('#')
                || model_id.contains("..")
                || model_id.chars().any(|c| c.is_control())
            {
                return Err(AiError::Stream(format!(
                    "invalid Gemini model identifier: {model_id}"
                )));
            }
            let endpoint = format!(
                "{normalized_base}/models/{model_id}:streamGenerateContent?alt=sse"
            );
            let mut builder = client.post(&endpoint).json(&build_gemini_body(req));
            if !trimmed_key.is_empty() {
                builder = builder.header("x-goog-api-key", trimmed_key);
            }
            builder
        }
        AiProviderKind::Claude => {
            let endpoint = format!("{normalized_base}/messages");
            let mut builder = client
                .post(&endpoint)
                .header("anthropic-version", ANTHROPIC_VERSION)
                .json(&build_claude_body(req, raw_model));
            if !trimmed_key.is_empty() {
                builder = builder.header("x-api-key", trimmed_key);
            }
            builder
        }
        AiProviderKind::Agnes | AiProviderKind::OpenAi => {
            let endpoint = format!("{normalized_base}/chat/completions");
            let mut builder = client
                .post(&endpoint)
                .json(&build_openai_body(req, raw_model));
            if !trimmed_key.is_empty() {
                builder = builder.bearer_auth(trimmed_key);
            }
            builder
        }
    };

    let mut response = request.send().await?;
    if cancel.load(Ordering::Acquire) {
        return Err(AiError::Cancelled);
    }

    let status = response.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        let body = response.text().await.unwrap_or_default();
        return Err(AiError::AuthFailed {
            status: status.as_u16(),
            message: truncate_error_body(&body),
        });
    }
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AiError::HttpStatus {
            status: status.as_u16(),
            message: truncate_error_body(&body),
        });
    }

    let mut parser = SseEventParser::new();

    while let Some(chunk) = response.chunk().await? {
        if cancel.load(Ordering::Acquire) {
            return Err(AiError::Cancelled);
        }

        let events = parser.push_chunk(&chunk)?;
        for event_data in events {
            if cancel.load(Ordering::Acquire) {
                return Err(AiError::Cancelled);
            }
            if process_sse_event(req.provider, &event_data, &mut on_chunk)? {
                return Ok(());
            }
        }
    }

    for event_data in parser.finish()? {
        if cancel.load(Ordering::Acquire) {
            return Err(AiError::Cancelled);
        }
        if process_sse_event(req.provider, &event_data, &mut on_chunk)? {
            return Ok(());
        }
    }

    Ok(())
}

/// Processes a single SSE `data:` payload. Returns `Ok(true)` if stream termination marker arrived.
fn process_sse_event<F>(
    provider: AiProviderKind,
    event_data: &str,
    on_chunk: &mut F,
) -> Result<bool, AiError>
where
    F: FnMut(&str),
{
    let trimmed = event_data.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    if trimmed == "[DONE]" {
        return Ok(true);
    }

    let maybe_text = match provider {
        AiProviderKind::Gemini => extract_gemini_sse_text(trimmed)?,
        AiProviderKind::Claude => {
            if is_claude_message_stop(trimmed) {
                return Ok(true);
            }
            extract_claude_sse_text(trimmed)?
        }
        AiProviderKind::Agnes | AiProviderKind::OpenAi => extract_openai_sse_text(trimmed)?,
    };

    if let Some(text) = maybe_text {
        if !text.is_empty() {
            on_chunk(&text);
        }
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_openai_sse_deltas_and_done() {
        let delta = r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{"content":"Xin chào "}}]}"#;
        assert_eq!(
            extract_openai_sse_text(delta).unwrap(),
            Some("Xin chào ".to_string())
        );

        let role_only = r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{"role":"assistant"}}]}"#;
        assert_eq!(extract_openai_sse_text(role_only).unwrap(), None);
        assert_eq!(extract_openai_sse_text("[DONE]").unwrap(), None);

        let err_payload = r#"{"error":{"message":"invalid model"}}"#;
        assert!(matches!(
            extract_openai_sse_text(err_payload),
            Err(AiError::Stream(_))
        ));
    }

    #[test]
    fn extract_claude_sse_deltas_and_events() {
        let start = r#"{"type":"message_start","message":{"id":"msg_1"}}"#;
        assert_eq!(extract_claude_sse_text(start).unwrap(), None);

        let delta = r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Tiếng Việt"}}"#;
        assert_eq!(
            extract_claude_sse_text(delta).unwrap(),
            Some("Tiếng Việt".to_string())
        );

        let stop = r#"{"type":"message_stop"}"#;
        assert_eq!(extract_claude_sse_text(stop).unwrap(), None);
        assert!(is_claude_message_stop(stop));

        let err = r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        assert!(matches!(
            extract_claude_sse_text(err),
            Err(AiError::Stream(_))
        ));
    }

    #[test]
    fn extract_gemini_sse_deltas() {
        let payload = r#"{"candidates":[{"content":{"parts":[{"text":"Xin "},{"text":"chào!"}],"role":"model"}}]}"#;
        assert_eq!(
            extract_gemini_sse_text(payload).unwrap(),
            Some("Xin chào!".to_string())
        );

        let empty_payload = r#"{"candidates":[{"finishReason":"STOP"}]}"#;
        assert_eq!(extract_gemini_sse_text(empty_payload).unwrap(), None);
    }

    #[test]
    fn sse_line_and_event_buffer_preserves_split_vietnamese_utf8_across_chunks() {
        // Multi-byte Vietnamese text + emoji split mid-UTF-8-codepoint across chunks
        let sse_stream = concat!(
            ": keepalive\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Xin chào thế giới — tiếng Việt 🇻🇳\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" tuyệt vời!\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw = sse_stream.as_bytes();

        // Find a position inside a multi-byte UTF-8 sequence (byte >= 0x80)
        let split_mid_utf8 = raw
            .iter()
            .position(|&b| (b & 0b1100_0000) == 0b1000_0000)
            .expect("test fixture must contain multi-byte UTF-8");

        let chunk1 = &raw[..split_mid_utf8];
        let chunk2 = &raw[split_mid_utf8..split_mid_utf8 + 13];
        let chunk3 = &raw[split_mid_utf8 + 13..];

        let mut parser = SseEventParser::new();
        let mut collected_events = Vec::new();
        collected_events.extend(parser.push_chunk(chunk1).unwrap());
        collected_events.extend(parser.push_chunk(chunk2).unwrap());
        collected_events.extend(parser.push_chunk(chunk3).unwrap());
        collected_events.extend(parser.finish().unwrap());

        assert_eq!(collected_events.len(), 3);

        let mut assembled_text = String::new();
        let mut saw_done = false;
        for ev in collected_events {
            if process_sse_event(AiProviderKind::OpenAi, &ev, &mut |delta| {
                assembled_text.push_str(delta);
            })
            .unwrap()
            {
                saw_done = true;
            }
        }

        assert!(saw_done);
        assert_eq!(assembled_text, "Xin chào thế giới — tiếng Việt 🇻🇳 tuyệt vời!");
    }

    #[test]
    fn sse_buffer_handles_crlf_split_across_chunk_boundary() {
        let mut line_buf = SseLineBuffer::new();
        assert!(line_buf.push_chunk(b"data: hello\r").unwrap().is_empty());
        let lines = line_buf.push_chunk(b"\n\r\n").unwrap();
        assert_eq!(lines, vec!["data: hello".to_string(), String::new()]);
    }
}
