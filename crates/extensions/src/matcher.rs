use url::Url;

/// Iterative two-pointer glob matcher supporting `*` (zero or more of any character).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut p_idx, mut t_idx) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while t_idx < txt.len() {
        if p_idx < pat.len() && pat[p_idx] == txt[t_idx] {
            p_idx += 1;
            t_idx += 1;
        } else if p_idx < pat.len() && pat[p_idx] == '*' {
            star_idx = Some(p_idx);
            match_idx = t_idx;
            p_idx += 1;
        } else if let Some(s_idx) = star_idx {
            p_idx = s_idx + 1;
            match_idx += 1;
            t_idx = match_idx;
        } else {
            return false;
        }
    }

    while p_idx < pat.len() && pat[p_idx] == '*' {
        p_idx += 1;
    }

    p_idx == pat.len()
}

/// Evaluates a Chrome MV3 match pattern (e.g. `<all_urls>`, `*://*.example.com/*`,
/// `https://example.com/app/*`) against `target_url`.
pub fn matches_pattern(pattern: &str, target_url: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }

    let Ok(parsed) = Url::parse(target_url) else {
        return false;
    };
    let scheme = parsed.scheme();

    if pattern == "<all_urls>" {
        return matches!(scheme, "http" | "https" | "file");
    }

    let Some((scheme_pat, rest)) = pattern.split_once("://") else {
        return false;
    };

    let scheme_ok = match scheme_pat {
        "*" => matches!(scheme, "http" | "https"),
        "http" => scheme == "http",
        "https" => scheme == "https",
        "file" => scheme == "file",
        _ => false,
    };
    if !scheme_ok {
        return false;
    }

    let Some((host_pat, path_pat)) = rest.split_once('/') else {
        return false;
    };

    let host_ok = if scheme_pat == "file" && host_pat.is_empty() {
        parsed.host_str().unwrap_or("").is_empty()
    } else if host_pat == "*" {
        parsed.host_str().is_some_and(|h| !h.is_empty())
    } else if let Some(domain) = host_pat.strip_prefix("*.") {
        if domain.is_empty() || domain.contains('*') {
            return false;
        }
        let Some(host) = parsed.host_str() else {
            return false;
        };
        let host_lower = host.to_ascii_lowercase();
        let domain_lower = domain.to_ascii_lowercase();
        host_lower == domain_lower || host_lower.ends_with(&format!(".{domain_lower}"))
    } else if host_pat.contains('*') {
        return false;
    } else {
        parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(host_pat))
    };

    if !host_ok {
        return false;
    }

    let full_path = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    let expected_path = format!("/{path_pat}");
    glob_match(&expected_path, &full_path)
}

/// Evaluates a Userscript `@include` / `@exclude` glob pattern against normalized `target_url`
/// (HTTP/HTTPS only; `file:` is excluded).
pub fn matches_include_glob(pattern: &str, target_url: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    let Ok(parsed) = Url::parse(target_url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if pattern == "*" || pattern == "<all_urls>" {
        return true;
    }
    glob_match(pattern, parsed.as_str())
}

/// Evaluates separate strict `@match`/`@exclude-match` rules and Userscript `@include`/`@exclude`
/// globs without ever applying glob fallback to `@match` patterns.
pub fn matches_script_rules(
    matches: &[String],
    exclude_matches: &[String],
    include_globs: &[String],
    exclude_globs: &[String],
    target_url: &str,
) -> bool {
    let excluded = exclude_matches.iter().any(|ex| matches_pattern(ex, target_url))
        || exclude_globs
            .iter()
            .any(|ex| matches_include_glob(ex, target_url));
    if excluded {
        return false;
    }

    matches.iter().any(|pat| matches_pattern(pat, target_url))
        || include_globs
            .iter()
            .any(|pat| matches_include_glob(pat, target_url))
}

/// Returns `true` if `target_url` matches at least one include/match pattern and
/// none of the exclude patterns.
pub fn matches_rules(
    matches: &[String],
    excludes: &[String],
    target_url: &str,
    allow_include_globs: bool,
) -> bool {
    if allow_include_globs {
        matches_script_rules(matches, excludes, matches, excludes, target_url)
    } else {
        matches_script_rules(matches, excludes, &[], &[], target_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_urls_matches_http_and_https_only() {
        assert!(matches_pattern("<all_urls>", "https://example.com/foo"));
        assert!(matches_pattern("<all_urls>", "http://localhost:8080/"));
        assert!(!matches_pattern("<all_urls>", "about:blank"));
        assert!(!matches_pattern("<all_urls>", "javascript:void(0)"));
    }

    #[test]
    fn scheme_host_and_subdomain_wildcards() {
        assert!(matches_pattern("*://*.example.com/*", "https://example.com/"));
        assert!(matches_pattern(
            "*://*.example.com/*",
            "https://sub.example.com/path?a=1"
        ));
        assert!(matches_pattern(
            "*://*.example.com/*",
            "http://a.b.example.com/x"
        ));
        assert!(!matches_pattern(
            "*://*.example.com/*",
            "https://badexample.com/"
        ));
        assert!(!matches_pattern(
            "https://example.com/app/*",
            "http://example.com/app/home"
        ));
        assert!(matches_pattern(
            "https://example.com/app/*",
            "https://example.com/app/home"
        ));
        assert!(!matches_pattern(
            "https://example.com/app/*",
            "https://example.com/other"
        ));
    }

    #[test]
    fn glob_and_excludes_work_correctly() {
        let matches = vec!["*://*.example.com/*".to_string()];
        let excludes = vec!["https://admin.example.com/*".to_string()];
        assert!(matches_rules(
            &matches,
            &excludes,
            "https://docs.example.com/guide",
            false
        ));
        assert!(!matches_rules(
            &matches,
            &excludes,
            "https://admin.example.com/settings",
            false
        ));

        let us_includes = vec!["http*://news.ycombinator.com/*".to_string()];
        assert!(matches_rules(
            &us_includes,
            &[],
            "https://news.ycombinator.com/item?id=1",
            true
        ));

        // Strict @match must NOT match attacker domain containing `.bank.com` in path or query,
        // and must NOT match `file:` URLs.
        assert!(!matches_script_rules(
            &["https://*.bank.com/*".to_string()],
            &[],
            &[],
            &[],
            "https://evil.com/.bank.com/?x=://bank.com/"
        ));
        assert!(!matches_script_rules(
            &[],
            &[],
            &["*".to_string()],
            &[],
            "file:///C:/Users/secret.html"
        ));
        assert!(!matches_script_rules(
            &["https://example.com/*".to_string()],
            &["https://example.com/private/*".to_string()],
            &[],
            &[],
            "https://example.com/private/settings"
        ));
    }
}
