use crate::{BrandVersion, FingerprintProfile, OsFamily, WebRtcPolicy};

/// Deterministic SplitMix64 PRNG so fingerprint generation needs no external RNG crate.
pub(crate) struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = (self.next_u64() as usize) % items.len();
        &items[idx]
    }
}

struct ChromeRelease {
    major: u16,
    full_version: &'static str,
    grease_brand: &'static str,
    grease_version: &'static str,
}

const CHROME_RELEASES: &[ChromeRelease] = &[
    ChromeRelease {
        major: 131,
        full_version: "131.0.6778.205",
        grease_brand: "Not(A:Brand",
        grease_version: "99",
    },
    ChromeRelease {
        major: 132,
        full_version: "132.0.6834.160",
        grease_brand: "Not A(Brand",
        grease_version: "8",
    },
    ChromeRelease {
        major: 133,
        full_version: "133.0.6943.142",
        grease_brand: "Not(A:Brand",
        grease_version: "99",
    },
    ChromeRelease {
        major: 134,
        full_version: "134.0.6998.178",
        grease_brand: "Chromium",
        grease_version: "134",
    },
    ChromeRelease {
        major: 135,
        full_version: "135.0.7049.96",
        grease_brand: "Not-A.Brand",
        grease_version: "99",
    },
];

struct HardwareTier {
    hardware_concurrency: u8,
    device_memory: u8,
    webgl_vendor: &'static str,
    webgl_renderer: &'static str,
}

const HARDWARE_TIERS: &[HardwareTier] = &[
    HardwareTier {
        hardware_concurrency: 4,
        device_memory: 8,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) UHD Graphics 630 (0x00003E9B) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 4,
        device_memory: 4,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) UHD Graphics 620 (0x00005917) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 6,
        device_memory: 8,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x00009A49) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 8,
        device_memory: 8,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) UHD Graphics 770 (0x00004680) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 8,
        device_memory: 16,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 SUPER (0x000021C4) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 8,
        device_memory: 16,
        webgl_vendor: "Google Inc. (AMD)",
        webgl_renderer: "ANGLE (AMD, AMD Radeon(TM) Graphics (0x00001638) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 12,
        device_memory: 16,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 (0x00002504) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 12,
        device_memory: 16,
        webgl_vendor: "Google Inc. (AMD)",
        webgl_renderer: "ANGLE (AMD, AMD Radeon RX 6600 (0x000073FF) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 16,
        device_memory: 16,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 4060 (0x00002882) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 16,
        device_memory: 32,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 (0x00002786) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    HardwareTier {
        hardware_concurrency: 16,
        device_memory: 32,
        webgl_vendor: "Google Inc. (AMD)",
        webgl_renderer: "ANGLE (AMD, AMD Radeon RX 6700 XT (0x000073DF) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
];

struct ScreenSpec {
    width: u32,
    height: u32,
    scale_factor: f64,
}

const SCREEN_SPECS: &[ScreenSpec] = &[
    ScreenSpec {
        width: 1920,
        height: 1080,
        scale_factor: 1.0,
    },
    ScreenSpec {
        width: 1920,
        height: 1080,
        scale_factor: 1.25,
    },
    ScreenSpec {
        width: 2560,
        height: 1440,
        scale_factor: 1.0,
    },
    ScreenSpec {
        width: 2560,
        height: 1440,
        scale_factor: 1.25,
    },
    ScreenSpec {
        width: 1366,
        height: 768,
        scale_factor: 1.0,
    },
    ScreenSpec {
        width: 1536,
        height: 864,
        scale_factor: 1.25,
    },
    ScreenSpec {
        width: 1600,
        height: 900,
        scale_factor: 1.0,
    },
    ScreenSpec {
        width: 1440,
        height: 900,
        scale_factor: 1.0,
    },
    ScreenSpec {
        width: 2560,
        height: 1600,
        scale_factor: 1.5,
    },
    ScreenSpec {
        width: 3840,
        height: 2160,
        scale_factor: 1.5,
    },
];

struct LocalePreset {
    timezone: &'static str,
    locale: &'static str,
    languages: &'static [&'static str],
}

const LOCALE_PRESETS: &[LocalePreset] = &[
    LocalePreset {
        timezone: "America/New_York",
        locale: "en-US",
        languages: &["en-US", "en"],
    },
    LocalePreset {
        timezone: "America/Chicago",
        locale: "en-US",
        languages: &["en-US", "en"],
    },
    LocalePreset {
        timezone: "America/Los_Angeles",
        locale: "en-US",
        languages: &["en-US", "en"],
    },
    LocalePreset {
        timezone: "Europe/London",
        locale: "en-GB",
        languages: &["en-GB", "en"],
    },
    LocalePreset {
        timezone: "Europe/Berlin",
        locale: "de-DE",
        languages: &["de-DE", "de", "en-US", "en"],
    },
    LocalePreset {
        timezone: "Europe/Paris",
        locale: "fr-FR",
        languages: &["fr-FR", "fr", "en-US", "en"],
    },
    LocalePreset {
        timezone: "Asia/Ho_Chi_Minh",
        locale: "vi-VN",
        languages: &["vi-VN", "vi", "en-US", "en"],
    },
    LocalePreset {
        timezone: "Asia/Singapore",
        locale: "en-SG",
        languages: &["en-SG", "en-US", "en"],
    },
    LocalePreset {
        timezone: "Asia/Tokyo",
        locale: "ja-JP",
        languages: &["ja-JP", "ja", "en-US", "en"],
    },
    LocalePreset {
        timezone: "Australia/Sydney",
        locale: "en-AU",
        languages: &["en-AU", "en"],
    },
];

const WINDOWS_BASE_FONTS: &[&str] = &[
    "Arial",
    "Bahnschrift",
    "Calibri",
    "Cambria",
    "Cambria Math",
    "Candara",
    "Comic Sans MS",
    "Consolas",
    "Constantia",
    "Corbel",
    "Courier New",
    "Ebrima",
    "Franklin Gothic Medium",
    "Gabriola",
    "Gadugi",
    "Georgia",
    "Impact",
    "Ink Free",
    "Javanese Text",
    "Leelawadee UI",
    "Lucida Console",
    "Lucida Sans Unicode",
    "Malgun Gothic",
    "Microsoft Himalaya",
    "Microsoft JhengHei",
    "Microsoft New Tai Lue",
    "Microsoft PhagsPa",
    "Microsoft Sans Serif",
    "Microsoft Tai Le",
    "Microsoft YaHei",
    "Microsoft Yi Baiti",
    "MingLiU-ExtB",
    "Mongolian Baiti",
    "MS Gothic",
    "MV Boli",
    "Myanmar Text",
    "Nirmala UI",
    "Palatino Linotype",
    "Segoe MDL2 Assets",
    "Segoe Print",
    "Segoe Script",
    "Segoe UI",
    "Segoe UI Emoji",
    "Segoe UI Historic",
    "Segoe UI Symbol",
    "SimSun",
    "Sitka Text",
    "Sylfaen",
    "Symbol",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
    "Webdings",
    "Wingdings",
    "Yu Gothic",
];

const WINDOWS11_EXTRA_FONTS: &[&str] = &[
    "Segoe UI Variable",
    "Segoe Fluent Icons",
    "Cascadia Code",
    "Cascadia Mono",
];

const WINDOWS_OPTIONAL_FONTS: &[&str] = &[
    "Arial Narrow",
    "Book Antiqua",
    "Bookman Old Style",
    "Century Gothic",
    "Garamond",
    "Monotype Corsiva",
    "Segoe UI Light",
    "Segoe UI Semibold",
];

/// Deterministically generates a realistic, internally consistent Windows `FingerprintProfile`
/// from the given 64-bit seed.
pub fn generate_fingerprint(seed: u64) -> FingerprintProfile {
    let mut rng = SplitMix64::new(seed);

    let os_family = if (rng.next_u64() % 10) < 7 {
        OsFamily::Windows11
    } else {
        OsFamily::Windows10
    };

    let platform_version = match os_family {
        OsFamily::Windows11 => "15.0.0".to_string(),
        OsFamily::Windows10 => "10.0.0".to_string(),
    };

    let chrome = rng.pick(CHROME_RELEASES);
    let chrome_major = chrome.major;
    let chrome_full_version = chrome.full_version.to_string();

    let app_version = format!(
        "5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{chrome_major}.0.0.0 Safari/537.36"
    );
    let user_agent = format!("Mozilla/{app_version}");

    let major_str = chrome_major.to_string();
    let sec_ch_ua_brands = if chrome.grease_brand == "Chromium" {
        vec![
            BrandVersion {
                brand: "Not:A-Brand".to_string(),
                version: "24".to_string(),
            },
            BrandVersion {
                brand: "Chromium".to_string(),
                version: major_str.clone(),
            },
            BrandVersion {
                brand: "Google Chrome".to_string(),
                version: major_str,
            },
        ]
    } else {
        vec![
            BrandVersion {
                brand: chrome.grease_brand.to_string(),
                version: chrome.grease_version.to_string(),
            },
            BrandVersion {
                brand: "Chromium".to_string(),
                version: major_str.clone(),
            },
            BrandVersion {
                brand: "Google Chrome".to_string(),
                version: major_str,
            },
        ]
    };

    let hw = rng.pick(HARDWARE_TIERS);
    let screen = rng.pick(SCREEN_SPECS);
    let taskbar_height = match os_family {
        OsFamily::Windows11 => 48,
        OsFamily::Windows10 => 40,
    };

    let locale_preset = rng.pick(LOCALE_PRESETS);

    let canvas_noise_seed = rng.next_u64();
    let audio_noise_seed = rng.next_u64();
    let client_rects_noise_seed = rng.next_u64();

    let mut fonts: Vec<String> = WINDOWS_BASE_FONTS.iter().map(|s| (*s).to_string()).collect();
    if os_family == OsFamily::Windows11 {
        fonts.extend(WINDOWS11_EXTRA_FONTS.iter().map(|s| (*s).to_string()));
    }
    let optional_mask = rng.next_u64();
    for (i, font) in WINDOWS_OPTIONAL_FONTS.iter().enumerate() {
        if ((optional_mask >> i) & 1) == 1 {
            fonts.push((*font).to_string());
        }
    }

    FingerprintProfile {
        seed,
        os_family,
        user_agent,
        app_version,
        platform: "Win32".to_string(),
        chrome_major,
        chrome_full_version,
        sec_ch_ua_brands,
        platform_version,
        architecture: "x86".to_string(),
        bitness: "64".to_string(),
        hardware_concurrency: hw.hardware_concurrency,
        device_memory: hw.device_memory,
        screen_width: screen.width,
        screen_height: screen.height,
        avail_width: screen.width,
        avail_height: screen.height.saturating_sub(taskbar_height),
        color_depth: 24,
        device_scale_factor: screen.scale_factor,
        webgl_vendor: hw.webgl_vendor.to_string(),
        webgl_renderer: hw.webgl_renderer.to_string(),
        canvas_noise_seed,
        audio_noise_seed,
        client_rects_noise_seed,
        timezone: locale_preset.timezone.to_string(),
        locale: locale_preset.locale.to_string(),
        languages: locale_preset
            .languages
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        geolocation: None,
        webrtc_policy: WebRtcPolicy::DisableNonProxiedUdp,
        fonts,
    }
}
