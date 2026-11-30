(() => {
  "use strict";

  const DRAWER_PANEL_HEIGHT = 360;
  const THEME_STORAGE_KEY = "browserrust-theme";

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
    mediaItems: [],
    activeMediaTab: "videos",
    selectedVariants: {},
    activeDrawer: null, // null | "bookmarks" | "history" | "media" | "downloads" | "extensions" | "settings"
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
    mediaTabVideos: document.getElementById("media-tab-videos"),
    mediaTabImages: document.getElementById("media-tab-images"),
    btnScanMedia: document.getElementById("btn-scan-media"),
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
    settingTranslateLang: document.getElementById("setting-translate-lang"),
    themeToggle: document.getElementById("theme-toggle"),
    settingsFilterMeta: document.getElementById("settings-filter-meta"),
    btnUpdateFilters: document.getElementById("btn-update-filters"),
    customFilterPath: document.getElementById("custom-filter-path"),
    btnLoadCustomFilter: document.getElementById("btn-load-custom-filter"),
    settingsFilterStatus: document.getElementById("settings-filter-status"),
    errorToast: document.getElementById("error-toast"),
  };

  let toastTimer = null;
  let historySearchTimer = null;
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

    if (document.activeElement !== el.omniboxInput) {
      el.omniboxInput.value =
        state.current_url && state.current_url !== "about:blank"
          ? state.current_url
          : "";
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

  function renderMediaDrawer() {
    updateMediaBadge();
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
          item.is_torrent ||
          (typeof item.active_threads === "number" && item.active_threads > 0)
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
    }
  }

  // ===========================
  // Drawer Management
  // ===========================
  function updateDrawerUI() {
    const isOpen = state.activeDrawer !== null;
    el.drawer.classList.toggle("hidden", !isOpen);
    el.drawer.setAttribute("aria-hidden", String(!isOpen));

    const panels = {
      bookmarks: { panel: el.panelBookmarks, btn: el.btnPanelBookmarks },
      history: { panel: el.panelHistory, btn: el.btnPanelHistory },
      media: { panel: el.panelMedia, btn: el.btnPanelMedia },
      downloads: { panel: el.panelDownloads, btn: el.btnPanelDownloads },
      extensions: { panel: el.panelExtensions, btn: el.btnPanelExtensions },
      settings: { panel: el.panelSettings, btn: el.btnPanelSettings },
    };

    for (const [key, { panel, btn }] of Object.entries(panels)) {
      if (!panel || !btn) continue;
      const active = state.activeDrawer === key;
      panel.classList.toggle("hidden", !active);
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-expanded", String(active));
    }
  }

  function openDrawer(name) {
    if (state.activeDrawer === name) {
      closeDrawer();
      return;
    }
    state.activeDrawer = name;
    updateDrawerUI();
    sendCommand("SetDrawerOpen", { open: true, panel_height: DRAWER_PANEL_HEIGHT });

    if (name === "bookmarks") {
      sendCommand("GetBookmarks");
      renderBookmarks();
    } else if (name === "history") {
      const query = el.historySearch.value.trim() || null;
      sendCommand("GetHistory", { query, limit: 100 });
      renderHistory();
    } else if (name === "media") {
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
      renderSettings();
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
          openDrawer(payload.panel);
        }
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
        }
        break;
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
    }

    return null;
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
      el.omniboxInput.blur();
      sendCommand("Navigate", { input });
    });

    el.omniboxInput.addEventListener("focus", () => {
      el.omniboxInput.select();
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
  });
})();
