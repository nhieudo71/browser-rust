use crate::ExtensionError;
use crate::manifest::RunAt;

/// Parsed `.user.js` metadata and script body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUserscript {
    pub name: String,
    pub version: String,
    pub description: String,
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub run_at: RunAt,
    pub code: String,
}

/// Parses a `.user.js` file containing a `==UserScript==` metadata block.
pub fn parse_userscript(source: &str, fallback_name: &str) -> Result<ParsedUserscript, ExtensionError> {
    let mut in_block = false;
    let mut found_block = false;
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut description = String::new();
    let mut matches = Vec::new();
    let mut exclude_matches = Vec::new();
    let mut includes = Vec::new();
    let mut excludes = Vec::new();
    let mut run_at = RunAt::DocumentIdle;

    for line in source.lines() {
        let trimmed = line.trim();
        if !in_block {
            if trimmed.contains("==UserScript==") {
                in_block = true;
                found_block = true;
            }
            continue;
        }

        if trimmed.contains("==/UserScript==") {
            break;
        }

        // Strip leading `//` comment prefix.
        let body = trimmed.strip_prefix("//").unwrap_or(trimmed).trim();
        if !body.starts_with('@') {
            continue;
        }

        let mut parts = body.splitn(2, char::is_whitespace);
        let directive = parts.next().unwrap_or("");
        let value = parts.next().unwrap_or("").trim();
        if value.is_empty() {
            continue;
        }

        match directive {
            "@name" => name = Some(value.to_string()),
            "@version" => version = Some(value.to_string()),
            "@description" => description = value.to_string(),
            "@match" => matches.push(value.to_string()),
            "@exclude-match" => exclude_matches.push(value.to_string()),
            "@include" => includes.push(value.to_string()),
            "@exclude" => excludes.push(value.to_string()),
            "@run-at" => run_at = RunAt::from_manifest_str(value),
            _ => {}
        }
    }

    if !found_block {
        return Err(ExtensionError::InvalidUserscript(
            "missing `==UserScript==` metadata block".to_string(),
        ));
    }

    Ok(ParsedUserscript {
        name: name.unwrap_or_else(|| fallback_name.to_string()),
        version: version.unwrap_or_else(|| "1.0.0".to_string()),
        description,
        matches,
        exclude_matches,
        includes,
        excludes,
        run_at,
        code: source.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_userscript_metadata_block() {
        let src = r#"
// ==UserScript==
// @name        Example Tweaker
// @version     2.1.0
// @description Tweaks example.com
// @match       https://example.com/*
// @include     http*://*.example.org/*
// @exclude     https://example.com/private/*
// @run-at      document-start
// ==/UserScript==

console.log("hello");
"#;

        let parsed = parse_userscript(src, "fallback.user.js").unwrap();
        assert_eq!(parsed.name, "Example Tweaker");
        assert_eq!(parsed.version, "2.1.0");
        assert_eq!(parsed.description, "Tweaks example.com");
        assert_eq!(parsed.matches, vec!["https://example.com/*"]);
        assert_eq!(parsed.includes, vec!["http*://*.example.org/*"]);
        assert_eq!(parsed.excludes, vec!["https://example.com/private/*"]);
        assert_eq!(parsed.run_at, RunAt::DocumentStart);
        assert!(parsed.code.contains("console.log(\"hello\");"));
    }

    #[test]
    fn rejects_script_without_metadata_block() {
        let err = parse_userscript("console.log(1);", "test.user.js").unwrap_err();
        assert!(err.to_string().contains("==UserScript=="));
    }
}
