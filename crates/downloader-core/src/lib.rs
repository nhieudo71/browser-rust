//! Multi-threaded HTTP Range & HLS (`.m3u8`) downloader core for BrowserRust v3.
//!
//! Designed with zero external HTTP/TLS/async crate dependencies so `--offline`
//! builds remain fast and deterministic. Uses Windows' built-in `curl.exe` with
//! strict `--proto =https,http --proto-redir =https,http` flags and optional
//! `ffmpeg` for lossless `.mp4` remuxing.

pub mod engine;
pub mod hls;
pub mod security;
pub mod ytdlp;

use thiserror::Error;

pub use engine::{
    compute_chunk_ranges, download_file_segmented, download_hls_playlist, is_ffmpeg_available,
    mux_video_and_audio, parse_probe_headers, probe_url, probe_url_with_headers, ChunkRange,
    DownloadControl, DownloadProgressState, DownloadProgressUpdate, DownloadRequest, ProbeInfo,
    DEFAULT_THREADS, MAX_THREADS, MIN_MULTITHREAD_BYTES, MIN_THREADS,
};
pub use hls::{fetch_and_parse_master, fetch_m3u8_text, parse_m3u8, HlsPlaylist, HlsVariant};
pub use security::{
    filename_from_url, is_private_or_loopback_host, resolve_output_path, resolve_system_curl,
    sanitize_filename, validate_http_url, write_mark_of_the_web, DEFAULT_FILENAME,
    MAX_FILENAME_CHARS,
};
pub use ytdlp::{
    download_with_yt_dlp, find_ffmpeg, find_yt_dlp, format_selector_for_quality,
    parse_yt_dlp_json, parse_yt_dlp_progress_line, probe_yt_dlp, YtDlpFormatInfo,
    YtDlpProbeResult, YtDlpQuality,
};

/// Errors returned by `downloader-core` operations.
#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("Invalid URL: {0}")]
    InvalidUrl(String),

    #[error("Unsupported URL scheme '{0}' (only http and https are allowed)")]
    UnsupportedScheme(String),

    #[error("DRM or encrypted stream unsupported: {0}")]
    DrmOrEncryptedUnsupported(String),

    #[error("Invalid HLS playlist: {0}")]
    InvalidPlaylist(String),

    #[error("Unsafe destination path: {0}")]
    PathTraversal(String),

    #[error("Download cancelled")]
    Cancelled,

    #[error("ffmpeg is not available on PATH")]
    FfmpegUnavailable,

    #[error("yt-dlp is not available on PATH")]
    YtDlpUnavailable,

    #[error("{program} failed (exit code {code:?}): {stderr}")]
    ProcessFailed {
        program: &'static str,
        code: Option<i32>,
        stderr: String,
    },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    // -------------------------------------------------------------------------
    // security::validate_http_url
    // -------------------------------------------------------------------------

    #[test]
    fn validate_http_url_allows_http_and_https() {
        let http = validate_http_url("http://example.com/file.mp4").expect("http allowed");
        assert_eq!(http.scheme(), "http");

        let https =
            validate_http_url("https://cdn.example.org/video/master.m3u8?token=abc")
                .expect("https allowed");
        assert_eq!(https.scheme(), "https");
    }

    #[test]
    fn validate_http_url_rejects_dangerous_and_malformed_schemes() {
        for bad in [
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            "data:text/html,<script>alert(1)</script>",
            "ftp://example.com/file.zip",
            "",
            "   ",
            "not-a-url",
            "https://example.com/evil\r\nHeader: injected",
            "https://example.com/null\0byte",
            "--output /tmp/pwn",
        ] {
            assert!(
                validate_http_url(bad).is_err(),
                "expected validate_http_url to reject: {bad:?}"
            );
        }
    }

    // -------------------------------------------------------------------------
    // security::sanitize_filename & resolve_output_path
    // -------------------------------------------------------------------------

    #[test]
    fn sanitize_filename_strips_traversal_and_illegal_chars() {
        let s1 = sanitize_filename("../evil.exe");
        assert_eq!(s1, "evil.exe");
        assert!(!s1.contains(".."));
        assert!(!s1.contains('/'));
        assert!(!s1.contains('\\'));

        let s2 = sanitize_filename("../../Windows/System32/evil.exe");
        assert!(!s2.contains(".."));
        assert!(!s2.contains('/'));
        assert!(!s2.contains('\\'));

        let s3 = sanitize_filename("a|b&c.mp4");
        assert!(!s3.contains('|'));
        assert!(s3.ends_with(".mp4"));

        let s4 = sanitize_filename("a/b\\c:d*e?f\"g<h>i|j");
        for forbidden in ['/', '\\', ':', '*', '?', '"', '<', '>', '|'] {
            assert!(
                !s4.contains(forbidden),
                "forbidden char {forbidden:?} remained in {s4:?}"
            );
        }
    }

    #[test]
    fn sanitize_filename_neutralizes_windows_reserved_names_and_empty() {
        let con = sanitize_filename("CON.txt");
        assert_eq!(con, "_CON.txt");

        let nul = sanitize_filename("NUL");
        assert_eq!(nul, "_NUL");

        let com1 = sanitize_filename("com1.mp4");
        assert_eq!(com1, "_com1.mp4");

        let lpt9 = sanitize_filename("LPT9.log");
        assert_eq!(lpt9, "_LPT9.log");

        let con_space = sanitize_filename("CON .txt");
        assert_eq!(con_space, "_CON .txt");

        assert_eq!(sanitize_filename(""), DEFAULT_FILENAME);
        assert_eq!(sanitize_filename("   ...  "), DEFAULT_FILENAME);
        assert_eq!(sanitize_filename("../../../"), DEFAULT_FILENAME);
    }

    #[test]
    fn private_host_detection_and_system_curl_resolution() {
        for priv_url in [
            "http://127.0.0.1:8080/",
            "http://localhost/test",
            "https://sub.localhost/a",
            "http://192.168.1.10/",
            "http://10.0.0.1/",
            "http://172.16.5.4/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]:3000/",
            "http://[::ffff:127.0.0.1]/",
        ] {
            let parsed = validate_http_url(priv_url).expect("valid url");
            assert!(
                is_private_or_loopback_host(&parsed),
                "expected private/loopback: {priv_url}"
            );
        }

        let public = validate_http_url("https://cdn.example.com/video.m3u8").unwrap();
        assert!(!is_private_or_loopback_host(&public));

        let curl = resolve_system_curl();
        #[cfg(target_os = "windows")]
        assert!(curl.is_absolute());
    }

    #[test]
    fn sanitize_filename_clamps_long_names_preserving_extension() {
        let long_name = format!("{}.mp4", "a".repeat(250));
        let sanitized = sanitize_filename(&long_name);
        assert!(sanitized.chars().count() <= MAX_FILENAME_CHARS);
        assert!(sanitized.ends_with(".mp4"));
    }

    #[test]
    fn resolve_output_path_avoids_overwrite_and_stays_inside_dest_dir() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("br_dl_test_{nanos}"));
        fs::create_dir_all(&temp_dir).unwrap();

        let p1 = resolve_output_path(&temp_dir, "../../movie.mp4").unwrap();
        assert_eq!(p1.parent(), Some(temp_dir.as_path()));
        assert_eq!(p1.file_name().unwrap(), "movie.mp4");

        // Create movie.mp4 so the next resolution allocates "movie (1).mp4".
        fs::write(&p1, b"existing").unwrap();
        let p2 = resolve_output_path(&temp_dir, "movie.mp4").unwrap();
        assert_eq!(p2.parent(), Some(temp_dir.as_path()));
        assert_eq!(p2.file_name().unwrap(), "movie (1).mp4");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    // -------------------------------------------------------------------------
    // engine::compute_chunk_ranges
    // -------------------------------------------------------------------------

    #[test]
    fn compute_chunk_ranges_contiguous_non_overlapping_coverage() {
        for &(total, threads, expected_len) in &[
            (10_000_000u64, 8u8, 8usize),
            (10_000_003u64, 16u8, 16usize),
            (10_000_000u64, 1u8, 1usize),
            (10_000_000u64, 0u8, 1usize),   // 0 clamped -> 1
            (10_000_000u64, 99u8, 16usize), // 99 clamped -> 16
            (512_000u64, 8u8, 1usize),      // < 1 MiB -> single chunk
        ] {
            let chunks = compute_chunk_ranges(total, threads);
            assert_eq!(
                chunks.len(),
                expected_len,
                "total={total}, threads={threads}"
            );
            assert_eq!(chunks.first().unwrap().start, 0);
            assert_eq!(chunks.last().unwrap().end, total - 1);

            let mut covered = 0u64;
            for (i, c) in chunks.iter().enumerate() {
                assert_eq!(c.index, i);
                assert!(c.start <= c.end);
                if i > 0 {
                    assert_eq!(c.start, chunks[i - 1].end + 1);
                }
                covered += c.len();
            }
            assert_eq!(covered, total);
        }

        assert!(compute_chunk_ranges(0, 8).is_empty());
    }

    // -------------------------------------------------------------------------
    // hls::parse_m3u8
    // -------------------------------------------------------------------------

    #[test]
    fn parse_m3u8_master_playlist_extracts_variants_and_audio() {
        let master = r#"#EXTM3U
#EXT-X-VERSION:4
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="English",URI="audio/en.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="aud"
720p/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5500000,RESOLUTION=1920x1080,CODECS="avc1.640028,mp4a.40.2",AUDIO="aud"
1080p/index.m3u8
"#;

        let playlist = parse_m3u8(master, "https://cdn.example.com/hls/master.m3u8")
            .expect("master playlist should parse");

        match playlist {
            HlsPlaylist::Master(variants) => {
                assert_eq!(variants.len(), 3);
                // Sorted highest quality first.
                assert_eq!(variants[0].label, "1080p");
                assert_eq!(variants[0].url, "https://cdn.example.com/hls/1080p/index.m3u8");
                assert_eq!(variants[0].bandwidth, Some(5_500_000));
                assert_eq!(variants[0].resolution.as_deref(), Some("1920x1080"));
                assert_eq!(
                    variants[0].audio_url.as_deref(),
                    Some("https://cdn.example.com/hls/audio/en.m3u8")
                );

                assert_eq!(variants[1].label, "720p");
                assert_eq!(variants[1].url, "https://cdn.example.com/hls/720p/index.m3u8");
                assert_eq!(variants[1].bandwidth, Some(2_800_000));

                assert!(variants[2].label.starts_with("Audio Only"));
                assert_eq!(
                    variants[2].url,
                    "https://cdn.example.com/hls/audio/en.m3u8"
                );
            }
            HlsPlaylist::Media(_) => panic!("expected Master playlist"),
        }
    }

    #[test]
    fn parse_m3u8_media_playlist_resolves_segments_and_init_map() {
        let media = r#"#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:6
#EXT-X-KEY:METHOD=NONE
#EXT-X-MAP:URI="init.mp4"
#EXTINF:6.0,
seg001.m4s
#EXTINF:6.0,
../shared/seg002.m4s
#EXTINF:4.5,
https://other.example.com/seg003.m4s
#EXT-X-ENDLIST
"#;

        let playlist = parse_m3u8(media, "https://cdn.example.com/hls/1080p/index.m3u8")
            .expect("media playlist should parse");

        match playlist {
            HlsPlaylist::Media(segments) => {
                assert_eq!(
                    segments,
                    vec![
                        "https://cdn.example.com/hls/1080p/init.mp4",
                        "https://cdn.example.com/hls/1080p/seg001.m4s",
                        "https://cdn.example.com/hls/shared/seg002.m4s",
                        "https://other.example.com/seg003.m4s",
                    ]
                );
            }
            HlsPlaylist::Master(_) => panic!("expected Media playlist"),
        }
    }

    #[test]
    fn parse_m3u8_rejects_encrypted_or_drm_playlists() {
        let aes = r#"#EXTM3U
#EXT-X-TARGETDURATION:6
#EXT-X-KEY:METHOD=AES-128,URI="https://cdn.example.com/key.bin"
#EXTINF:6.0,
seg001.ts
"#;
        let err = parse_m3u8(aes, "https://cdn.example.com/media.m3u8")
            .expect_err("AES-128 must be rejected");
        assert!(matches!(err, DownloadError::DrmOrEncryptedUnsupported(_)));

        let sample_aes = r#"#EXTM3U
#EXT-X-KEY:METHOD=SAMPLE-AES,URI="skd://fairplay"
#EXTINF:6.0,
seg001.ts
"#;
        let err2 = parse_m3u8(sample_aes, "https://cdn.example.com/media.m3u8")
            .expect_err("SAMPLE-AES must be rejected");
        assert!(matches!(err2, DownloadError::DrmOrEncryptedUnsupported(_)));
    }

    // -------------------------------------------------------------------------
    // engine::parse_probe_headers
    // -------------------------------------------------------------------------

    #[test]
    fn parse_probe_headers_uses_final_redirect_block() {
        let raw = "\
HTTP/1.1 302 Found\r\n\
Location: https://cdn.example.com/video.mp4\r\n\
Content-Length: 0\r\n\
\r\n\
HTTP/2 200\r\n\
content-type: video/mp4\r\n\
content-length: 52428800\r\n\
accept-ranges: bytes\r\n\
content-disposition: attachment; filename=\"../my|clip.mp4\"\r\n\
\r\n";

        let info = parse_probe_headers(raw);
        assert_eq!(info.content_length, Some(52_428_800));
        assert!(info.accept_ranges);
        assert_eq!(info.content_type.as_deref(), Some("video/mp4"));
        assert_eq!(info.filename.as_deref(), Some("my_clip.mp4"));
    }
}
