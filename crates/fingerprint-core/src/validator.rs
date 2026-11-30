use crate::{FingerprintProfile, OsFamily};

const VALID_DEVICE_MEMORY: &[u8] = &[2, 4, 8, 16, 32];
const FORBIDDEN_WINDOWS_GPU_TOKENS: &[&str] = &["apple", "mesa", "swiftshader"];

/// Validates internal consistency of a `FingerprintProfile`.
///
/// Returns `Ok(())` when all checks pass, or `Err(errors)` listing every detected contradiction.
pub fn validate_fingerprint(fp: &FingerprintProfile) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();

    // 1. User-Agent must match Windows NT 10.0 and Chrome version
    let major_token = format!("Chrome/{}.", fp.chrome_major);
    if !fp.user_agent.contains("Windows NT 10.0") {
        errors.push(format!(
            "user_agent must contain 'Windows NT 10.0' for Windows OS, got: {}",
            fp.user_agent
        ));
    }
    if !fp.user_agent.contains(&fp.chrome_full_version) && !fp.user_agent.contains(&major_token) {
        errors.push(format!(
            "user_agent must contain chrome_full_version ('{}') or '{}', got: {}",
            fp.chrome_full_version, major_token, fp.user_agent
        ));
    }

    // 2. Platform & GPU consistency for Windows OS
    match fp.os_family {
        OsFamily::Windows11 | OsFamily::Windows10 => {
            if fp.platform != "Win32" {
                errors.push(format!(
                    "platform must be 'Win32' for {:?}, got: '{}'",
                    fp.os_family, fp.platform
                ));
            }
            let renderer_lower = fp.webgl_renderer.to_ascii_lowercase();
            let vendor_lower = fp.webgl_vendor.to_ascii_lowercase();
            for token in FORBIDDEN_WINDOWS_GPU_TOKENS {
                if renderer_lower.contains(token) || vendor_lower.contains(token) {
                    errors.push(format!(
                        "Windows profile must not advertise '{}' GPU (vendor='{}', renderer='{}')",
                        token, fp.webgl_vendor, fp.webgl_renderer
                    ));
                }
            }
        }
    }

    // 3. Screen dimensions
    if fp.screen_width < 1024 || fp.screen_height < 720 {
        errors.push(format!(
            "screen dimensions must be at least 1024x720, got {}x{}",
            fp.screen_width, fp.screen_height
        ));
    }
    if fp.avail_width > fp.screen_width || fp.avail_height > fp.screen_height {
        errors.push(format!(
            "avail dimensions ({}x{}) must not exceed screen dimensions ({}x{})",
            fp.avail_width, fp.avail_height, fp.screen_width, fp.screen_height
        ));
    }
    if fp.avail_width == 0 || fp.avail_height == 0 {
        errors.push(format!(
            "avail dimensions must be non-zero, got {}x{}",
            fp.avail_width, fp.avail_height
        ));
    }

    // 4. Hardware concurrency & device memory
    if !(2..=64).contains(&fp.hardware_concurrency) {
        errors.push(format!(
            "hardware_concurrency must be within 2..=64, got {}",
            fp.hardware_concurrency
        ));
    }
    if !VALID_DEVICE_MEMORY.contains(&fp.device_memory) {
        errors.push(format!(
            "device_memory must be one of {{2, 4, 8, 16, 32}}, got {}",
            fp.device_memory
        ));
    }

    // 5. Locale & languages
    if fp.locale.trim().is_empty() {
        errors.push("locale must not be empty".to_string());
    }
    if fp.languages.is_empty() {
        errors.push("languages must not be empty".to_string());
    } else if fp.languages[0] != fp.locale {
        errors.push(format!(
            "languages must start with locale '{}', got '{:?}'",
            fp.locale, fp.languages
        ));
    }

    // 6. Client Hints brand list must include matching chrome_major
    let major_str = fp.chrome_major.to_string();
    let has_matching_brand = fp.sec_ch_ua_brands.iter().any(|b| b.version == major_str);
    if !has_matching_brand {
        errors.push(format!(
            "sec_ch_ua_brands must contain an entry matching chrome_major '{}'",
            major_str
        ));
    }

    // 7. Timezone must be valid IANA (contains '/') or "UTC"
    if fp.timezone.trim().is_empty()
        || (!fp.timezone.contains('/') && fp.timezone != "UTC")
    {
        errors.push(format!(
            "timezone must be non-empty IANA format (contains '/') or 'UTC', got '{}'",
            fp.timezone
        ));
    }

    // 8. Geolocation bounds if present
    if let Some(geo) = &fp.geolocation {
        if !(-90.0..=90.0).contains(&geo.latitude) {
            errors.push(format!(
                "geolocation.latitude must be within -90..=90, got {}",
                geo.latitude
            ));
        }
        if !(-180.0..=180.0).contains(&geo.longitude) {
            errors.push(format!(
                "geolocation.longitude must be within -180..=180, got {}",
                geo.longitude
            ));
        }
        if !(geo.accuracy > 0.0 && geo.accuracy.is_finite()) {
            errors.push(format!(
                "geolocation.accuracy must be positive and finite, got {}",
                geo.accuracy
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
