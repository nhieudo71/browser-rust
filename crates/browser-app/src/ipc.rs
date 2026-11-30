use ai_core::DiscoveredModel;
use downloader_core::YtDlpProbeResult;
use fingerprint_core::FingerprintProfile;
use serde::{Deserialize, Serialize};
use storage::{
    AiConversationRecord, AiMessageRecord, AiProviderPublicConfig, Bookmark, DownloadEntry,
    ExtensionRecord, HistoryEntry, ProfileGroup, ProfileRecord, ProxyPublicRecord, SearchEngineId,
};
use url::Url;

use crate::media_sniffer::MediaItem;
use crate::sync_manager::{
    DiscoveredBrowserSourceView, ImportCommitResultView, ImportPreviewView, SyncOutcome,
    SyncStatusView,
};

/// An image download request item for batch "Download All Images".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatchImageDownloadItem {
    pub url: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub referer: Option<String>,
}

/// Download item pushed to Top Chrome, flattening `storage::DownloadEntry` with live v3 telemetry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadItemView {
    #[serde(flatten)]
    pub entry: DownloadEntry,
    #[serde(default)]
    pub speed_bytes_per_sec: u64,
    #[serde(default)]
    pub active_threads: u8,
    #[serde(default)]
    pub peers: Option<u32>,
    #[serde(default)]
    pub seeds: Option<u32>,
    #[serde(default)]
    pub is_torrent: bool,
    #[serde(default)]
    pub is_ytdlp: bool,
}

impl DownloadItemView {
    pub fn from_entry(entry: DownloadEntry) -> Self {
        Self {
            entry,
            speed_bytes_per_sec: 0,
            active_threads: 0,
            peers: None,
            seeds: None,
            is_torrent: false,
            is_ytdlp: false,
        }
    }
}

/// Scope for toggling ad-blocking from the UI.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AdblockToggleScope {
    Global,
    Session,
}

/// Direction for stepping page zoom.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ZoomDirection {
    In,
    Out,
    Reset,
}

/// Direction for stepping Find-in-Page matches.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FindDirection {
    Next,
    Prev,
}

/// Chrome-standard keyboard shortcut actions shared across Top Chrome and Content WebViews.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutActionId {
    NewTab,
    CloseTab,
    ReopenClosedTab,
    NextTab,
    PrevTab,
    SelectTab1,
    SelectTab2,
    SelectTab3,
    SelectTab4,
    SelectTab5,
    SelectTab6,
    SelectTab7,
    SelectTab8,
    SelectLastTab,
    FocusOmnibox,
    Back,
    Forward,
    Reload,
    HardReload,
    StopOrEscape,
    BookmarkPage,
    OpenHistory,
    OpenDownloads,
    FindInPage,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleFullscreen,
    OpenDevTools,
    NewIncognitoWindow,
    ToggleAiPanel,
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
    ShortcutAction { action: ShortcutActionId },
    ReopenClosedTab,
    SetZoom { direction: ZoomDirection },
    FindInPage { query: String, direction: FindDirection },
    CloseFindBar,
    PinTab { tab_id: u64 },
    MuteTab { tab_id: u64 },
    GetDownloads,
    OpenDownloadFile { id: i64 },
    OpenDownloadFolder { id: i64 },
    CancelDownload { id: i64 },
    ClearDownloads,
    NewIncognitoWindow,
    UpdateAdblockFilters,
    LoadCustomFiltersFile { path: String },
    InstallExtension { path: String },
    ToggleExtension { id: String, enabled: bool },
    RemoveExtension { id: String },
    GetExtensions,
    GetTabMedia,
    ScanTabDomMedia,
    DownloadMedia {
        url: String,
        #[serde(default)]
        filename: Option<String>,
        #[serde(default)]
        referer: Option<String>,
        #[serde(default)]
        is_hls: bool,
        #[serde(default)]
        audio_url: Option<String>,
    },
    DownloadAllImages {
        items: Vec<BatchImageDownloadItem>,
    },
    PauseDownload {
        id: i64,
    },
    ResumeDownload {
        id: i64,
    },
    StartTorrent {
        source: String,
    },
    ToggleUnlockCopy,
    SetDownloadThreads {
        threads: u8,
    },
    SetMinImageBytes {
        bytes: u64,
    },
    SetUnlockCopyDefault {
        enabled: bool,
    },
    SetFloatingVideoButton {
        enabled: bool,
    },
    SetTranslateTargetLang {
        lang: String,
    },
    TranslatePage,
    RestoreOriginalPage,
    AiSendMessage {
        #[serde(default)]
        conversation_id: Option<i64>,
        prompt: String,
        #[serde(default)]
        include_page_context: bool,
    },
    AiStopStream,
    AiListConversations,
    AiSelectConversation {
        id: i64,
    },
    AiNewConversation,
    AiDeleteConversation {
        id: i64,
    },
    AiSearch {
        query: String,
    },
    AiGetProvidersState,
    AiSaveProviderConfig {
        provider: String,
        base_url: String,
        #[serde(default)]
        api_key: Option<String>,
        model: String,
        #[serde(default)]
        set_active: bool,
    },
    AiClearProviderKey {
        provider: String,
    },
    AiDiscoverModels {
        provider: String,
        base_url: String,
        #[serde(default)]
        api_key: Option<String>,
    },
    AiSetActiveProvider {
        provider: String,
    },
    YtDlpCheckStatus,
    YtDlpProbe {
        url: String,
        #[serde(default)]
        referer: Option<String>,
    },
    YtDlpDownload {
        url: String,
        #[serde(default)]
        quality: Option<String>,
        #[serde(default)]
        referer: Option<String>,
        #[serde(default)]
        title: Option<String>,
    },
    SetRestoreSessionOnStartup {
        enabled: bool,
    },
    // v5: Layout & Split View
    SetTabLayout {
        layout: String,
    },
    SetSidebarCollapsed {
        collapsed: bool,
    },
    ToggleSplitView {
        #[serde(default)]
        tab_id: Option<u64>,
    },
    CloseSplitView,
    // v5: Profile Manager & Proxies
    ListProfiles,
    CreateProfile {
        name: String,
        #[serde(default)]
        group_id: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        notes: Option<String>,
        #[serde(default)]
        proxy_id: Option<String>,
        #[serde(default)]
        tags: Option<Vec<String>>,
        #[serde(default)]
        seed: Option<u64>,
        #[serde(default)]
        sync_enabled: Option<bool>,
    },
    BatchCreateProfiles {
        prefix: String,
        count: usize,
        #[serde(default)]
        group_id: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    UpdateProfile {
        id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        group_id: Option<Option<String>>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        notes: Option<String>,
        #[serde(default)]
        proxy_id: Option<Option<String>>,
        #[serde(default)]
        tags: Option<Vec<String>>,
        #[serde(default)]
        fingerprint_json: Option<String>,
        #[serde(default)]
        sync_enabled: Option<bool>,
    },
    DeleteProfile {
        id: String,
    },
    CloneProfile {
        id: String,
        new_name: String,
    },
    LaunchProfile {
        id: String,
    },
    StopProfile {
        id: String,
    },
    GenerateFingerprint {
        #[serde(default)]
        seed: Option<u64>,
    },
    CreateProfileGroup {
        name: String,
        #[serde(default)]
        color: Option<String>,
    },
    DeleteProfileGroup {
        id: String,
    },
    ListProxies,
    CreateProxy {
        name: String,
        raw_line: String,
    },
    DeleteProxy {
        id: String,
    },
    CheckProxy {
        id: String,
    },
    ImportProfileCookies {
        profile_id: String,
        format: String,
        content: String,
    },
    ExportProfileBackup {
        profile_id: String,
        passphrase: String,
        dest_path: String,
    },
    ImportProfileBackup {
        src_path: String,
        passphrase: String,
    },
    // v5: Google OAuth, Sync & Multi-Browser Import
    GetSyncStatus,
    SetGoogleClientId {
        client_id: String,
    },
    StartGoogleSignIn,
    SignOutGoogle,
    RunSyncNow {
        passphrase: String,
    },
    ListImportSources,
    PreviewBrowserImport {
        profile_path: String,
    },
    CommitBrowserImport {
        profile_path: String,
    },
    ImportGoogleTakeout {
        json_path: String,
    },
    // v5: Local Automation API
    GetLocalApiStatus,
    SetLocalApiConfig {
        enabled: bool,
        port: u16,
    },
    RotateLocalApiToken,
}

/// Restricted messages sent from Content WebViews to the Rust core.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum ContentIpcMessage {
    FindResult {
        active_match: usize,
        total_matches: usize,
    },
    ExtensionStorageGet {
        request_id: String,
        extension_id: String,
        #[serde(default)]
        auth_token: String,
        keys: Option<Vec<String>>,
    },
    ExtensionStorageSet {
        request_id: String,
        extension_id: String,
        #[serde(default)]
        auth_token: String,
        items: serde_json::Value,
    },
    MediaDetected {
        item: MediaItem,
    },
    DomMediaScanResult {
        items: Vec<MediaItem>,
    },
    TranslateSelectionRequest {
        #[serde(default)]
        request_id: String,
        text: String,
        rect_x: f64,
        rect_y: f64,
    },
    TranslateBatchRequest {
        request_id: String,
        texts: Vec<String>,
    },
    PageContextExtracted {
        request_id: String,
        title: String,
        url: String,
        text: String,
    },
    FloatingDownloadRequested {
        page_url: String,
        #[serde(default)]
        video_url: Option<String>,
    },
}

/// Summary of an open tab included in `StateUpdate` events.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TabSummary {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub blocked_count: u64,
    pub zoom_factor: f64,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub media_count: usize,
    pub unlock_copy: bool,
    pub is_translated: bool,
}

/// Full browser UI state snapshot sent to the Top Chrome WebView.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
    pub is_incognito: bool,
    pub filters_last_updated: Option<String>,
    pub filters_rule_count: usize,
    pub active_media_count: usize,
    pub download_threads: u8,
    pub min_image_bytes: u64,
    pub unlock_copy_default: bool,
    pub floating_video_button: bool,
    pub translate_target_lang: String,
    pub active_ai_provider: String,
    pub active_ai_model: String,
    #[serde(default = "default_true")]
    pub restore_session_on_startup: bool,
    #[serde(default = "default_tab_layout")]
    pub tab_layout: String,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default = "default_profile_id")]
    pub profile_id: String,
    #[serde(default = "default_profile_name")]
    pub profile_name: String,
    #[serde(default = "default_profile_color")]
    pub profile_color: String,
    #[serde(default)]
    pub split_tab_id: Option<u64>,
}

fn default_true() -> bool {
    true
}

fn default_tab_layout() -> String {
    storage::DEFAULT_TAB_LAYOUT.to_string()
}

fn default_profile_id() -> String {
    storage::DEFAULT_PROFILE_ID.to_string()
}

fn default_profile_name() -> String {
    "Default".to_string()
}

fn default_profile_color() -> String {
    storage::DEFAULT_PROFILE_COLOR.to_string()
}

/// Events pushed from the Rust core to the Top Chrome UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum IpcEvent {
    StateUpdate(BrowserStatePayload),
    BookmarksData { bookmarks: Vec<Bookmark> },
    HistoryData { entries: Vec<HistoryEntry> },
    ErrorToast { message: String },
    FocusOmnibox,
    OpenPanel { panel: String },
    FindBarState {
        open: bool,
        query: String,
        active_match: usize,
        total_matches: usize,
    },
    DownloadsData { items: Vec<DownloadItemView> },
    DownloadProgress { item: DownloadItemView },
    FilterUpdateStatus {
        updating: bool,
        rule_count: usize,
        last_updated: Option<String>,
        message: Option<String>,
    },
    ExtensionsData { items: Vec<ExtensionRecord> },
    TabMediaData {
        tab_id: u64,
        items: Vec<MediaItem>,
    },
    AiConversationsUpdated {
        active_id: Option<i64>,
        conversations: Vec<AiConversationRecord>,
    },
    AiMessagesLoaded {
        conversation_id: i64,
        messages: Vec<AiMessageRecord>,
    },
    AiStreamChunk {
        conversation_id: i64,
        delta: String,
    },
    AiStreamDone {
        conversation_id: i64,
        full_text: String,
    },
    AiStreamError {
        conversation_id: Option<i64>,
        error: String,
    },
    AiPanelOpened {
        prefill: Option<String>,
    },
    AiProvidersState {
        active_provider: String,
        providers: Vec<AiProviderPublicConfig>,
    },
    AiModelsDiscovered {
        provider: String,
        models: Vec<DiscoveredModel>,
        error: Option<String>,
    },
    YtDlpStatus {
        available: bool,
        ytdlp_path: Option<String>,
        ffmpeg_available: bool,
    },
    YtDlpProbeResult {
        url: String,
        result: Option<YtDlpProbeResult>,
        error: Option<String>,
    },
    PrefillTorrentSource {
        source: String,
    },
    // v5: Profile Manager, Proxies, Sync, Import & Local API
    ProfilesList {
        profiles: Vec<ProfileRecord>,
        groups: Vec<ProfileGroup>,
        running_ids: Vec<String>,
    },
    ProxiesList {
        proxies: Vec<ProxyPublicRecord>,
    },
    ProxyChecked {
        proxy_id: String,
        ok: bool,
        ip: Option<String>,
        country: Option<String>,
        timezone: Option<String>,
        latency_ms: Option<u64>,
        error: Option<String>,
    },
    FingerprintGenerated {
        fingerprint: FingerprintProfile,
    },
    SyncStatusUpdated {
        status: SyncStatusView,
    },
    SyncCompleted {
        ok: bool,
        outcome: Option<SyncOutcome>,
        error: Option<String>,
    },
    ImportSourcesList {
        sources: Vec<DiscoveredBrowserSourceView>,
    },
    ImportPreviewReady {
        preview: Option<ImportPreviewView>,
        error: Option<String>,
    },
    ImportCommitted {
        ok: bool,
        result: Option<ImportCommitResultView>,
        error: Option<String>,
    },
    LocalApiStatus {
        enabled: bool,
        port: u16,
        running: bool,
        token_masked: String,
        token_full: Option<String>,
    },
    V5ActionToast {
        ok: bool,
        message: String,
    },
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
    if lower.starts_with("magnet:") {
        return trimmed.to_string();
    }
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
            (
                r#"{"type":"ShortcutAction","payload":{"action":"new_tab"}}"#,
                IpcCommand::ShortcutAction {
                    action: ShortcutActionId::NewTab,
                },
            ),
            (r#"{"type":"ReopenClosedTab"}"#, IpcCommand::ReopenClosedTab),
            (
                r#"{"type":"SetZoom","payload":{"direction":"in"}}"#,
                IpcCommand::SetZoom {
                    direction: ZoomDirection::In,
                },
            ),
            (
                r#"{"type":"SetZoom","payload":{"direction":"out"}}"#,
                IpcCommand::SetZoom {
                    direction: ZoomDirection::Out,
                },
            ),
            (
                r#"{"type":"SetZoom","payload":{"direction":"reset"}}"#,
                IpcCommand::SetZoom {
                    direction: ZoomDirection::Reset,
                },
            ),
            (
                r#"{"type":"FindInPage","payload":{"query":"rust","direction":"next"}}"#,
                IpcCommand::FindInPage {
                    query: "rust".to_string(),
                    direction: FindDirection::Next,
                },
            ),
            (
                r#"{"type":"FindInPage","payload":{"query":"rust","direction":"prev"}}"#,
                IpcCommand::FindInPage {
                    query: "rust".to_string(),
                    direction: FindDirection::Prev,
                },
            ),
            (r#"{"type":"CloseFindBar"}"#, IpcCommand::CloseFindBar),
            (
                r#"{"type":"PinTab","payload":{"tab_id":3}}"#,
                IpcCommand::PinTab { tab_id: 3 },
            ),
            (
                r#"{"type":"MuteTab","payload":{"tab_id":4}}"#,
                IpcCommand::MuteTab { tab_id: 4 },
            ),
            (
                r#"{"type":"NewIncognitoWindow"}"#,
                IpcCommand::NewIncognitoWindow,
            ),
            (
                r#"{"type":"UpdateAdblockFilters"}"#,
                IpcCommand::UpdateAdblockFilters,
            ),
            (
                r#"{"type":"LoadCustomFiltersFile","payload":{"path":"C:\\filters\\custom.txt"}}"#,
                IpcCommand::LoadCustomFiltersFile {
                    path: "C:\\filters\\custom.txt".to_string(),
                },
            ),
            (r#"{"type":"ToggleUnlockCopy"}"#, IpcCommand::ToggleUnlockCopy),
            (
                r#"{"type":"SetDownloadThreads","payload":{"threads":12}}"#,
                IpcCommand::SetDownloadThreads { threads: 12 },
            ),
            (
                r#"{"type":"SetMinImageBytes","payload":{"bytes":8192}}"#,
                IpcCommand::SetMinImageBytes { bytes: 8192 },
            ),
            (
                r#"{"type":"SetUnlockCopyDefault","payload":{"enabled":true}}"#,
                IpcCommand::SetUnlockCopyDefault { enabled: true },
            ),
            (
                r#"{"type":"SetFloatingVideoButton","payload":{"enabled":false}}"#,
                IpcCommand::SetFloatingVideoButton { enabled: false },
            ),
            (
                r#"{"type":"SetTranslateTargetLang","payload":{"lang":"ja"}}"#,
                IpcCommand::SetTranslateTargetLang {
                    lang: "ja".to_string(),
                },
            ),
            (
                r#"{"type":"SetRestoreSessionOnStartup","payload":{"enabled":false}}"#,
                IpcCommand::SetRestoreSessionOnStartup { enabled: false },
            ),
            (r#"{"type":"TranslatePage"}"#, IpcCommand::TranslatePage),
            (
                r#"{"type":"RestoreOriginalPage"}"#,
                IpcCommand::RestoreOriginalPage,
            ),
            (
                r#"{"type":"AiSendMessage","payload":{"conversation_id":7,"prompt":"Summarize this","include_page_context":true}}"#,
                IpcCommand::AiSendMessage {
                    conversation_id: Some(7),
                    prompt: "Summarize this".to_string(),
                    include_page_context: true,
                },
            ),
            (
                r#"{"type":"AiSendMessage","payload":{"prompt":"Hello"}}"#,
                IpcCommand::AiSendMessage {
                    conversation_id: None,
                    prompt: "Hello".to_string(),
                    include_page_context: false,
                },
            ),
            (r#"{"type":"AiStopStream"}"#, IpcCommand::AiStopStream),
            (
                r#"{"type":"AiListConversations"}"#,
                IpcCommand::AiListConversations,
            ),
            (
                r#"{"type":"AiSelectConversation","payload":{"id":12}}"#,
                IpcCommand::AiSelectConversation { id: 12 },
            ),
            (
                r#"{"type":"AiNewConversation"}"#,
                IpcCommand::AiNewConversation,
            ),
            (
                r#"{"type":"AiDeleteConversation","payload":{"id":12}}"#,
                IpcCommand::AiDeleteConversation { id: 12 },
            ),
            (
                r#"{"type":"AiSearch","payload":{"query":"rust async"}}"#,
                IpcCommand::AiSearch {
                    query: "rust async".to_string(),
                },
            ),
            (
                r#"{"type":"SetTabLayout","payload":{"layout":"vertical"}}"#,
                IpcCommand::SetTabLayout {
                    layout: "vertical".to_string(),
                },
            ),
            (
                r#"{"type":"SetSidebarCollapsed","payload":{"collapsed":true}}"#,
                IpcCommand::SetSidebarCollapsed { collapsed: true },
            ),
            (
                r#"{"type":"ToggleSplitView","payload":{"tab_id":2}}"#,
                IpcCommand::ToggleSplitView { tab_id: Some(2) },
            ),
            (r#"{"type":"CloseSplitView"}"#, IpcCommand::CloseSplitView),
            (r#"{"type":"ListProfiles"}"#, IpcCommand::ListProfiles),
            (r#"{"type":"ListProxies"}"#, IpcCommand::ListProxies),
            (r#"{"type":"GetSyncStatus"}"#, IpcCommand::GetSyncStatus),
            (
                r#"{"type":"SetLocalApiConfig","payload":{"enabled":true,"port":19845}}"#,
                IpcCommand::SetLocalApiConfig {
                    enabled: true,
                    port: 19845,
                },
            ),
            (
                r#"{"type":"RotateLocalApiToken"}"#,
                IpcCommand::RotateLocalApiToken,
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
                zoom_factor: 1.25,
                is_pinned: true,
                is_muted: false,
                media_count: 2,
                unlock_copy: true,
                is_translated: false,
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
            is_incognito: true,
            filters_last_updated: Some("2026-11-29 12:00:00 UTC".to_string()),
            filters_rule_count: 75_000,
            active_media_count: 2,
            download_threads: 8,
            min_image_bytes: 4096,
            unlock_copy_default: false,
            floating_video_button: true,
            translate_target_lang: "vi".to_string(),
            active_ai_provider: "gemini".to_string(),
            active_ai_model: "gemini-2.5-flash".to_string(),
            restore_session_on_startup: true,
            tab_layout: "vertical".to_string(),
            sidebar_collapsed: false,
            profile_id: "default".to_string(),
            profile_name: "Default".to_string(),
            profile_color: "#3b82f6".to_string(),
            split_tab_id: None,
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

        let focus_event = IpcEvent::FocusOmnibox;
        let panel_event = IpcEvent::OpenPanel {
            panel: "history".to_string(),
        };
        let find_event = IpcEvent::FindBarState {
            open: true,
            query: "rust".to_string(),
            active_match: 2,
            total_matches: 5,
        };
        let download_item = DownloadItemView {
            entry: DownloadEntry {
                id: 1,
                url: "https://example.com/file.zip".to_string(),
                filename: "file.zip".to_string(),
                save_path: "C:\\Downloads\\file.zip".to_string(),
                total_bytes: 1024,
                received_bytes: 512,
                state: storage::DownloadState::InProgress,
                started_at: "1700000200".to_string(),
            },
            speed_bytes_per_sec: 1_500_000,
            active_threads: 8,
            peers: None,
            seeds: None,
            is_torrent: false,
            is_ytdlp: false,
        };
        let downloads_event = IpcEvent::DownloadsData {
            items: vec![download_item.clone()],
        };
        let download_progress_event = IpcEvent::DownloadProgress {
            item: download_item,
        };
        let filter_status_event = IpcEvent::FilterUpdateStatus {
            updating: false,
            rule_count: 75_000,
            last_updated: Some("2026-11-29 12:00:00 UTC".to_string()),
            message: Some("Updated EasyList & EasyPrivacy".to_string()),
        };

        for event in [
            state_event,
            bookmarks_event,
            history_event,
            toast_event,
            focus_event,
            panel_event,
            find_event,
            downloads_event,
            download_progress_event,
            filter_status_event,
        ] {
            let json = serde_json::to_string(&event).expect("serialize event");
            let decoded: IpcEvent = serde_json::from_str(&json).expect("deserialize event");
            assert_eq!(decoded, event);
        }

        let download_cmds = [
            (r#"{"type":"GetDownloads"}"#, IpcCommand::GetDownloads),
            (
                r#"{"type":"OpenDownloadFile","payload":{"id":5}}"#,
                IpcCommand::OpenDownloadFile { id: 5 },
            ),
            (
                r#"{"type":"OpenDownloadFolder","payload":{"id":5}}"#,
                IpcCommand::OpenDownloadFolder { id: 5 },
            ),
            (
                r#"{"type":"CancelDownload","payload":{"id":5}}"#,
                IpcCommand::CancelDownload { id: 5 },
            ),
            (
                r#"{"type":"PauseDownload","payload":{"id":5}}"#,
                IpcCommand::PauseDownload { id: 5 },
            ),
            (
                r#"{"type":"ResumeDownload","payload":{"id":5}}"#,
                IpcCommand::ResumeDownload { id: 5 },
            ),
            (
                r#"{"type":"StartTorrent","payload":{"source":"magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862"}}"#,
                IpcCommand::StartTorrent {
                    source: "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862".to_string(),
                },
            ),
            (r#"{"type":"GetTabMedia"}"#, IpcCommand::GetTabMedia),
            (r#"{"type":"ScanTabDomMedia"}"#, IpcCommand::ScanTabDomMedia),
            (r#"{"type":"ClearDownloads"}"#, IpcCommand::ClearDownloads),
        ];
        for (raw, expected) in download_cmds {
            let decoded: IpcCommand = serde_json::from_str(raw).expect("deserialize download cmd");
            assert_eq!(decoded, expected);
            let encoded = serde_json::to_string(&decoded).expect("serialize download cmd");
            assert_eq!(encoded, raw);
        }
    }

    #[test]
    fn shortcut_action_and_content_ipc_round_trip() {
        let actions = [
            ("new_tab", ShortcutActionId::NewTab),
            ("close_tab", ShortcutActionId::CloseTab),
            ("reopen_closed_tab", ShortcutActionId::ReopenClosedTab),
            ("next_tab", ShortcutActionId::NextTab),
            ("prev_tab", ShortcutActionId::PrevTab),
            ("select_tab1", ShortcutActionId::SelectTab1),
            ("select_tab2", ShortcutActionId::SelectTab2),
            ("select_tab3", ShortcutActionId::SelectTab3),
            ("select_tab4", ShortcutActionId::SelectTab4),
            ("select_tab5", ShortcutActionId::SelectTab5),
            ("select_tab6", ShortcutActionId::SelectTab6),
            ("select_tab7", ShortcutActionId::SelectTab7),
            ("select_tab8", ShortcutActionId::SelectTab8),
            ("select_last_tab", ShortcutActionId::SelectLastTab),
            ("focus_omnibox", ShortcutActionId::FocusOmnibox),
            ("back", ShortcutActionId::Back),
            ("forward", ShortcutActionId::Forward),
            ("reload", ShortcutActionId::Reload),
            ("hard_reload", ShortcutActionId::HardReload),
            ("stop_or_escape", ShortcutActionId::StopOrEscape),
            ("bookmark_page", ShortcutActionId::BookmarkPage),
            ("open_history", ShortcutActionId::OpenHistory),
            ("open_downloads", ShortcutActionId::OpenDownloads),
            ("find_in_page", ShortcutActionId::FindInPage),
            ("zoom_in", ShortcutActionId::ZoomIn),
            ("zoom_out", ShortcutActionId::ZoomOut),
            ("zoom_reset", ShortcutActionId::ZoomReset),
            ("toggle_fullscreen", ShortcutActionId::ToggleFullscreen),
            ("open_dev_tools", ShortcutActionId::OpenDevTools),
            ("new_incognito_window", ShortcutActionId::NewIncognitoWindow),
            ("toggle_ai_panel", ShortcutActionId::ToggleAiPanel),
        ];

        for (wire, action) in actions {
            let raw = format!(r#"{{"type":"ShortcutAction","payload":{{"action":"{wire}"}}}}"#);
            let parsed: IpcCommand = serde_json::from_str(&raw)
                .unwrap_or_else(|e| panic!("failed to parse {raw}: {e}"));
            assert_eq!(parsed, IpcCommand::ShortcutAction { action });

            let reserialized = serde_json::to_string(&parsed).expect("serialize shortcut cmd");
            assert_eq!(reserialized, raw);

            let content_raw = format!(r#"{{"type":"ContentShortcut","payload":{{"action":"{wire}"}}}}"#);
            assert!(
                serde_json::from_str::<ContentIpcMessage>(&content_raw).is_err(),
                "ContentIpcMessage must reject ContentShortcut"
            );
        }

        let find_raw = r#"{"type":"FindResult","payload":{"active_match":2,"total_matches":7}}"#;
        let find_parsed: ContentIpcMessage =
            serde_json::from_str(find_raw).expect("parse FindResult");
        assert_eq!(
            find_parsed,
            ContentIpcMessage::FindResult {
                active_match: 2,
                total_matches: 7,
            }
        );
        assert_eq!(
            serde_json::to_string(&find_parsed).expect("serialize FindResult"),
            find_raw
        );

        let ext_get_raw = r#"{"type":"ExtensionStorageGet","payload":{"request_id":"req_1","extension_id":"mv3_abc","auth_token":"tok_1","keys":["theme"]}}"#;
        let ext_get_parsed: ContentIpcMessage =
            serde_json::from_str(ext_get_raw).expect("parse ExtensionStorageGet");
        assert_eq!(
            ext_get_parsed,
            ContentIpcMessage::ExtensionStorageGet {
                request_id: "req_1".to_string(),
                extension_id: "mv3_abc".to_string(),
                auth_token: "tok_1".to_string(),
                keys: Some(vec!["theme".to_string()]),
            }
        );
        assert_eq!(
            serde_json::to_string(&ext_get_parsed).expect("serialize ExtensionStorageGet"),
            ext_get_raw
        );

        let ext_set_raw = r#"{"type":"ExtensionStorageSet","payload":{"request_id":"req_2","extension_id":"mv3_abc","auth_token":"tok_1","items":{"count":1}}}"#;
        let ext_set_parsed: ContentIpcMessage =
            serde_json::from_str(ext_set_raw).expect("parse ExtensionStorageSet");
        assert_eq!(
            ext_set_parsed,
            ContentIpcMessage::ExtensionStorageSet {
                request_id: "req_2".to_string(),
                extension_id: "mv3_abc".to_string(),
                auth_token: "tok_1".to_string(),
                items: serde_json::json!({ "count": 1 }),
            }
        );
        assert_eq!(
            serde_json::to_string(&ext_set_parsed).expect("serialize ExtensionStorageSet"),
            ext_set_raw
        );

        let tr_sel_raw = r#"{"type":"TranslateSelectionRequest","payload":{"request_id":"tr_sel_1","text":"Hello","rect_x":12.5,"rect_y":48.0}}"#;
        let tr_sel_parsed: ContentIpcMessage =
            serde_json::from_str(tr_sel_raw).expect("parse TranslateSelectionRequest");
        assert_eq!(
            tr_sel_parsed,
            ContentIpcMessage::TranslateSelectionRequest {
                request_id: "tr_sel_1".to_string(),
                text: "Hello".to_string(),
                rect_x: 12.5,
                rect_y: 48.0,
            }
        );

        let tr_batch_raw = r#"{"type":"TranslateBatchRequest","payload":{"request_id":"tr_1","texts":["Hello","World"]}}"#;
        let tr_batch_parsed: ContentIpcMessage =
            serde_json::from_str(tr_batch_raw).expect("parse TranslateBatchRequest");
        assert_eq!(
            tr_batch_parsed,
            ContentIpcMessage::TranslateBatchRequest {
                request_id: "tr_1".to_string(),
                texts: vec!["Hello".to_string(), "World".to_string()],
            }
        );

        for (raw, expected) in [
            (
                r#"{"type":"InstallExtension","payload":{"path":"C:\\ext\\demo"}}"#,
                IpcCommand::InstallExtension {
                    path: "C:\\ext\\demo".to_string(),
                },
            ),
            (
                r#"{"type":"ToggleExtension","payload":{"id":"mv3_abc","enabled":false}}"#,
                IpcCommand::ToggleExtension {
                    id: "mv3_abc".to_string(),
                    enabled: false,
                },
            ),
            (
                r#"{"type":"RemoveExtension","payload":{"id":"mv3_abc"}}"#,
                IpcCommand::RemoveExtension {
                    id: "mv3_abc".to_string(),
                },
            ),
            (r#"{"type":"GetExtensions"}"#, IpcCommand::GetExtensions),
        ] {
            let parsed: IpcCommand = serde_json::from_str(raw).expect("parse ext IpcCommand");
            assert_eq!(parsed, expected);
            assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
        }

        let ext_event = IpcEvent::ExtensionsData {
            items: vec![ExtensionRecord {
                id: "mv3_abc".to_string(),
                name: "Demo".to_string(),
                version: "1.0.0".to_string(),
                description: "Desc".to_string(),
                kind: storage::ExtensionKind::Mv3Unpacked,
                source_path: "C:\\ext\\demo".to_string(),
                enabled: true,
                has_popup: false,
                installed_at: 1700000000,
            }],
        };
        let ext_event_json = serde_json::to_string(&ext_event).expect("serialize ExtensionsData");
        let ext_event_back: IpcEvent =
            serde_json::from_str(&ext_event_json).expect("deserialize ExtensionsData");
        assert_eq!(ext_event_back, ext_event);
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
        assert_eq!(
            resolve_omnibox_input(
                "  magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&dn=Ubuntu  ",
                "duckduckgo"
            ),
            "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&dn=Ubuntu"
        );
        assert_eq!(
            resolve_omnibox_input(
                "MAGNET:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862",
                "google"
            ),
            "MAGNET:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862"
        );
    }

    #[test]
    fn download_item_view_torrent_telemetry_round_trips() {
        let view = DownloadItemView {
            entry: DownloadEntry {
                id: 9,
                url: "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862".to_string(),
                filename: "Ubuntu.iso".to_string(),
                save_path: "C:\\Downloads\\Ubuntu.iso".to_string(),
                total_bytes: 1_000_000,
                received_bytes: 250_000,
                state: storage::DownloadState::InProgress,
                started_at: "1700000300".to_string(),
            },
            speed_bytes_per_sec: 2_097_152,
            active_threads: 0,
            peers: Some(14),
            seeds: Some(6),
            is_torrent: true,
            is_ytdlp: false,
        };
        let json = serde_json::to_string(&view).expect("serialize torrent view");
        let parsed: DownloadItemView = serde_json::from_str(&json).expect("deserialize view");
        assert_eq!(parsed, view);
    }

    #[test]
    fn content_ipc_message_rejects_privileged_v3_chrome_commands() {
        let privileged_payloads = [
            r#"{"type":"SetDownloadThreads","payload":{"threads":16}}"#,
            r#"{"type":"SetMinImageBytes","payload":{"bytes":0}}"#,
            r#"{"type":"SetUnlockCopyDefault","payload":{"enabled":true}}"#,
            r#"{"type":"SetFloatingVideoButton","payload":{"enabled":false}}"#,
            r#"{"type":"SetTranslateTargetLang","payload":{"lang":"vi"}}"#,
            r#"{"type":"SetRestoreSessionOnStartup","payload":{"enabled":false}}"#,
            r#"{"type":"DownloadMedia","payload":{"url":"https://example.com/a.mp4"}}"#,
            r#"{"type":"DownloadAllImages","payload":{"items":[]}}"#,
            r#"{"type":"StartTorrent","payload":{"source":"magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862"}}"#,
            r#"{"type":"PauseDownload","payload":{"id":1}}"#,
            r#"{"type":"ResumeDownload","payload":{"id":1}}"#,
            r#"{"type":"OpenDownloadFile","payload":{"id":1}}"#,
            r#"{"type":"ClearHistory"}"#,
            r#"{"type":"Navigate","payload":{"input":"https://example.com"}}"#,
        ];
        for raw in privileged_payloads {
            assert!(
                serde_json::from_str::<ContentIpcMessage>(raw).is_err(),
                "ContentIpcMessage must reject privileged command: {raw}"
            );
        }
    }

    #[test]
    fn ai_events_and_page_context_round_trip_and_content_ipc_rejects_ai_commands() {
        let ai_events = vec![
            IpcEvent::AiConversationsUpdated {
                active_id: Some(3),
                conversations: vec![AiConversationRecord {
                    id: 3,
                    title: "Rust tips".to_string(),
                    provider: "gemini".to_string(),
                    model: "gemini-2.5-flash".to_string(),
                    created_at: "1700000000".to_string(),
                    updated_at: "1700000005".to_string(),
                }],
            },
            IpcEvent::AiMessagesLoaded {
                conversation_id: 3,
                messages: vec![AiMessageRecord {
                    id: 1,
                    conversation_id: 3,
                    role: "user".to_string(),
                    content: "Hello".to_string(),
                    created_at: "1700000001".to_string(),
                }],
            },
            IpcEvent::AiStreamChunk {
                conversation_id: 3,
                delta: "Xin chào".to_string(),
            },
            IpcEvent::AiStreamDone {
                conversation_id: 3,
                full_text: "Xin chào!".to_string(),
            },
            IpcEvent::AiStreamError {
                conversation_id: Some(3),
                error: "Missing API key".to_string(),
            },
            IpcEvent::AiPanelOpened {
                prefill: Some("Summarize".to_string()),
            },
        ];

        for event in ai_events {
            let json = serde_json::to_string(&event).expect("serialize AI event");
            let decoded: IpcEvent = serde_json::from_str(&json).expect("deserialize AI event");
            assert_eq!(decoded, event);
        }

        let ctx_raw = r#"{"type":"PageContextExtracted","payload":{"request_id":"nonce_123","title":"Rust","url":"https://www.rust-lang.org/","text":"A language empowering everyone"}}"#;
        let ctx_parsed: ContentIpcMessage =
            serde_json::from_str(ctx_raw).expect("parse PageContextExtracted");
        assert_eq!(
            ctx_parsed,
            ContentIpcMessage::PageContextExtracted {
                request_id: "nonce_123".to_string(),
                title: "Rust".to_string(),
                url: "https://www.rust-lang.org/".to_string(),
                text: "A language empowering everyone".to_string(),
            }
        );

        let privileged_ai_payloads = [
            r#"{"type":"AiSendMessage","payload":{"conversation_id":1,"prompt":"pwn","include_page_context":true}}"#,
            r#"{"type":"AiStopStream"}"#,
            r#"{"type":"AiListConversations"}"#,
            r#"{"type":"AiSelectConversation","payload":{"id":1}}"#,
            r#"{"type":"AiNewConversation"}"#,
            r#"{"type":"AiDeleteConversation","payload":{"id":1}}"#,
            r#"{"type":"AiSearch","payload":{"query":"leak key"}}"#,
            r#"{"type":"AiGetConfig"}"#,
            r#"{"type":"AiGetProvidersState"}"#,
            r#"{"type":"AiSaveProviderConfig","payload":{"provider":"openai","base_url":"https://api.openai.com/v1","api_key":"sk-123","model":"gpt-4o","set_active":true}}"#,
            r#"{"type":"AiClearProviderKey","payload":{"provider":"openai"}}"#,
            r#"{"type":"AiDiscoverModels","payload":{"provider":"openai","base_url":"https://api.openai.com/v1","api_key":"sk-123"}}"#,
            r#"{"type":"AiSetActiveProvider","payload":{"provider":"claude"}}"#,
        ];

        for raw in privileged_ai_payloads {
            assert!(
                serde_json::from_str::<ContentIpcMessage>(raw).is_err(),
                "ContentIpcMessage must reject privileged AI command: {raw}"
            );
        }
    }

    #[test]
    fn byok_settings_ipc_commands_and_events_round_trip_and_never_expose_raw_keys() {
        let cmd_cases = [
            (
                r#"{"type":"AiGetProvidersState"}"#,
                IpcCommand::AiGetProvidersState,
            ),
            (
                r#"{"type":"AiSaveProviderConfig","payload":{"provider":"agnes","base_url":"https://custom.agnes.proxy/v1","api_key":"ag-secret-1234","model":"agnes-chat","set_active":true}}"#,
                IpcCommand::AiSaveProviderConfig {
                    provider: "agnes".to_string(),
                    base_url: "https://custom.agnes.proxy/v1".to_string(),
                    api_key: Some("ag-secret-1234".to_string()),
                    model: "agnes-chat".to_string(),
                    set_active: true,
                },
            ),
            (
                r#"{"type":"AiSaveProviderConfig","payload":{"provider":"openai","base_url":"https://api.openai.com/v1","model":"gpt-4o"}}"#,
                IpcCommand::AiSaveProviderConfig {
                    provider: "openai".to_string(),
                    base_url: "https://api.openai.com/v1".to_string(),
                    api_key: None,
                    model: "gpt-4o".to_string(),
                    set_active: false,
                },
            ),
            (
                r#"{"type":"AiClearProviderKey","payload":{"provider":"claude"}}"#,
                IpcCommand::AiClearProviderKey {
                    provider: "claude".to_string(),
                },
            ),
            (
                r#"{"type":"AiDiscoverModels","payload":{"provider":"gemini","base_url":"https://generativelanguage.googleapis.com/v1beta","api_key":null}}"#,
                IpcCommand::AiDiscoverModels {
                    provider: "gemini".to_string(),
                    base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
                    api_key: None,
                },
            ),
            (
                r#"{"type":"AiSetActiveProvider","payload":{"provider":"openai"}}"#,
                IpcCommand::AiSetActiveProvider {
                    provider: "openai".to_string(),
                },
            ),
        ];

        for (raw, expected) in cmd_cases {
            let parsed: IpcCommand = serde_json::from_str(raw).expect("parse BYOK IpcCommand");
            assert_eq!(parsed, expected);
            let encoded = serde_json::to_string(&parsed).expect("serialize BYOK IpcCommand");
            let reparsed: IpcCommand =
                serde_json::from_str(&encoded).expect("reparse BYOK IpcCommand");
            assert_eq!(reparsed, expected);
        }

        let providers_state = IpcEvent::AiProvidersState {
            active_provider: "openai".to_string(),
            providers: vec![AiProviderPublicConfig {
                provider: "openai".to_string(),
                base_url: "https://api.openai.com/v1".to_string(),
                masked_key: "sk-••••abcd".to_string(),
                has_key: true,
                selected_model: "gpt-4o".to_string(),
                updated_at: "1700000000".to_string(),
            }],
        };
        let providers_json =
            serde_json::to_string(&providers_state).expect("serialize AiProvidersState");
        assert!(providers_json.contains("\"masked_key\":\"sk-••••abcd\""));
        assert!(!providers_json.contains("\"api_key\""));
        assert!(!providers_json.contains("\"api_key_enc\""));
        let decoded_providers: IpcEvent =
            serde_json::from_str(&providers_json).expect("deserialize AiProvidersState");
        assert_eq!(decoded_providers, providers_state);

        let discovered_event = IpcEvent::AiModelsDiscovered {
            provider: "openai".to_string(),
            models: vec![DiscoveredModel {
                id: "gpt-4o".to_string(),
                display_name: "gpt-4o".to_string(),
                provider: ai_core::AiProviderKind::OpenAi,
            }],
            error: None,
        };
        let discovered_json =
            serde_json::to_string(&discovered_event).expect("serialize AiModelsDiscovered");
        assert!(!discovered_json.contains("\"api_key\""));
        let decoded_discovered: IpcEvent =
            serde_json::from_str(&discovered_json).expect("deserialize AiModelsDiscovered");
        assert_eq!(decoded_discovered, discovered_event);
    }

    #[test]
    fn ytdlp_ipc_commands_events_and_floating_content_ipc_round_trip() {
        let cmd_cases = [
            (r#"{"type":"YtDlpCheckStatus"}"#, IpcCommand::YtDlpCheckStatus),
            (
                r#"{"type":"YtDlpProbe","payload":{"url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","referer":null}}"#,
                IpcCommand::YtDlpProbe {
                    url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
                    referer: None,
                },
            ),
            (
                r#"{"type":"YtDlpDownload","payload":{"url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","quality":"p720","referer":"https://www.youtube.com/","title":"Sample"}}"#,
                IpcCommand::YtDlpDownload {
                    url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
                    quality: Some("p720".to_string()),
                    referer: Some("https://www.youtube.com/".to_string()),
                    title: Some("Sample".to_string()),
                },
            ),
        ];

        for (raw, expected) in cmd_cases {
            let parsed: IpcCommand = serde_json::from_str(raw).expect("parse ytdlp command");
            assert_eq!(parsed, expected);
            let encoded = serde_json::to_string(&parsed).expect("serialize ytdlp command");
            let reparsed: IpcCommand =
                serde_json::from_str(&encoded).expect("reparse ytdlp command");
            assert_eq!(reparsed, expected);
        }

        let status_event = IpcEvent::YtDlpStatus {
            available: true,
            ytdlp_path: Some("C:\\Python311\\Scripts\\yt-dlp.exe".to_string()),
            ffmpeg_available: true,
        };
        let status_json = serde_json::to_string(&status_event).expect("serialize YtDlpStatus");
        assert_eq!(
            serde_json::from_str::<IpcEvent>(&status_json).expect("deserialize YtDlpStatus"),
            status_event
        );

        let probe_event = IpcEvent::YtDlpProbeResult {
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            result: Some(YtDlpProbeResult {
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
                title: "Sample".to_string(),
                uploader: Some("Author".to_string()),
                duration_secs: Some(90),
                thumbnail: None,
                formats: vec![],
                extractor: Some("Youtube".to_string()),
            }),
            error: None,
        };
        let probe_json = serde_json::to_string(&probe_event).expect("serialize YtDlpProbeResult");
        assert_eq!(
            serde_json::from_str::<IpcEvent>(&probe_json).expect("deserialize YtDlpProbeResult"),
            probe_event
        );

        let floating_raw = r#"{"type":"FloatingDownloadRequested","payload":{"page_url":"https://www.youtube.com/watch?v=abc","video_url":null}}"#;
        let floating_parsed: ContentIpcMessage =
            serde_json::from_str(floating_raw).expect("parse FloatingDownloadRequested");
        assert_eq!(
            floating_parsed,
            ContentIpcMessage::FloatingDownloadRequested {
                page_url: "https://www.youtube.com/watch?v=abc".to_string(),
                video_url: None,
            }
        );

        for privileged in [
            r#"{"type":"YtDlpDownload","payload":{"url":"https://www.youtube.com/watch?v=abc"}}"#,
            r#"{"type":"YtDlpProbe","payload":{"url":"https://www.youtube.com/watch?v=abc"}}"#,
        ] {
            assert!(
                serde_json::from_str::<ContentIpcMessage>(privileged).is_err(),
                "ContentIpcMessage must reject privileged yt-dlp command: {privileged}"
            );
        }
    }
}
