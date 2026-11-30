(() => {
  "use strict";

  const DRAWER_PANEL_HEIGHT = 360;
  const AI_DRAWER_PANEL_HEIGHT = 440;
  const THEME_STORAGE_KEY = "browserrust-theme";
  const AI_DISCOVER_DEBOUNCE_MS = 600;
  const AI_DEFAULT_BASE_URLS = {
    gemini: "https://generativelanguage.googleapis.com/v1beta",
    claude: "https://api.anthropic.com/v1",
    agnes: "https://apihub.agnes-ai.com/v1",
    openai: "https://api.openai.com/v1",
  };

  const hasNativeIpc = () =>
    Boolean(window.ipc && typeof window.ipc.postMessage === "function");

  /**
   * Send an IpcCommand matching serde #[serde(tag = "type", content = "payload")]
   */
  function sendCommand(type, payload) {
    const msg = payload === undefined ? { type } : { type, payload };
    if (hasNativeIpc()) {
      window.ipc.postMessage(JSON.stringify(msg));
    } else {
      handleStandaloneCommand(type, payload);
    }
  }

  // Application state
  const state = {
    tabs: [
      {
        id: 1,
        title: "New Tab",
        url: "https://duckduckgo.com",
        is_loading: false,
        blocked_count: 0,
        zoom_factor: 1.0,
        is_pinned: false,
        is_muted: false,
        unlock_copy: false,
      },
    ],
    active_tab_id: 1,
    current_url: "https://duckduckgo.com",
    can_go_back: false,
    can_go_forward: false,
    is_loading: false,
    is_bookmarked: false,
    adblock_enabled: true,
    adblock_global_enabled: true,
    global_blocked_count: 0,
    per_tab_blocked_count: 0,
    search_engine: "duckduckgo",
    is_incognito: false,
    filters_last_updated: null,
    filters_rule_count: 0,
    filters_updating: false,
    filters_status_message: "",
    bookmarks: [],
    history: [],
    downloads: [],
    extensions: [],
    active_media_count: 0,
    download_threads: 8,
    min_image_bytes: 4096,
    unlock_copy_default: false,
    floating_video_button: true,
    translate_target_lang: "vi",
    restore_session_on_startup: true,
    active_ai_provider: "gemini",
    active_ai_model: "",
    mediaItems: [],
    activeMediaTab: "videos",
    selectedVariants: {},
    ytdlp: {
      checked: false,
      available: false,
      ytdlpPath: null,
      ffmpegAvailable: false,
      probing: false,
      probeUrl: "",
      result: null,
      error: null,
    },
    activeDrawer: null, // null | "bookmarks" | "history" | "media" | "downloads" | "extensions" | "settings" | "ai"
    ai: {
      conversations: [],
      activeConversationId: null,
      messages: [],
      isStreaming: false,
      streamingConversationId: null,
      streamingText: "",
      error: null,
      loadedConversations: false,
    },
    aiConfig: {
      selectedProvider: "gemini",
      initializedFromBackend: false,
      providers: {
        gemini: {
          provider: "gemini",
          base_url: AI_DEFAULT_BASE_URLS.gemini,
          masked_key: "",
          has_key: false,
          selected_model: "",
          updated_at: "",
        },
        claude: {
          provider: "claude",
          base_url: AI_DEFAULT_BASE_URLS.claude,
          masked_key: "",
          has_key: false,
          selected_model: "",
          updated_at: "",
        },
        agnes: {
          provider: "agnes",
          base_url: AI_DEFAULT_BASE_URLS.agnes,
          masked_key: "",
          has_key: false,
          selected_model: "",
          updated_at: "",
        },
        openai: {
          provider: "openai",
          base_url: AI_DEFAULT_BASE_URLS.openai,
          masked_key: "",
          has_key: false,
          selected_model: "",
          updated_at: "",
        },
      },
      discoveredModelsByProvider: {},
      discovering: false,
      discoverStatus: "",
      discoverIsError: false,
      urlError: "",
      clearApiKeyAfterSave: false,
    },
    findBar: {
      open: false,
      query: "",
      active_match: 0,
      total_matches: 0,
    },
  };

  // Standalone preview mock data (used only when window.ipc is absent)
  let previewNextTabId = 2;
  const previewMockBookmarks = [
    {
      id: 1,
      url: "https://duckduckgo.com",
      title: "DuckDuckGo — Privacy, simplified.",
      created_at: Math.floor(Date.now() / 1000) - 3600,
    },
    {
      id: 2,
      url: "https://www.rust-lang.org",
      title: "Rust Programming Language",
      created_at: Math.floor(Date.now() / 1000) - 1800,
    },
  ];
  let previewMockHistory = [
    {
      id: 1,
      url: "https://duckduckgo.com",
      title: "DuckDuckGo",
      visited_at: Math.floor(Date.now() / 1000) - 120,
    },
    {
      id: 2,
      url: "https://example.com",
      title: "Example Domain",
      visited_at: Math.floor(Date.now() / 1000) - 600,
    },
  ];
  let previewMockDownloads = [
    {
      id: 1,
      url: "https://example.com/browserrust-setup.exe",
      filename: "browserrust-setup.exe",
      save_path: "C:\\Users\\Demo\\Downloads\\browserrust-setup.exe",
      total_bytes: 5_242_880,
      received_bytes: 5_242_880,
      state: "completed",
      started_at: String(Math.floor(Date.now() / 1000) - 120),
    },
  ];

  // DOM References
  const el = {
    tabList: document.getElementById("tab-list"),
    btnNewTab: document.getElementById("btn-new-tab"),
    incognitoBadge: document.getElementById("incognito-badge"),
    btnNewIncognito: document.getElementById("btn-new-incognito"),
    btnBack: document.getElementById("btn-back"),
    btnForward: document.getElementById("btn-forward"),
    btnReload: document.getElementById("btn-reload"),
    iconReload: document.getElementById("icon-reload"),
    iconStop: document.getElementById("icon-stop"),
    omniboxForm: document.getElementById("omnibox-form"),
    omniboxInput: document.getElementById("omnibox-input"),
    btnOmniboxAi: document.getElementById("btn-omnibox-ai"),
    btnZoomPill: document.getElementById("btn-zoom-pill"),
    btnBookmark: document.getElementById("btn-bookmark"),
    btnAdblock: document.getElementById("btn-adblock"),
    adblockCount: document.getElementById("adblock-count"),
    btnUnlockCopy: document.getElementById("btn-unlock-copy"),
    iconUnlockOff: document.getElementById("icon-unlock-off"),
    iconUnlockOn: document.getElementById("icon-unlock-on"),
    btnPanelBookmarks: document.getElementById("btn-panel-bookmarks"),
    btnPanelHistory: document.getElementById("btn-panel-history"),
    btnPanelMedia: document.getElementById("btn-panel-media"),
    mediaBadge: document.getElementById("media-badge"),
    btnPanelDownloads: document.getElementById("btn-panel-downloads"),
    downloadsBadge: document.getElementById("downloads-badge"),
    btnPanelExtensions: document.getElementById("btn-panel-extensions"),
    btnPanelSettings: document.getElementById("btn-panel-settings"),
    btnPanelAi: document.getElementById("btn-panel-ai"),
    findBar: document.getElementById("find-bar"),
    findInput: document.getElementById("find-input"),
    findCount: document.getElementById("find-count"),
    btnFindPrev: document.getElementById("btn-find-prev"),
    btnFindNext: document.getElementById("btn-find-next"),
    btnFindClose: document.getElementById("btn-find-close"),
    tabContextMenu: document.getElementById("tab-context-menu"),
    drawer: document.getElementById("chrome-drawer"),
    panelBookmarks: document.getElementById("panel-bookmarks"),
    panelHistory: document.getElementById("panel-history"),
    panelMedia: document.getElementById("panel-media"),
    panelDownloads: document.getElementById("panel-downloads"),
    panelExtensions: document.getElementById("panel-extensions"),
    panelSettings: document.getElementById("panel-settings"),
    panelAi: document.getElementById("panel-ai"),
    aiActiveBadge: document.getElementById("ai-active-badge"),
    aiIncognitoNote: document.getElementById("ai-incognito-note"),
    aiConversationSelect: document.getElementById("ai-conversation-select"),
    btnAiNewChat: document.getElementById("btn-ai-new-chat"),
    btnAiDeleteChat: document.getElementById("btn-ai-delete-chat"),
    aiMessages: document.getElementById("ai-messages"),
    aiErrorBanner: document.getElementById("ai-error-banner"),
    btnAiSummarizePage: document.getElementById("btn-ai-summarize-page"),
    aiIncludeContext: document.getElementById("ai-include-context"),
    aiPromptInput: document.getElementById("ai-prompt-input"),
    btnAiStop: document.getElementById("btn-ai-stop"),
    btnAiSend: document.getElementById("btn-ai-send"),
    mediaTabVideos: document.getElementById("media-tab-videos"),
    mediaTabImages: document.getElementById("media-tab-images"),
    btnScanMedia: document.getElementById("btn-scan-media"),
    ytdlpStatusBadge: document.getElementById("ytdlp-status-badge"),
    ytdlpUrlInput: document.getElementById("ytdlp-url-input"),
    ytdlpQualitySelect: document.getElementById("ytdlp-quality-select"),
    btnYtDlpProbe: document.getElementById("btn-ytdlp-probe"),
    btnYtDlpDownload: document.getElementById("btn-ytdlp-download"),
    ytdlpProbeResult: document.getElementById("ytdlp-probe-result"),
    mediaVideosPane: document.getElementById("media-videos-pane"),
    mediaImagesPane: document.getElementById("media-images-pane"),
    mediaVideosList: document.getElementById("media-videos-list"),
    mediaImagesList: document.getElementById("media-images-list"),
    mediaMinSizeNote: document.getElementById("media-min-size-note"),
    btnDownloadAllImages: document.getElementById("btn-download-all-images"),
    bookmarksList: document.getElementById("bookmarks-list"),
    historyList: document.getElementById("history-list"),
    downloadsList: document.getElementById("downloads-list"),
    torrentSourceInput: document.getElementById("torrent-source-input"),
    btnStartTorrent: document.getElementById("btn-start-torrent"),
    extensionPathInput: document.getElementById("extension-path-input"),
    btnInstallExtension: document.getElementById("btn-install-extension"),
    extensionsList: document.getElementById("extensions-list"),
    historySearch: document.getElementById("history-search"),
    btnClearHistory: document.getElementById("btn-clear-history"),
    btnClearDownloads: document.getElementById("btn-clear-downloads"),
    settingAdblockGlobal: document.getElementById("setting-adblock-global"),
    settingsAdblockStats: document.getElementById("settings-adblock-stats"),
    settingSearchEngine: document.getElementById("setting-search-engine"),
    settingDownloadThreadsRange: document.getElementById("setting-download-threads-range"),
    settingDownloadThreads: document.getElementById("setting-download-threads"),
    settingMinImageKb: document.getElementById("setting-min-image-kb"),
    settingUnlockCopyDefault: document.getElementById("setting-unlock-copy-default"),
    settingFloatingVideoBtn: document.getElementById("setting-floating-video-btn"),
    settingRestoreSession: document.getElementById("setting-restore-session"),
    settingTranslateLang: document.getElementById("setting-translate-lang"),
    themeToggle: document.getElementById("theme-toggle"),
    settingsFilterMeta: document.getElementById("settings-filter-meta"),
    btnUpdateFilters: document.getElementById("btn-update-filters"),
    customFilterPath: document.getElementById("custom-filter-path"),
    btnLoadCustomFilter: document.getElementById("btn-load-custom-filter"),
    settingsFilterStatus: document.getElementById("settings-filter-status"),
    settingAiSection: document.getElementById("setting-ai-section"),
    settingAiStatusBadge: document.getElementById("setting-ai-status-badge"),
    settingAiProvider: document.getElementById("setting-ai-provider"),
    settingAiBaseUrl: document.getElementById("setting-ai-base-url"),
    btnAiResetUrl: document.getElementById("btn-ai-reset-url"),
    settingAiUrlError: document.getElementById("setting-ai-url-error"),
    settingAiApiKey: document.getElementById("setting-ai-api-key"),
    settingAiKeyHint: document.getElementById("setting-ai-key-hint"),
    btnAiClearKey: document.getElementById("btn-ai-clear-key"),
    settingAiModelSelect: document.getElementById("setting-ai-model-select"),
    btnAiDiscoverModels: document.getElementById("btn-ai-discover-models"),
    settingAiDiscoverStatus: document.getElementById("setting-ai-discover-status"),
    settingAiCustomModel: document.getElementById("setting-ai-custom-model"),
    btnAiSaveConfig: document.getElementById("btn-ai-save-config"),
    errorToast: document.getElementById("error-toast"),
  };

  let toastTimer = null;
  let historySearchTimer = null;
  let aiDiscoverTimer = null;
  let contextMenuTabId = null;

  // ===========================
  // Theme Management
  // ===========================
  function applyTheme(theme) {
    const valid = theme === "light" || theme === "dark" || theme === "system";
    const resolved = valid ? theme : "dark";
    document.documentElement.setAttribute("data-theme", resolved);
    if (el.themeToggle && el.themeToggle.value !== resolved) {
      el.themeToggle.value = resolved;
    }
    try {
      localStorage.setItem(THEME_STORAGE_KEY, resolved);
    } catch (_) {
      // Ignore storage errors in restricted contexts
    }
  }

  function initTheme() {
    let saved = "dark";
    try {
      saved = localStorage.getItem(THEME_STORAGE_KEY) || "dark";
    } catch (_) {
      saved = "dark";
    }
    applyTheme(saved);
  }

  // ===========================
  // Rendering Functions
  // ===========================
  function openTabContextMenu(tab, x, y) {
    contextMenuTabId = tab.id;
    const pinItem = el.tabContextMenu.querySelector('[data-tab-action="pin"]');
    const muteItem = el.tabContextMenu.querySelector('[data-tab-action="mute"]');
    if (pinItem) pinItem.textContent = tab.is_pinned ? "Unpin Tab" : "Pin Tab";
    if (muteItem) muteItem.textContent = tab.is_muted ? "Unmute Tab" : "Mute Tab";

    el.tabContextMenu.classList.remove("hidden");
    const maxLeft = Math.max(4, window.innerWidth - el.tabContextMenu.offsetWidth - 4);
    const maxTop = Math.max(4, window.innerHeight - el.tabContextMenu.offsetHeight - 4);
    el.tabContextMenu.style.left = `${Math.min(x, maxLeft)}px`;
    el.tabContextMenu.style.top = `${Math.min(y, maxTop)}px`;
  }

  function closeTabContextMenu() {
    if (contextMenuTabId === null) return;
    contextMenuTabId = null;
    el.tabContextMenu.classList.add("hidden");
  }

  function renderTabs() {
    el.tabList.textContent = "";
    for (const tab of state.tabs) {
      const isActive = tab.id === state.active_tab_id;
      const item = document.createElement("div");
      item.className =
        "tab-item" +
        (isActive ? " is-active" : "") +
        (tab.is_pinned ? " is-pinned" : "") +
        (tab.is_muted ? " is-muted" : "");
      item.setAttribute("role", "tab");
      item.setAttribute("aria-selected", String(isActive));
      item.setAttribute("tabindex", isActive ? "0" : "-1");
      item.title = tab.title || tab.url || "New Tab";

      if (tab.is_pinned) {
        const pinIcon = document.createElement("span");
        pinIcon.className = "tab-pin-icon";
        pinIcon.setAttribute("aria-hidden", "true");
        pinIcon.innerHTML =
          '<svg viewBox="0 0 16 16" width="12" height="12"><path d="M9.8 2.2l4 4-1.4 1.4-1-.4-2.5 2.5.4 2.1-1.1 1.1-2.3-2.3-2.9 2.9-.7-.7 2.9-2.9L2.9 7.6 4 6.5l2.1.4 2.5-2.5-.4-1 1.6-1.2z" fill="currentColor"/></svg>';
        item.appendChild(pinIcon);
      } else {
        const indicator = document.createElement("span");
        indicator.className = tab.is_loading ? "tab-spinner" : "tab-dot";
        indicator.setAttribute("aria-hidden", "true");
        item.appendChild(indicator);
      }

      const title = document.createElement("span");
      title.className = "tab-title";
      title.textContent = tab.title || tab.url || "New Tab";

      const muteBtn = document.createElement("button");
      muteBtn.type = "button";
      muteBtn.className = "tab-mute-btn";
      muteBtn.title = tab.is_muted ? "Unmute Tab" : "Mute Tab";
      muteBtn.setAttribute(
        "aria-label",
        tab.is_muted ? `Unmute ${title.textContent}` : `Mute ${title.textContent}`
      );
      muteBtn.innerHTML = tab.is_muted
        ? '<svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true"><path d="M2.5 6.2h2.6l3.4-2.8v9.2L5.1 9.8H2.5V6.2z" fill="currentColor"/><path d="M11.2 5.5l3.3 5M14.5 5.5l-3.3 5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>'
        : '<svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true"><path d="M2.5 6.2h2.6l3.4-2.8v9.2L5.1 9.8H2.5V6.2z" fill="currentColor"/><path d="M11 5.6a3.5 3.5 0 0 1 0 4.8M12.8 4a5.8 5.8 0 0 1 0 8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>';

      const closeBtn = document.createElement("button");
      closeBtn.type = "button";
      closeBtn.className = "tab-close-btn";
      closeBtn.title = "Close Tab";
      closeBtn.setAttribute("aria-label", `Close ${title.textContent}`);
      closeBtn.innerHTML =
        '<svg viewBox="0 0 12 12" width="10" height="10" aria-hidden="true"><path d="M3 3l6 6M9 3l-6 6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>';

      item.addEventListener("click", (e) => {
        if (e.target.closest(".tab-close-btn") || e.target.closest(".tab-mute-btn")) {
          return;
        }
        sendCommand("SwitchTab", { tab_id: tab.id });
      });

      item.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        openTabContextMenu(tab, e.clientX, e.clientY);
      });

      item.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          sendCommand("SwitchTab", { tab_id: tab.id });
        }
      });

      muteBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        sendCommand("MuteTab", { tab_id: tab.id });
      });

      closeBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        sendCommand("CloseTab", { tab_id: tab.id });
      });

      item.appendChild(title);
      item.appendChild(muteBtn);
      item.appendChild(closeBtn);
      el.tabList.appendChild(item);
    }
  }

  function renderToolbar() {
    el.btnBack.disabled = !state.can_go_back;
    el.btnForward.disabled = !state.can_go_forward;

    if (state.is_loading) {
      el.iconReload.classList.add("hidden");
      el.iconStop.classList.remove("hidden");
      el.btnReload.title = "Stop loading";
      el.btnReload.setAttribute("aria-label", "Stop loading");
    } else {
      el.iconReload.classList.remove("hidden");
      el.iconStop.classList.add("hidden");
      el.btnReload.title = "Reload (Ctrl+R)";
      el.btnReload.setAttribute("aria-label", "Reload");
    }

    const isEditingOmnibox =
      document.hasFocus() && document.activeElement === el.omniboxInput;
    if (!isEditingOmnibox) {
      el.omniboxInput.value =
        state.current_url && state.current_url !== "about:blank"
          ? state.current_url
          : "";
    }
    if (
      el.ytdlpUrlInput &&
      /^https?:\/\//i.test(state.current_url || "") &&
      (!el.ytdlpUrlInput.value.trim() ||
        el.ytdlpUrlInput.dataset.autoUrl === el.ytdlpUrlInput.value)
    ) {
      el.ytdlpUrlInput.value = state.current_url;
      el.ytdlpUrlInput.dataset.autoUrl = state.current_url;
    }

    const activeTab = state.tabs.find((t) => t.id === state.active_tab_id);
    const zoom = activeTab && typeof activeTab.zoom_factor === "number" ? activeTab.zoom_factor : 1.0;
    const showZoom = Math.abs(zoom - 1.0) > 0.001;
    el.btnZoomPill.classList.toggle("hidden", !showZoom);
    el.omniboxForm.classList.toggle("has-zoom", showZoom);
    if (showZoom) {
      el.btnZoomPill.textContent = `${Math.round(zoom * 100)}%`;
    }

    el.btnBookmark.classList.toggle("is-bookmarked", state.is_bookmarked);
    el.btnBookmark.setAttribute("aria-pressed", String(state.is_bookmarked));
    el.btnBookmark.title = state.is_bookmarked
      ? "Remove bookmark"
      : "Bookmark this page";

    const adOn = Boolean(state.adblock_enabled);
    el.btnAdblock.classList.toggle("is-on", adOn);
    el.btnAdblock.classList.toggle("is-off", !adOn);
    el.btnAdblock.setAttribute("aria-pressed", String(adOn));
    el.adblockCount.textContent = String(state.per_tab_blocked_count ?? 0);
    el.btnAdblock.title =
      `Adblock ${adOn ? "ON" : "OFF"} — Tab: ${state.per_tab_blocked_count ?? 0} | Global: ${state.global_blocked_count ?? 0} (Click to toggle session)`;

    if (el.btnUnlockCopy) {
      const unlockOn = Boolean(activeTab && activeTab.unlock_copy === true);
      el.btnUnlockCopy.classList.toggle("is-on", unlockOn);
      el.btnUnlockCopy.setAttribute("aria-pressed", String(unlockOn));
      if (el.iconUnlockOff) el.iconUnlockOff.classList.toggle("hidden", unlockOn);
      if (el.iconUnlockOn) el.iconUnlockOn.classList.toggle("hidden", !unlockOn);
    }

    updateMediaBadge();
  }

  function updateMediaBadge() {
    if (!el.mediaBadge) return;
    const activeTab = state.tabs.find((t) => t.id === state.active_tab_id);
    const count =
      typeof state.active_media_count === "number"
        ? state.active_media_count
        : activeTab && typeof activeTab.media_count === "number"
        ? activeTab.media_count
        : (state.mediaItems || []).length;
    el.mediaBadge.textContent = String(count);
    el.mediaBadge.classList.toggle("hidden", count === 0);
  }

  function renderSettings() {
    el.settingAdblockGlobal.checked = Boolean(state.adblock_global_enabled);
    el.settingSearchEngine.value = state.search_engine || "duckduckgo";
    const threads =
      typeof state.download_threads === "number"
        ? Math.min(16, Math.max(1, Math.round(state.download_threads)))
        : 8;
    if (el.settingDownloadThreads && document.activeElement !== el.settingDownloadThreads) {
      el.settingDownloadThreads.value = String(threads);
    }
    if (el.settingDownloadThreadsRange) {
      el.settingDownloadThreadsRange.value = String(threads);
    }
    const minBytes = typeof state.min_image_bytes === "number" ? state.min_image_bytes : 4096;
    const minKb = Math.min(10240, Math.max(0, Math.round(minBytes / 1024)));
    if (el.settingMinImageKb && document.activeElement !== el.settingMinImageKb) {
      el.settingMinImageKb.value = String(minKb);
    }
    if (el.settingUnlockCopyDefault) {
      el.settingUnlockCopyDefault.checked = Boolean(state.unlock_copy_default);
    }
    if (el.settingFloatingVideoBtn) {
      el.settingFloatingVideoBtn.checked = state.floating_video_button !== false;
    }
    if (el.settingRestoreSession) {
      el.settingRestoreSession.checked = state.restore_session_on_startup !== false;
    }
    if (el.settingTranslateLang) {
      el.settingTranslateLang.value = state.translate_target_lang || "vi";
    }
    el.settingsAdblockStats.textContent =
      `This tab blocked: ${state.per_tab_blocked_count ?? 0} | Total blocked: ${state.global_blocked_count ?? 0}`;

    if (el.settingsFilterMeta) {
      const count = Number(state.filters_rule_count || 0).toLocaleString();
      const updated = state.filters_last_updated
        ? `Updated ${state.filters_last_updated}`
        : "Never updated";
      el.settingsFilterMeta.textContent = `${count} rules loaded · ${updated}`;
    }
    if (el.btnUpdateFilters) {
      el.btnUpdateFilters.disabled = Boolean(state.filters_updating);
      el.btnUpdateFilters.textContent = state.filters_updating
        ? "Updating..."
        : "Update EasyList & EasyPrivacy";
    }
    if (el.settingsFilterStatus) {
      const msg = state.filters_status_message || "";
      el.settingsFilterStatus.textContent = msg;
      el.settingsFilterStatus.classList.toggle("hidden", !msg);
    }

    renderAiSettings();
  }

  function isLoopbackHttpUrl(rawUrl) {
    try {
      const parsed = new URL(String(rawUrl || "").trim());
      if (parsed.protocol !== "http:") return false;
      const host = (parsed.hostname || "").toLowerCase();
      return host === "localhost" || host === "127.0.0.1" || host === "[::1]" || host === "::1";
    } catch (_) {
      return false;
    }
  }

  function validateAiBaseUrlClient(rawUrl) {
    const trimmed = String(rawUrl || "").trim();
    if (!trimmed) {
      return { ok: false, error: "Base URL không được để trống." };
    }
    if (/[\r\n\0]/.test(trimmed)) {
      return { ok: false, error: "Base URL chứa ký tự điều khiển không hợp lệ." };
    }
    let parsed;
    try {
      parsed = new URL(trimmed);
    } catch (_) {
      return { ok: false, error: "Base URL không đúng định dạng URL." };
    }
    if (parsed.username || parsed.password) {
      return { ok: false, error: "Base URL không được chứa username/password." };
    }
    if (parsed.search || parsed.hash) {
      return { ok: false, error: "Base URL không được chứa query (?) hoặc fragment (#)." };
    }
    if (parsed.protocol === "https:") {
      if (!parsed.hostname) {
        return { ok: false, error: "https:// Base URL phải có hostname hợp lệ." };
      }
      return { ok: true, normalized: trimmed.replace(/\/+$/, "") };
    }
    if (isLoopbackHttpUrl(trimmed)) {
      return { ok: true, normalized: trimmed.replace(/\/+$/, "") };
    }
    return {
      ok: false,
      error: "Chỉ cho phép https:// hoặc loopback http:// (localhost, 127.0.0.1, [::1]).",
    };
  }

  function getAiProviderConfig(providerId) {
    const id = String(providerId || "gemini").toLowerCase();
    return (
      state.aiConfig.providers[id] || {
        provider: id,
        base_url: AI_DEFAULT_BASE_URLS[id] || "",
        masked_key: "",
        has_key: false,
        selected_model: "",
        updated_at: "",
      }
    );
  }

  function loadAiProviderIntoForm(providerId, preserveInputs) {
    const id = String(providerId || "gemini").toLowerCase();
    state.aiConfig.selectedProvider = id;
    const cfg = getAiProviderConfig(id);
    if (el.settingAiProvider) {
      el.settingAiProvider.value = id;
    }
    if (!preserveInputs) {
      if (el.settingAiBaseUrl) {
        el.settingAiBaseUrl.value = cfg.base_url || AI_DEFAULT_BASE_URLS[id] || "";
      }
      if (el.settingAiApiKey) {
        el.settingAiApiKey.value = "";
      }
      if (el.settingAiCustomModel) {
        el.settingAiCustomModel.value = "";
      }
      if (el.settingAiModelSelect) {
        el.settingAiModelSelect.textContent = "";
      }
      state.aiConfig.urlError = "";
      state.aiConfig.discoverStatus = "";
      state.aiConfig.discoverIsError = false;
    }
    renderAiSettings();
  }

  function renderAiSettings() {
    if (!el.settingAiSection) return;

    const providerId = state.aiConfig.selectedProvider || state.active_ai_provider || "gemini";
    const cfg = getAiProviderConfig(providerId);

    if (el.settingAiProvider && el.settingAiProvider.value !== providerId) {
      el.settingAiProvider.value = providerId;
    }

    if (
      el.settingAiBaseUrl &&
      document.activeElement !== el.settingAiBaseUrl &&
      !el.settingAiBaseUrl.value.trim() &&
      !state.aiConfig.urlError
    ) {
      el.settingAiBaseUrl.value = cfg.base_url || AI_DEFAULT_BASE_URLS[providerId] || "";
    }

    const isConfigured = Boolean(cfg.has_key);
    if (el.settingAiStatusBadge) {
      el.settingAiStatusBadge.textContent = isConfigured ? "Đã cấu hình" : "Chưa có Key";
      el.settingAiStatusBadge.classList.toggle("is-configured", isConfigured);
      el.settingAiStatusBadge.classList.toggle("is-unconfigured", !isConfigured);
    }

    if (el.settingAiKeyHint) {
      if (cfg.has_key && cfg.masked_key) {
        el.settingAiKeyHint.textContent = `Đã lưu: ${cfg.masked_key}`;
        el.settingAiKeyHint.classList.add("is-saved");
      } else {
        el.settingAiKeyHint.textContent = "Chưa lưu key";
        el.settingAiKeyHint.classList.remove("is-saved");
      }
    }

    if (el.btnAiClearKey) {
      const hasTyped = Boolean(el.settingAiApiKey && el.settingAiApiKey.value.length > 0);
      el.btnAiClearKey.disabled = !cfg.has_key && !hasTyped;
    }

    if (el.settingAiUrlError) {
      const err = state.aiConfig.urlError || "";
      el.settingAiUrlError.textContent = err;
      el.settingAiUrlError.classList.toggle("hidden", !err);
    }

    if (el.btnAiDiscoverModels) {
      el.btnAiDiscoverModels.disabled = Boolean(state.aiConfig.discovering);
      el.btnAiDiscoverModels.textContent = state.aiConfig.discovering ? "Đang dò..." : "Dò Model";
    }

    if (el.settingAiDiscoverStatus) {
      const status = state.aiConfig.discoverStatus || "";
      el.settingAiDiscoverStatus.textContent = status;
      el.settingAiDiscoverStatus.classList.toggle("hidden", !status);
      el.settingAiDiscoverStatus.classList.toggle("is-error", Boolean(state.aiConfig.discoverIsError));
      el.settingAiDiscoverStatus.classList.toggle(
        "is-success",
        Boolean(status && !state.aiConfig.discoverIsError && !state.aiConfig.discovering)
      );
    }

    if (el.settingAiModelSelect) {
      const previousSelect = el.settingAiModelSelect.value;
      const customTyped = el.settingAiCustomModel ? el.settingAiCustomModel.value.trim() : "";
      const discovered = Array.isArray(state.aiConfig.discoveredModelsByProvider[providerId])
        ? state.aiConfig.discoveredModelsByProvider[providerId]
        : [];
      const savedModel = (cfg.selected_model || "").trim();

      el.settingAiModelSelect.textContent = "";
      const seen = new Set();

      for (const m of discovered) {
        if (!m || !m.id || seen.has(m.id)) continue;
        seen.add(m.id);
        const opt = document.createElement("option");
        opt.value = m.id;
        opt.textContent =
          m.display_name && m.display_name !== m.id ? `${m.display_name} (${m.id})` : m.id;
        el.settingAiModelSelect.appendChild(opt);
      }

      if (savedModel && !seen.has(savedModel)) {
        seen.add(savedModel);
        const savedOpt = document.createElement("option");
        savedOpt.value = savedModel;
        savedOpt.textContent = `${savedModel} (đã lưu)`;
        el.settingAiModelSelect.appendChild(savedOpt);
      }

      const customOpt = document.createElement("option");
      customOpt.value = "__custom__";
      customOpt.textContent = "Custom model (nhập tay)...";
      el.settingAiModelSelect.appendChild(customOpt);

      if (customTyped) {
        el.settingAiModelSelect.value = "__custom__";
      } else if (previousSelect && previousSelect !== "__custom__" && seen.has(previousSelect)) {
        el.settingAiModelSelect.value = previousSelect;
      } else if (savedModel && seen.has(savedModel)) {
        el.settingAiModelSelect.value = savedModel;
      } else if (discovered.length > 0 && discovered[0] && discovered[0].id) {
        el.settingAiModelSelect.value = discovered[0].id;
      } else {
        el.settingAiModelSelect.value = "__custom__";
      }
    }
  }

  function resolveEffectiveAiModel() {
    const custom = el.settingAiCustomModel ? el.settingAiCustomModel.value.trim() : "";
    if (custom) return custom;
    const selected = el.settingAiModelSelect ? el.settingAiModelSelect.value.trim() : "";
    return selected && selected !== "__custom__" ? selected : "";
  }

  function triggerAiModelDiscovery(isAuto) {
    const providerId = state.aiConfig.selectedProvider || "gemini";
    const rawUrl = el.settingAiBaseUrl ? el.settingAiBaseUrl.value : "";
    const validation = validateAiBaseUrlClient(rawUrl);
    if (!validation.ok) {
      state.aiConfig.urlError = validation.error;
      renderAiSettings();
      return;
    }
    state.aiConfig.urlError = "";

    const typedKey = el.settingAiApiKey ? el.settingAiApiKey.value.trim() : "";
    const cfg = getAiProviderConfig(providerId);
    const hasKeyOrLoopback =
      Boolean(typedKey) || Boolean(cfg.has_key) || isLoopbackHttpUrl(validation.normalized);

    if (!hasKeyOrLoopback) {
      if (!isAuto) {
        state.aiConfig.discoverIsError = true;
        state.aiConfig.discoverStatus = "Nhập API Key hoặc dùng endpoint localhost để dò model.";
        renderAiSettings();
      }
      return;
    }

    state.aiConfig.discovering = true;
    state.aiConfig.discoverIsError = false;
    state.aiConfig.discoverStatus = "Đang dò models...";
    renderAiSettings();

    sendCommand("AiDiscoverModels", {
      provider: providerId,
      base_url: validation.normalized,
      api_key: typedKey || null,
    });
  }

  function scheduleAiModelDiscovery() {
    clearTimeout(aiDiscoverTimer);
    const rawUrl = el.settingAiBaseUrl ? el.settingAiBaseUrl.value : "";
    const validation = validateAiBaseUrlClient(rawUrl);
    if (!validation.ok) {
      state.aiConfig.urlError = validation.error;
      renderAiSettings();
      return;
    }
    state.aiConfig.urlError = "";
    renderAiSettings();

    const providerId = state.aiConfig.selectedProvider || "gemini";
    const typedKey = el.settingAiApiKey ? el.settingAiApiKey.value.trim() : "";
    const cfg = getAiProviderConfig(providerId);
    if (typedKey || cfg.has_key || isLoopbackHttpUrl(validation.normalized)) {
      aiDiscoverTimer = setTimeout(() => {
        triggerAiModelDiscovery(true);
      }, AI_DISCOVER_DEBOUNCE_MS);
    }
  }

  function renderBookmarks() {
    el.bookmarksList.textContent = "";
    if (!state.bookmarks || state.bookmarks.length === 0) {
      const empty = document.createElement("div");
      empty.className = "drawer-empty";
      empty.textContent = "No bookmarks yet. Click the star in the address bar to save a page.";
      el.bookmarksList.appendChild(empty);
      return;
    }

    for (const bm of state.bookmarks) {
      const row = document.createElement("div");
      row.className = "drawer-row";

      const main = document.createElement("div");
      main.className = "drawer-row-main";

      const title = document.createElement("div");
      title.className = "drawer-row-title";
      title.textContent = bm.title || bm.url;

      const url = document.createElement("div");
      url.className = "drawer-row-url";
      url.textContent = bm.url;

      main.appendChild(title);
      main.appendChild(url);

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "drawer-row-delete";
      delBtn.title = "Delete bookmark";
      delBtn.setAttribute("aria-label", `Delete ${bm.title || bm.url}`);
      delBtn.innerHTML =
        '<svg viewBox="0 0 14 14" width="12" height="12" aria-hidden="true"><path d="M3 3l8 8M11 3l-8 8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>';

      row.addEventListener("click", (e) => {
        if (e.target.closest(".drawer-row-delete")) return;
        closeDrawer();
        sendCommand("Navigate", { input: bm.url });
      });

      delBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        sendCommand("DeleteBookmark", { id: bm.id });
      });

      row.appendChild(main);
      row.appendChild(delBtn);
      el.bookmarksList.appendChild(row);
    }
  }

  function formatTimestamp(unixSeconds) {
    if (!unixSeconds) return "";
    const date = new Date(unixSeconds * 1000);
    return date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }

  function renderHistory() {
    el.historyList.textContent = "";
    if (!state.history || state.history.length === 0) {
      const empty = document.createElement("div");
      empty.className = "drawer-empty";
      empty.textContent = "No browsing history found.";
      el.historyList.appendChild(empty);
      return;
    }

    for (const entry of state.history) {
      const row = document.createElement("div");
      row.className = "drawer-row";

      const main = document.createElement("div");
      main.className = "drawer-row-main";

      const title = document.createElement("div");
      title.className = "drawer-row-title";
      title.textContent = entry.title || entry.url;

      const url = document.createElement("div");
      url.className = "drawer-row-url";
      url.textContent = entry.url;

      main.appendChild(title);
      main.appendChild(url);

      const meta = document.createElement("span");
      meta.className = "drawer-row-meta";
      meta.textContent = formatTimestamp(entry.visited_at);

      row.addEventListener("click", () => {
        closeDrawer();
        sendCommand("Navigate", { input: entry.url });
      });

      row.appendChild(main);
      row.appendChild(meta);
      el.historyList.appendChild(row);
    }
  }

  function formatBytes(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
    const units = ["B", "KB", "MB", "GB", "TB"];
    const exp = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
    const val = bytes / Math.pow(1024, exp);
    return `${val >= 10 || exp === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[exp]}`;
  }

  function formatSpeed(bytesPerSec) {
    if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) return "";
    if (bytesPerSec >= 1024 * 1024) {
      return `${(bytesPerSec / (1024 * 1024)).toFixed(2)} MB/s`;
    }
    if (bytesPerSec >= 1024) {
      return `${(bytesPerSec / 1024).toFixed(1)} KB/s`;
    }
    return `${Math.round(bytesPerSec)} B/s`;
  }

  function formatDownloadState(stateVal) {
    switch (stateVal) {
      case "in_progress":
        return "In Progress";
      case "paused":
        return "Paused";
      case "completed":
        return "Completed";
      case "interrupted":
        return "Interrupted";
      case "cancelled":
        return "Cancelled";
      default:
        return String(stateVal || "");
    }
  }

  function updateDownloadsBadge() {
    if (!el.downloadsBadge) return;
    const activeCount = (state.downloads || []).filter(
      (d) => d.state === "in_progress" || d.state === "paused"
    ).length;
    el.downloadsBadge.textContent = String(activeCount);
    el.downloadsBadge.classList.toggle("hidden", activeCount === 0);
  }

  function getFilteredMediaImages() {
    const minBytes = typeof state.min_image_bytes === "number" ? state.min_image_bytes : 4096;
    return (state.mediaItems || []).filter((item) => {
      if (item.kind !== "image") return false;
      if (typeof item.content_length === "number" && item.content_length > 0) {
        return item.content_length >= minBytes;
      }
      if (minBytes > 0 && typeof item.width === "number" && typeof item.height === "number") {
        return item.width >= 32 && item.height >= 32;
      }
      return true;
    });
  }

  function formatDurationSecs(totalSecs) {
    if (typeof totalSecs !== "number" || !Number.isFinite(totalSecs) || totalSecs <= 0) {
      return "";
    }
    const hrs = Math.floor(totalSecs / 3600);
    const mins = Math.floor((totalSecs % 3600) / 60);
    const secs = Math.floor(totalSecs % 60);
    if (hrs > 0) {
      return `${hrs}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
    }
    return `${mins}:${String(secs).padStart(2, "0")}`;
  }

  function renderYtDlpBox() {
    const yt = state.ytdlp;
    if (el.ytdlpStatusBadge) {
      el.ytdlpStatusBadge.classList.remove("is-ready", "is-missing");
      if (!yt.checked) {
        el.ytdlpStatusBadge.textContent = "Đang kiểm tra yt-dlp...";
        el.ytdlpStatusBadge.title = "";
      } else if (yt.available) {
        el.ytdlpStatusBadge.classList.add("is-ready");
        el.ytdlpStatusBadge.textContent = yt.ffmpegAvailable
          ? "yt-dlp + ffmpeg OK"
          : "yt-dlp OK (no ffmpeg)";
        el.ytdlpStatusBadge.title = yt.ytdlpPath || "";
      } else {
        el.ytdlpStatusBadge.classList.add("is-missing");
        el.ytdlpStatusBadge.textContent = "Chưa tìm thấy yt-dlp";
        el.ytdlpStatusBadge.title = "Cần cài yt-dlp.exe vào PATH";
      }
    }

    if (el.btnYtDlpProbe) {
      el.btnYtDlpProbe.disabled = yt.probing || (yt.checked && !yt.available);
      el.btnYtDlpProbe.textContent = yt.probing ? "Đang dò..." : "Dò Video";
    }
    if (el.btnYtDlpDownload) {
      el.btnYtDlpDownload.disabled = yt.checked && !yt.available;
    }

    if (!el.ytdlpProbeResult) return;
    el.ytdlpProbeResult.classList.remove("is-error");
    el.ytdlpProbeResult.textContent = "";

    if (yt.probing) {
      el.ytdlpProbeResult.classList.remove("hidden");
      const msg = document.createElement("div");
      msg.className = "ytdlp-meta";
      msg.textContent = "Đang phân tích metadata video bằng yt-dlp...";
      el.ytdlpProbeResult.appendChild(msg);
      return;
    }

    if (yt.error) {
      el.ytdlpProbeResult.classList.remove("hidden");
      el.ytdlpProbeResult.classList.add("is-error");
      el.ytdlpProbeResult.textContent = yt.error;
      return;
    }

    if (yt.result) {
      el.ytdlpProbeResult.classList.remove("hidden");
      const titleEl = document.createElement("div");
      titleEl.className = "ytdlp-probe-title";
      titleEl.textContent = yt.result.title || yt.result.url || "Video";
      titleEl.title = yt.result.title || "";
      el.ytdlpProbeResult.appendChild(titleEl);

      const metaParts = [];
      if (yt.result.uploader) metaParts.push(yt.result.uploader);
      const dur = formatDurationSecs(yt.result.duration_secs);
      if (dur) metaParts.push(dur);
      if (yt.result.extractor) metaParts.push(yt.result.extractor);
      if (Array.isArray(yt.result.formats) && yt.result.formats.length > 0) {
        const heights = [];
        for (const f of yt.result.formats) {
          if (typeof f.height === "number" && f.height > 0 && !heights.includes(f.height)) {
            heights.push(f.height);
            if (heights.length >= 4) break;
          }
        }
        if (heights.length > 0) {
          metaParts.push(heights.map((h) => `${h}p`).join(", "));
        }
      }

      if (metaParts.length > 0) {
        const metaEl = document.createElement("div");
        metaEl.className = "ytdlp-meta";
        metaEl.textContent = metaParts.join(" · ");
        el.ytdlpProbeResult.appendChild(metaEl);
      }
    } else {
      el.ytdlpProbeResult.classList.add("hidden");
    }
  }

  function renderMediaDrawer() {
    updateMediaBadge();
    renderYtDlpBox();
    if (!el.mediaVideosList || !el.mediaImagesList) return;

    const minBytes = typeof state.min_image_bytes === "number" ? state.min_image_bytes : 4096;
    const minKb = Math.min(10240, Math.max(0, Math.round(minBytes / 1024)));
    if (el.mediaMinSizeNote) {
      el.mediaMinSizeNote.textContent =
        minKb === 0
          ? "Showing all detected images (0 KB filter)"
          : `Filtering images \u2265 ${minKb} KB (skips tiny tracking pixels)`;
    }

    const isVideos = state.activeMediaTab !== "images";
    if (el.mediaTabVideos) {
      el.mediaTabVideos.classList.toggle("is-active", isVideos);
      el.mediaTabVideos.setAttribute("aria-selected", String(isVideos));
    }
    if (el.mediaTabImages) {
      el.mediaTabImages.classList.toggle("is-active", !isVideos);
      el.mediaTabImages.setAttribute("aria-selected", String(!isVideos));
    }
    if (el.mediaVideosPane) el.mediaVideosPane.classList.toggle("hidden", !isVideos);
    if (el.mediaImagesPane) el.mediaImagesPane.classList.toggle("hidden", isVideos);

    const videoItems = (state.mediaItems || []).filter((m) => m.kind !== "image");
    const imageItems = getFilteredMediaImages();

    if (el.btnDownloadAllImages) {
      el.btnDownloadAllImages.textContent =
        imageItems.length > 0
          ? `Download All Images (${imageItems.length})`
          : "Download All Images";
      el.btnDownloadAllImages.disabled = imageItems.length === 0;
    }

    // Render Videos / Audio / HLS / DASH
    el.mediaVideosList.textContent = "";
    if (videoItems.length === 0) {
      const empty = document.createElement("div");
      empty.className = "drawer-empty";
      empty.textContent =
        "No videos or streams detected on this tab yet. Play a video or click Scan Page.";
      el.mediaVideosList.appendChild(empty);
    } else {
      for (const item of videoItems) {
        const row = document.createElement("div");
        row.className = "media-row";

        const top = document.createElement("div");
        top.className = "media-row-top";

        const title = document.createElement("div");
        title.className = "media-row-title";
        title.textContent = item.filename || item.url || "Media";
        title.title = item.url || "";

        const kindBadge = document.createElement("span");
        kindBadge.className = `media-kind-badge kind-${item.kind || "video"}`;
        kindBadge.textContent = String(item.kind || "video").toUpperCase();

        top.appendChild(title);
        top.appendChild(kindBadge);
        row.appendChild(top);

        const variants = Array.isArray(item.variants) ? item.variants : [];
        let selectedIdx = state.selectedVariants[item.id] ?? 0;
        if (selectedIdx >= variants.length) selectedIdx = 0;

        if (variants.length > 0) {
          const pillsWrap = document.createElement("div");
          pillsWrap.className = "media-quality-pills";
          variants.forEach((v, idx) => {
            const pill = document.createElement("button");
            pill.type = "button";
            pill.className =
              "media-quality-pill" + (idx === selectedIdx ? " is-selected" : "");
            pill.textContent = v.label || v.resolution || `Variant ${idx + 1}`;
            pill.title = v.url || "";
            pill.addEventListener("click", () => {
              state.selectedVariants[item.id] = idx;
              renderMediaDrawer();
            });
            pillsWrap.appendChild(pill);
          });
          row.appendChild(pillsWrap);
        }

        const bottom = document.createElement("div");
        bottom.className = "media-row-bottom";

        const meta = document.createElement("span");
        meta.className = "media-row-meta";
        const metaParts = [];
        if (typeof item.content_length === "number" && item.content_length > 0) {
          metaParts.push(formatBytes(item.content_length));
        }
        if (item.mime_type) {
          metaParts.push(item.mime_type.split(";")[0]);
        }
        if (metaParts.length === 0) {
          metaParts.push(item.url || "");
        }
        meta.textContent = metaParts.join(" · ");
        meta.title = item.url || "";

        const dlBtn = document.createElement("button");
        dlBtn.type = "button";
        dlBtn.className = "download-action-btn";
        dlBtn.textContent = "Download";
        dlBtn.addEventListener("click", () => {
          const chosen = variants.length > 0 ? variants[selectedIdx] : null;
          const targetUrl = chosen ? chosen.url : item.url;
          const isHls = item.kind === "hls" || String(targetUrl).toLowerCase().includes(".m3u8");
          const audioUrl = chosen ? chosen.audio_url || null : item.audio_url || null;
          sendCommand("DownloadMedia", {
            url: targetUrl,
            filename: item.filename || null,
            referer: item.referer || null,
            is_hls: isHls,
            audio_url: audioUrl,
          });
          showToast(`Started download: ${item.filename || "media"}`);
        });

        bottom.appendChild(meta);
        bottom.appendChild(dlBtn);
        row.appendChild(bottom);
        el.mediaVideosList.appendChild(row);
      }
    }

    // Render Images
    el.mediaImagesList.textContent = "";
    if (imageItems.length === 0) {
      const empty = document.createElement("div");
      empty.className = "drawer-empty";
      empty.textContent =
        "No images matching filter on this tab yet. Click Scan Page to inspect DOM images.";
      el.mediaImagesList.appendChild(empty);
    } else {
      for (const item of imageItems) {
        const row = document.createElement("div");
        row.className = "media-row";

        const top = document.createElement("div");
        top.className = "media-row-top";

        const title = document.createElement("div");
        title.className = "media-row-title";
        title.textContent = item.filename || item.url || "Image";
        title.title = item.url || "";

        const dlBtn = document.createElement("button");
        dlBtn.type = "button";
        dlBtn.className = "download-action-btn";
        dlBtn.textContent = "Download";
        dlBtn.addEventListener("click", () => {
          sendCommand("DownloadMedia", {
            url: item.url,
            filename: item.filename || null,
            referer: item.referer || null,
            is_hls: false,
            audio_url: null,
          });
          showToast(`Started download: ${item.filename || "image"}`);
        });

        top.appendChild(title);
        top.appendChild(dlBtn);
        row.appendChild(top);

        const bottom = document.createElement("div");
        bottom.className = "media-row-bottom";

        const meta = document.createElement("span");
        meta.className = "media-row-meta";
        const parts = [];
        if (item.width && item.height) parts.push(`${item.width}×${item.height}`);
        if (typeof item.content_length === "number" && item.content_length > 0) {
          parts.push(formatBytes(item.content_length));
        }
        parts.push(item.url || "");
        meta.textContent = parts.join(" · ");
        meta.title = item.url || "";

        bottom.appendChild(meta);
        row.appendChild(bottom);
        el.mediaImagesList.appendChild(row);
      }
    }
  }

  function renderDownloads() {
    updateDownloadsBadge();
    if (!el.downloadsList) return;
    el.downloadsList.textContent = "";

    if (!state.downloads || state.downloads.length === 0) {
      const empty = document.createElement("div");
      empty.className = "drawer-empty";
      empty.textContent = "No downloads yet.";
      el.downloadsList.appendChild(empty);
      return;
    }

    for (const item of state.downloads) {
      const row = document.createElement("div");
      row.className = "download-row";

      const top = document.createElement("div");
      top.className = "download-row-top";

      const name = document.createElement("div");
      name.className = "download-filename";
      name.textContent = item.filename || item.url || "Download";
      name.title = item.save_path || item.url || "";

      const badgesWrap = document.createElement("div");
      badgesWrap.className = "download-badges";

      if (item.is_ytdlp) {
        const ytdlpBadge = document.createElement("span");
        ytdlpBadge.className = "dl-badge-ytdlp";
        ytdlpBadge.textContent = "yt-dlp";
        badgesWrap.appendChild(ytdlpBadge);
      }

      if (item.is_torrent) {
        const torrentBadge = document.createElement("span");
        torrentBadge.className = "download-torrent-badge";
        torrentBadge.textContent = "Torrent";
        badgesWrap.appendChild(torrentBadge);

        if (
          (item.state === "in_progress" || item.state === "paused") &&
          (typeof item.peers === "number" || typeof item.seeds === "number")
        ) {
          const peers = typeof item.peers === "number" ? item.peers : 0;
          const seeds = typeof item.seeds === "number" ? item.seeds : 0;
          const peersBadge = document.createElement("span");
          peersBadge.className = "download-peers-badge";
          peersBadge.textContent = `${peers} peers · ${seeds} seeds`;
          badgesWrap.appendChild(peersBadge);
        }
      }

      if (
        !item.is_ytdlp &&
        (item.state === "in_progress" || item.state === "paused") &&
        typeof item.active_threads === "number" &&
        item.active_threads > 0
      ) {
        const threadsBadge = document.createElement("span");
        threadsBadge.className = "download-threads-badge";
        threadsBadge.textContent =
          item.active_threads === 1 ? "1 thread" : `${item.active_threads} threads`;
        badgesWrap.appendChild(threadsBadge);
      }

      const badge = document.createElement("span");
      badge.className = `download-state-badge state-${item.state}`;
      badge.textContent = formatDownloadState(item.state);
      badgesWrap.appendChild(badge);

      top.appendChild(name);
      top.appendChild(badgesWrap);
      row.appendChild(top);

      const hasTotal = typeof item.total_bytes === "number" && item.total_bytes > 0;
      const pct = hasTotal
        ? Math.min(100, Math.round(((item.received_bytes || 0) / item.total_bytes) * 100))
        : item.state === "completed"
        ? 100
        : 0;

      if (item.state === "in_progress" || item.state === "paused") {
        const track = document.createElement("div");
        track.className = "download-progress-track";
        const bar = document.createElement("div");
        bar.className = "download-progress-bar";
        bar.style.width = `${pct}%`;
        track.appendChild(bar);
        row.appendChild(track);
      }

      const bottom = document.createElement("div");
      bottom.className = "download-row-bottom";

      const meta = document.createElement("span");
      meta.className = "download-meta";
      const speedText =
        item.state === "in_progress" ? formatSpeed(item.speed_bytes_per_sec) : "";
      if (hasTotal) {
        const base =
          item.state === "in_progress" || item.state === "paused"
            ? `${pct}% — ${formatBytes(item.received_bytes)} / ${formatBytes(item.total_bytes)}`
            : formatBytes(item.total_bytes);
        meta.textContent = speedText ? `${base} · ${speedText}` : base;
      } else {
        const base = formatBytes(item.received_bytes || 0);
        meta.textContent = speedText ? `${base} · ${speedText}` : base;
      }

      const actions = document.createElement("div");
      actions.className = "download-actions";

      if (item.state === "in_progress") {
        if (
          !item.is_ytdlp &&
          (item.is_torrent ||
            (typeof item.active_threads === "number" && item.active_threads > 0))
        ) {
          const pauseBtn = document.createElement("button");
          pauseBtn.type = "button";
          pauseBtn.className = "download-action-btn";
          pauseBtn.textContent = "Pause";
          pauseBtn.addEventListener("click", () => {
            sendCommand("PauseDownload", { id: item.id });
          });
          actions.appendChild(pauseBtn);
        }

        const cancelBtn = document.createElement("button");
        cancelBtn.type = "button";
        cancelBtn.className = "download-action-btn download-action-danger";
        cancelBtn.textContent = "Cancel";
        cancelBtn.addEventListener("click", () => {
          sendCommand("CancelDownload", { id: item.id });
        });
        actions.appendChild(cancelBtn);
      } else if (item.state === "paused") {
        const resumeBtn = document.createElement("button");
        resumeBtn.type = "button";
        resumeBtn.className = "download-action-btn";
        resumeBtn.textContent = "Resume";
        resumeBtn.addEventListener("click", () => {
          sendCommand("ResumeDownload", { id: item.id });
        });
        actions.appendChild(resumeBtn);

        const cancelBtn = document.createElement("button");
        cancelBtn.type = "button";
        cancelBtn.className = "download-action-btn download-action-danger";
        cancelBtn.textContent = "Cancel";
        cancelBtn.addEventListener("click", () => {
          sendCommand("CancelDownload", { id: item.id });
        });
        actions.appendChild(cancelBtn);
      } else if (item.state === "completed") {
        const openBtn = document.createElement("button");
        openBtn.type = "button";
        openBtn.className = "download-action-btn";
        openBtn.textContent = "Open";
        openBtn.addEventListener("click", () => {
          sendCommand("OpenDownloadFile", { id: item.id });
        });
        actions.appendChild(openBtn);
      }

      if (item.save_path) {
        const folderBtn = document.createElement("button");
        folderBtn.type = "button";
        folderBtn.className = "download-action-btn";
        folderBtn.textContent = "Folder";
        folderBtn.addEventListener("click", () => {
          sendCommand("OpenDownloadFolder", { id: item.id });
        });
        actions.appendChild(folderBtn);
      }

      bottom.appendChild(meta);
      bottom.appendChild(actions);
      row.appendChild(bottom);
      el.downloadsList.appendChild(row);
    }
  }

  function renderExtensions() {
    if (!el.extensionsList) return;
    el.extensionsList.textContent = "";

    if (!state.extensions || state.extensions.length === 0) {
      const empty = document.createElement("div");
      empty.className = "drawer-empty";
      empty.textContent = "No extensions or userscripts installed.";
      el.extensionsList.appendChild(empty);
      return;
    }

    for (const ext of state.extensions) {
      const row = document.createElement("div");
      row.className = "extension-row";

      const info = document.createElement("div");
      info.className = "extension-info";

      const titleRow = document.createElement("div");
      titleRow.className = "extension-title-row";

      const name = document.createElement("span");
      name.className = "extension-name";
      name.textContent = ext.name || ext.id;

      const version = document.createElement("span");
      version.className = "extension-version";
      version.textContent = `v${ext.version || "1.0"}`;

      const badge = document.createElement("span");
      const isUserscript = ext.kind === "userscript";
      badge.className =
        "extension-kind-badge" + (isUserscript ? " is-userscript" : "");
      badge.textContent = isUserscript ? "Userscript" : "MV3";

      titleRow.appendChild(name);
      titleRow.appendChild(version);
      titleRow.appendChild(badge);
      info.appendChild(titleRow);

      const desc = document.createElement("div");
      desc.className = "extension-desc";
      desc.textContent = ext.description || ext.source_path || "";
      desc.title = ext.source_path || "";
      info.appendChild(desc);

      const actions = document.createElement("div");
      actions.className = "extension-actions";

      const toggleLabel = document.createElement("label");
      toggleLabel.className = "toggle-switch";
      toggleLabel.title = ext.enabled ? "Disable extension" : "Enable extension";
      const toggleInput = document.createElement("input");
      toggleInput.type = "checkbox";
      toggleInput.checked = Boolean(ext.enabled);
      toggleInput.setAttribute(
        "aria-label",
        `Toggle ${ext.name || ext.id}`
      );
      toggleInput.addEventListener("change", () => {
        sendCommand("ToggleExtension", {
          id: ext.id,
          enabled: toggleInput.checked,
        });
      });
      const slider = document.createElement("span");
      slider.className = "toggle-slider";
      toggleLabel.appendChild(toggleInput);
      toggleLabel.appendChild(slider);

      const removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.className = "btn-secondary btn-danger-text";
      removeBtn.textContent = "Remove";
      removeBtn.addEventListener("click", () => {
        sendCommand("RemoveExtension", { id: ext.id });
      });

      actions.appendChild(toggleLabel);
      actions.appendChild(removeBtn);

      row.appendChild(info);
      row.appendChild(actions);
      el.extensionsList.appendChild(row);
    }
  }

  function renderFindBar() {
    const isOpen = Boolean(state.findBar && state.findBar.open);
    el.findBar.classList.toggle("hidden", !isOpen);
    el.findCount.textContent = `${state.findBar.active_match ?? 0}/${state.findBar.total_matches ?? 0}`;
  }

  function renderIncognitoTheme() {
    const isIncognito = Boolean(state.is_incognito);
    document.documentElement.setAttribute(
      "data-incognito",
      isIncognito ? "true" : "false"
    );
    if (el.incognitoBadge) {
      el.incognitoBadge.classList.toggle("hidden", !isIncognito);
    }
    if (el.aiIncognitoNote) {
      el.aiIncognitoNote.classList.toggle("hidden", !isIncognito);
    }
  }

  // ===========================
  // Safe Markdown DOM Renderer (0 innerHTML)
  // ===========================
  function copyTextToClipboard(text, btn) {
    const restore = (label) => {
      if (!btn) return;
      const orig = btn.dataset.origLabel || btn.textContent;
      btn.dataset.origLabel = orig;
      btn.textContent = label;
      clearTimeout(btn._copyTimer);
      btn._copyTimer = setTimeout(() => {
        btn.textContent = orig;
      }, 1400);
    };

    const fallbackCopy = () => {
      try {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.setAttribute("readonly", "");
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        document.body.removeChild(ta);
        restore("Copied!");
      } catch (_) {
        restore("Copy failed");
      }
    };

    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(text).then(
        () => restore("Copied!"),
        () => fallbackCopy()
      );
    } else {
      fallbackCopy();
    }
  }

  function isSafeHttpUrl(rawUrl) {
    const trimmed = String(rawUrl || "").trim();
    return /^https?:\/\/\S+$/i.test(trimmed);
  }

  function appendInlineMarkdown(parent, text) {
    const str = String(text || "");
    let i = 0;
    let plain = "";

    const flushPlain = () => {
      if (plain.length > 0) {
        parent.appendChild(document.createTextNode(plain));
        plain = "";
      }
    };

    while (i < str.length) {
      const ch = str[i];

      // Inline code: `...`
      if (ch === "`") {
        const closeIdx = str.indexOf("`", i + 1);
        if (closeIdx > i + 1) {
          flushPlain();
          const codeEl = document.createElement("code");
          codeEl.textContent = str.slice(i + 1, closeIdx);
          parent.appendChild(codeEl);
          i = closeIdx + 1;
          continue;
        }
      }

      // Links: [label](url) — strictly allow http:// or https:// only
      if (ch === "[") {
        const closeBracket = str.indexOf("]", i + 1);
        if (closeBracket > i + 1 && str[closeBracket + 1] === "(") {
          const closeParen = str.indexOf(")", closeBracket + 2);
          if (closeParen > closeBracket + 2) {
            const label = str.slice(i + 1, closeBracket);
            const rawUrl = str.slice(closeBracket + 2, closeParen).trim();
            flushPlain();
            if (isSafeHttpUrl(rawUrl)) {
              const linkBtn = document.createElement("button");
              linkBtn.type = "button";
              linkBtn.className = "ai-md-link";
              linkBtn.textContent = label;
              linkBtn.title = rawUrl;
              linkBtn.addEventListener("click", () => {
                sendCommand("Navigate", { input: rawUrl });
              });
              parent.appendChild(linkBtn);
            } else {
              parent.appendChild(
                document.createTextNode(str.slice(i, closeParen + 1))
              );
            }
            i = closeParen + 1;
            continue;
          }
        }
      }

      // Bold: **...**
      if (str.startsWith("**", i)) {
        const closeIdx = str.indexOf("**", i + 2);
        if (closeIdx > i + 2) {
          flushPlain();
          const strong = document.createElement("strong");
          appendInlineMarkdown(strong, str.slice(i + 2, closeIdx));
          parent.appendChild(strong);
          i = closeIdx + 2;
          continue;
        }
      }

      // Italic: *...*
      if (ch === "*" && !str.startsWith("**", i)) {
        let closeIdx = str.indexOf("*", i + 1);
        while (closeIdx !== -1 && str.startsWith("**", closeIdx)) {
          closeIdx = str.indexOf("*", closeIdx + 2);
        }
        if (closeIdx > i + 1) {
          flushPlain();
          const em = document.createElement("em");
          appendInlineMarkdown(em, str.slice(i + 1, closeIdx));
          parent.appendChild(em);
          i = closeIdx + 1;
          continue;
        }
      }

      plain += ch;
      i += 1;
    }

    flushPlain();
  }

  function renderSafeMarkdown(container, text) {
    container.textContent = "";
    const normalized = String(text || "").replace(/\r\n/g, "\n");
    const lines = normalized.split("\n");
    let idx = 0;

    while (idx < lines.length) {
      const line = lines[idx];
      const trimmed = line.trim();

      // Fenced code block ```lang
      if (trimmed.startsWith("```")) {
        const lang = trimmed.slice(3).trim();
        const codeLines = [];
        idx += 1;
        while (idx < lines.length && !lines[idx].trim().startsWith("```")) {
          codeLines.push(lines[idx]);
          idx += 1;
        }
        if (idx < lines.length && lines[idx].trim().startsWith("```")) {
          idx += 1;
        }

        const block = document.createElement("div");
        block.className = "ai-code-block";

        const header = document.createElement("div");
        header.className = "ai-code-header";

        const langSpan = document.createElement("span");
        langSpan.className = "ai-code-lang";
        langSpan.textContent = lang || "code";

        const copyBtn = document.createElement("button");
        copyBtn.type = "button";
        copyBtn.className = "ai-code-copy-btn";
        copyBtn.textContent = "Copy";
        const codeText = codeLines.join("\n");
        copyBtn.addEventListener("click", () => {
          copyTextToClipboard(codeText, copyBtn);
        });

        header.appendChild(langSpan);
        header.appendChild(copyBtn);

        const pre = document.createElement("pre");
        pre.className = "ai-code-pre";
        const codeEl = document.createElement("code");
        codeEl.textContent = codeText;
        pre.appendChild(codeEl);

        block.appendChild(header);
        block.appendChild(pre);
        container.appendChild(block);
        continue;
      }

      if (trimmed === "") {
        idx += 1;
        continue;
      }

      // Headings (#, ##, ###)
      const headingMatch = line.match(/^\s{0,3}(#{1,3})\s+(.*)$/);
      if (headingMatch) {
        const level = headingMatch[1].length;
        const tag = level === 1 ? "h3" : level === 2 ? "h4" : "h5";
        const headingEl = document.createElement(tag);
        appendInlineMarkdown(headingEl, headingMatch[2]);
        container.appendChild(headingEl);
        idx += 1;
        continue;
      }

      // Unordered list
      if (/^\s*[-*+]\s+/.test(line)) {
        const ul = document.createElement("ul");
        while (idx < lines.length) {
          const m = lines[idx].match(/^\s*[-*+]\s+(.*)$/);
          if (!m) break;
          const li = document.createElement("li");
          appendInlineMarkdown(li, m[1]);
          ul.appendChild(li);
          idx += 1;
        }
        container.appendChild(ul);
        continue;
      }

      // Ordered list
      if (/^\s*\d+[.)]\s+/.test(line)) {
        const ol = document.createElement("ol");
        while (idx < lines.length) {
          const m = lines[idx].match(/^\s*\d+[.)]\s+(.*)$/);
          if (!m) break;
          const li = document.createElement("li");
          appendInlineMarkdown(li, m[1]);
          ol.appendChild(li);
          idx += 1;
        }
        container.appendChild(ol);
        continue;
      }

      // Paragraph (contiguous plain lines)
      const paraLines = [];
      while (idx < lines.length) {
        const cur = lines[idx];
        const curTrim = cur.trim();
        if (
          curTrim === "" ||
          curTrim.startsWith("```") ||
          /^\s{0,3}#{1,3}\s+/.test(cur) ||
          /^\s*[-*+]\s+/.test(cur) ||
          /^\s*\d+[.)]\s+/.test(cur)
        ) {
          break;
        }
        paraLines.push(cur);
        idx += 1;
      }
      if (paraLines.length > 0) {
        const p = document.createElement("p");
        paraLines.forEach((pLine, lineIdx) => {
          if (lineIdx > 0) {
            p.appendChild(document.createElement("br"));
          }
          appendInlineMarkdown(p, pLine);
        });
        container.appendChild(p);
      }
    }
  }

  function formatAiProviderDisplay(providerId) {
    switch (String(providerId || "").toLowerCase()) {
      case "gemini":
        return "Gemini";
      case "claude":
        return "Claude";
      case "agnes":
        return "Agnes";
      case "openai":
        return "OpenAI";
      default:
        return providerId || "AI";
    }
  }

  function buildAssistantCard(content, isStreamingCard) {
    const row = document.createElement("div");
    row.className = "ai-msg-row is-assistant";

    const card = document.createElement("div");
    card.className = "ai-msg-assistant-card";

    const header = document.createElement("div");
    header.className = "ai-msg-card-header";

    const roleLabel = document.createElement("span");
    roleLabel.className = "ai-msg-role-label";
    roleLabel.textContent = isStreamingCard
      ? `${formatAiProviderDisplay(state.active_ai_provider)} · Streaming...`
      : formatAiProviderDisplay(state.active_ai_provider);

    header.appendChild(roleLabel);

    if (!isStreamingCard && content) {
      const copyBtn = document.createElement("button");
      copyBtn.type = "button";
      copyBtn.className = "ai-copy-msg-btn";
      copyBtn.textContent = "Copy";
      copyBtn.addEventListener("click", () => {
        copyTextToClipboard(content, copyBtn);
      });
      header.appendChild(copyBtn);
    }

    const body = document.createElement("div");
    body.className = "ai-md-body";
    if (content) {
      renderSafeMarkdown(body, content);
    }
    if (isStreamingCard) {
      const cursor = document.createElement("span");
      cursor.className = "ai-stream-cursor";
      cursor.setAttribute("aria-hidden", "true");
      body.appendChild(cursor);
    }

    card.appendChild(header);
    card.appendChild(body);
    row.appendChild(card);
    return row;
  }

  function renderAiPanel() {
    if (el.aiActiveBadge) {
      const provLabel = formatAiProviderDisplay(state.active_ai_provider);
      const modelLabel = (state.active_ai_model || "").trim();
      el.aiActiveBadge.textContent = modelLabel
        ? `${provLabel} · ${modelLabel}`
        : `${provLabel} · Not configured`;
    }

    if (el.aiIncognitoNote) {
      el.aiIncognitoNote.classList.toggle("hidden", !state.is_incognito);
    }

    if (el.aiConversationSelect) {
      el.aiConversationSelect.textContent = "";
      const convs = state.ai.conversations || [];
      if (convs.length === 0) {
        const opt = document.createElement("option");
        opt.value = "";
        opt.textContent = "New Chat";
        el.aiConversationSelect.appendChild(opt);
      } else {
        for (const conv of convs) {
          const opt = document.createElement("option");
          opt.value = String(conv.id);
          opt.textContent = conv.title || `Chat #${conv.id}`;
          if (state.ai.activeConversationId === conv.id) {
            opt.selected = true;
          }
          el.aiConversationSelect.appendChild(opt);
        }
      }
      el.aiConversationSelect.disabled = convs.length === 0;
    }

    if (el.btnAiDeleteChat) {
      el.btnAiDeleteChat.disabled = state.ai.activeConversationId === null;
    }

    if (el.aiErrorBanner) {
      const errMsg = state.ai.error || "";
      el.aiErrorBanner.textContent = errMsg;
      el.aiErrorBanner.classList.toggle("hidden", !errMsg);
    }

    if (el.btnAiStop) {
      el.btnAiStop.classList.toggle("hidden", !state.ai.isStreaming);
    }
    if (el.btnAiSend) {
      el.btnAiSend.disabled = Boolean(state.ai.isStreaming);
    }

    if (!el.aiMessages) return;
    el.aiMessages.textContent = "";

    const msgs = state.ai.messages || [];
    const showStreamBubble =
      state.ai.isStreaming &&
      (state.ai.streamingConversationId === null ||
        state.ai.streamingConversationId === state.ai.activeConversationId);

    if (msgs.length === 0 && !showStreamBubble) {
      const empty = document.createElement("div");
      empty.className = "ai-empty-state";
      empty.textContent =
        "Hỏi AI bằng ? <câu hỏi> hoặc @ai <câu hỏi> trên thanh địa chỉ, hoặc nhấn \"Tóm tắt trang này\" để tóm tắt tab đang mở.";
      el.aiMessages.appendChild(empty);
      return;
    }

    for (const msg of msgs) {
      if (msg.role === "user") {
        const row = document.createElement("div");
        row.className = "ai-msg-row is-user";
        const bubble = document.createElement("div");
        bubble.className = "ai-msg-user-bubble";
        bubble.textContent = msg.content || "";
        row.appendChild(bubble);
        el.aiMessages.appendChild(row);
      } else {
        el.aiMessages.appendChild(buildAssistantCard(msg.content || "", false));
      }
    }

    if (showStreamBubble) {
      el.aiMessages.appendChild(
        buildAssistantCard(state.ai.streamingText || "", true)
      );
    }

    el.aiMessages.scrollTop = el.aiMessages.scrollHeight;
  }

  function renderAll() {
    renderIncognitoTheme();
    renderTabs();
    renderToolbar();
    renderFindBar();
    renderSettings();
    if (state.activeDrawer === "bookmarks") {
      renderBookmarks();
    } else if (state.activeDrawer === "history") {
      renderHistory();
    } else if (state.activeDrawer === "media") {
      renderMediaDrawer();
    } else if (state.activeDrawer === "downloads") {
      renderDownloads();
    } else if (state.activeDrawer === "ai") {
      renderAiPanel();
    }
  }

  // ===========================
  // Drawer Management
  // ===========================
  function updateDrawerUI() {
    const isOpen = state.activeDrawer !== null;
    el.drawer.classList.toggle("hidden", !isOpen);
    el.drawer.classList.toggle("is-ai-tall", state.activeDrawer === "ai");
    el.drawer.setAttribute("aria-hidden", String(!isOpen));

    const panels = {
      bookmarks: { panel: el.panelBookmarks, btn: el.btnPanelBookmarks },
      history: { panel: el.panelHistory, btn: el.btnPanelHistory },
      media: { panel: el.panelMedia, btn: el.btnPanelMedia },
      downloads: { panel: el.panelDownloads, btn: el.btnPanelDownloads },
      extensions: { panel: el.panelExtensions, btn: el.btnPanelExtensions },
      settings: { panel: el.panelSettings, btn: el.btnPanelSettings },
      ai: { panel: el.panelAi, btn: el.btnPanelAi },
    };

    for (const [key, { panel, btn }] of Object.entries(panels)) {
      if (!panel || !btn) continue;
      const active = state.activeDrawer === key;
      panel.classList.toggle("hidden", !active);
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-expanded", String(active));
    }
  }

  function openDrawer(name, forceOpen) {
    if (!forceOpen && state.activeDrawer === name) {
      closeDrawer();
      return;
    }
    const alreadyOpen = state.activeDrawer === name;
    state.activeDrawer = name;
    updateDrawerUI();
    const panelHeight =
      name === "ai" ? AI_DRAWER_PANEL_HEIGHT : DRAWER_PANEL_HEIGHT;
    sendCommand("SetDrawerOpen", { open: true, panel_height: panelHeight });

    if (name === "bookmarks") {
      sendCommand("GetBookmarks");
      renderBookmarks();
    } else if (name === "history") {
      const query = el.historySearch.value.trim() || null;
      sendCommand("GetHistory", { query, limit: 100 });
      renderHistory();
    } else if (name === "media") {
      sendCommand("YtDlpCheckStatus");
      if (
        el.ytdlpUrlInput &&
        (!el.ytdlpUrlInput.value.trim() ||
          el.ytdlpUrlInput.dataset.autoUrl === el.ytdlpUrlInput.value) &&
        /^https?:\/\//i.test(state.current_url || "")
      ) {
        el.ytdlpUrlInput.value = state.current_url;
        el.ytdlpUrlInput.dataset.autoUrl = state.current_url;
      }
      sendCommand("GetTabMedia");
      sendCommand("ScanTabDomMedia");
      renderMediaDrawer();
    } else if (name === "downloads") {
      sendCommand("GetDownloads");
      renderDownloads();
    } else if (name === "extensions") {
      sendCommand("GetExtensions");
      renderExtensions();
    } else if (name === "settings") {
      sendCommand("AiGetProvidersState");
      renderSettings();
    } else if (name === "ai") {
      if (!alreadyOpen && !state.ai.loadedConversations) {
        sendCommand("AiListConversations");
      }
      renderAiPanel();
      if (el.aiPromptInput) {
        el.aiPromptInput.focus();
      }
    }
  }

  function closeDrawer() {
    if (state.activeDrawer === null) return;
    state.activeDrawer = null;
    updateDrawerUI();
    sendCommand("SetDrawerOpen", { open: false, panel_height: 0 });
  }

  function showToast(message) {
    if (!message) return;
    el.errorToast.textContent = message;
    el.errorToast.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      el.errorToast.classList.add("hidden");
    }, 4000);
  }

  // ===========================
  // Incoming Rust -> UI Events
  // ===========================
  function handleBrowserEvent(rawEvent) {
    const event =
      typeof rawEvent === "string" ? JSON.parse(rawEvent) : rawEvent;
    if (!event || !event.type) return;
    const payload = event.payload !== undefined ? event.payload : event;

    switch (event.type) {
      case "StateUpdate":
        Object.assign(state, payload);
        renderAll();
        break;
      case "BookmarksData":
        state.bookmarks = Array.isArray(payload.bookmarks)
          ? payload.bookmarks
          : [];
        renderBookmarks();
        break;
      case "HistoryData":
        state.history = Array.isArray(payload.entries) ? payload.entries : [];
        renderHistory();
        break;
      case "DownloadsData":
        state.downloads = Array.isArray(payload.items) ? payload.items : [];
        renderDownloads();
        break;
      case "ExtensionsData":
        state.extensions = Array.isArray(payload.items) ? payload.items : [];
        renderExtensions();
        break;
      case "TabMediaData":
        if (payload && (payload.tab_id === undefined || payload.tab_id === state.active_tab_id)) {
          state.mediaItems = Array.isArray(payload.items) ? payload.items : [];
          state.active_media_count = state.mediaItems.length;
          renderMediaDrawer();
        }
        break;
      case "DownloadProgress": {
        const item = payload && payload.item;
        if (item && typeof item.id === "number") {
          const idx = state.downloads.findIndex((d) => d.id === item.id);
          if (idx >= 0) {
            state.downloads[idx] = item;
          } else {
            state.downloads.unshift(item);
          }
          renderDownloads();
        }
        break;
      }
      case "ErrorToast":
        showToast(payload.message);
        break;
      case "FilterUpdateStatus":
        state.filters_updating = Boolean(payload.updating);
        if (typeof payload.rule_count === "number") {
          state.filters_rule_count = payload.rule_count;
        }
        if (payload.last_updated !== undefined) {
          state.filters_last_updated = payload.last_updated;
        }
        state.filters_status_message = payload.message || "";
        renderSettings();
        break;
      case "FocusOmnibox":
        el.omniboxInput.focus();
        el.omniboxInput.select();
        break;
      case "OpenPanel":
        if (payload && payload.panel && state.activeDrawer !== payload.panel) {
          openDrawer(payload.panel, true);
        }
        break;
      case "PrefillTorrentSource":
        if (payload && payload.source && el.torrentSourceInput) {
          el.torrentSourceInput.value = payload.source;
          showToast("Đã nhận link Torrent/Magnet — bấm Start Torrent để xác nhận tải.");
          el.torrentSourceInput.focus();
        }
        break;
      case "AiPanelOpened":
        if (payload && payload.prefill) {
          openDrawer("ai", true);
          if (el.aiPromptInput) {
            el.aiPromptInput.value = payload.prefill;
            el.aiPromptInput.focus();
          }
        } else {
          openDrawer("ai");
        }
        break;
      case "AiConversationsUpdated":
        state.ai.conversations = Array.isArray(payload.conversations)
          ? payload.conversations
          : [];
        state.ai.loadedConversations = true;
        if (payload.active_id !== undefined && payload.active_id !== null) {
          state.ai.activeConversationId = payload.active_id;
        } else if (
          state.ai.activeConversationId === null &&
          state.ai.conversations.length > 0
        ) {
          state.ai.activeConversationId = state.ai.conversations[0].id;
        } else if (state.ai.conversations.length === 0) {
          state.ai.activeConversationId = null;
          state.ai.messages = [];
        }
        renderAiPanel();
        break;
      case "AiMessagesLoaded":
        if (payload && typeof payload.conversation_id === "number") {
          state.ai.activeConversationId = payload.conversation_id;
          state.ai.messages = Array.isArray(payload.messages)
            ? payload.messages
            : [];
          state.ai.error = null;
          renderAiPanel();
        }
        break;
      case "AiStreamChunk":
        if (payload && typeof payload.delta === "string") {
          state.ai.isStreaming = true;
          state.ai.streamingConversationId =
            typeof payload.conversation_id === "number"
              ? payload.conversation_id
              : state.ai.activeConversationId;
          state.ai.streamingText += payload.delta;
          state.ai.error = null;
          renderAiPanel();
        }
        break;
      case "AiStreamDone":
        if (payload) {
          const fullText =
            typeof payload.full_text === "string"
              ? payload.full_text
              : state.ai.streamingText;
          if (
            fullText &&
            typeof payload.conversation_id === "number" &&
            payload.conversation_id === state.ai.activeConversationId
          ) {
            state.ai.messages = [
              ...state.ai.messages,
              {
                id: Date.now(),
                conversation_id: payload.conversation_id,
                role: "assistant",
                content: fullText,
                created_at: String(Math.floor(Date.now() / 1000)),
              },
            ];
          }
        }
        state.ai.isStreaming = false;
        state.ai.streamingConversationId = null;
        state.ai.streamingText = "";
        renderAiPanel();
        break;
      case "AiStreamError":
        state.ai.isStreaming = false;
        state.ai.streamingConversationId = null;
        state.ai.streamingText = "";
        state.ai.error =
          (payload && payload.error) || "AI request failed.";
        renderAiPanel();
        break;
      case "AiProvidersState": {
        const activeProv = (payload && payload.active_provider) || "gemini";
        state.active_ai_provider = activeProv;
        const list = Array.isArray(payload && payload.providers) ? payload.providers : [];
        for (const item of list) {
          if (item && item.provider) {
            state.aiConfig.providers[item.provider] = item;
          }
        }
        const activeCfg = getAiProviderConfig(activeProv);
        state.active_ai_model = activeCfg.selected_model || "";

        if (state.aiConfig.clearApiKeyAfterSave && el.settingAiApiKey) {
          el.settingAiApiKey.value = "";
          state.aiConfig.clearApiKeyAfterSave = false;
        }

        if (!state.aiConfig.initializedFromBackend) {
          state.aiConfig.initializedFromBackend = true;
          loadAiProviderIntoForm(activeProv, false);
        } else {
          renderAiSettings();
        }
        renderAiPanel();
        break;
      }
      case "AiModelsDiscovered": {
        state.aiConfig.discovering = false;
        const prov = (payload && payload.provider) || state.aiConfig.selectedProvider || "gemini";
        const models = Array.isArray(payload && payload.models) ? payload.models : [];
        state.aiConfig.discoveredModelsByProvider[prov] = models;

        if (payload && payload.error) {
          state.aiConfig.discoverIsError = true;
          state.aiConfig.discoverStatus = payload.error;
        } else {
          state.aiConfig.discoverIsError = false;
          state.aiConfig.discoverStatus =
            models.length > 0
              ? `Tìm thấy ${models.length} models`
              : "Không tìm thấy model phù hợp — có thể nhập tay bên dưới";

          const cfg = getAiProviderConfig(prov);
          const customTyped = el.settingAiCustomModel ? el.settingAiCustomModel.value.trim() : "";
          if (
            prov === state.aiConfig.selectedProvider &&
            models.length > 0 &&
            !(cfg.selected_model || "").trim() &&
            !customTyped &&
            el.settingAiModelSelect
          ) {
            el.settingAiModelSelect.value = models[0].id;
          }
        }
        renderAiSettings();
        break;
      }
      case "YtDlpStatus":
        state.ytdlp.checked = true;
        state.ytdlp.available = Boolean(payload && payload.available);
        state.ytdlp.ytdlpPath = (payload && payload.ytdlp_path) || null;
        state.ytdlp.ffmpegAvailable = Boolean(payload && payload.ffmpeg_available);
        renderYtDlpBox();
        break;
      case "YtDlpProbeResult":
        state.ytdlp.probing = false;
        state.ytdlp.probeUrl = (payload && payload.url) || "";
        state.ytdlp.result = (payload && payload.result) || null;
        state.ytdlp.error = (payload && payload.error) || null;
        if (
          state.ytdlp.probeUrl &&
          el.ytdlpUrlInput &&
          (!el.ytdlpUrlInput.value.trim() ||
            el.ytdlpUrlInput.dataset.autoUrl === el.ytdlpUrlInput.value)
        ) {
          el.ytdlpUrlInput.value = state.ytdlp.probeUrl;
          el.ytdlpUrlInput.dataset.autoUrl = state.ytdlp.probeUrl;
        }
        renderYtDlpBox();
        break;
      case "FindBarState": {
        const wasOpen = Boolean(state.findBar && state.findBar.open);
        state.findBar = {
          open: Boolean(payload.open),
          query: payload.query || "",
          active_match: payload.active_match ?? 0,
          total_matches: payload.total_matches ?? 0,
        };
        if (state.findBar.open && el.findInput.value !== state.findBar.query && !wasOpen) {
          el.findInput.value = state.findBar.query;
        }
        renderFindBar();
        if (state.findBar.open && !wasOpen) {
          el.findInput.focus();
          el.findInput.select();
        }
        break;
      }
      default:
        break;
    }
  }

  window.__browserRust = {
    onMessage: handleBrowserEvent,
  };
  window.__BROWSER_EVENT__ = handleBrowserEvent;

  // ===========================
  // Standalone Preview Fallback
  // ===========================
  function handleStandaloneCommand(type, payload) {
    switch (type) {
      case "NewTab": {
        const id = previewNextTabId++;
        const url = (payload && payload.url) || "https://duckduckgo.com";
        state.tabs.push({
          id,
          title: "New Tab",
          url,
          is_loading: false,
          blocked_count: 0,
          zoom_factor: 1.0,
          is_pinned: false,
          is_muted: false,
          unlock_copy: Boolean(state.unlock_copy_default),
        });
        state.active_tab_id = id;
        state.current_url = url;
        state.per_tab_blocked_count = 0;
        renderAll();
        break;
      }
      case "SwitchTab": {
        const target = state.tabs.find((t) => t.id === payload.tab_id);
        if (target) {
          state.active_tab_id = target.id;
          state.current_url = target.url;
          state.per_tab_blocked_count = target.blocked_count;
          state.is_bookmarked = previewMockBookmarks.some(
            (b) => b.url === target.url
          );
          renderAll();
        }
        break;
      }
      case "CloseTab": {
        const idx = state.tabs.findIndex((t) => t.id === payload.tab_id);
        if (idx !== -1) {
          state.tabs.splice(idx, 1);
          if (state.tabs.length === 0) {
            const id = previewNextTabId++;
            state.tabs.push({
              id,
              title: "New Tab",
              url: "https://duckduckgo.com",
              is_loading: false,
              blocked_count: 0,
              zoom_factor: 1.0,
              is_pinned: false,
              is_muted: false,
              unlock_copy: Boolean(state.unlock_copy_default),
            });
          }
          const next = state.tabs[Math.min(idx, state.tabs.length - 1)];
          state.active_tab_id = next.id;
          state.current_url = next.url;
          renderAll();
        }
        break;
      }
      case "Navigate": {
        const raw = (payload && payload.input ? payload.input : "").trim();
        if (!raw) break;
        const resolved =
          raw.startsWith("http://") || raw.startsWith("https://")
            ? raw
            : raw.includes(".") && !raw.includes(" ")
            ? `https://${raw}`
            : `https://duckduckgo.com/?q=${encodeURIComponent(raw)}`;
        const active = state.tabs.find((t) => t.id === state.active_tab_id);
        if (active) {
          active.url = resolved;
          active.title = resolved;
        }
        state.current_url = resolved;
        state.can_go_back = true;
        state.is_bookmarked = previewMockBookmarks.some(
          (b) => b.url === resolved
        );
        previewMockHistory.unshift({
          id: Date.now(),
          url: resolved,
          title: resolved,
          visited_at: Math.floor(Date.now() / 1000),
        });
        renderAll();
        break;
      }
      case "ToggleBookmark": {
        const idx = previewMockBookmarks.findIndex(
          (b) => b.url === state.current_url
        );
        if (idx >= 0) {
          previewMockBookmarks.splice(idx, 1);
          state.is_bookmarked = false;
        } else {
          previewMockBookmarks.unshift({
            id: Date.now(),
            url: state.current_url,
            title: state.current_url,
            created_at: Math.floor(Date.now() / 1000),
          });
          state.is_bookmarked = true;
        }
        state.bookmarks = [...previewMockBookmarks];
        renderAll();
        break;
      }
      case "DeleteBookmark": {
        const idx = previewMockBookmarks.findIndex((b) => b.id === payload.id);
        if (idx >= 0) previewMockBookmarks.splice(idx, 1);
        state.bookmarks = [...previewMockBookmarks];
        state.is_bookmarked = previewMockBookmarks.some(
          (b) => b.url === state.current_url
        );
        renderAll();
        break;
      }
      case "GetBookmarks":
        state.bookmarks = [...previewMockBookmarks];
        renderBookmarks();
        break;
      case "GetHistory": {
        const q = ((payload && payload.query) || "").toLowerCase();
        state.history = q
          ? previewMockHistory.filter(
              (h) =>
                h.url.toLowerCase().includes(q) ||
                h.title.toLowerCase().includes(q)
            )
          : [...previewMockHistory];
        renderHistory();
        break;
      }
      case "ClearHistory":
        previewMockHistory = [];
        state.history = [];
        renderHistory();
        break;
      case "GetDownloads":
        state.downloads = [...previewMockDownloads];
        renderDownloads();
        break;
      case "ClearDownloads":
        previewMockDownloads = previewMockDownloads.filter(
          (d) => d.state === "in_progress"
        );
        state.downloads = [...previewMockDownloads];
        renderDownloads();
        break;
      case "CancelDownload": {
        const target = previewMockDownloads.find((d) => d.id === payload.id);
        if (target && (target.state === "in_progress" || target.state === "paused")) {
          target.state = "cancelled";
          target.speed_bytes_per_sec = 0;
        }
        state.downloads = [...previewMockDownloads];
        renderDownloads();
        break;
      }
      case "PauseDownload": {
        const target = previewMockDownloads.find((d) => d.id === payload.id);
        if (target && target.state === "in_progress") {
          target.state = "paused";
          target.speed_bytes_per_sec = 0;
        }
        state.downloads = [...previewMockDownloads];
        renderDownloads();
        break;
      }
      case "ResumeDownload": {
        const target = previewMockDownloads.find((d) => d.id === payload.id);
        if (target && target.state === "paused") {
          target.state = "in_progress";
        }
        state.downloads = [...previewMockDownloads];
        renderDownloads();
        break;
      }
      case "StartTorrent": {
        const src = (payload && payload.source ? payload.source : "").trim();
        if (!src) break;
        previewMockDownloads.unshift({
          id: Date.now(),
          url: src,
          filename: src.startsWith("magnet:") ? "Magnet Torrent" : src.split(/[\\/]/).pop() || "torrent",
          save_path: "C:\\Users\\Demo\\Downloads",
          total_bytes: 0,
          received_bytes: 0,
          state: "in_progress",
          started_at: String(Math.floor(Date.now() / 1000)),
          speed_bytes_per_sec: 0,
          active_threads: 0,
          peers: 0,
          seeds: 0,
          is_torrent: true,
        });
        state.downloads = [...previewMockDownloads];
        renderDownloads();
        break;
      }
      case "ToggleAdblock":
        if (payload && payload.scope === "global") {
          state.adblock_global_enabled = !state.adblock_global_enabled;
          state.adblock_enabled = state.adblock_global_enabled;
        } else {
          state.adblock_enabled = !state.adblock_enabled;
        }
        renderAll();
        break;
      case "ToggleUnlockCopy": {
        const active = state.tabs.find((t) => t.id === state.active_tab_id);
        if (active) {
          active.unlock_copy = !active.unlock_copy;
          renderToolbar();
        }
        break;
      }
      case "SetSearchEngine":
        if (payload && payload.engine) {
          state.search_engine = payload.engine;
          renderSettings();
        }
        break;
      case "SetDownloadThreads":
        if (payload && typeof payload.threads === "number") {
          state.download_threads = Math.min(16, Math.max(1, Math.round(payload.threads)));
          renderSettings();
        }
        break;
      case "SetMinImageBytes":
        if (payload && typeof payload.bytes === "number") {
          state.min_image_bytes = Math.min(10_485_760, Math.max(0, Math.round(payload.bytes)));
          renderSettings();
          if (state.activeDrawer === "media") renderMediaDrawer();
        }
        break;
      case "SetUnlockCopyDefault":
        if (payload && typeof payload.enabled === "boolean") {
          state.unlock_copy_default = payload.enabled;
          renderSettings();
        }
        break;
      case "SetFloatingVideoButton":
        if (payload && typeof payload.enabled === "boolean") {
          state.floating_video_button = payload.enabled;
          renderSettings();
        }
        break;
      case "SetTranslateTargetLang":
        if (payload && payload.lang) {
          state.translate_target_lang = payload.lang;
          renderSettings();
        }
        break;
      case "SetRestoreSessionOnStartup":
        if (payload && typeof payload.enabled === "boolean") {
          state.restore_session_on_startup = payload.enabled;
          renderSettings();
        }
        break;
      case "SetZoom": {
        const active = state.tabs.find((t) => t.id === state.active_tab_id);
        if (active) {
          const steps = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
          const cur = active.zoom_factor ?? 1.0;
          if (payload.direction === "reset") {
            active.zoom_factor = 1.0;
          } else if (payload.direction === "in") {
            active.zoom_factor = steps.find((s) => s > cur + 1e-6) ?? 2.0;
          } else if (payload.direction === "out") {
            active.zoom_factor = [...steps].reverse().find((s) => s < cur - 1e-6) ?? 0.5;
          }
          renderToolbar();
        }
        break;
      }
      case "FindInPage": {
        state.findBar.open = true;
        state.findBar.query = (payload && payload.query) || "";
        renderFindBar();
        break;
      }
      case "CloseFindBar": {
        state.findBar.open = false;
        state.findBar.active_match = 0;
        state.findBar.total_matches = 0;
        renderFindBar();
        break;
      }
      case "PinTab": {
        const target = state.tabs.find((t) => t.id === payload.tab_id);
        if (target) {
          target.is_pinned = !target.is_pinned;
          state.tabs = [
            ...state.tabs.filter((t) => t.is_pinned),
            ...state.tabs.filter((t) => !t.is_pinned),
          ];
          renderTabs();
        }
        break;
      }
      case "MuteTab": {
        const target = state.tabs.find((t) => t.id === payload.tab_id);
        if (target) {
          target.is_muted = !target.is_muted;
          renderTabs();
        }
        break;
      }
      case "ShortcutAction":
        if (payload && payload.action === "new_tab") {
          handleStandaloneCommand("NewTab", { url: null });
        } else if (payload && payload.action === "close_tab") {
          const active = state.tabs.find((t) => t.id === state.active_tab_id);
          if (!active || !active.is_pinned) {
            handleStandaloneCommand("CloseTab", { tab_id: state.active_tab_id });
          }
        } else if (payload && payload.action === "open_history") {
          openDrawer("history");
        } else if (payload && payload.action === "open_downloads") {
          openDrawer("downloads");
        } else if (payload && payload.action === "bookmark_page") {
          handleStandaloneCommand("ToggleBookmark");
        } else if (payload && payload.action === "find_in_page") {
          state.findBar.open = true;
          renderFindBar();
          el.findInput.focus();
        } else if (payload && payload.action === "zoom_in") {
          handleStandaloneCommand("SetZoom", { direction: "in" });
        } else if (payload && payload.action === "zoom_out") {
          handleStandaloneCommand("SetZoom", { direction: "out" });
        } else if (payload && payload.action === "zoom_reset") {
          handleStandaloneCommand("SetZoom", { direction: "reset" });
        } else if (payload && payload.action === "new_incognito_window") {
          handleStandaloneCommand("NewIncognitoWindow");
        } else if (payload && payload.action === "toggle_ai_panel") {
          openDrawer("ai");
        }
        break;
      case "AiListConversations":
        renderAiPanel();
        break;
      case "AiNewConversation": {
        const id = -Date.now();
        const conv = {
          id,
          title: "New Chat",
          provider: state.active_ai_provider || "gemini",
          model: state.active_ai_model || "preview",
          created_at: String(Math.floor(Date.now() / 1000)),
          updated_at: String(Math.floor(Date.now() / 1000)),
        };
        state.ai.conversations.unshift(conv);
        state.ai.activeConversationId = id;
        state.ai.messages = [];
        state.ai.loadedConversations = true;
        renderAiPanel();
        break;
      }
      case "AiSelectConversation": {
        state.ai.activeConversationId = payload ? payload.id : null;
        state.ai.messages = [];
        renderAiPanel();
        break;
      }
      case "AiDeleteConversation": {
        const targetId = payload ? payload.id : null;
        state.ai.conversations = state.ai.conversations.filter(
          (c) => c.id !== targetId
        );
        state.ai.activeConversationId =
          state.ai.conversations.length > 0
            ? state.ai.conversations[0].id
            : null;
        state.ai.messages = [];
        renderAiPanel();
        break;
      }
      case "AiSearch":
      case "AiSendMessage": {
        const text =
          payload && (payload.prompt || payload.query)
            ? String(payload.prompt || payload.query).trim()
            : "";
        if (!text) break;
        if (state.ai.activeConversationId === null || type === "AiSearch") {
          const id = -Date.now();
          state.ai.conversations.unshift({
            id,
            title: text.slice(0, 48),
            provider: state.active_ai_provider || "gemini",
            model: state.active_ai_model || "preview",
            created_at: String(Math.floor(Date.now() / 1000)),
            updated_at: String(Math.floor(Date.now() / 1000)),
          });
          state.ai.activeConversationId = id;
          state.ai.messages = [];
        }
        state.ai.messages.push({
          id: Date.now(),
          conversation_id: state.ai.activeConversationId,
          role: "user",
          content: text,
          created_at: String(Math.floor(Date.now() / 1000)),
        });
        state.ai.messages.push({
          id: Date.now() + 1,
          conversation_id: state.ai.activeConversationId,
          role: "assistant",
          content:
            "### Preview Mode\n\nConfigured in BrowserRust AI Assistant (`" +
            (state.active_ai_provider || "gemini") +
            "`).\n\n```rust\nprintln!(\"Safe Markdown DOM Renderer\");\n```",
          created_at: String(Math.floor(Date.now() / 1000)),
        });
        state.ai.loadedConversations = true;
        renderAiPanel();
        break;
      }
      case "AiStopStream":
        state.ai.isStreaming = false;
        state.ai.streamingConversationId = null;
        state.ai.streamingText = "";
        renderAiPanel();
        break;
      case "AiGetProvidersState":
        handleBrowserEvent({
          type: "AiProvidersState",
          payload: {
            active_provider: state.active_ai_provider,
            providers: Object.values(state.aiConfig.providers),
          },
        });
        break;
      case "AiSetActiveProvider":
        if (payload && payload.provider && state.aiConfig.providers[payload.provider]) {
          handleBrowserEvent({
            type: "AiProvidersState",
            payload: {
              active_provider: payload.provider,
              providers: Object.values(state.aiConfig.providers),
            },
          });
        }
        break;
      case "AiSaveProviderConfig":
        if (payload && payload.provider) {
          const prev = getAiProviderConfig(payload.provider);
          const rawKey = payload.api_key ? String(payload.api_key).trim() : "";
          const masked = rawKey
            ? rawKey.length <= 4
              ? "••••"
              : `${rawKey.slice(0, 3)}••••${rawKey.slice(-4)}`
            : prev.masked_key;
          state.aiConfig.providers[payload.provider] = {
            provider: payload.provider,
            base_url: payload.base_url || prev.base_url,
            masked_key: masked,
            has_key: Boolean(masked),
            selected_model: payload.model || "",
            updated_at: String(Math.floor(Date.now() / 1000)),
          };
          handleBrowserEvent({
            type: "AiProvidersState",
            payload: {
              active_provider: payload.set_active ? payload.provider : state.active_ai_provider,
              providers: Object.values(state.aiConfig.providers),
            },
          });
        }
        break;
      case "AiClearProviderKey":
        if (payload && payload.provider) {
          const prev = getAiProviderConfig(payload.provider);
          state.aiConfig.providers[payload.provider] = {
            ...prev,
            masked_key: "",
            has_key: false,
            updated_at: String(Math.floor(Date.now() / 1000)),
          };
          handleBrowserEvent({
            type: "AiProvidersState",
            payload: {
              active_provider: state.active_ai_provider,
              providers: Object.values(state.aiConfig.providers),
            },
          });
        }
        break;
      case "AiDiscoverModels": {
        const prov = (payload && payload.provider) || "gemini";
        const defaults = {
          gemini: [
            { id: "gemini-2.5-pro", display_name: "Gemini 2.5 Pro", provider: "gemini" },
            { id: "gemini-2.5-flash", display_name: "Gemini 2.5 Flash", provider: "gemini" },
          ],
          claude: [
            { id: "claude-sonnet-4-20250514", display_name: "Claude Sonnet 4", provider: "claude" },
            { id: "claude-3-5-haiku-20241022", display_name: "Claude 3.5 Haiku", provider: "claude" },
          ],
          agnes: [{ id: "agnes-chat", display_name: "agnes-chat", provider: "agnes" }],
          openai: [
            { id: "gpt-4o", display_name: "gpt-4o", provider: "openai" },
            { id: "gpt-4o-mini", display_name: "gpt-4o-mini", provider: "openai" },
          ],
        };
        handleBrowserEvent({
          type: "AiModelsDiscovered",
          payload: {
            provider: prov,
            models: defaults[prov] || [],
            error: null,
          },
        });
        break;
      }
      case "NewIncognitoWindow":
        state.is_incognito = !state.is_incognito;
        renderAll();
        break;
      case "UpdateAdblockFilters":
        state.filters_updating = false;
        state.filters_rule_count = 75432;
        state.filters_last_updated = "Preview Mode";
        state.filters_status_message = "Updated EasyList & EasyPrivacy (75432 rules).";
        renderSettings();
        break;
      case "LoadCustomFiltersFile":
        state.filters_status_message =
          payload && payload.path
            ? `Loaded custom filter file: ${payload.path}`
            : "Please enter a filter file path.";
        renderSettings();
        break;
      default:
        break;
    }
  }

  function resolveShortcut(e) {
    const ctrl = e.ctrlKey && !e.altKey && !e.metaKey;
    const alt = e.altKey && !e.ctrlKey && !e.metaKey;
    const shift = e.shiftKey;
    const key = (e.key || "").toLowerCase();

    if (e.key === "F5" && !ctrl && !alt && !shift) return "reload";
    if (e.key === "F5" && ctrl && !shift) return "hard_reload";
    if (e.key === "F11" && !ctrl && !alt && !shift) return "toggle_fullscreen";
    if (e.key === "F12" && !ctrl && !alt && !shift) return "open_dev_tools";
    if (e.key === "Escape" && !ctrl && !alt && !shift) return "stop_or_escape";

    if (alt && !shift) {
      if (e.key === "ArrowLeft") return "back";
      if (e.key === "ArrowRight") return "forward";
      if (key === "d") return "focus_omnibox";
    }

    if (ctrl && !shift) {
      if (key === "t") return "new_tab";
      if (key === "w" || e.key === "F4") return "close_tab";
      if (e.key === "Tab") return "next_tab";
      if (key === "l") return "focus_omnibox";
      if (key === "r") return "reload";
      if (key === "d") return "bookmark_page";
      if (key === "h") return "open_history";
      if (key === "j") return "open_downloads";
      if (key === "f") return "find_in_page";
      if (key === "=" || key === "+" || e.code === "NumpadAdd") return "zoom_in";
      if (key === "-" || e.code === "NumpadSubtract") return "zoom_out";
      if (key === "0" || e.code === "Numpad0") return "zoom_reset";
      if (key >= "1" && key <= "8") return "select_tab" + key;
      if (key === "9") return "select_last_tab";
    }

    if (ctrl && shift) {
      if (key === "t") return "reopen_closed_tab";
      if (e.key === "Tab") return "prev_tab";
      if (key === "r") return "hard_reload";
      if (key === "i") return "open_dev_tools";
      if (key === "n") return "new_incognito_window";
      if (key === "a") return "toggle_ai_panel";
    }

    return null;
  }

  function parseOmniboxAiQuery(rawInput) {
    const trimmed = String(rawInput || "").trim();
    const lower = trimmed.toLowerCase();
    if (lower.startsWith("? ")) {
      return { matched: true, query: trimmed.slice(2).trim() };
    }
    if (lower === "?") {
      return { matched: true, query: "" };
    }
    if (lower.startsWith("@ai ")) {
      return { matched: true, query: trimmed.slice(4).trim() };
    }
    if (lower === "@ai") {
      return { matched: true, query: "" };
    }
    return { matched: false, query: trimmed };
  }

  function submitAiSearch(query) {
    const clean = String(query || "").trim();
    openDrawer("ai", true);
    if (!clean) {
      if (el.aiPromptInput) el.aiPromptInput.focus();
      return;
    }
    state.ai.error = null;
    state.ai.streamingText = "";
    state.ai.isStreaming = true;
    state.ai.streamingConversationId = null;
    renderAiPanel();
    sendCommand("AiSearch", { query: clean });
  }

  function submitAiChatPrompt(overridePrompt, forceContext) {
    const raw =
      typeof overridePrompt === "string"
        ? overridePrompt
        : el.aiPromptInput
        ? el.aiPromptInput.value
        : "";
    const prompt = raw.trim();
    if (!prompt || state.ai.isStreaming) return;

    const includePageContext =
      typeof forceContext === "boolean"
        ? forceContext
        : Boolean(el.aiIncludeContext && el.aiIncludeContext.checked);

    if (typeof overridePrompt !== "string" && el.aiPromptInput) {
      el.aiPromptInput.value = "";
    }

    state.ai.error = null;
    state.ai.streamingText = "";
    state.ai.isStreaming = true;
    state.ai.streamingConversationId = state.ai.activeConversationId;
    renderAiPanel();

    sendCommand("AiSendMessage", {
      conversation_id: state.ai.activeConversationId,
      prompt,
      include_page_context: includePageContext,
    });
  }

  // ===========================
  // DOM Event Bindings
  // ===========================
  function bindEvents() {
    el.btnNewTab.addEventListener("click", () => {
      sendCommand("NewTab", { url: null });
    });

    if (el.btnNewIncognito) {
      el.btnNewIncognito.addEventListener("click", () => {
        sendCommand("NewIncognitoWindow");
      });
    }

    el.btnBack.addEventListener("click", () => sendCommand("Back"));
    el.btnForward.addEventListener("click", () => sendCommand("Forward"));
    el.btnReload.addEventListener("click", () => {
      sendCommand(state.is_loading ? "Stop" : "Reload");
    });

    el.omniboxForm.addEventListener("submit", (e) => {
      e.preventDefault();
      const input = el.omniboxInput.value.trim();
      if (!input) return;
      const aiParsed = parseOmniboxAiQuery(input);
      el.omniboxInput.blur();
      if (aiParsed.matched) {
        submitAiSearch(aiParsed.query);
        return;
      }
      sendCommand("Navigate", { input });
    });

    if (el.btnOmniboxAi) {
      el.btnOmniboxAi.addEventListener("click", () => {
        const raw = el.omniboxInput ? el.omniboxInput.value.trim() : "";
        const currentUrl = (state.current_url || "").trim();
        const aiParsed = parseOmniboxAiQuery(raw);
        const query = aiParsed.matched ? aiParsed.query : raw;

        if (query && raw !== currentUrl && raw !== "about:blank") {
          el.omniboxInput.blur();
          submitAiSearch(query);
        } else {
          openDrawer("ai", true);
          if (el.aiIncludeContext) {
            el.aiIncludeContext.checked = true;
          }
          if (el.aiPromptInput) {
            el.aiPromptInput.focus();
          }
        }
      });
    }

    el.omniboxInput.addEventListener("focus", () => {
      el.omniboxInput.select();
    });

    window.addEventListener("blur", () => {
      if (document.activeElement === el.omniboxInput) {
        el.omniboxInput.blur();
      }
    });

    el.btnBookmark.addEventListener("click", () => {
      sendCommand("ToggleBookmark");
    });

    el.btnZoomPill.addEventListener("click", () => {
      sendCommand("SetZoom", { direction: "reset" });
    });

    el.findInput.addEventListener("input", () => {
      sendCommand("FindInPage", {
        query: el.findInput.value,
        direction: "next",
      });
    });

    el.findInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        sendCommand("FindInPage", {
          query: el.findInput.value,
          direction: e.shiftKey ? "prev" : "next",
        });
      } else if (e.key === "Escape") {
        e.preventDefault();
        sendCommand("CloseFindBar");
      }
    });

    el.btnFindPrev.addEventListener("click", () => {
      sendCommand("FindInPage", {
        query: el.findInput.value,
        direction: "prev",
      });
    });

    el.btnFindNext.addEventListener("click", () => {
      sendCommand("FindInPage", {
        query: el.findInput.value,
        direction: "next",
      });
    });

    el.btnFindClose.addEventListener("click", () => {
      sendCommand("CloseFindBar");
    });

    el.tabContextMenu.addEventListener("click", (e) => {
      const btn = e.target.closest("[data-tab-action]");
      if (!btn || contextMenuTabId === null) return;
      const tabId = contextMenuTabId;
      const action = btn.getAttribute("data-tab-action");
      closeTabContextMenu();
      if (action === "pin") {
        sendCommand("PinTab", { tab_id: tabId });
      } else if (action === "mute") {
        sendCommand("MuteTab", { tab_id: tabId });
      } else if (action === "close") {
        sendCommand("CloseTab", { tab_id: tabId });
      }
    });

    document.addEventListener("click", (e) => {
      if (!e.target.closest("#tab-context-menu")) {
        closeTabContextMenu();
      }
    });

    el.btnAdblock.addEventListener("click", () => {
      sendCommand("ToggleAdblock", { scope: "session" });
    });

    if (el.btnUnlockCopy) {
      el.btnUnlockCopy.addEventListener("click", () => {
        sendCommand("ToggleUnlockCopy");
      });
    }

    el.btnPanelBookmarks.addEventListener("click", () =>
      openDrawer("bookmarks")
    );
    el.btnPanelHistory.addEventListener("click", () => openDrawer("history"));
    if (el.btnPanelMedia) {
      el.btnPanelMedia.addEventListener("click", () => openDrawer("media"));
    }
    if (el.mediaTabVideos) {
      el.mediaTabVideos.addEventListener("click", () => {
        state.activeMediaTab = "videos";
        renderMediaDrawer();
      });
    }
    if (el.mediaTabImages) {
      el.mediaTabImages.addEventListener("click", () => {
        state.activeMediaTab = "images";
        renderMediaDrawer();
      });
    }
    if (el.btnScanMedia) {
      el.btnScanMedia.addEventListener("click", () => {
        sendCommand("ScanTabDomMedia");
        sendCommand("GetTabMedia");
      });
    }
    if (el.btnYtDlpProbe) {
      el.btnYtDlpProbe.addEventListener("click", () => {
        const rawUrl = el.ytdlpUrlInput ? el.ytdlpUrlInput.value.trim() : "";
        const targetUrl =
          rawUrl || (/^https?:\/\//i.test(state.current_url || "") ? state.current_url : "");
        if (!/^https?:\/\//i.test(targetUrl)) {
          showToast("Nhập URL http(s) hợp lệ để dò video.");
          return;
        }
        if (el.ytdlpUrlInput && !rawUrl) {
          el.ytdlpUrlInput.value = targetUrl;
          el.ytdlpUrlInput.dataset.autoUrl = targetUrl;
        }
        state.ytdlp.probing = true;
        state.ytdlp.error = null;
        renderYtDlpBox();
        sendCommand("YtDlpProbe", {
          url: targetUrl,
          referer: /^https?:\/\//i.test(state.current_url || "") ? state.current_url : null,
        });
      });
    }
    if (el.btnYtDlpDownload) {
      el.btnYtDlpDownload.addEventListener("click", () => {
        const rawUrl = el.ytdlpUrlInput ? el.ytdlpUrlInput.value.trim() : "";
        const targetUrl =
          rawUrl || (/^https?:\/\//i.test(state.current_url || "") ? state.current_url : "");
        if (!/^https?:\/\//i.test(targetUrl)) {
          showToast("Nhập URL http(s) hợp lệ để tải bằng yt-dlp.");
          return;
        }
        const quality = el.ytdlpQualitySelect ? el.ytdlpQualitySelect.value : "best";
        const probedTitle =
          state.ytdlp.result && state.ytdlp.result.url === targetUrl
            ? state.ytdlp.result.title || null
            : null;
        sendCommand("YtDlpDownload", {
          url: targetUrl,
          quality,
          referer: /^https?:\/\//i.test(state.current_url || "") ? state.current_url : null,
          title: probedTitle,
        });
      });
    }
    if (el.btnDownloadAllImages) {
      el.btnDownloadAllImages.addEventListener("click", () => {
        const images = getFilteredMediaImages();
        if (images.length === 0) return;
        sendCommand("DownloadAllImages", {
          items: images.map((img) => ({
            url: img.url,
            filename: img.filename || null,
            referer: img.referer || null,
          })),
        });
        showToast(`Queued ${images.length} images for download`);
      });
    }
    el.btnPanelDownloads.addEventListener("click", () =>
      openDrawer("downloads")
    );
    if (el.btnPanelExtensions) {
      el.btnPanelExtensions.addEventListener("click", () =>
        openDrawer("extensions")
      );
    }
    el.btnPanelSettings.addEventListener("click", () => openDrawer("settings"));
    if (el.btnPanelAi) {
      el.btnPanelAi.addEventListener("click", () => openDrawer("ai"));
    }

    if (el.aiActiveBadge) {
      el.aiActiveBadge.addEventListener("click", () => {
        openDrawer("settings", true);
        if (el.settingAiSection) {
          el.settingAiSection.scrollIntoView({ behavior: "smooth", block: "start" });
        }
        if (el.settingAiProvider) {
          el.settingAiProvider.focus();
        }
      });
    }

    if (el.aiConversationSelect) {
      el.aiConversationSelect.addEventListener("change", () => {
        const val = el.aiConversationSelect.value;
        if (!val) return;
        const id = Number(val);
        if (Number.isFinite(id)) {
          sendCommand("AiSelectConversation", { id });
        }
      });
    }

    if (el.btnAiNewChat) {
      el.btnAiNewChat.addEventListener("click", () => {
        state.ai.error = null;
        sendCommand("AiNewConversation");
      });
    }

    if (el.btnAiDeleteChat) {
      el.btnAiDeleteChat.addEventListener("click", () => {
        if (state.ai.activeConversationId === null) return;
        sendCommand("AiDeleteConversation", {
          id: state.ai.activeConversationId,
        });
      });
    }

    if (el.btnAiSummarizePage) {
      el.btnAiSummarizePage.addEventListener("click", () => {
        if (el.aiIncludeContext) {
          el.aiIncludeContext.checked = true;
        }
        submitAiChatPrompt(
          "Hãy tóm tắt nội dung chính của trang web đang mở một cách ngắn gọn, rõ ràng.",
          true
        );
      });
    }

    if (el.btnAiSend) {
      el.btnAiSend.addEventListener("click", () => {
        submitAiChatPrompt();
      });
    }

    if (el.btnAiStop) {
      el.btnAiStop.addEventListener("click", () => {
        sendCommand("AiStopStream");
      });
    }

    if (el.aiPromptInput) {
      el.aiPromptInput.addEventListener("keydown", (e) => {
        if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
          e.preventDefault();
          submitAiChatPrompt();
        }
      });
    }

    document.querySelectorAll("[data-close-drawer]").forEach((btn) => {
      btn.addEventListener("click", closeDrawer);
    });

    el.historySearch.addEventListener("input", () => {
      clearTimeout(historySearchTimer);
      historySearchTimer = setTimeout(() => {
        const query = el.historySearch.value.trim() || null;
        sendCommand("GetHistory", { query, limit: 100 });
      }, 150);
    });

    el.btnClearHistory.addEventListener("click", () => {
      sendCommand("ClearHistory");
    });

    el.btnClearDownloads.addEventListener("click", () => {
      sendCommand("ClearDownloads");
    });

    if (el.btnStartTorrent && el.torrentSourceInput) {
      const submitTorrent = () => {
        const source = el.torrentSourceInput.value.trim();
        if (!source) {
          showToast("Paste a magnet:? link or .torrent file path.");
          return;
        }
        sendCommand("StartTorrent", { source });
        el.torrentSourceInput.value = "";
      };
      el.btnStartTorrent.addEventListener("click", submitTorrent);
      el.torrentSourceInput.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          submitTorrent();
        }
      });
    }

    if (el.btnInstallExtension && el.extensionPathInput) {
      const submitExtensionInstall = () => {
        const path = el.extensionPathInput.value.trim();
        if (!path) {
          showToast("Enter a folder path or .user.js file path.");
          return;
        }
        sendCommand("InstallExtension", { path });
        el.extensionPathInput.value = "";
      };
      el.btnInstallExtension.addEventListener("click", submitExtensionInstall);
      el.extensionPathInput.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          submitExtensionInstall();
        }
      });
    }

    el.settingAdblockGlobal.addEventListener("change", () => {
      sendCommand("ToggleAdblock", { scope: "global" });
    });

    el.settingSearchEngine.addEventListener("change", () => {
      sendCommand("SetSearchEngine", { engine: el.settingSearchEngine.value });
    });

    if (el.settingDownloadThreadsRange && el.settingDownloadThreads) {
      el.settingDownloadThreadsRange.addEventListener("input", () => {
        el.settingDownloadThreads.value = el.settingDownloadThreadsRange.value;
      });
      el.settingDownloadThreadsRange.addEventListener("change", () => {
        const parsed = parseInt(el.settingDownloadThreadsRange.value, 10);
        const threads = Number.isFinite(parsed) ? Math.min(16, Math.max(1, parsed)) : 8;
        el.settingDownloadThreads.value = String(threads);
        el.settingDownloadThreadsRange.value = String(threads);
        sendCommand("SetDownloadThreads", { threads });
      });
    }

    if (el.settingDownloadThreads) {
      el.settingDownloadThreads.addEventListener("change", () => {
        const parsed = parseInt(el.settingDownloadThreads.value, 10);
        const threads = Number.isFinite(parsed) ? Math.min(16, Math.max(1, parsed)) : 8;
        el.settingDownloadThreads.value = String(threads);
        if (el.settingDownloadThreadsRange) {
          el.settingDownloadThreadsRange.value = String(threads);
        }
        sendCommand("SetDownloadThreads", { threads });
      });
    }

    if (el.settingMinImageKb) {
      el.settingMinImageKb.addEventListener("change", () => {
        const parsed = parseInt(el.settingMinImageKb.value, 10);
        const kb = Number.isFinite(parsed) ? Math.min(10240, Math.max(0, parsed)) : 4;
        el.settingMinImageKb.value = String(kb);
        sendCommand("SetMinImageBytes", { bytes: kb * 1024 });
      });
    }

    if (el.settingUnlockCopyDefault) {
      el.settingUnlockCopyDefault.addEventListener("change", () => {
        sendCommand("SetUnlockCopyDefault", {
          enabled: el.settingUnlockCopyDefault.checked,
        });
      });
    }

    if (el.settingFloatingVideoBtn) {
      el.settingFloatingVideoBtn.addEventListener("change", () => {
        sendCommand("SetFloatingVideoButton", {
          enabled: el.settingFloatingVideoBtn.checked,
        });
      });
    }

    if (el.settingRestoreSession) {
      el.settingRestoreSession.addEventListener("change", () => {
        sendCommand("SetRestoreSessionOnStartup", {
          enabled: el.settingRestoreSession.checked,
        });
      });
    }

    if (el.settingTranslateLang) {
      el.settingTranslateLang.addEventListener("change", () => {
        sendCommand("SetTranslateTargetLang", {
          lang: el.settingTranslateLang.value,
        });
      });
    }

    el.themeToggle.addEventListener("change", () => {
      applyTheme(el.themeToggle.value);
    });

    if (el.btnUpdateFilters) {
      el.btnUpdateFilters.addEventListener("click", () => {
        sendCommand("UpdateAdblockFilters");
      });
    }

    if (el.btnLoadCustomFilter) {
      el.btnLoadCustomFilter.addEventListener("click", () => {
        const path = el.customFilterPath ? el.customFilterPath.value.trim() : "";
        sendCommand("LoadCustomFiltersFile", { path });
      });
    }

    if (el.settingAiProvider) {
      el.settingAiProvider.addEventListener("change", () => {
        clearTimeout(aiDiscoverTimer);
        const provider = el.settingAiProvider.value;
        loadAiProviderIntoForm(provider, false);
        sendCommand("AiSetActiveProvider", { provider });
        const cfg = getAiProviderConfig(provider);
        const baseUrl = el.settingAiBaseUrl ? el.settingAiBaseUrl.value : cfg.base_url;
        if (cfg.has_key || isLoopbackHttpUrl(baseUrl)) {
          scheduleAiModelDiscovery();
        }
      });
    }

    if (el.settingAiBaseUrl) {
      el.settingAiBaseUrl.addEventListener("input", () => {
        clearTimeout(aiDiscoverTimer);
        state.aiConfig.urlError = "";
        renderAiSettings();
      });
    }

    if (el.btnAiResetUrl) {
      el.btnAiResetUrl.addEventListener("click", () => {
        const provider = state.aiConfig.selectedProvider || "gemini";
        if (el.settingAiBaseUrl) {
          el.settingAiBaseUrl.value = AI_DEFAULT_BASE_URLS[provider] || "";
        }
        state.aiConfig.urlError = "";
        renderAiSettings();
        scheduleAiModelDiscovery();
      });
    }

    if (el.settingAiApiKey) {
      el.settingAiApiKey.addEventListener("input", () => {
        renderAiSettings();
        scheduleAiModelDiscovery();
      });
    }

    if (el.btnAiClearKey) {
      el.btnAiClearKey.addEventListener("click", () => {
        clearTimeout(aiDiscoverTimer);
        const provider = state.aiConfig.selectedProvider || "gemini";
        if (el.settingAiApiKey) {
          el.settingAiApiKey.value = "";
        }
        state.aiConfig.discoverStatus = "";
        state.aiConfig.discoverIsError = false;
        sendCommand("AiClearProviderKey", { provider });
        renderAiSettings();
      });
    }

    if (el.btnAiDiscoverModels) {
      el.btnAiDiscoverModels.addEventListener("click", () => {
        clearTimeout(aiDiscoverTimer);
        triggerAiModelDiscovery(false);
      });
    }

    if (el.settingAiModelSelect) {
      el.settingAiModelSelect.addEventListener("change", () => {
        if (el.settingAiModelSelect.value === "__custom__") {
          if (el.settingAiCustomModel) {
            el.settingAiCustomModel.focus();
          }
        } else if (el.settingAiCustomModel) {
          el.settingAiCustomModel.value = "";
        }
      });
    }

    if (el.settingAiCustomModel) {
      el.settingAiCustomModel.addEventListener("input", () => {
        if (el.settingAiCustomModel.value.trim() && el.settingAiModelSelect) {
          el.settingAiModelSelect.value = "__custom__";
        }
      });
    }

    if (el.btnAiSaveConfig) {
      el.btnAiSaveConfig.addEventListener("click", () => {
        const provider = state.aiConfig.selectedProvider || "gemini";
        const rawUrl = el.settingAiBaseUrl ? el.settingAiBaseUrl.value : "";
        const validation = validateAiBaseUrlClient(rawUrl);
        if (!validation.ok) {
          state.aiConfig.urlError = validation.error;
          renderAiSettings();
          showToast(validation.error);
          return;
        }
        state.aiConfig.urlError = "";
        const typedKey = el.settingAiApiKey ? el.settingAiApiKey.value.trim() : "";
        const model = resolveEffectiveAiModel();
        state.aiConfig.clearApiKeyAfterSave = Boolean(typedKey);

        sendCommand("AiSaveProviderConfig", {
          provider,
          base_url: validation.normalized,
          api_key: typedKey || null,
          model,
          set_active: true,
        });
        showToast(`Đã lưu cấu hình ${formatAiProviderDisplay(provider)}`);
      });
    }

    // Global keyboard shortcuts (Layer 1: Top Chrome focused)
    window.addEventListener("keydown", (e) => {
      const action = resolveShortcut(e);
      if (!action) return;

      if (action === "stop_or_escape") {
        if (contextMenuTabId !== null) {
          e.preventDefault();
          closeTabContextMenu();
        } else if (state.findBar && state.findBar.open) {
          e.preventDefault();
          sendCommand("CloseFindBar");
        } else if (state.activeDrawer !== null) {
          e.preventDefault();
          closeDrawer();
        } else if (document.activeElement === el.omniboxInput) {
          e.preventDefault();
          el.omniboxInput.value = state.current_url || "";
          el.omniboxInput.blur();
        } else {
          sendCommand("ShortcutAction", { action });
        }
        return;
      }

      e.preventDefault();
      if (action === "focus_omnibox") {
        el.omniboxInput.focus();
        el.omniboxInput.select();
        return;
      }

      sendCommand("ShortcutAction", { action });
    });
  }

  // ===========================
  // Bootstrap
  // ===========================
  document.addEventListener("DOMContentLoaded", () => {
    initTheme();
    bindEvents();
    renderAll();
    sendCommand("Ready");
    sendCommand("AiGetProvidersState");
  });
})();
