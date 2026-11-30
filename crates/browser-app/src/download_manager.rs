//! Windows WebView2 native Download Manager (`DownloadStarting` & `ICoreWebView2DownloadOperation`).

#[cfg(target_os = "windows")]
use std::cell::RefCell;
#[cfg(target_os = "windows")]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicU64, Ordering};

use downloader_core::{
    DownloadControl, DownloadProgressState, DownloadRequest, YtDlpQuality, download_file_segmented,
    download_hls_playlist, download_with_yt_dlp,
};
use storage::DownloadState;
use tao::{event_loop::EventLoopProxy, window::WindowId};
use torrent_core::TorrentManager;
use wry::WebView;

use crate::tab_manager::UserEvent;

#[cfg(target_os = "windows")]
use webview2_com::{
    BytesReceivedChangedEventHandler, DownloadStartingEventHandler, StateChangedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED, COREWEBVIEW2_DOWNLOAD_STATE,
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, ICoreWebView2DownloadOperation, ICoreWebView2_4,
    },
    take_pwstr,
};
#[cfg(target_os = "windows")]
use windows::core::{Interface, PWSTR};
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

#[cfg(target_os = "windows")]
static NEXT_DOWNLOAD_TOKEN: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "windows")]
thread_local! {
    static ACTIVE_OPERATIONS: RefCell<HashMap<u64, ICoreWebView2DownloadOperation>> =
        RefCell::new(HashMap::new());
}

/// Returns `true` if `path` ends with `.torrent` (case-insensitive).
pub fn is_torrent_file_path(path: &str) -> bool {
    Path::new(path.trim())
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"))
}

/// Ensures a background poller is running while `torrent_manager` has active torrents,
/// sending [`UserEvent::TorrentProgressTick`] every 500ms.
pub fn ensure_torrent_poller(
    torrent_manager: Arc<TorrentManager>,
    proxy: EventLoopProxy<UserEvent>,
    poller_running: Arc<AtomicBool>,
) {
    if poller_running
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }

    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let _ = proxy.send_event(UserEvent::TorrentProgressTick);
            if !torrent_manager.has_active() {
                poller_running.store(false, std::sync::atomic::Ordering::Release);
                // Re-check once after clearing the flag to avoid missing a concurrent start.
                if torrent_manager.has_active()
                    && poller_running
                        .compare_exchange(
                            false,
                            true,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        )
                        .is_ok()
                {
                    continue;
                }
                break;
            }
        }
    });
}

/// Returns the default user Downloads directory (`%USERPROFILE%\Downloads` on Windows).
pub fn default_downloads_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return PathBuf::from(profile).join("Downloads");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join("Downloads");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn map_core_progress_state(state: DownloadProgressState) -> DownloadState {
    match state {
        DownloadProgressState::InProgress => DownloadState::InProgress,
        DownloadProgressState::Paused => DownloadState::Paused,
        DownloadProgressState::Completed => DownloadState::Completed,
        DownloadProgressState::Interrupted => DownloadState::Interrupted,
        DownloadProgressState::Cancelled => DownloadState::Cancelled,
    }
}

/// Spawns a background multi-thread HTTP Range or HLS download via `downloader-core`,
/// streaming progress updates back to the main event loop.
pub fn spawn_multi_thread_download(
    window_id: WindowId,
    download_id: i64,
    request: DownloadRequest,
    is_hls: bool,
    control: Arc<DownloadControl>,
    proxy: EventLoopProxy<UserEvent>,
) {
    std::thread::spawn(move || {
        let proxy_cb = proxy.clone();
        let on_progress = move |update: downloader_core::DownloadProgressUpdate| {
            let _ = proxy_cb.send_event(UserEvent::MultiThreadDownloadProgress {
                window_id,
                download_id,
                received_bytes: update.received_bytes.min(i64::MAX as u64) as i64,
                total_bytes: update
                    .total_bytes
                    .unwrap_or(0)
                    .min(i64::MAX as u64) as i64,
                speed_bytes_per_sec: update.speed_bytes_per_sec,
                active_threads: update.active_threads,
                state: map_core_progress_state(update.state),
                save_path: None,
                error: None,
            });
        };

        let result = if is_hls {
            download_hls_playlist(&request, Arc::clone(&control), on_progress)
        } else {
            download_file_segmented(&request, Arc::clone(&control), on_progress)
        };

        match result {
            Ok(final_path) => {
                let final_size = std::fs::metadata(&final_path)
                    .map(|m| m.len().min(i64::MAX as u64) as i64)
                    .unwrap_or(0);
                let _ = proxy.send_event(UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes: final_size,
                    total_bytes: final_size,
                    speed_bytes_per_sec: 0,
                    active_threads: 0,
                    state: DownloadState::Completed,
                    save_path: Some(final_path.to_string_lossy().to_string()),
                    error: None,
                });
            }
            Err(downloader_core::DownloadError::Cancelled) => {
                let _ = proxy.send_event(UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes: 0,
                    total_bytes: 0,
                    speed_bytes_per_sec: 0,
                    active_threads: 0,
                    state: DownloadState::Cancelled,
                    save_path: None,
                    error: None,
                });
            }
            Err(err) => {
                let _ = proxy.send_event(UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes: 0,
                    total_bytes: 0,
                    speed_bytes_per_sec: 0,
                    active_threads: 0,
                    state: DownloadState::Interrupted,
                    save_path: None,
                    error: Some(err.to_string()),
                });
            }
        }
    });
}

/// Spawns a background `yt-dlp` video/audio download via `downloader-core`, streaming
/// progress updates and completion path back to the main event loop.
pub fn spawn_yt_dlp_download(
    window_id: WindowId,
    download_id: i64,
    url: String,
    dest_dir: PathBuf,
    quality: YtDlpQuality,
    referer: Option<String>,
    control: Arc<DownloadControl>,
    proxy: EventLoopProxy<UserEvent>,
) {
    std::thread::spawn(move || {
        let proxy_cb = proxy.clone();
        let on_progress = move |update: downloader_core::DownloadProgressUpdate| {
            let _ = proxy_cb.send_event(UserEvent::MultiThreadDownloadProgress {
                window_id,
                download_id,
                received_bytes: update.received_bytes.min(i64::MAX as u64) as i64,
                total_bytes: update
                    .total_bytes
                    .unwrap_or(0)
                    .min(i64::MAX as u64) as i64,
                speed_bytes_per_sec: update.speed_bytes_per_sec,
                active_threads: update.active_threads,
                state: map_core_progress_state(update.state),
                save_path: None,
                error: None,
            });
        };

        let result = download_with_yt_dlp(
            &url,
            &dest_dir,
            quality,
            referer.as_deref(),
            &control,
            on_progress,
        );

        match result {
            Ok(final_path) => {
                let final_size = std::fs::metadata(&final_path)
                    .map(|m| m.len().min(i64::MAX as u64) as i64)
                    .unwrap_or(0);
                let _ = proxy.send_event(UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes: final_size,
                    total_bytes: final_size,
                    speed_bytes_per_sec: 0,
                    active_threads: 0,
                    state: DownloadState::Completed,
                    save_path: Some(final_path.to_string_lossy().to_string()),
                    error: None,
                });
            }
            Err(downloader_core::DownloadError::Cancelled) => {
                let _ = proxy.send_event(UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes: 0,
                    total_bytes: 0,
                    speed_bytes_per_sec: 0,
                    active_threads: 0,
                    state: DownloadState::Cancelled,
                    save_path: None,
                    error: None,
                });
            }
            Err(err) => {
                let _ = proxy.send_event(UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes: 0,
                    total_bytes: 0,
                    speed_bytes_per_sec: 0,
                    active_threads: 0,
                    state: DownloadState::Interrupted,
                    save_path: None,
                    error: Some(err.to_string()),
                });
            }
        }
    });
}

/// Derives a display filename from `save_path`, falling back to `url` or `"download"`.
pub fn derive_filename(save_path: &str, url: &str) -> String {
    if let Some(name) = Path::new(save_path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        return name.to_string();
    }

    if let Some(seg) = url
        .split('?')
        .next()
        .and_then(|base| base.rsplit('/').find(|s| !s.is_empty()))
    {
        return seg.to_string();
    }

    "download".to_string()
}

#[cfg(target_os = "windows")]
fn map_download_state(
    state: COREWEBVIEW2_DOWNLOAD_STATE,
    interrupt_reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
) -> DownloadState {
    if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
        DownloadState::Completed
    } else if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
        if interrupt_reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
            DownloadState::Cancelled
        } else {
            DownloadState::Interrupted
        }
    } else if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
        DownloadState::InProgress
    } else {
        DownloadState::Interrupted
    }
}

#[cfg(target_os = "windows")]
fn read_operation_progress(op: &ICoreWebView2DownloadOperation) -> (i64, i64, DownloadState) {
    let mut received: i64 = 0;
    let mut total: i64 = 0;
    let mut raw_state = COREWEBVIEW2_DOWNLOAD_STATE::default();
    let mut interrupt_reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();

    unsafe {
        let _ = op.BytesReceived(&mut received);
        let _ = op.TotalBytesToReceive(&mut total);
        let _ = op.State(&mut raw_state);
        if raw_state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
            let _ = op.InterruptReason(&mut interrupt_reason);
        }
    }

    (
        received.max(0),
        total.max(0),
        map_download_state(raw_state, interrupt_reason),
    )
}

/// Attaches a WebView2 `DownloadStarting` handler to a Content `WebView`.
#[cfg(target_os = "windows")]
pub fn attach_download_handler(
    webview: &WebView,
    window_id: WindowId,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<(), String> {
    let core_webview = webview.webview();
    let core4: ICoreWebView2_4 = core_webview
        .cast()
        .map_err(|e| format!("cast ICoreWebView2_4 failed: {e}"))?;

    unsafe {
        let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            let op = args.DownloadOperation()?;

            let mut uri_pwstr = PWSTR::null();
            op.Uri(&mut uri_pwstr)?;
            let url = take_pwstr(uri_pwstr);

            let mut path_pwstr = PWSTR::null();
            if args.ResultFilePath(&mut path_pwstr).is_err() {
                op.ResultFilePath(&mut path_pwstr)?;
            }
            let save_path = take_pwstr(path_pwstr);
            let filename = derive_filename(&save_path, &url);

            let mut total_bytes: i64 = 0;
            let _ = op.TotalBytesToReceive(&mut total_bytes);
            let total_bytes = total_bytes.max(0);

            let token = NEXT_DOWNLOAD_TOKEN.fetch_add(1, Ordering::Relaxed);
            ACTIVE_OPERATIONS.with(|ops| {
                ops.borrow_mut().insert(token, op.clone());
            });

            let _ = proxy.send_event(UserEvent::DownloadStarted {
                window_id,
                token,
                url,
                filename,
                save_path,
                total_bytes,
            });

            let proxy_bytes = proxy.clone();
            let bytes_handler =
                BytesReceivedChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(op) = sender {
                        let (received_bytes, total_bytes, state) = read_operation_progress(&op);
                        let _ = proxy_bytes.send_event(UserEvent::DownloadUpdated {
                            window_id,
                            token,
                            received_bytes,
                            total_bytes,
                            state,
                        });
                    }
                    Ok(())
                }));
            let mut bytes_token = 0i64;
            let _ = op.add_BytesReceivedChanged(&bytes_handler, &mut bytes_token);

            let proxy_state = proxy.clone();
            let state_handler = StateChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(op) = sender {
                    let (received_bytes, total_bytes, state) = read_operation_progress(&op);
                    if state != DownloadState::InProgress {
                        ACTIVE_OPERATIONS.with(|ops| {
                            ops.borrow_mut().remove(&token);
                        });
                    }
                    let _ = proxy_state.send_event(UserEvent::DownloadUpdated {
                        window_id,
                        token,
                        received_bytes,
                        total_bytes,
                        state,
                    });
                }
                Ok(())
            }));
            let mut state_token = 0i64;
            let _ = op.add_StateChanged(&state_handler, &mut state_token);

            Ok(())
        }));

        let mut reg_token = 0i64;
        core4
            .add_DownloadStarting(&handler, &mut reg_token)
            .map_err(|e| format!("add_DownloadStarting failed: {e}"))?;
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn attach_download_handler(
    _webview: &WebView,
    _window_id: WindowId,
    _proxy: EventLoopProxy<UserEvent>,
) -> Result<(), String> {
    Ok(())
}

/// Cancels an active WebView2 download operation by `token`.
#[cfg(target_os = "windows")]
pub fn cancel_download(token: u64) -> Result<bool, String> {
    let op = ACTIVE_OPERATIONS.with(|ops| ops.borrow_mut().remove(&token));
    if let Some(op) = op {
        unsafe {
            op.Cancel()
                .map_err(|e| format!("ICoreWebView2DownloadOperation::Cancel failed: {e}"))?;
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn cancel_download(_token: u64) -> Result<bool, String> {
    Ok(false)
}

/// Removes a finished download operation reference if still tracked.
#[cfg(target_os = "windows")]
pub fn remove_active_operation(token: u64) {
    ACTIVE_OPERATIONS.with(|ops| {
        ops.borrow_mut().remove(&token);
    });
}

#[cfg(not(target_os = "windows"))]
pub fn remove_active_operation(_token: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_filename_extracts_from_path_or_url() {
        assert_eq!(
            derive_filename(
                "C:\\Users\\Admin\\Downloads\\rustup-init.exe",
                "https://win.rustup.rs/"
            ),
            "rustup-init.exe"
        );
        assert_eq!(
            derive_filename("", "https://example.com/files/archive.tar.gz?dl=1"),
            "archive.tar.gz"
        );
        assert_eq!(derive_filename("", ""), "download");
    }

    #[test]
    fn is_torrent_file_path_matches_case_insensitively() {
        assert!(is_torrent_file_path(r"C:\Users\Demo\Downloads\ubuntu.torrent"));
        assert!(is_torrent_file_path(r"  C:\Downloads\LINUX.TORRENT  "));
        assert!(!is_torrent_file_path(r"C:\Downloads\ubuntu.iso"));
        assert!(!is_torrent_file_path(""));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn map_download_state_maps_webview2_states() {
        assert_eq!(
            map_download_state(
                COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default()
            ),
            DownloadState::InProgress
        );
        assert_eq!(
            map_download_state(
                COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default()
            ),
            DownloadState::Completed
        );
        assert_eq!(
            map_download_state(
                COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED
            ),
            DownloadState::Cancelled
        );
        assert_eq!(
            map_download_state(
                COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default()
            ),
            DownloadState::Interrupted
        );
    }
}
