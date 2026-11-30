//! Background EasyList & EasyPrivacy filter list updater using built-in `curl.exe`.

use std::fs;
use std::path::Path;
use std::process::Command;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use adblock_core::{AdblockEngine, default_filters_dir};
use downloader_core::resolve_system_curl;
use tao::event_loop::EventLoopProxy;

use crate::tab_manager::UserEvent;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const EASYLIST_URL: &str = "https://easylist.to/easylist/easylist.txt";
const EASYPRIVACY_URL: &str = "https://easylist.to/easylist/easyprivacy.txt";

/// Formats the current UTC timestamp as `YYYY-MM-DD HH:MM:SS UTC` without external crates.
pub fn current_utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_unix_utc(secs)
}

/// Converts Unix epoch seconds into `YYYY-MM-DD HH:MM:SS UTC`.
pub fn format_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn curl_filter_args(url: &str, dest_path: &Path) -> Result<Vec<String>, String> {
    if !url.starts_with("https://") {
        return Err("Refused non-HTTPS filter list URL".to_string());
    }
    Ok(vec![
        "-q".to_string(),
        "-g".to_string(),
        "-fsSL".to_string(),
        "--proto".to_string(),
        "=https".to_string(),
        "--proto-redir".to_string(),
        "=https".to_string(),
        "--max-redirs".to_string(),
        "5".to_string(),
        "--max-time".to_string(),
        "30".to_string(),
        "-o".to_string(),
        dest_path.to_string_lossy().into_owned(),
        "--".to_string(),
        url.to_string(),
    ])
}

fn download_with_curl(url: &str, dest_path: &Path) -> Result<(), String> {
    let tmp_path = dest_path.with_extension("txt.tmp");
    let _ = fs::remove_file(&tmp_path);

    let args = curl_filter_args(url, &tmp_path)?;
    let mut cmd = Command::new(resolve_system_curl());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .args(&args)
        .output()
        .map_err(|e| format!("failed to launch curl.exe: {e}"))?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp_path);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("curl.exe exited with {}", output.status)
        } else {
            stderr
        });
    }

    let meta = fs::metadata(&tmp_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("downloaded file missing: {e}")
    })?;
    if meta.len() == 0 {
        let _ = fs::remove_file(&tmp_path);
        return Err("downloaded filter file was empty".to_string());
    }

    let _ = fs::remove_file(dest_path);
    fs::rename(&tmp_path, dest_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to finalize filter file: {e}")
    })?;

    Ok(())
}

/// Spawns a background thread to download EasyList and EasyPrivacy, hot-swap `engine`,
/// and notify the main event loop via `UserEvent::FiltersUpdated`.
pub fn spawn_filter_update(engine: Arc<AdblockEngine>, proxy: EventLoopProxy<UserEvent>) {
    thread::spawn(move || {
        let filters_dir = default_filters_dir();
        if let Err(err) = fs::create_dir_all(&filters_dir) {
            let _ = proxy.send_event(UserEvent::FiltersUpdated {
                success: false,
                rule_count: engine.rule_count(),
                updated_at: None,
                message: format!("Failed to create filters directory: {err}"),
            });
            return;
        }

        let mut errors = Vec::new();
        let mut updated_lists = 0usize;

        for (name, url) in [
            ("easylist.txt", EASYLIST_URL),
            ("easyprivacy.txt", EASYPRIVACY_URL),
        ] {
            let dest = filters_dir.join(name);
            match download_with_curl(url, &dest) {
                Ok(()) => updated_lists += 1,
                Err(err) => errors.push(format!("{name}: {err}")),
            }
        }

        if updated_lists == 0 {
            let _ = proxy.send_event(UserEvent::FiltersUpdated {
                success: false,
                rule_count: engine.rule_count(),
                updated_at: None,
                message: format!("Filter update failed: {}", errors.join("; ")),
            });
            return;
        }

        let rule_count = engine.reload_from_dir_or_default(&filters_dir);
        let updated_at = current_utc_timestamp();
        let message = if errors.is_empty() {
            format!("Updated EasyList & EasyPrivacy ({rule_count} rules).")
        } else {
            format!(
                "Partially updated ({updated_lists}/2 lists, {rule_count} rules). Errors: {}",
                errors.join("; ")
            )
        };

        let _ = proxy.send_event(UserEvent::FiltersUpdated {
            success: true,
            rule_count,
            updated_at: Some(updated_at),
            message: Some(message).unwrap_or_default(),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_unix_utc_formats_epoch_and_known_date() {
        assert_eq!(format_unix_utc(0), "1970-01-01 00:00:00 UTC");
        // 2024-02-29 12:34:56 UTC (leap day)
        assert_eq!(format_unix_utc(1_709_210_096), "2024-02-29 12:34:56 UTC");
    }

    #[test]
    fn curl_filter_args_enforce_https_and_end_of_options() {
        let dest = Path::new("C:\\temp\\easylist.txt.tmp");
        let args = curl_filter_args(EASYLIST_URL, dest).expect("https url allowed");
        assert!(args.windows(2).any(|w| w == ["--proto", "=https"]));
        assert!(args.windows(2).any(|w| w == ["--proto-redir", "=https"]));
        assert!(args.windows(2).any(|w| w == ["--", EASYLIST_URL]));

        assert!(curl_filter_args("http://easylist.to/easylist.txt", dest).is_err());
        assert!(curl_filter_args("--output=pwn", dest).is_err());
    }
}
