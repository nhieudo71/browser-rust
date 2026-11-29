use serde::{Deserialize, Serialize};
use storage::{Bookmark, HistoryEntry, SearchEngineId};
use url::Url;

/// Scope for toggling ad-blocking from the UI.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AdblockToggleScope {
    Global,
    Session,
}

/// Commands sent from the Top Chrome UI (`ui/chrome/app.js`) to the Rust core.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload")]
pub enum IpcCommand {
    Ready,
    NewTab { url: Option<String> },
    SwitchTab { tab_id: u64 },
    CloseTab { tab_id: u64 },
    Navigate { input: String },
    Back,
    Forward,
    Reload,
    Stop,
    ToggleBookmark,
    ToggleAdblock { scope: AdblockToggleScope },
    SetSearchEngine { engine: SearchEngineId },
    GetBookmarks,
    DeleteBookmark { id: i64 },
    GetHistory { query: Option<String>, limit: Option<u32> },
    ClearHistory,
    SetDrawerOpen { open: bool, panel_height: u32 },
}

/// Summary of an open tab included in `StateUpdate` events.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TabSummary {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub blocked_count: u64,
}

/// Full browser UI state snapshot sent to the Top Chrome WebView.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserStatePayload {
    pub tabs: Vec<TabSummary>,
    pub active_tab_id: u64,
    pub current_url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_loading: bool,
    pub is_bookmarked: bool,
    pub adblock_enabled: bool,
    pub adblock_global_enabled: bool,
    pub global_blocked_count: u64,
    pub per_tab_blocked_count: u64,
    pub search_engine: SearchEngineId,
}

/// Events pushed from the Rust core to the Top Chrome UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload")]
pub enum IpcEvent {
    StateUpdate(BrowserStatePayload),
    BookmarksData { bookmarks: Vec<Bookmark> },
    HistoryData { entries: Vec<HistoryEntry> },
    ErrorToast { message: String },
}

/// Normalizes omnibox input into a navigable URL, falling back to the configured
/// search engine when the input is a search query.
///
/// Returns an empty string if `input` is empty or whitespace-only.
pub fn resolve_omnibox_input(input: &str, engine: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("about:")
    {
        if let Ok(parsed) = Url::parse(trimmed) {
            return parsed.to_string();
        }
        return trimmed.to_string();
    }

    let has_whitespace = trimmed.chars().any(char::is_whitespace);
    if !has_whitespace {
        let is_localhost = lower == "localhost"
            || lower.starts_with("localhost:")
            || lower.starts_with("localhost/");
        if is_localhost {
            let candidate = format!("http://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return parsed.to_string();
            }
        } else if trimmed.contains('.') {
            let candidate = format!("https://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return parsed.to_string();
            }
        }
    }

    let base_url = match engine.trim().to_ascii_lowercase().as_str() {
        "google" => "https://www.google.com/search",
        "bing" => "https://www.bing.com/search",
        "brave" => "https://search.brave.com/search",
        _ => "https://duckduckgo.com/",
    };

    Url::parse_with_params(base_url, &[("q", trimmed)])
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("{base_url}?q={trimmed}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_command_round_trip_all_variants() {
        let cases = vec![
            (r#"{"type":"Ready"}"#, IpcCommand::Ready),
            (
                r#"{"type":"NewTab","payload":{"url":null}}"#,
                IpcCommand::NewTab { url: None },
            ),
            (
                r#"{"type":"NewTab","payload":{"url":"https://example.com"}}"#,
                IpcCommand::NewTab {
                    url: Some("https://example.com".to_string()),
                },
            ),
            (
                r#"{"type":"SwitchTab","payload":{"tab_id":42}}"#,
                IpcCommand::SwitchTab { tab_id: 42 },
            ),
            (
                r#"{"type":"CloseTab","payload":{"tab_id":7}}"#,
                IpcCommand::CloseTab { tab_id: 7 },
            ),
            (
                r#"{"type":"Navigate","payload":{"input":"rust lang"}}"#,
                IpcCommand::Navigate {
                    input: "rust lang".to_string(),
                },
            ),
            (r#"{"type":"Back"}"#, IpcCommand::Back),
            (r#"{"type":"Forward"}"#, IpcCommand::Forward),
            (r#"{"type":"Reload"}"#, IpcCommand::Reload),
            (r#"{"type":"Stop"}"#, IpcCommand::Stop),
            (r#"{"type":"ToggleBookmark"}"#, IpcCommand::ToggleBookmark),
            (
                r#"{"type":"ToggleAdblock","payload":{"scope":"session"}}"#,
                IpcCommand::ToggleAdblock {
                    scope: AdblockToggleScope::Session,
                },
            ),
            (
                r#"{"type":"ToggleAdblock","payload":{"scope":"global"}}"#,
                IpcCommand::ToggleAdblock {
                    scope: AdblockToggleScope::Global,
                },
            ),
            (
                r#"{"type":"SetSearchEngine","payload":{"engine":"brave"}}"#,
                IpcCommand::SetSearchEngine {
                    engine: SearchEngineId::Brave,
                },
            ),
            (r#"{"type":"GetBookmarks"}"#, IpcCommand::GetBookmarks),
            (
                r#"{"type":"DeleteBookmark","payload":{"id":99}}"#,
                IpcCommand::DeleteBookmark { id: 99 },
            ),
            (
                r#"{"type":"GetHistory","payload":{"query":"docs","limit":50}}"#,
                IpcCommand::GetHistory {
                    query: Some("docs".to_string()),
                    limit: Some(50),
                },
            ),
            (r#"{"type":"ClearHistory"}"#, IpcCommand::ClearHistory),
            (
                r#"{"type":"SetDrawerOpen","payload":{"open":true,"panel_height":360}}"#,
                IpcCommand::SetDrawerOpen {
                    open: true,
                    panel_height: 360,
                },
            ),
        ];

        for (raw_json, expected) in cases {
            let parsed: IpcCommand = serde_json::from_str(raw_json)
                .unwrap_or_else(|e| panic!("failed to parse {raw_json}: {e}"));
            assert_eq!(parsed, expected);

            let reserialized = serde_json::to_string(&parsed).expect("serialize command");
            let reparsed: IpcCommand =
                serde_json::from_str(&reserialized).expect("reparse command");
            assert_eq!(reparsed, expected);
        }
    }

    #[test]
    fn ipc_event_round_trip_all_variants() {
        let state_event = IpcEvent::StateUpdate(BrowserStatePayload {
            tabs: vec![TabSummary {
                id: 1,
                title: "Example".to_string(),
                url: "https://example.com/".to_string(),
                is_loading: false,
                blocked_count: 3,
            }],
            active_tab_id: 1,
            current_url: "https://example.com/".to_string(),
            can_go_back: true,
            can_go_forward: false,
            is_loading: false,
            is_bookmarked: true,
            adblock_enabled: true,
            adblock_global_enabled: true,
            global_blocked_count: 10,
            per_tab_blocked_count: 3,
            search_engine: SearchEngineId::DuckDuckGo,
        });

        let bookmarks_event = IpcEvent::BookmarksData {
            bookmarks: vec![Bookmark {
                id: 1,
                url: "https://example.com/".to_string(),
                title: "Example".to_string(),
                created_at: 1_700_000_000,
            }],
        };

        let history_event = IpcEvent::HistoryData {
            entries: vec![HistoryEntry {
                id: 2,
                url: "https://www.rust-lang.org/".to_string(),
                title: "Rust".to_string(),
                visited_at: 1_700_000_100,
            }],
        };

        let toast_event = IpcEvent::ErrorToast {
            message: "Navigation failed".to_string(),
        };

        for event in [state_event, bookmarks_event, history_event, toast_event] {
            let json = serde_json::to_string(&event).expect("serialize event");
            let decoded: IpcEvent = serde_json::from_str(&json).expect("deserialize event");
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn resolve_omnibox_input_normalizes_urls_and_searches() {
        assert_eq!(resolve_omnibox_input("   ", "duckduckgo"), "");
        assert_eq!(
            resolve_omnibox_input("https://example.com/test", "duckduckgo"),
            "https://example.com/test"
        );
        assert_eq!(
            resolve_omnibox_input("http://localhost:8080/api", "google"),
            "http://localhost:8080/api"
        );
        assert_eq!(
            resolve_omnibox_input("about:blank", "duckduckgo"),
            "about:blank"
        );
        assert_eq!(
            resolve_omnibox_input("example.com", "duckduckgo"),
            "https://example.com/"
        );
        assert_eq!(
            resolve_omnibox_input("localhost:3000/app", "duckduckgo"),
            "http://localhost:3000/app"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview", "duckduckgo"),
            "https://duckduckgo.com/?q=rust+webview"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview", "google"),
            "https://www.google.com/search?q=rust+webview"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview", "bing"),
            "https://www.bing.com/search?q=rust+webview"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview", "brave"),
            "https://search.brave.com/search?q=rust+webview"
        );
    }
}
