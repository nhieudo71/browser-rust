use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::hls::{fetch_m3u8_text, parse_m3u8, HlsPlaylist};
use crate::security::{
    filename_from_url, resolve_output_path, resolve_system_curl, sanitize_filename,
    validate_http_url, write_mark_of_the_web,
};
use crate::ytdlp::find_ffmpeg;
use crate::DownloadError;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Minimum file size (1 MiB) before multi-threaded byte-range splitting is enabled.
pub const MIN_MULTITHREAD_BYTES: u64 = 1_048_576;

/// Minimum and maximum allowed parallel download threads.
pub const MIN_THREADS: u8 = 1;
pub const MAX_THREADS: u8 = 16;
pub const DEFAULT_THREADS: u8 = 8;

/// Inclusive byte range `[start, end]` for a single HTTP `Range` chunk.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChunkRange {
    pub index: usize,
    pub start: u64,
    pub end: u64,
}

impl ChunkRange {
    /// Returns the number of bytes covered by this inclusive range.
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start) + 1
    }

    /// Always false for a valid inclusive range.
    pub fn is_empty(&self) -> bool {
        self.end < self.start
    }
}

/// Computes contiguous, non-overlapping inclusive byte ranges covering `0..total_bytes`.
/// - Clamps `threads` to `1..=16`.
/// - Falls back to a single chunk when `total_bytes < 1 MiB` or `threads <= 1`.
/// - Returns an empty vector when `total_bytes == 0`.
pub fn compute_chunk_ranges(total_bytes: u64, threads: u8) -> Vec<ChunkRange> {
    if total_bytes == 0 {
        return Vec::new();
    }

    let clamped = threads.clamp(MIN_THREADS, MAX_THREADS) as u64;
    if total_bytes < MIN_MULTITHREAD_BYTES || clamped <= 1 {
        return vec![ChunkRange {
            index: 0,
            start: 0,
            end: total_bytes - 1,
        }];
    }

    let count = clamped.min(total_bytes);
    let base_size = total_bytes / count;
    let remainder = total_bytes % count;

    let mut ranges = Vec::with_capacity(count as usize);
    let mut cursor = 0u64;

    for idx in 0..count {
        let size = base_size + u64::from(idx < remainder);
        let end = cursor + size - 1;
        ranges.push(ChunkRange {
            index: idx as usize,
            start: cursor,
            end,
        });
        cursor = end + 1;
    }

    ranges
}

/// Cooperative pause/cancel control shared between caller and download worker pool.
#[derive(Debug, Default)]
pub struct DownloadControl {
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
}

impl DownloadControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Lifecycle state reported in [`DownloadProgressUpdate`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadProgressState {
    InProgress,
    Paused,
    Completed,
    Interrupted,
    Cancelled,
}

/// Real-time progress snapshot emitted during a segmented or HLS download.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadProgressUpdate {
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bytes_per_sec: u64,
    pub active_threads: u8,
    pub state: DownloadProgressState,
}

/// Metadata obtained from probing a remote HTTP(S) URL.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbeInfo {
    pub content_length: Option<u64>,
    pub accept_ranges: bool,
    pub content_type: Option<String>,
    pub filename: Option<String>,
}

/// Parameters for a segmented HTTP or HLS download request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRequest {
    pub url: String,
    pub dest_dir: PathBuf,
    pub filename: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub threads: u8,
    pub audio_url: Option<String>,
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, dest_dir: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dest_dir: dest_dir.into(),
            filename: None,
            referer: None,
            user_agent: None,
            threads: DEFAULT_THREADS,
            audio_url: None,
        }
    }
}

/// Probes `url` via `curl.exe -sSI` (with strict `http`/`https` protocol limits)
/// to determine `Content-Length`, `Accept-Ranges: bytes`, `Content-Type`, and
/// `Content-Disposition` filename.
pub fn probe_url(url: &str, referer: Option<&str>) -> Result<ProbeInfo, DownloadError> {
    probe_url_with_headers(url, referer, None)
}

/// Probes `url` via `curl.exe -sSI` with optional `Referer` and `User-Agent`.
pub fn probe_url_with_headers(
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
) -> Result<ProbeInfo, DownloadError> {
    let validated = validate_http_url(url)?;

    let mut cmd = Command::new(resolve_system_curl());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args([
        "-q",
        "-g",
        "-sSI",
        "--proto",
        "=https,http",
        "--proto-redir",
        "=https,http",
        "--max-redirs",
        "5",
        "--max-time",
        "15",
    ]);

    if let Some(ref_val) = clean_header_value(referer) {
        cmd.args(["-e", ref_val]);
    }
    if let Some(ua) = clean_header_value(user_agent) {
        cmd.args(["-A", ua]);
    }

    cmd.arg("--").arg(validated.as_str());

    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(DownloadError::ProcessFailed {
            program: "curl.exe",
            code: output.status.code(),
            stderr,
        });
    }

    let raw_headers = String::from_utf8_lossy(&output.stdout);
    Ok(parse_probe_headers(&raw_headers))
}

/// Parses raw HTTP response headers (potentially containing multiple redirect
/// blocks from `curl.exe -I`) and extracts metadata from the final response block.
pub fn parse_probe_headers(raw_headers: &str) -> ProbeInfo {
    let mut info = ProbeInfo::default();

    // Split into blocks separated by blank lines; take the last HTTP response block.
    let mut current = ProbeInfo::default();
    let mut saw_status = false;

    for line in raw_headers.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if saw_status {
                info = current;
                current = ProbeInfo::default();
                saw_status = false;
            }
            continue;
        }

        if trimmed.to_ascii_uppercase().starts_with("HTTP/") {
            current = ProbeInfo::default();
            saw_status = true;
            continue;
        }

        if let Some((name, value)) = trimmed.split_once(':') {
            let name_lower = name.trim().to_ascii_lowercase();
            let val = value.trim();
            match name_lower.as_str() {
                "content-length" => {
                    if let Ok(len) = val.parse::<u64>() {
                        current.content_length = Some(len);
                    }
                }
                "accept-ranges" => {
                    if val.to_ascii_lowercase().contains("bytes") {
                        current.accept_ranges = true;
                    }
                }
                "content-type" => {
                    if !val.is_empty() {
                        current.content_type = Some(val.to_string());
                    }
                }
                "content-disposition" => {
                    if let Some(fname) = extract_content_disposition_filename(val) {
                        current.filename = Some(sanitize_filename(&fname));
                    }
                }
                _ => {}
            }
        }
    }

    if saw_status {
        info = current;
    }

    info
}

fn extract_content_disposition_filename(header_val: &str) -> Option<String> {
    for part in header_val.split(';') {
        let trimmed = part.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("filename*=") {
            // Format: UTF-8''encoded_name
            let orig_val = &trimmed[trimmed.len() - rest.len()..];
            let candidate = orig_val
                .split("''")
                .nth(1)
                .unwrap_or(orig_val)
                .trim_matches('"')
                .trim();
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        } else if let Some(rest) = lower.strip_prefix("filename=") {
            let orig_val = &trimmed[trimmed.len() - rest.len()..];
            let candidate = orig_val.trim_matches('"').trim();
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

/// Checks (and caches) whether `ffmpeg` is available via absolute/trusted path lookup.
pub fn is_ffmpeg_available() -> bool {
    static FFMPEG_AVAILABLE: OnceLock<bool> = OnceLock::new();
    *FFMPEG_AVAILABLE.get_or_init(|| {
        let Some(ffmpeg_bin) = find_ffmpeg() else {
            return false;
        };
        let mut cmd = Command::new(ffmpeg_bin);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// Downloads an HTTP(S) file using N parallel byte-range chunks when supported
/// (`Accept-Ranges: bytes` and `Content-Length >= 1 MiB`), or falls back to a
/// single stream otherwise. Assembles into `dest_dir` atomically and cleans up
/// temporary files on completion, error, or cancellation.
pub fn download_file_segmented<F>(
    req: &DownloadRequest,
    control: Arc<DownloadControl>,
    mut on_progress: F,
) -> Result<PathBuf, DownloadError>
where
    F: FnMut(DownloadProgressUpdate),
{
    let validated = validate_http_url(&req.url)?;
    if control.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }

    fs::create_dir_all(&req.dest_dir)?;

    // Probe remote server; if HEAD is rejected (e.g. 405), fall back to single-stream.
    let probe = probe_url_with_headers(
        validated.as_str(),
        req.referer.as_deref(),
        req.user_agent.as_deref(),
    )
    .unwrap_or_default();

    let chosen_name = req
        .filename
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(sanitize_filename)
        .or_else(|| probe.filename.clone())
        .unwrap_or_else(|| filename_from_url(&validated));

    let final_path = resolve_output_path(&req.dest_dir, &chosen_name)?;
    let temp_dir = TempDirGuard::create_in(&req.dest_dir, "seg")?;

    let threads = req.threads.clamp(MIN_THREADS, MAX_THREADS);
    let total_bytes = probe.content_length;

    let use_segmented = probe.accept_ranges
        && total_bytes.is_some_and(|len| len >= MIN_MULTITHREAD_BYTES)
        && threads > 1;

    if use_segmented {
        let total = total_bytes.unwrap();
        let chunks = compute_chunk_ranges(total, threads);
        let chunk_paths: Vec<PathBuf> = chunks
            .iter()
            .map(|c| temp_dir.path().join(format!("chunk_{:02}.part", c.index)))
            .collect();

        let active_threads = Arc::new(AtomicU8::new(0));
        let first_error: Arc<Mutex<Option<DownloadError>>> = Arc::new(Mutex::new(None));
        let done_count = Arc::new(AtomicUsize::new(0));
        let total_chunks = chunks.len();

        let mut handles = Vec::with_capacity(total_chunks);
        for (chunk, chunk_path) in chunks.into_iter().zip(chunk_paths.iter().cloned()) {
            let url_str = validated.to_string();
            let referer = req.referer.clone();
            let user_agent = req.user_agent.clone();
            let ctrl = Arc::clone(&control);
            let active = Arc::clone(&active_threads);
            let err_slot = Arc::clone(&first_error);
            let done = Arc::clone(&done_count);

            handles.push(thread::spawn(move || {
                let res = download_single_chunk(
                    &url_str,
                    referer.as_deref(),
                    user_agent.as_deref(),
                    Some(chunk),
                    &chunk_path,
                    &ctrl,
                    &active,
                );
                if let Err(e) = res {
                    let mut guard = err_slot.lock().unwrap_or_else(|p| p.into_inner());
                    if guard.is_none() {
                        *guard = Some(e);
                    }
                }
                done.fetch_add(1, Ordering::SeqCst);
            }));
        }

        // Monitor chunk temp file sizes and emit real-time progress.
        let started = Instant::now();
        let mut last_bytes = 0u64;
        let mut last_tick = started;

        while done_count.load(Ordering::SeqCst) < total_chunks {
            let received: u64 = chunk_paths
                .iter()
                .map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum();
            let now = Instant::now();
            let dt = now.duration_since(last_tick).as_secs_f64().max(0.001);
            let speed = ((received.saturating_sub(last_bytes)) as f64 / dt) as u64;
            last_bytes = received;
            last_tick = now;

            let state = if control.is_cancelled() {
                DownloadProgressState::Cancelled
            } else if control.is_paused() {
                DownloadProgressState::Paused
            } else {
                DownloadProgressState::InProgress
            };

            on_progress(DownloadProgressUpdate {
                received_bytes: received.min(total),
                total_bytes: Some(total),
                speed_bytes_per_sec: speed,
                active_threads: active_threads.load(Ordering::Relaxed),
                state,
            });

            thread::sleep(Duration::from_millis(120));
        }

        for handle in handles {
            let _ = handle.join();
        }

        if control.is_cancelled() {
            on_progress(DownloadProgressUpdate {
                received_bytes: last_bytes,
                total_bytes: Some(total),
                speed_bytes_per_sec: 0,
                active_threads: 0,
                state: DownloadProgressState::Cancelled,
            });
            return Err(DownloadError::Cancelled);
        }

        if let Some(err) = first_error.lock().unwrap_or_else(|p| p.into_inner()).take() {
            on_progress(DownloadProgressUpdate {
                received_bytes: last_bytes,
                total_bytes: Some(total),
                speed_bytes_per_sec: 0,
                active_threads: 0,
                state: DownloadProgressState::Interrupted,
            });
            return Err(err);
        }

        // Assemble chunks deterministically into staging file, then rename atomically.
        let assembled_path = temp_dir.path().join("assembled.part");
        concatenate_files(&chunk_paths, &assembled_path)?;
        move_file_atomic(&assembled_path, &final_path)?;
        write_mark_of_the_web(&final_path);

        on_progress(DownloadProgressUpdate {
            received_bytes: total,
            total_bytes: Some(total),
            speed_bytes_per_sec: 0,
            active_threads: 0,
            state: DownloadProgressState::Completed,
        });

        Ok(final_path)
    } else {
        // Single-stream fallback.
        let single_path = temp_dir.path().join("single.part");
        let active_threads = Arc::new(AtomicU8::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let err_slot: Arc<Mutex<Option<DownloadError>>> = Arc::new(Mutex::new(None));

        let url_str = validated.to_string();
        let referer = req.referer.clone();
        let user_agent = req.user_agent.clone();
        let ctrl = Arc::clone(&control);
        let active = Arc::clone(&active_threads);
        let done_flag = Arc::clone(&done);
        let err_ref = Arc::clone(&err_slot);
        let single_clone = single_path.clone();

        let handle = thread::spawn(move || {
            let res = download_single_chunk(
                &url_str,
                referer.as_deref(),
                user_agent.as_deref(),
                None,
                &single_clone,
                &ctrl,
                &active,
            );
            if let Err(e) = res {
                let mut guard = err_ref.lock().unwrap_or_else(|p| p.into_inner());
                *guard = Some(e);
            }
            done_flag.store(true, Ordering::SeqCst);
        });

        let mut last_bytes = 0u64;
        let mut last_tick = Instant::now();

        while !done.load(Ordering::SeqCst) {
            let received = fs::metadata(&single_path).map(|m| m.len()).unwrap_or(0);
            let now = Instant::now();
            let dt = now.duration_since(last_tick).as_secs_f64().max(0.001);
            let speed = ((received.saturating_sub(last_bytes)) as f64 / dt) as u64;
            last_bytes = received;
            last_tick = now;

            let state = if control.is_cancelled() {
                DownloadProgressState::Cancelled
            } else if control.is_paused() {
                DownloadProgressState::Paused
            } else {
                DownloadProgressState::InProgress
            };

            on_progress(DownloadProgressUpdate {
                received_bytes: received,
                total_bytes,
                speed_bytes_per_sec: speed,
                active_threads: active_threads.load(Ordering::Relaxed),
                state,
            });

            thread::sleep(Duration::from_millis(120));
        }

        let _ = handle.join();

        if control.is_cancelled() {
            on_progress(DownloadProgressUpdate {
                received_bytes: last_bytes,
                total_bytes,
                speed_bytes_per_sec: 0,
                active_threads: 0,
                state: DownloadProgressState::Cancelled,
            });
            return Err(DownloadError::Cancelled);
        }

        if let Some(err) = err_slot.lock().unwrap_or_else(|p| p.into_inner()).take() {
            on_progress(DownloadProgressUpdate {
                received_bytes: last_bytes,
                total_bytes,
                speed_bytes_per_sec: 0,
                active_threads: 0,
                state: DownloadProgressState::Interrupted,
            });
            return Err(err);
        }

        let final_size = fs::metadata(&single_path).map(|m| m.len()).unwrap_or(0);
        move_file_atomic(&single_path, &final_path)?;
        write_mark_of_the_web(&final_path);

        on_progress(DownloadProgressUpdate {
            received_bytes: final_size,
            total_bytes: total_bytes.or(Some(final_size)),
            speed_bytes_per_sec: 0,
            active_threads: 0,
            state: DownloadProgressState::Completed,
        });

        Ok(final_path)
    }
}

/// Fetches an HLS `.m3u8` playlist, resolves the highest-quality variant if it is
/// a Master Playlist, downloads all segments concurrently with a worker pool,
/// concatenates them in order, and losslessly remuxes to `.mp4` with `ffmpeg` if
/// available on `PATH` (gracefully keeping `.ts` if `ffmpeg` is absent).
pub fn download_hls_playlist<F>(
    req: &DownloadRequest,
    control: Arc<DownloadControl>,
    mut on_progress: F,
) -> Result<PathBuf, DownloadError>
where
    F: FnMut(DownloadProgressUpdate),
{
    let validated = validate_http_url(&req.url)?;
    if control.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }

    fs::create_dir_all(&req.dest_dir)?;

    let playlist_text = fetch_m3u8_text(
        validated.as_str(),
        req.referer.as_deref(),
        req.user_agent.as_deref(),
    )?;

    let segments = match parse_m3u8(&playlist_text, validated.as_str())? {
        HlsPlaylist::Media(segs) => segs,
        HlsPlaylist::Master(variants) => {
            let best = variants.first().ok_or_else(|| {
                DownloadError::InvalidPlaylist("Master playlist has no variants".to_string())
            })?;
            let media_text = fetch_m3u8_text(
                &best.url,
                req.referer.as_deref(),
                req.user_agent.as_deref(),
            )?;
            match parse_m3u8(&media_text, &best.url)? {
                HlsPlaylist::Media(segs) => segs,
                HlsPlaylist::Master(_) => {
                    return Err(DownloadError::InvalidPlaylist(
                        "Nested Master playlists are not supported".to_string(),
                    ));
                }
            }
        }
    };

    let temp_dir = TempDirGuard::create_in(&req.dest_dir, "hls")?;
    let total_segments = segments.len();
    let threads = (req.threads.clamp(MIN_THREADS, MAX_THREADS) as usize).min(total_segments.max(1));

    let seg_paths: Vec<PathBuf> = (0..total_segments)
        .map(|i| temp_dir.path().join(format!("seg_{i:06}.ts")))
        .collect();

    let segments_arc = Arc::new(segments);
    let seg_paths_arc = Arc::new(seg_paths.clone());
    let next_index = Arc::new(AtomicUsize::new(0));
    let completed_segments = Arc::new(AtomicUsize::new(0));
    let received_bytes_atomic = Arc::new(AtomicU64::new(0));
    let active_threads = Arc::new(AtomicU8::new(0));
    let first_error: Arc<Mutex<Option<DownloadError>>> = Arc::new(Mutex::new(None));

    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let segs = Arc::clone(&segments_arc);
        let paths = Arc::clone(&seg_paths_arc);
        let cursor = Arc::clone(&next_index);
        let completed = Arc::clone(&completed_segments);
        let rx_bytes = Arc::clone(&received_bytes_atomic);
        let active = Arc::clone(&active_threads);
        let err_slot = Arc::clone(&first_error);
        let ctrl = Arc::clone(&control);
        let referer = req.referer.clone();
        let user_agent = req.user_agent.clone();

        handles.push(thread::spawn(move || {
            loop {
                if ctrl.is_cancelled() {
                    break;
                }
                while ctrl.is_paused() && !ctrl.is_cancelled() {
                    thread::sleep(Duration::from_millis(80));
                }
                if ctrl.is_cancelled() {
                    break;
                }
                if err_slot.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                    break;
                }

                let idx = cursor.fetch_add(1, Ordering::SeqCst);
                if idx >= segs.len() {
                    break;
                }

                let res = download_single_chunk(
                    &segs[idx],
                    referer.as_deref(),
                    user_agent.as_deref(),
                    None,
                    &paths[idx],
                    &ctrl,
                    &active,
                );

                match res {
                    Ok(bytes) => {
                        rx_bytes.fetch_add(bytes, Ordering::Relaxed);
                        completed.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) => {
                        let mut guard = err_slot.lock().unwrap_or_else(|p| p.into_inner());
                        if guard.is_none() {
                            *guard = Some(e);
                        }
                        break;
                    }
                }
            }
        }));
    }

    let mut last_bytes = 0u64;
    let mut last_tick = Instant::now();

    while completed_segments.load(Ordering::SeqCst) < total_segments {
        if control.is_cancelled() {
            break;
        }
        if first_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
        {
            break;
        }

        let rx = received_bytes_atomic.load(Ordering::Relaxed);
        let done_segs = completed_segments.load(Ordering::SeqCst);
        let estimated_total = if done_segs > 0 {
            Some((rx as u128 * total_segments as u128 / done_segs as u128) as u64)
        } else {
            None
        };

        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f64().max(0.001);
        let speed = ((rx.saturating_sub(last_bytes)) as f64 / dt) as u64;
        last_bytes = rx;
        last_tick = now;

        let state = if control.is_paused() {
            DownloadProgressState::Paused
        } else {
            DownloadProgressState::InProgress
        };

        on_progress(DownloadProgressUpdate {
            received_bytes: rx,
            total_bytes: estimated_total,
            speed_bytes_per_sec: speed,
            active_threads: active_threads.load(Ordering::Relaxed),
            state,
        });

        thread::sleep(Duration::from_millis(120));
    }

    for handle in handles {
        let _ = handle.join();
    }

    if control.is_cancelled() {
        on_progress(DownloadProgressUpdate {
            received_bytes: received_bytes_atomic.load(Ordering::Relaxed),
            total_bytes: None,
            speed_bytes_per_sec: 0,
            active_threads: 0,
            state: DownloadProgressState::Cancelled,
        });
        return Err(DownloadError::Cancelled);
    }

    if let Some(err) = first_error.lock().unwrap_or_else(|p| p.into_inner()).take() {
        on_progress(DownloadProgressUpdate {
            received_bytes: received_bytes_atomic.load(Ordering::Relaxed),
            total_bytes: None,
            speed_bytes_per_sec: 0,
            active_threads: 0,
            state: DownloadProgressState::Interrupted,
        });
        return Err(err);
    }

    // Concatenate segments in order.
    let combined_ts = temp_dir.path().join("combined.ts");
    concatenate_files(&seg_paths, &combined_ts)?;

    let base_name = req
        .filename
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(sanitize_filename)
        .unwrap_or_else(|| {
            let raw = filename_from_url(&validated);
            strip_extension(&raw, ".m3u8")
        });

    let final_path = if is_ffmpeg_available() && !looks_like_text_playlist(&combined_ts) {
        let mp4_name = ensure_extension(&base_name, "mp4");
        let candidate_mp4 = resolve_output_path(&req.dest_dir, &mp4_name)?;
        match remux_to_mp4(&combined_ts, &candidate_mp4) {
            Ok(path) => path,
            Err(_) => {
                // Fallback gracefully to .ts if ffmpeg remuxing fails on unusual streams.
                let ts_name = ensure_extension(&base_name, "ts");
                let candidate_ts = resolve_output_path(&req.dest_dir, &ts_name)?;
                move_file_atomic(&combined_ts, &candidate_ts)?;
                candidate_ts
            }
        }
    } else {
        let ts_name = ensure_extension(&base_name, "ts");
        let candidate_ts = resolve_output_path(&req.dest_dir, &ts_name)?;
        move_file_atomic(&combined_ts, &candidate_ts)?;
        candidate_ts
    };

    write_mark_of_the_web(&final_path);
    let final_size = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
    on_progress(DownloadProgressUpdate {
        received_bytes: final_size,
        total_bytes: Some(final_size),
        speed_bytes_per_sec: 0,
        active_threads: 0,
        state: DownloadProgressState::Completed,
    });

    Ok(final_path)
}

fn looks_like_text_playlist(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 64];
    let n = file.read(&mut header).unwrap_or(0);
    let prefix = String::from_utf8_lossy(&header[..n])
        .trim_start()
        .to_ascii_lowercase();
    prefix.starts_with("#extm3u")
        || prefix.starts_with("ffconcat")
        || prefix.starts_with("<?xml")
        || prefix.starts_with("<html")
        || prefix.starts_with("<!doctype")
}

/// Losslessly muxes a separate video file and audio file into `out_path` using
/// `ffmpeg -nostdin -protocol_whitelist file -y -i <video> -i <audio> -c copy -movflags +faststart <out>`.
pub fn mux_video_and_audio(
    video_path: &Path,
    audio_path: &Path,
    out_path: &Path,
) -> Result<PathBuf, DownloadError> {
    let ffmpeg_bin = find_ffmpeg().ok_or(DownloadError::FfmpegUnavailable)?;

    let safe_video = safe_ffmpeg_path(video_path)?;
    let safe_audio = safe_ffmpeg_path(audio_path)?;
    let safe_out = safe_ffmpeg_output_path(out_path);

    let mut cmd = Command::new(ffmpeg_bin);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .args(["-nostdin", "-protocol_whitelist", "file", "-y", "-i"])
        .arg(&safe_video)
        .arg("-i")
        .arg(&safe_audio)
        .args(["-c", "copy", "-movflags", "+faststart"])
        .arg(&safe_out)
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(DownloadError::ProcessFailed {
            program: "ffmpeg",
            code: output.status.code(),
            stderr,
        });
    }

    write_mark_of_the_web(out_path);
    Ok(out_path.to_path_buf())
}

fn remux_to_mp4(input_ts: &Path, output_mp4: &Path) -> Result<PathBuf, DownloadError> {
    let ffmpeg_bin = find_ffmpeg().ok_or(DownloadError::FfmpegUnavailable)?;
    let safe_in = safe_ffmpeg_path(input_ts)?;
    let safe_out = safe_ffmpeg_output_path(output_mp4);

    let mut cmd = Command::new(ffmpeg_bin);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .args(["-nostdin", "-protocol_whitelist", "file", "-y", "-i"])
        .arg(&safe_in)
        .args(["-c", "copy", "-movflags", "+faststart"])
        .arg(&safe_out)
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(DownloadError::ProcessFailed {
            program: "ffmpeg",
            code: output.status.code(),
            stderr,
        });
    }

    Ok(output_mp4.to_path_buf())
}

fn safe_ffmpeg_path(path: &Path) -> Result<PathBuf, DownloadError> {
    if path.exists() {
        Ok(fs::canonicalize(path)?)
    } else {
        Ok(safe_ffmpeg_output_path(path))
    }
}

fn safe_ffmpeg_output_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(".").join(path)
    }
}

fn download_single_chunk(
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
    range: Option<ChunkRange>,
    dest_path: &Path,
    control: &DownloadControl,
    active_threads: &AtomicU8,
) -> Result<u64, DownloadError> {
    let validated = validate_http_url(url)?;

    while control.is_paused() && !control.is_cancelled() {
        thread::sleep(Duration::from_millis(80));
    }
    if control.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }

    let mut cmd = Command::new(resolve_system_curl());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args([
        "-q",
        "-g",
        "-fsSL",
        "--proto",
        "=https,http",
        "--proto-redir",
        "=https,http",
        "--max-redirs",
        "5",
    ]);

    if let Some(r) = range {
        cmd.args(["-r", &format!("{}-{}", r.start, r.end)]);
    }
    if let Some(ref_val) = clean_header_value(referer) {
        cmd.args(["-e", ref_val]);
    }
    if let Some(ua) = clean_header_value(user_agent) {
        cmd.args(["-A", ua]);
    }

    cmd.arg("-o").arg(dest_path);
    cmd.arg("--").arg(validated.as_str());
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());

    active_threads.fetch_add(1, Ordering::Relaxed);
    let result = run_cancellable_child(cmd.spawn()?, control);
    active_threads.fetch_sub(1, Ordering::Relaxed);

    result?;

    let bytes = fs::metadata(dest_path).map(|m| m.len()).unwrap_or(0);
    Ok(bytes)
}

fn run_cancellable_child(
    mut child: Child,
    control: &DownloadControl,
) -> Result<(), DownloadError> {
    loop {
        if control.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DownloadError::Cancelled);
        }

        match child.try_wait()? {
            Some(status) => {
                if status.success() {
                    return Ok(());
                }
                let mut stderr_buf = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut stderr_buf);
                }
                return Err(DownloadError::ProcessFailed {
                    program: "curl.exe",
                    code: status.code(),
                    stderr: stderr_buf.trim().to_string(),
                });
            }
            None => {
                thread::sleep(Duration::from_millis(40));
            }
        }
    }
}

fn concatenate_files(parts: &[PathBuf], dest: &Path) -> io::Result<()> {
    let mut out = File::create(dest)?;
    let mut buf = vec![0u8; 64 * 1024];

    for part in parts {
        let mut src = File::open(part)?;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
        }
    }

    out.flush()?;
    Ok(())
}

fn move_file_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(src, dst)?;
            let _ = fs::remove_file(src);
            Ok(())
        }
    }
}

fn clean_header_value(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()))
}

fn strip_extension(name: &str, ext: &str) -> String {
    if name.to_ascii_lowercase().ends_with(ext) && name.len() > ext.len() {
        name[..name.len() - ext.len()].to_string()
    } else {
        name.to_string()
    }
}

fn ensure_extension(base: &str, ext: &str) -> String {
    let lower_ext = format!(".{}", ext.to_ascii_lowercase());
    let cleaned = if let Some(dot) = base.rfind('.') {
        let existing = &base[dot..];
        if existing.eq_ignore_ascii_case(".m3u8")
            || existing.eq_ignore_ascii_case(".ts")
            || existing.eq_ignore_ascii_case(".mp4")
        {
            &base[..dot]
        } else {
            base
        }
    } else {
        base
    };
    format!("{cleaned}{lower_ext}")
}

/// RAII temporary directory inside `dest_dir` that always removes itself and any
/// partial chunk/segment files on drop (completion, error, or cancellation).
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create_in(parent: &Path, prefix: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".br_dl_{prefix}_{pid}_{nanos}_{seq}"));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
