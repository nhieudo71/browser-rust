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
    bookmarks: [],
    history: [],
    activeDrawer: null, // null | "bookmarks" | "history" | "settings"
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

  // DOM References
  const el = {
    tabList: document.getElementById("tab-list"),
    btnNewTab: document.getElementById("btn-new-tab"),
    btnBack: document.getElementById("btn-back"),
    btnForward: document.getElementById("btn-forward"),
    btnReload: document.getElementById("btn-reload"),
    iconReload: document.getElementById("icon-reload"),
    iconStop: document.getElementById("icon-stop"),
    omniboxForm: document.getElementById("omnibox-form"),
    omniboxInput: document.getElementById("omnibox-input"),
    btnBookmark: document.getElementById("btn-bookmark"),
    btnAdblock: document.getElementById("btn-adblock"),
    adblockCount: document.getElementById("adblock-count"),
    btnPanelBookmarks: document.getElementById("btn-panel-bookmarks"),
    btnPanelHistory: document.getElementById("btn-panel-history"),
    btnPanelSettings: document.getElementById("btn-panel-settings"),
    drawer: document.getElementById("chrome-drawer"),
    panelBookmarks: document.getElementById("panel-bookmarks"),
    panelHistory: document.getElementById("panel-history"),
    panelSettings: document.getElementById("panel-settings"),
    bookmarksList: document.getElementById("bookmarks-list"),
    historyList: document.getElementById("history-list"),
    historySearch: document.getElementById("history-search"),
    btnClearHistory: document.getElementById("btn-clear-history"),
    settingAdblockGlobal: document.getElementById("setting-adblock-global"),
    settingsAdblockStats: document.getElementById("settings-adblock-stats"),
    settingSearchEngine: document.getElementById("setting-search-engine"),
    themeToggle: document.getElementById("theme-toggle"),
    errorToast: document.getElementById("error-toast"),
  };

  let toastTimer = null;
  let historySearchTimer = null;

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
  function renderTabs() {
    el.tabList.textContent = "";
    for (const tab of state.tabs) {
      const isActive = tab.id === state.active_tab_id;
      const item = document.createElement("div");
      item.className = "tab-item" + (isActive ? " is-active" : "");
      item.setAttribute("role", "tab");
      item.setAttribute("aria-selected", String(isActive));
      item.setAttribute("tabindex", isActive ? "0" : "-1");
      item.title = tab.title || tab.url || "New Tab";

      const indicator = document.createElement("span");
      indicator.className = tab.is_loading ? "tab-spinner" : "tab-dot";
      indicator.setAttribute("aria-hidden", "true");

      const title = document.createElement("span");
      title.className = "tab-title";
      title.textContent = tab.title || tab.url || "New Tab";

      const closeBtn = document.createElement("button");
      closeBtn.type = "button";
      closeBtn.className = "tab-close-btn";
      closeBtn.title = "Close Tab";
      closeBtn.setAttribute("aria-label", `Close ${title.textContent}`);
      closeBtn.innerHTML =
        '<svg viewBox="0 0 12 12" width="10" height="10" aria-hidden="true"><path d="M3 3l6 6M9 3l-6 6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>';

      item.addEventListener("click", (e) => {
        if (e.target.closest(".tab-close-btn")) return;
        sendCommand("SwitchTab", { tab_id: tab.id });
      });

      item.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          sendCommand("SwitchTab", { tab_id: tab.id });
        }
      });

      closeBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        sendCommand("CloseTab", { tab_id: tab.id });
      });

      item.appendChild(indicator);
      item.appendChild(title);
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
      el.omniboxInput.value = state.current_url || "";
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
  }

  function renderSettings() {
    el.settingAdblockGlobal.checked = Boolean(state.adblock_global_enabled);
    el.settingSearchEngine.value = state.search_engine || "duckduckgo";
    el.settingsAdblockStats.textContent =
      `This tab blocked: ${state.per_tab_blocked_count ?? 0} | Total blocked: ${state.global_blocked_count ?? 0}`;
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

  function renderAll() {
    renderTabs();
    renderToolbar();
    renderSettings();
    if (state.activeDrawer === "bookmarks") {
      renderBookmarks();
    } else if (state.activeDrawer === "history") {
      renderHistory();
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
      settings: { panel: el.panelSettings, btn: el.btnPanelSettings },
    };

    for (const [key, { panel, btn }] of Object.entries(panels)) {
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
      case "ErrorToast":
        showToast(payload.message);
        break;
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
      case "ToggleAdblock":
        if (payload && payload.scope === "global") {
          state.adblock_global_enabled = !state.adblock_global_enabled;
          state.adblock_enabled = state.adblock_global_enabled;
        } else {
          state.adblock_enabled = !state.adblock_enabled;
        }
        renderAll();
        break;
      case "SetSearchEngine":
        if (payload && payload.engine) {
          state.search_engine = payload.engine;
          renderSettings();
        }
        break;
      default:
        break;
    }
  }

  // ===========================
  // DOM Event Bindings
  // ===========================
  function bindEvents() {
    el.btnNewTab.addEventListener("click", () => {
      sendCommand("NewTab", { url: null });
    });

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

    el.btnAdblock.addEventListener("click", () => {
      sendCommand("ToggleAdblock", { scope: "session" });
    });

    el.btnPanelBookmarks.addEventListener("click", () =>
      openDrawer("bookmarks")
    );
    el.btnPanelHistory.addEventListener("click", () => openDrawer("history"));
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

    el.settingAdblockGlobal.addEventListener("change", () => {
      sendCommand("ToggleAdblock", { scope: "global" });
    });

    el.settingSearchEngine.addEventListener("change", () => {
      sendCommand("SetSearchEngine", { engine: el.settingSearchEngine.value });
    });

    el.themeToggle.addEventListener("change", () => {
      applyTheme(el.themeToggle.value);
    });

    // Global keyboard shortcuts
    window.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "l") {
        e.preventDefault();
        el.omniboxInput.focus();
        el.omniboxInput.select();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "t") {
        e.preventDefault();
        sendCommand("NewTab", { url: null });
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "w") {
        e.preventDefault();
        sendCommand("CloseTab", { tab_id: state.active_tab_id });
      } else if (
        ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r") ||
        e.key === "F5"
      ) {
        e.preventDefault();
        sendCommand(state.is_loading ? "Stop" : "Reload");
      } else if (e.key === "Escape") {
        if (state.activeDrawer !== null) {
          e.preventDefault();
          closeDrawer();
        } else if (document.activeElement === el.omniboxInput) {
          el.omniboxInput.value = state.current_url || "";
          el.omniboxInput.blur();
        }
      }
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
