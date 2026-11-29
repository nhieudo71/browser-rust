use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ExtensionError;

/// When a content script should be injected relative to document lifecycle.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RunAt {
    DocumentStart,
    DocumentEnd,
    #[default]
    DocumentIdle,
}

impl RunAt {
    pub fn from_manifest_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "document_start" | "document-start" => Self::DocumentStart,
            "document_end" | "document-end" => Self::DocumentEnd,
            _ => Self::DocumentIdle,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RawManifestAction {
    #[serde(default)]
    default_popup: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawContentScript {
    #[serde(default)]
    matches: Vec<String>,
    #[serde(default)]
    exclude_matches: Vec<String>,
    #[serde(default)]
    js: Vec<String>,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    run_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawMv3Manifest {
    manifest_version: u32,
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    content_scripts: Vec<RawContentScript>,
    #[serde(default)]
    action: Option<RawManifestAction>,
}

/// A single resolved MV3 `content_scripts` entry with loaded JS/CSS sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentScriptRule {
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub js_sources: Vec<String>,
    pub css_sources: Vec<String>,
    pub run_at: RunAt,
}

/// Parsed Manifest V3 unpacked extension metadata and content scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMv3Manifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub content_scripts: Vec<ContentScriptRule>,
    pub popup_path: Option<PathBuf>,
}

fn resolve_relative_asset(base_dir: &Path, rel: &str) -> Result<PathBuf, ExtensionError> {
    let rel_path = Path::new(rel.trim());
    if rel_path.is_absolute() {
        return Err(ExtensionError::InvalidManifest(format!(
            "asset path must be relative: {rel}"
        )));
    }
    for comp in rel_path.components() {
        if matches!(comp, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err(ExtensionError::InvalidManifest(format!(
                "asset path escapes extension directory: {rel}"
            )));
        }
    }
    Ok(base_dir.join(rel_path))
}

/// Reads and parses `manifest.json` from an unpacked MV3 extension directory,
/// loading all referenced `js` and `css` files.
pub fn parse_mv3_dir(dir: &Path) -> Result<ParsedMv3Manifest, ExtensionError> {
    let manifest_path = dir.join("manifest.json");
    if !manifest_path.is_file() {
        return Err(ExtensionError::InvalidManifest(format!(
            "manifest.json not found in {}",
            dir.display()
        )));
    }

    let raw_json = std::fs::read_to_string(&manifest_path)?;
    let raw: RawMv3Manifest = serde_json::from_str(&raw_json)?;

    if raw.manifest_version != 3 {
        return Err(ExtensionError::InvalidManifest(format!(
            "unsupported manifest_version {} (expected 3)",
            raw.manifest_version
        )));
    }

    let name = raw.name.trim().to_string();
    let version = raw.version.trim().to_string();
    if name.is_empty() || version.is_empty() {
        return Err(ExtensionError::InvalidManifest(
            "manifest.json must specify non-empty `name` and `version`".to_string(),
        ));
    }

    let mut content_scripts = Vec::with_capacity(raw.content_scripts.len());
    for entry in raw.content_scripts {
        let mut js_sources = Vec::with_capacity(entry.js.len());
        for rel_js in &entry.js {
            let full = resolve_relative_asset(dir, rel_js)?;
            js_sources.push(std::fs::read_to_string(&full).map_err(|e| {
                ExtensionError::InvalidManifest(format!(
                    "failed to read content script `{rel_js}`: {e}"
                ))
            })?);
        }

        let mut css_sources = Vec::with_capacity(entry.css.len());
        for rel_css in &entry.css {
            let full = resolve_relative_asset(dir, rel_css)?;
            css_sources.push(std::fs::read_to_string(&full).map_err(|e| {
                ExtensionError::InvalidManifest(format!(
                    "failed to read content CSS `{rel_css}`: {e}"
                ))
            })?);
        }

        let run_at = entry
            .run_at
            .as_deref()
            .map(RunAt::from_manifest_str)
            .unwrap_or(RunAt::DocumentIdle);

        content_scripts.push(ContentScriptRule {
            matches: entry.matches,
            exclude_matches: entry.exclude_matches,
            js_sources,
            css_sources,
            run_at,
        });
    }

    let popup_path = match raw.action.and_then(|a| a.default_popup) {
        Some(rel) if !rel.trim().is_empty() => Some(resolve_relative_asset(dir, &rel)?),
        _ => None,
    };

    Ok(ParsedMv3Manifest {
        name,
        version,
        description: raw.description.unwrap_or_default().trim().to_string(),
        content_scripts,
        popup_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_ext_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("browserrust_mv3_{tag}_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_valid_mv3_manifest_and_assets() {
        let dir = temp_ext_dir("valid");
        std::fs::write(
            dir.join("manifest.json"),
            r#"{
                "manifest_version": 3,
                "name": "Dark Reader Lite",
                "version": "1.2.3",
                "description": "Simple dark theme",
                "action": { "default_popup": "popup.html" },
                "content_scripts": [
                    {
                        "matches": ["https://*.example.com/*"],
                        "exclude_matches": ["https://admin.example.com/*"],
                        "css": ["style.css"],
                        "js": ["content.js"],
                        "run_at": "document_end"
                    }
                ]
            }"#,
        )
        .unwrap();
        std::fs::write(dir.join("style.css"), "body { background: #111; }").unwrap();
        std::fs::write(dir.join("content.js"), "console.log('hi');").unwrap();
        std::fs::write(dir.join("popup.html"), "<h1>Popup</h1>").unwrap();

        let parsed = parse_mv3_dir(&dir).unwrap();
        assert_eq!(parsed.name, "Dark Reader Lite");
        assert_eq!(parsed.version, "1.2.3");
        assert_eq!(parsed.description, "Simple dark theme");
        assert_eq!(parsed.popup_path, Some(dir.join("popup.html")));
        assert_eq!(parsed.content_scripts.len(), 1);
        assert_eq!(parsed.content_scripts[0].run_at, RunAt::DocumentEnd);
        assert_eq!(
            parsed.content_scripts[0].css_sources,
            vec!["body { background: #111; }"]
        );
        assert_eq!(
            parsed.content_scripts[0].js_sources,
            vec!["console.log('hi');"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_mv3_manifest() {
        let dir = temp_ext_dir("mv2");
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"manifest_version": 2, "name": "Old", "version": "1.0"}"#,
        )
        .unwrap();
        let err = parse_mv3_dir(&dir).unwrap_err();
        assert!(err.to_string().contains("manifest_version"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
