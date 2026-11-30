//! `yt-dlp` integration for probing and downloading videos from websites (YouTube,
//! TikTok, Facebook, Vimeo, Bilibili, HLS/DASH streams, etc.).
//!
//! Spawns `yt-dlp.exe` directly without a shell (`cmd.exe`), using `--` before
//! validated `http:` / `https:` URLs and `CREATE_NO_WINDOW` on Windows.

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

use serde::{Deserialize, Serialize};

use crate::engine::{DownloadControl, DownloadProgressState, DownloadProgressUpdate};
use crate::security::{validate_http_url, write_mark_of_the_web};
use crate::DownloadError;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_PROBE_STDIO_BYTES: u64 = 4 * 1024 * 1024;
const PROGRESS_PREFIX: &str = "BRPROG:";
const FILE_PREFIX: &str = "BRFILE:";

/// Requested output quality preset for a `yt-dlp` download.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum YtDlpQuality {
    #[default]
    Best,
    P1080,
    P720,
    P480,
    AudioMp3,
}

impl YtDlpQuality {
    /// Parses a user-supplied quality key case-insensitively, defaulting to `Best`.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1080" | "1080p" | "p1080" => Self::P1080,
            "720" | "720p" | "p720" => Self::P720,
            "480" | "480p" | "p480" => Self::P480,
            "audio" | "mp3" | "audio_mp3" => Self::AudioMp3,
            _ => Self::Best,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::P1080 => "p1080",
            Self::P720 => "p720",
            Self::P480 => "p480",
            Self::AudioMp3 => "audio_mp3",
        }
    }
}

/// Summary of an individual format returned by `yt-dlp --dump-single-json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct YtDlpFormatInfo {
    pub format_id: String,
    pub ext: String,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub filesize_approx: Option<u64>,
    pub format_note: Option<String>,
}

/// Metadata extracted from `yt-dlp --dump-single-json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct YtDlpProbeResult {
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration_secs: Option<u64>,
    pub thumbnail: Option<String>,
    pub formats: Vec<YtDlpFormatInfo>,
    pub extractor: Option<String>,
}

fn apply_no_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cmd;
    }
}

fn clean_header_value(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\r') && !s.contains('\n') && !s.contains('\0'))
}

fn binary_names(stem: &str) -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        match stem {
            "yt-dlp" => &["yt-dlp.exe"],
            "ffmpeg" => &["ffmpeg.exe"],
            _ => &[],
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        match stem {
            "yt-dlp" => &["yt-dlp"],
            "ffmpeg" => &["ffmpeg"],
            _ => &[],
        }
    }
}

fn find_in_dir(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    for name in names {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Locates `yt-dlp.exe` (next to app executable, `%LOCALAPPDATA%\BrowserRust\bin`, `PATH`, or common Python/WinGet locations).
pub fn find_yt_dlp() -> Option<PathBuf> {
    let names = binary_names("yt-dlp");

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
        && let Some(found) = find_in_dir(exe_dir, names)
    {
        return Some(found);
    }

    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let app_bin = local_app_data.join("BrowserRust").join("bin");
        if let Some(found) = find_in_dir(&app_bin, names) {
            return Some(found);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if !dir.is_absolute() {
                continue;
            }
            if let Some(found) = find_in_dir(&dir, names) {
                return Some(found);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA").map(PathBuf::from) {
            let py_root = app_data.join("Python");
            if let Ok(entries) = fs::read_dir(&py_root) {
                for entry in entries.flatten() {
                    let scripts = entry.path().join("Scripts");
                    if let Some(found) = find_in_dir(&scripts, names) {
                        return Some(found);
                    }
                }
            }
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let winget_links = local_app_data.join("Microsoft").join("WinGet").join("Links");
            if let Some(found) = find_in_dir(&winget_links, names) {
                return Some(found);
            }
        }
    }

    None
}

/// Locates `ffmpeg.exe` (next to app executable, `%LOCALAPPDATA%\BrowserRust\bin`, `PATH`, or WinGet links/packages).
pub fn find_ffmpeg() -> Option<PathBuf> {
    let names = binary_names("ffmpeg");

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
        && let Some(found) = find_in_dir(exe_dir, names)
    {
        return Some(found);
    }

    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let app_bin = local_app_data.join("BrowserRust").join("bin");
        if let Some(found) = find_in_dir(&app_bin, names) {
            return Some(found);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if !dir.is_absolute() {
                continue;
            }
            if let Some(found) = find_in_dir(&dir, names) {
                return Some(found);
            }
        }
    }

    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let winget_links = local_app_data.join("Microsoft").join("WinGet").join("Links");
        if let Some(found) = find_in_dir(&winget_links, names) {
            return Some(found);
        }
        let pkgs = local_app_data
            .join("Microsoft")
            .join("WinGet")
            .join("Packages");
        if let Ok(pkg_entries) = fs::read_dir(&pkgs) {
            for pkg in pkg_entries.flatten() {
                let pkg_name = pkg.file_name().to_string_lossy().to_ascii_lowercase();
                if !pkg_name.contains("ffmpeg") {
                    continue;
                }
                if let Ok(sub_entries) = fs::read_dir(pkg.path()) {
                    for sub in sub_entries.flatten() {
                        let bin = sub.path().join("bin");
                        if let Some(found) = find_in_dir(&bin, names) {
                            return Some(found);
                        }
                    }
                }
            }
        }
    }

    None
}

/// Returns the `yt-dlp -f` format selector for `quality`, adapting cleanly when `ffmpeg` is absent.
pub fn format_selector_for_quality(quality: YtDlpQuality, has_ffmpeg: bool) -> &'static str {
    if has_ffmpeg {
        match quality {
            YtDlpQuality::Best => "bestvideo+bestaudio/best",
            YtDlpQuality::P1080 => "bestvideo[height<=1080]+bestaudio/best[height<=1080]/best",
            YtDlpQuality::P720 => "bestvideo[height<=720]+bestaudio/best[height<=720]/best",
            YtDlpQuality::P480 => "bestvideo[height<=480]+bestaudio/best[height<=480]/best",
            YtDlpQuality::AudioMp3 => "bestaudio/best",
        }
    } else {
        match quality {
            YtDlpQuality::Best => "best",
            YtDlpQuality::P1080 => "best[height<=1080]/best",
            YtDlpQuality::P720 => "best[height<=720]/best",
            YtDlpQuality::P480 => "best[height<=480]/best",
            YtDlpQuality::AudioMp3 => "bestaudio/best",
        }
    }
}

fn json_u64(val: Option<&serde_json::Value>) -> Option<u64> {
    let val = val?;
    if let Some(u) = val.as_u64() {
        return Some(u);
    }
    val.as_f64()
        .filter(|f| f.is_finite() && *f >= 0.0)
        .map(|f| f.round() as u64)
}

fn json_u32(val: Option<&serde_json::Value>) -> Option<u32> {
    json_u64(val).and_then(|u| u32::try_from(u).ok())
}

fn json_non_empty_str(val: Option<&serde_json::Value>) -> Option<String> {
    val.and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "none")
        .map(ToOwned::to_owned)
}

/// Parses `yt-dlp --dump-single-json` output into a structured [`YtDlpProbeResult`].
pub fn parse_yt_dlp_json(raw_json: &str, original_url: &str) -> Result<YtDlpProbeResult, DownloadError> {
    let root: serde_json::Value = serde_json::from_str(raw_json).map_err(|e| {
        DownloadError::InvalidPlaylist(format!("Invalid yt-dlp JSON metadata: {e}"))
    })?;

    // If `--dump-single-json` returned a single-video wrapper playlist, inspect first valid entry if needed.
    let target = if root.get("formats").is_none()
        && let Some(first_entry) = root
            .get("entries")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.iter().find(|item| !item.is_null()))
    {
        first_entry
    } else {
        &root
    };

    let title = json_non_empty_str(target.get("title"))
        .or_else(|| json_non_empty_str(root.get("title")))
        .unwrap_or_else(|| "Video".to_string());
    let uploader = json_non_empty_str(target.get("uploader"))
        .or_else(|| json_non_empty_str(target.get("channel")));
    let duration_secs = json_u64(target.get("duration"));
    let thumbnail = json_non_empty_str(target.get("thumbnail"));
    let extractor = json_non_empty_str(target.get("extractor_key"))
        .or_else(|| json_non_empty_str(target.get("extractor")));

    let mut formats = Vec::new();
    if let Some(arr) = target.get("formats").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(format_id) = json_non_empty_str(item.get("format_id")) else {
                continue;
            };
            let ext = json_non_empty_str(item.get("ext")).unwrap_or_else(|| "mp4".to_string());
            let height = json_u32(item.get("height"));
            let width = json_u32(item.get("width"));
            let vcodec = json_non_empty_str(item.get("vcodec"));
            let acodec = json_non_empty_str(item.get("acodec"));
            if height.is_none() && acodec.is_none() && vcodec.is_none() {
                continue;
            }
            let filesize_approx =
                json_u64(item.get("filesize")).or_else(|| json_u64(item.get("filesize_approx")));
            let format_note = json_non_empty_str(item.get("format_note"));

            formats.push(YtDlpFormatInfo {
                format_id,
                ext,
                height,
                width,
                vcodec,
                acodec,
                filesize_approx,
                format_note,
            });
        }
    }

    formats.sort_by(|a, b| {
        b.height
            .unwrap_or(0)
            .cmp(&a.height.unwrap_or(0))
            .then_with(|| b.filesize_approx.unwrap_or(0).cmp(&a.filesize_approx.unwrap_or(0)))
    });

    Ok(YtDlpProbeResult {
        url: original_url.to_string(),
        title,
        uploader,
        duration_secs,
        thumbnail,
        formats,
        extractor,
    })
}

fn parse_progress_num(field: &str) -> Option<u64> {
    let trimmed = field.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("na") || trimmed.eq_ignore_ascii_case("none")
    {
        return None;
    }
    if let Ok(u) = trimmed.parse::<u64>() {
        return Some(u);
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|f| f.is_finite() && *f >= 0.0)
        .map(|f| f.round() as u64)
}

/// Parses a `BRPROG:<downloaded>|<total>|<total_estimate>|<speed>` stdout line emitted by `yt-dlp`.
pub fn parse_yt_dlp_progress_line(line: &str) -> Option<(u64, Option<u64>, u64)> {
    let payload = line.trim().strip_prefix(PROGRESS_PREFIX)?;
    let mut parts = payload.splitn(4, '|');
    let downloaded_raw = parts.next()?;
    let total_raw = parts.next()?;
    let estimate_raw = parts.next()?;
    let speed_raw = parts.next()?;

    let received = parse_progress_num(downloaded_raw).unwrap_or(0);
    let total = parse_progress_num(total_raw).or_else(|| parse_progress_num(estimate_raw));
    let speed = parse_progress_num(speed_raw).unwrap_or(0);
    Some((received, total, speed))
}

/// Probes `url` using `yt-dlp --dump-single-json --no-playlist` without executing a shell.
pub fn probe_yt_dlp(url: &str, referer: Option<&str>) -> Result<YtDlpProbeResult, DownloadError> {
    let validated = validate_http_url(url)?;
    let yt_dlp = find_yt_dlp().ok_or(DownloadError::YtDlpUnavailable)?;

    let mut cmd = Command::new(&yt_dlp);
    apply_no_window(&mut cmd);
    cmd.args([
        "--ignore-config",
        "--dump-single-json",
        "--no-playlist",
        "--no-warnings",
    ]);
    if let Some(ref_val) = clean_header_value(referer) {
        cmd.args(["--referer", ref_val]);
    }
    cmd.arg("--").arg(validated.as_str());
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(out) = stdout_pipe {
            let _ = out.take(MAX_PROBE_STDIO_BYTES).read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(err) = stderr_pipe {
            let _ = err.take(MAX_PROBE_STDIO_BYTES).read_to_end(&mut buf);
        }
        buf
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if started.elapsed() >= PROBE_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(DownloadError::ProcessFailed {
                        program: "yt-dlp",
                        code: None,
                        stderr: "yt-dlp probe timed out".to_string(),
                    });
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    };

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes)
            .lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        return Err(DownloadError::ProcessFailed {
            program: "yt-dlp",
            code: status.code(),
            stderr,
        });
    }

    let raw_json = String::from_utf8_lossy(&stdout_bytes);
    parse_yt_dlp_json(&raw_json, validated.as_str())
}

enum PipeEvent {
    StdoutLine(String),
    StdoutClosed,
}

/// Downloads a video or audio track via `yt-dlp`, reporting progress via `on_progress` and
/// supporting cooperative cancellation through `control`.
pub fn download_with_yt_dlp<F>(
    url: &str,
    dest_dir: &Path,
    quality: YtDlpQuality,
    referer: Option<&str>,
    control: &DownloadControl,
    mut on_progress: F,
) -> Result<PathBuf, DownloadError>
where
    F: FnMut(DownloadProgressUpdate),
{
    let validated = validate_http_url(url)?;
    if control.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }

    let yt_dlp = find_yt_dlp().ok_or(DownloadError::YtDlpUnavailable)?;
    let ffmpeg = find_ffmpeg();

    fs::create_dir_all(dest_dir)?;
    let canon_dest_dir = fs::canonicalize(dest_dir)?;

    let mut cmd = Command::new(&yt_dlp);
    apply_no_window(&mut cmd);

    cmd.args([
        "--ignore-config",
        "--newline",
        "--no-playlist",
        "--restrict-filenames",
        "--no-warnings",
        "-f",
        format_selector_for_quality(quality, ffmpeg.is_some()),
    ]);

    if let Some(ref ff_path) = ffmpeg {
        cmd.arg("--ffmpeg-location").arg(ff_path);
        if quality == YtDlpQuality::AudioMp3 {
            cmd.args(["-x", "--audio-format", "mp3"]);
        } else {
            cmd.args(["--merge-output-format", "mp4"]);
        }
    }

    cmd.arg("-P")
        .arg(&canon_dest_dir)
        .args([
            "-o",
            "%(title).120B [%(id)s].%(ext)s",
            "--progress-template",
            "download:BRPROG:%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s",
            "--print",
            "after_move:BRFILE:%(filepath)s",
        ]);

    if let Some(ref_val) = clean_header_value(referer) {
        cmd.args(["--referer", ref_val]);
    }
    cmd.arg("--").arg(validated.as_str());
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (tx, rx) = mpsc::channel::<PipeEvent>();
    let stdout_thread = thread::spawn(move || {
        if let Some(out) = stdout_pipe {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(PipeEvent::StdoutLine(line)).is_err() {
                    break;
                }
            }
        }
        let _ = tx.send(PipeEvent::StdoutClosed);
    });

    let stderr_thread = thread::spawn(move || -> String {
        let mut buf = String::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_string(&mut buf);
        }
        buf
    });

    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_received = 0u64;
    let mut last_total: Option<u64> = None;
    let mut final_file_raw: Option<String> = None;

    loop {
        if control.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            on_progress(DownloadProgressUpdate {
                received_bytes: last_received,
                total_bytes: last_total,
                speed_bytes_per_sec: 0,
                active_threads: 0,
                state: DownloadProgressState::Cancelled,
            });
            return Err(DownloadError::Cancelled);
        }

        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(PipeEvent::StdoutLine(line)) => {
                if let Some(file_str) = line.trim().strip_prefix(FILE_PREFIX) {
                    let trimmed = file_str.trim();
                    if !trimmed.is_empty() {
                        final_file_raw = Some(trimmed.to_string());
                    }
                    continue;
                }
                if let Some((received, total, speed)) = parse_yt_dlp_progress_line(&line) {
                    last_received = received;
                    last_total = total;
                    if last_emit.elapsed() >= Duration::from_millis(180) {
                        last_emit = Instant::now();
                        on_progress(DownloadProgressUpdate {
                            received_bytes: received,
                            total_bytes: total,
                            speed_bytes_per_sec: speed,
                            active_threads: 1,
                            state: DownloadProgressState::InProgress,
                        });
                    }
                }
            }
            Ok(PipeEvent::StdoutClosed) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.wait()?;
    let _ = stdout_thread.join();
    let stderr_output = stderr_thread.join().unwrap_or_default();

    if !status.success() {
        let brief_err = stderr_output
            .lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        on_progress(DownloadProgressUpdate {
            received_bytes: last_received,
            total_bytes: last_total,
            speed_bytes_per_sec: 0,
            active_threads: 0,
            state: DownloadProgressState::Interrupted,
        });
        return Err(DownloadError::ProcessFailed {
            program: "yt-dlp",
            code: status.code(),
            stderr: brief_err,
        });
    }

    let raw_output_path = final_file_raw.ok_or_else(|| DownloadError::ProcessFailed {
        program: "yt-dlp",
        code: status.code(),
        stderr: "yt-dlp finished without reporting output file path".to_string(),
    })?;

    let candidate_path = if Path::new(&raw_output_path).is_absolute() {
        PathBuf::from(&raw_output_path)
    } else {
        canon_dest_dir.join(&raw_output_path)
    };
    let canon_file = fs::canonicalize(&candidate_path)?;
    if !canon_file.starts_with(&canon_dest_dir) {
        return Err(DownloadError::PathTraversal(format!(
            "yt-dlp output path escaped destination directory: {}",
            canon_file.display()
        )));
    }

    let final_size = fs::metadata(&canon_file)
        .map(|m| m.len())
        .unwrap_or(last_received);
    write_mark_of_the_web(&canon_file);
    on_progress(DownloadProgressUpdate {
        received_bytes: final_size,
        total_bytes: Some(final_size),
        speed_bytes_per_sec: 0,
        active_threads: 0,
        state: DownloadProgressState::Completed,
    });

    Ok(canon_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_parsing_and_format_selector_map_correctly() {
        assert_eq!(YtDlpQuality::from_str_lossy("best"), YtDlpQuality::Best);
        assert_eq!(YtDlpQuality::from_str_lossy("1080p"), YtDlpQuality::P1080);
        assert_eq!(YtDlpQuality::from_str_lossy("p720"), YtDlpQuality::P720);
        assert_eq!(YtDlpQuality::from_str_lossy("480"), YtDlpQuality::P480);
        assert_eq!(
            YtDlpQuality::from_str_lossy("audio_mp3"),
            YtDlpQuality::AudioMp3
        );
        assert_eq!(YtDlpQuality::from_str_lossy("unknown"), YtDlpQuality::Best);

        assert_eq!(
            format_selector_for_quality(YtDlpQuality::Best, true),
            "bestvideo+bestaudio/best"
        );
        assert_eq!(
            format_selector_for_quality(YtDlpQuality::P720, true),
            "bestvideo[height<=720]+bestaudio/best[height<=720]/best"
        );
        assert_eq!(
            format_selector_for_quality(YtDlpQuality::Best, false),
            "best"
        );
        assert_eq!(
            format_selector_for_quality(YtDlpQuality::P480, false),
            "best[height<=480]/best"
        );
    }

    #[test]
    fn parse_yt_dlp_json_extracts_metadata_and_sorts_formats() {
        let sample = r#"{
            "title": "Sample Rust Video",
            "uploader": "BrowserRust Channel",
            "duration": 125.4,
            "thumbnail": "https://img.example.com/thumb.jpg",
            "extractor_key": "Youtube",
            "formats": [
                {
                    "format_id": "18",
                    "ext": "mp4",
                    "width": 640,
                    "height": 360,
                    "vcodec": "avc1",
                    "acodec": "mp4a",
                    "filesize": 1000000,
                    "format_note": "360p"
                },
                {
                    "format_id": "137",
                    "ext": "mp4",
                    "width": 1920,
                    "height": 1080,
                    "vcodec": "avc1",
                    "acodec": "none",
                    "filesize_approx": 5000000,
                    "format_note": "1080p"
                }
            ]
        }"#;

        let parsed = parse_yt_dlp_json(sample, "https://example.com/watch?v=1").expect("parse json");
        assert_eq!(parsed.title, "Sample Rust Video");
        assert_eq!(parsed.uploader.as_deref(), Some("BrowserRust Channel"));
        assert_eq!(parsed.duration_secs, Some(125));
        assert_eq!(parsed.extractor.as_deref(), Some("Youtube"));
        assert_eq!(parsed.formats.len(), 2);
        assert_eq!(parsed.formats[0].format_id, "137");
        assert_eq!(parsed.formats[0].height, Some(1080));
        assert_eq!(parsed.formats[0].acodec, None);
        assert_eq!(parsed.formats[1].format_id, "18");
    }

    #[test]
    fn parse_yt_dlp_progress_line_handles_exact_floats_and_na() {
        assert_eq!(
            parse_yt_dlp_progress_line("BRPROG:1048576|10485760|NA|524288.4"),
            Some((1_048_576, Some(10_485_760), 524_288))
        );
        assert_eq!(
            parse_yt_dlp_progress_line("BRPROG:500000|NA|2000000.0|NA"),
            Some((500_000, Some(2_000_000), 0))
        );
        assert_eq!(
            parse_yt_dlp_progress_line("unrelated output line"),
            None
        );
    }

    #[test]
    fn probe_and_download_reject_unsafe_schemes() {
        assert!(probe_yt_dlp("file:///C:/Windows/win.ini", None).is_err());
        assert!(probe_yt_dlp("javascript:alert(1)", None).is_err());

        let ctrl = DownloadControl::new();
        let err = download_with_yt_dlp(
            "javascript:alert(1)",
            Path::new("."),
            YtDlpQuality::Best,
            None,
            &ctrl,
            |_| {},
        )
        .expect_err("must reject unsafe scheme");
        assert!(matches!(err, DownloadError::UnsupportedScheme(_)));
    }
}
