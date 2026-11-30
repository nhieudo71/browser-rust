use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{FingerprintProfile, WebRtcPolicy};

/// A single Chrome DevTools Protocol command with JSON-encoded parameters.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CdpCommand {
    pub method: String,
    pub params_json: String,
}

/// Formats `languages` into an HTTP `Accept-Language` header value (e.g. `en-US,en;q=0.9`).
fn format_accept_language(languages: &[String], fallback_locale: &str) -> String {
    if languages.is_empty() {
        return fallback_locale.to_string();
    }
    let mut parts = Vec::with_capacity(languages.len());
    for (idx, lang) in languages.iter().enumerate() {
        if idx == 0 {
            parts.push(lang.clone());
        } else {
            let q = (10usize.saturating_sub(idx)).max(1);
            parts.push(format!("{lang};q=0.{q}"));
        }
    }
    parts.join(",")
}

/// Builds the Layer-1 CDP Emulation commands for a `FingerprintProfile`.
pub fn build_cdp_commands(fp: &FingerprintProfile) -> Vec<CdpCommand> {
    let accept_language = format_accept_language(&fp.languages, &fp.locale);
    let major_str = fp.chrome_major.to_string();

    let brands: Vec<_> = fp
        .sec_ch_ua_brands
        .iter()
        .map(|b| {
            json!({
                "brand": b.brand,
                "version": b.version,
            })
        })
        .collect();

    let full_version_list: Vec<_> = fp
        .sec_ch_ua_brands
        .iter()
        .map(|b| {
            let ver = if b.version == major_str {
                fp.chrome_full_version.clone()
            } else {
                format!("{}.0.0.0", b.version)
            };
            json!({
                "brand": b.brand,
                "version": ver,
            })
        })
        .collect();

    let ua_params = json!({
        "userAgent": fp.user_agent,
        "acceptLanguage": accept_language,
        "platform": fp.platform,
        "userAgentMetadata": {
            "brands": brands,
            "fullVersionList": full_version_list,
            "fullVersion": fp.chrome_full_version,
            "platform": "Windows",
            "platformVersion": fp.platform_version,
            "architecture": fp.architecture,
            "model": "",
            "mobile": false,
            "bitness": fp.bitness,
            "wow64": false
        }
    });

    let mut commands = vec![
        CdpCommand {
            method: "Emulation.setUserAgentOverride".to_string(),
            params_json: ua_params.to_string(),
        },
        CdpCommand {
            method: "Emulation.setTimezoneOverride".to_string(),
            params_json: json!({ "timezoneId": fp.timezone }).to_string(),
        },
        CdpCommand {
            method: "Emulation.setLocaleOverride".to_string(),
            params_json: json!({ "locale": fp.locale }).to_string(),
        },
        CdpCommand {
            method: "Emulation.setHardwareConcurrencyOverride".to_string(),
            params_json: json!({ "hardwareConcurrency": fp.hardware_concurrency }).to_string(),
        },
    ];

    if let Some(geo) = &fp.geolocation {
        commands.push(CdpCommand {
            method: "Emulation.setGeolocationOverride".to_string(),
            params_json: json!({
                "latitude": geo.latitude,
                "longitude": geo.longitude,
                "accuracy": geo.accuracy
            })
            .to_string(),
        });
    }

    commands
}

/// Builds the Layer-2 document-creation init script (`AddScriptToExecuteOnDocumentCreated`).
///
/// The script is a self-contained IIFE that patches Canvas, AudioBuffer, ClientRects, WebGL,
/// Navigator, and Screen prototypes while masking patched functions via `Function.prototype.toString`.
pub fn build_init_script(fp: &FingerprintProfile) -> String {
    let config_json = json!({
        "canvasSeed": fp.canvas_noise_seed.to_string(),
        "canvasSeedLo": (fp.canvas_noise_seed & 0xFFFF_FFFF) as u32,
        "canvasSeedHi": (fp.canvas_noise_seed >> 32) as u32,
        "audioSeed": fp.audio_noise_seed.to_string(),
        "audioSeedLo": (fp.audio_noise_seed & 0xFFFF_FFFF) as u32,
        "audioSeedHi": (fp.audio_noise_seed >> 32) as u32,
        "rectsSeed": fp.client_rects_noise_seed.to_string(),
        "rectsSeedLo": (fp.client_rects_noise_seed & 0xFFFF_FFFF) as u32,
        "rectsSeedHi": (fp.client_rects_noise_seed >> 32) as u32,
        "webglVendor": fp.webgl_vendor,
        "webglRenderer": fp.webgl_renderer,
        "deviceMemory": fp.device_memory,
        "hardwareConcurrency": fp.hardware_concurrency,
        "languages": fp.languages,
        "screenWidth": fp.screen_width,
        "screenHeight": fp.screen_height,
        "availWidth": fp.avail_width,
        "availHeight": fp.avail_height,
        "colorDepth": fp.color_depth,
        "deviceScaleFactor": fp.device_scale_factor,
        "disableWebRtc": fp.webrtc_policy == WebRtcPolicy::Disabled,
    })
    .to_string();

    format!(
        r#"(() => {{
  'use strict';
  if (window.__br_fp_installed__) return;
  Object.defineProperty(window, '__br_fp_installed__', {{ value: true, configurable: false, enumerable: false }});

  const cfg = {config_json};

  // --- Native function toString masking ---
  const nativeMap = new WeakMap();
  const origFnToString = Function.prototype.toString;
  const patchedFnToString = function toString() {{
    if (nativeMap.has(this)) {{
      return nativeMap.get(this);
    }}
    return origFnToString.call(this);
  }};
  nativeMap.set(patchedFnToString, 'function toString() {{ [native code] }}');
  try {{
    Object.defineProperty(Function.prototype, 'toString', {{
      value: patchedFnToString,
      writable: true,
      configurable: true,
    }});
  }} catch (_) {{}}

  function maskNative(fn, name) {{
    try {{
      Object.defineProperty(fn, 'name', {{ value: name, configurable: true }});
    }} catch (_) {{}}
    nativeMap.set(fn, `function ${{name}}() {{ [native code] }}`);
    return fn;
  }}

  function defineGetter(proto, prop, getter) {{
    if (!proto) return;
    try {{
      maskNative(getter, `get ${{prop}}`);
      Object.defineProperty(proto, prop, {{
        get: getter,
        enumerable: true,
        configurable: true,
      }});
    }} catch (_) {{}}
  }}

  function patchMethod(proto, prop, factory) {{
    if (!proto || typeof proto[prop] !== 'function') return;
    try {{
      const orig = proto[prop];
      const wrapped = maskNative(factory(orig), prop);
      Object.defineProperty(proto, prop, {{
        value: wrapped,
        writable: true,
        configurable: true,
      }});
    }} catch (_) {{}}
  }}

  // Deterministic 32-bit hash mixer (Avalanche)
  function mix32(a, b, c) {{
    let h = (a ^ b) >>> 0;
    h = Math.imul(h ^ (h >>> 16), 0x85ebca6b) >>> 0;
    h = (h ^ c) >>> 0;
    h = Math.imul(h ^ (h >>> 13), 0xc2b2ae35) >>> 0;
    return (h ^ (h >>> 16)) >>> 0;
  }}

  // --- 1. Canvas 2D deterministic +/-1 LSB noise ---
  function applyCanvasNoise(data, width, height) {{
    const len = data.length;
    if (len === 0) return;
    const stride = Math.max(4, Math.floor(len / 256) * 4);
    const dimHash = mix32(cfg.canvasSeedLo, cfg.canvasSeedHi, (width << 16) ^ height);
    for (let i = 0; i < len; i += stride) {{
      if (data[i + 3] === 0) continue;
      const h = mix32(dimHash, i, cfg.canvasSeedLo);
      const ch = h % 3;
      const delta = (h & 4) ? 1 : -1;
      const v = data[i + ch] + delta;
      data[i + ch] = v < 0 ? 0 : (v > 255 ? 255 : v);
    }}
  }}

  if (typeof CanvasRenderingContext2D !== 'undefined') {{
    patchMethod(CanvasRenderingContext2D.prototype, 'getImageData', (orig) => {{
      return function getImageData(sx, sy, sw, sh, settings) {{
        const img = orig.apply(this, arguments);
        try {{
          applyCanvasNoise(img.data, img.width, img.height);
        }} catch (_) {{}}
        return img;
      }};
    }});
  }}

  function cloneCanvasWithNoise(canvas) {{
    const w = canvas.width;
    const h = canvas.height;
    if (!w || !h) return null;
    const ctx2d = canvas.getContext && canvas.getContext('2d');
    if (!ctx2d) return null;
    const copy = document.createElement('canvas');
    copy.width = w;
    copy.height = h;
    const copyCtx = copy.getContext('2d');
    if (!copyCtx) return null;
    copyCtx.drawImage(canvas, 0, 0);
    const img = CanvasRenderingContext2D.prototype.getImageData.call(copyCtx, 0, 0, w, h);
    copyCtx.putImageData(img, 0, 0);
    return copy;
  }}

  if (typeof HTMLCanvasElement !== 'undefined') {{
    patchMethod(HTMLCanvasElement.prototype, 'toDataURL', (orig) => {{
      return function toDataURL() {{
        try {{
          const copy = cloneCanvasWithNoise(this);
          if (copy) return orig.apply(copy, arguments);
        }} catch (_) {{}}
        return orig.apply(this, arguments);
      }};
    }});
    patchMethod(HTMLCanvasElement.prototype, 'toBlob', (orig) => {{
      return function toBlob() {{
        try {{
          const copy = cloneCanvasWithNoise(this);
          if (copy) return orig.apply(copy, arguments);
        }} catch (_) {{}}
        return orig.apply(this, arguments);
      }};
    }});
  }}

  // --- 2. AudioBuffer deterministic noise ---
  if (typeof AudioBuffer !== 'undefined') {{
    const patchedAudio = new WeakMap();
    patchMethod(AudioBuffer.prototype, 'getChannelData', (orig) => {{
      return function getChannelData(channel) {{
        const data = orig.apply(this, arguments);
        try {{
          let seen = patchedAudio.get(this);
          if (!seen) {{
            seen = new Set();
            patchedAudio.set(this, seen);
          }}
          if (!seen.has(channel)) {{
            seen.add(channel);
            const step = Math.max(1, Math.floor(data.length / 128));
            const base = mix32(cfg.audioSeedLo, cfg.audioSeedHi, channel >>> 0);
            for (let i = 0; i < data.length; i += step) {{
              const h = mix32(base, i, cfg.audioSeedLo);
              const offset = ((h / 0xFFFFFFFF) - 0.5) * 1e-7;
              data[i] = data[i] + offset;
            }}
          }}
        }} catch (_) {{}}
        return data;
      }};
    }});
  }}

  // --- 3. ClientRects deterministic sub-pixel noise ---
  function jitterRect(rect) {{
    if (!rect || typeof DOMRect === 'undefined') return rect;
    const key = (Math.round(rect.x * 10) << 16) ^ Math.round(rect.y * 10);
    const hx = mix32(cfg.rectsSeedLo, cfg.rectsSeedHi, key);
    const hy = mix32(cfg.rectsSeedHi, cfg.rectsSeedLo, key ^ 0x55AA55AA);
    const dx = ((hx / 0xFFFFFFFF) - 0.5) * 0.0008;
    const dy = ((hy / 0xFFFFFFFF) - 0.5) * 0.0008;
    return new DOMRect(rect.x + dx, rect.y + dy, rect.width, rect.height);
  }}

  if (typeof Element !== 'undefined') {{
    patchMethod(Element.prototype, 'getBoundingClientRect', (orig) => {{
      return function getBoundingClientRect() {{
        const rect = orig.apply(this, arguments);
        try {{
          return jitterRect(rect);
        }} catch (_) {{
          return rect;
        }}
      }};
    }});
    patchMethod(Element.prototype, 'getClientRects', (orig) => {{
      return function getClientRects() {{
        const list = orig.apply(this, arguments);
        try {{
          const out = [];
          for (let i = 0; i < list.length; i++) {{
            out.push(jitterRect(list[i]));
          }}
          out.item = maskNative(function item(idx) {{ return out[idx] || null; }}, 'item');
          return out;
        }} catch (_) {{
          return list;
        }}
      }};
    }});
  }}

  // --- 4. WebGL UNMASKED_VENDOR / UNMASKED_RENDERER ---
  function patchWebGL(ctor) {{
    if (typeof ctor === 'undefined' || !ctor.prototype) return;
    patchMethod(ctor.prototype, 'getParameter', (orig) => {{
      return function getParameter(param) {{
        if (param === 37445) return cfg.webglVendor;
        if (param === 37446) return cfg.webglRenderer;
        return orig.apply(this, arguments);
      }};
    }});
  }}
  if (typeof WebGLRenderingContext !== 'undefined') patchWebGL(WebGLRenderingContext);
  if (typeof WebGL2RenderingContext !== 'undefined') patchWebGL(WebGL2RenderingContext);

  // --- 5. Navigator & Screen prototype overrides ---
  const frozenLangs = Object.freeze(cfg.languages.slice());
  if (typeof Navigator !== 'undefined') {{
    defineGetter(Navigator.prototype, 'deviceMemory', () => cfg.deviceMemory);
    defineGetter(Navigator.prototype, 'hardwareConcurrency', () => cfg.hardwareConcurrency);
    defineGetter(Navigator.prototype, 'languages', () => frozenLangs);
    defineGetter(Navigator.prototype, 'webdriver', () => false);
  }}

  if (typeof Screen !== 'undefined') {{
    defineGetter(Screen.prototype, 'width', () => cfg.screenWidth);
    defineGetter(Screen.prototype, 'height', () => cfg.screenHeight);
    defineGetter(Screen.prototype, 'availWidth', () => cfg.availWidth);
    defineGetter(Screen.prototype, 'availHeight', () => cfg.availHeight);
    defineGetter(Screen.prototype, 'colorDepth', () => cfg.colorDepth);
  }}

  // --- 6. Optional WebRTC hard disable ---
  if (cfg.disableWebRtc) {{
    try {{
      Object.defineProperty(window, 'RTCPeerConnection', {{ value: undefined, configurable: true }});
      Object.defineProperty(window, 'webkitRTCPeerConnection', {{ value: undefined, configurable: true }});
    }} catch (_) {{}}
  }}
}})();
"#
    )
}
