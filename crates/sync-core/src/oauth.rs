use std::collections::HashMap;
use std::fmt;
use std::process::Command;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::{Url, form_urlencoded};

use crate::SyncError;

pub const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v3/userinfo";
pub const GOOGLE_REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
pub const GOOGLE_SYNC_SCOPES: &str =
    "openid email profile https://www.googleapis.com/auth/drive.appdata";

/// PKCE (`S256`) verifier, challenge, and CSRF `state` token for desktop OAuth 2.0.
#[derive(Clone)]
pub struct PkceChallenge {
    pub code_verifier: String,
    pub code_challenge: String,
    pub state: String,
}

impl fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceChallenge")
            .field("code_verifier", &"[REDACTED]")
            .field("code_challenge", &self.code_challenge)
            .field("state", &"[REDACTED]")
            .finish()
    }
}

impl PkceChallenge {
    /// Generate a fresh 32-byte cryptographically random `code_verifier`,
    /// its `S256` `code_challenge`, and a 32-byte random `state` token.
    pub fn generate() -> Result<Self, SyncError> {
        let rng = SystemRandom::new();
        let mut verifier_bytes = [0u8; 32];
        let mut state_bytes = [0u8; 32];
        rng.fill(&mut verifier_bytes)
            .map_err(|_| SyncError::Crypto("failed to generate PKCE verifier".into()))?;
        rng.fill(&mut state_bytes)
            .map_err(|_| SyncError::Crypto("failed to generate OAuth state".into()))?;

        let code_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
        let code_challenge = Self::derive_challenge(&code_verifier);
        let state = URL_SAFE_NO_PAD.encode(state_bytes);

        Ok(Self {
            code_verifier,
            code_challenge,
            state,
        })
    }

    /// Compute `BASE64URL_NO_PAD(SHA256(verifier))` per RFC 7636 (`S256`).
    pub fn derive_challenge(verifier: &str) -> String {
        let hash = digest::digest(&digest::SHA256, verifier.as_bytes());
        URL_SAFE_NO_PAD.encode(hash.as_ref())
    }
}

/// Build the Google OAuth 2.0 authorization URL with PKCE `S256` and `drive.appdata` scope.
pub fn build_auth_url(
    client_id: &str,
    redirect_uri: &str,
    pkce: &PkceChallenge,
) -> Result<String, SyncError> {
    if client_id.trim().is_empty() {
        return Err(SyncError::Auth("client_id must not be empty".into()));
    }
    if redirect_uri.trim().is_empty() {
        return Err(SyncError::Auth("redirect_uri must not be empty".into()));
    }

    let mut url = Url::parse(GOOGLE_AUTH_URL)?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", GOOGLE_SYNC_SCOPES)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("code_challenge", &pkce.code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &pkce.state);

    Ok(url.into())
}

/// Ephemeral loopback HTTP server (`127.0.0.1:0`) that captures the OAuth 2.0 redirect callback.
pub struct LoopbackCallbackServer {
    listener: TcpListener,
    redirect_uri: String,
}

impl LoopbackCallbackServer {
    /// Bind an ephemeral port on `127.0.0.1:0`.
    pub async fn bind() -> Result<Self, SyncError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}/oauth2/callback");
        Ok(Self {
            listener,
            redirect_uri,
        })
    }

    /// Returns `http://127.0.0.1:<port>/oauth2/callback`.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Wait up to `timeout` for the browser redirect to `/oauth2/callback`, validate `state`,
    /// return a clean HTML response to the browser, and yield the authorization `code`.
    pub async fn wait_for_code(
        self,
        expected_state: &str,
        timeout: Duration,
    ) -> Result<String, SyncError> {
        tokio::time::timeout(timeout, self.accept_loop(expected_state))
            .await
            .map_err(|_| SyncError::Timeout)?
    }

    async fn accept_loop(self, expected_state: &str) -> Result<String, SyncError> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                continue;
            }

            let request = String::from_utf8_lossy(&buf[..n]);
            let first_line = request.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let target = parts.next().unwrap_or("");

            if method != "GET" {
                let _ = write_http_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    "<h1>Method Not Allowed</h1>",
                )
                .await;
                continue;
            }

            let parsed = match Url::parse(&format!("http://127.0.0.1{target}")) {
                Ok(u) => u,
                Err(_) => {
                    let _ = write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "<h1>Invalid Callback Request</h1>",
                    )
                    .await;
                    continue;
                }
            };

            // Ignore auxiliary browser requests such as /favicon.ico.
            if parsed.path() != "/oauth2/callback" {
                let _ = write_http_response(&mut stream, "404 Not Found", "Not Found").await;
                continue;
            }

            let params: HashMap<String, String> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();

            if let Some(err) = params.get("error") {
                let desc = params
                    .get("error_description")
                    .map(String::as_str)
                    .unwrap_or(err.as_str());
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "<!doctype html><html><body><h2>Sign-in cancelled or failed</h2><p>You may close this tab and return to BrowserRust.</p></body></html>",
                )
                .await;
                return Err(SyncError::Auth(format!("oauth error: {err} ({desc})")));
            }

            let actual_state = params.get("state").cloned().unwrap_or_default();
            if actual_state != expected_state {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "<!doctype html><html><body><h2>Invalid OAuth state</h2><p>Please restart sign-in from BrowserRust.</p></body></html>",
                )
                .await;
                return Err(SyncError::InvalidState {
                    expected: expected_state.to_string(),
                    actual: actual_state,
                });
            }

            let code = match params.get("code").filter(|c| !c.is_empty()) {
                Some(code) => code.clone(),
                None => {
                    let _ = write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "<!doctype html><html><body><h2>Missing authorization code</h2></body></html>",
                    )
                    .await;
                    return Err(SyncError::Auth(
                        "callback missing authorization code".into(),
                    ));
                }
            };

            let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>BrowserRust Sign-In</title></head>\
                <body style=\"font-family:system-ui,sans-serif;text-align:center;padding:48px;\">\
                <h1>Signed in to BrowserRust &mdash; you may close this tab</h1>\
                <p>You can safely close this browser tab and return to BrowserRust.</p>\
                </body></html>";
            let _ = write_http_response(&mut stream, "200 OK", html).await;
            return Ok(code);
        }
    }
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    body: &str,
) -> Result<(), std::io::Error> {
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

/// OAuth 2.0 token endpoint response. Redacts secrets in [`fmt::Debug`].
#[derive(Clone, Serialize, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    pub expires_in: u64,
    pub token_type: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
}

impl fmt::Debug for OAuthTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokenResponse")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_in", &self.expires_in)
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .field("id_token", &self.id_token.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// Google OpenID Connect userinfo response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoogleUserInfo {
    pub sub: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub email_verified: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
}

/// Exchange an authorization code + PKCE `code_verifier` for OAuth tokens.
pub async fn exchange_code(
    client: &reqwest::Client,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<OAuthTokenResponse, SyncError> {
    let body = {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        serializer
            .append_pair("grant_type", "authorization_code")
            .append_pair("client_id", client_id)
            .append_pair("code", code)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_verifier", code_verifier);
        if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
            serializer.append_pair("client_secret", secret);
        }
        serializer.finish()
    };

    let resp = client
        .post(GOOGLE_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        let message = resp.text().await.unwrap_or_default();
        return Err(SyncError::Api {
            status: status.as_u16(),
            message,
        });
    }

    Ok(resp.json::<OAuthTokenResponse>().await?)
}

/// Refresh an expired access token using a stored `refresh_token`.
pub async fn refresh_access_token(
    client: &reqwest::Client,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
) -> Result<OAuthTokenResponse, SyncError> {
    let body = {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        serializer
            .append_pair("grant_type", "refresh_token")
            .append_pair("client_id", client_id)
            .append_pair("refresh_token", refresh_token);
        if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
            serializer.append_pair("client_secret", secret);
        }
        serializer.finish()
    };

    let resp = client
        .post(GOOGLE_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        let message = resp.text().await.unwrap_or_default();
        return Err(SyncError::Api {
            status: status.as_u16(),
            message,
        });
    }

    Ok(resp.json::<OAuthTokenResponse>().await?)
}

/// Fetch signed-in Google user profile via OpenID Connect `userinfo` endpoint.
pub async fn fetch_userinfo(
    client: &reqwest::Client,
    access_token: &str,
) -> Result<GoogleUserInfo, SyncError> {
    let resp = client
        .get(GOOGLE_USERINFO_URL)
        .bearer_auth(access_token)
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        let message = resp.text().await.unwrap_or_default();
        return Err(SyncError::Api {
            status: status.as_u16(),
            message,
        });
    }

    Ok(resp.json::<GoogleUserInfo>().await?)
}

/// Revoke a Google OAuth 2.0 access or refresh token.
pub async fn revoke_token(client: &reqwest::Client, token: &str) -> Result<(), SyncError> {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("token", token)
        .finish();

    let resp = client
        .post(GOOGLE_REVOKE_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        let message = resp.text().await.unwrap_or_default();
        return Err(SyncError::Api {
            status: status.as_u16(),
            message,
        });
    }

    Ok(())
}

/// Validate that `url` targets `https://accounts.google.com/` and open it in the system browser.
pub fn open_in_system_browser(url: &str) -> Result<(), SyncError> {
    if !url.starts_with("https://accounts.google.com/") {
        return Err(SyncError::InvalidUrl(
            "OAuth URL must start with https://accounts.google.com/".into(),
        ));
    }
    let parsed = Url::parse(url)?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("accounts.google.com") {
        return Err(SyncError::InvalidUrl(
            "OAuth URL host must be accounts.google.com".into(),
        ));
    }

    #[cfg(target_os = "windows")]
    {
        // Escape `&` so `cmd /C start` does not split query parameters into shell commands.
        let escaped = url.replace('&', "^&");
        Command::new("cmd")
            .args(["/C", "start", "", &escaped])
            .spawn()?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn()?;
        return Ok(());
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn pkce_challenge_format_and_determinism() {
        let pkce = PkceChallenge::generate().unwrap();
        // 32 random bytes base64url no-pad = 43 characters.
        assert_eq!(pkce.code_verifier.len(), 43);
        assert_eq!(pkce.code_challenge.len(), 43);
        assert_eq!(pkce.state.len(), 43);
        assert!(!pkce.code_verifier.contains('='));
        assert!(!pkce.code_challenge.contains('='));
        assert_eq!(
            PkceChallenge::derive_challenge(&pkce.code_verifier),
            pkce.code_challenge
        );

        // RFC 7636 Appendix B test vector:
        let rfc_verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(
            PkceChallenge::derive_challenge(rfc_verifier),
            expected_challenge
        );
    }

    #[test]
    fn build_auth_url_contains_required_params() {
        let pkce = PkceChallenge::generate().unwrap();
        let url_str = build_auth_url("test-client-id", "http://127.0.0.1:41234/oauth2/callback", &pkce)
            .unwrap();
        assert!(url_str.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));

        let parsed = Url::parse(&url_str).unwrap();
        let params: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        assert_eq!(params.get("client_id").map(String::as_str), Some("test-client-id"));
        assert_eq!(params.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(params.get("access_type").map(String::as_str), Some("offline"));
        assert_eq!(params.get("prompt").map(String::as_str), Some("consent"));
        assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
        assert_eq!(params.get("code_challenge"), Some(&pkce.code_challenge));
        assert_eq!(params.get("state"), Some(&pkce.state));
        assert_eq!(
            params.get("scope").map(String::as_str),
            Some(GOOGLE_SYNC_SCOPES)
        );
    }

    #[test]
    fn token_response_debug_redacts_secrets() {
        let resp = OAuthTokenResponse {
            access_token: "ya29.super-secret-access".into(),
            refresh_token: Some("1//super-secret-refresh".into()),
            expires_in: 3600,
            token_type: "Bearer".into(),
            scope: Some("openid".into()),
            id_token: Some("eyJ.super-secret-id".into()),
        };
        let dbg = format!("{resp:?}");
        assert!(!dbg.contains("super-secret-access"));
        assert!(!dbg.contains("super-secret-refresh"));
        assert!(!dbg.contains("super-secret-id"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn open_in_system_browser_rejects_non_google_url() {
        let err = open_in_system_browser("https://evil.example.com/phish").unwrap_err();
        assert!(matches!(err, SyncError::InvalidUrl(_)));
    }

    #[tokio::test]
    async fn loopback_callback_parses_code_and_returns_html() {
        let server = LoopbackCallbackServer::bind().await.unwrap();
        let redirect_uri = server.redirect_uri().to_string();
        let parsed = Url::parse(&redirect_uri).unwrap();
        let port = parsed.port().unwrap();
        let expected_state = "state-xyz-123";

        let server_task = tokio::spawn(async move {
            server
                .wait_for_code(expected_state, Duration::from_secs(5))
                .await
        });

        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET /oauth2/callback?code=abc123&state={expected_state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();

        let mut resp = String::new();
        client.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("Signed in to BrowserRust"));

        let code = server_task.await.unwrap().unwrap();
        assert_eq!(code, "abc123");
    }

    #[tokio::test]
    async fn loopback_callback_rejects_state_mismatch() {
        let server = LoopbackCallbackServer::bind().await.unwrap();
        let parsed = Url::parse(server.redirect_uri()).unwrap();
        let port = parsed.port().unwrap();

        let server_task = tokio::spawn(async move {
            server
                .wait_for_code("expected-state", Duration::from_secs(5))
                .await
        });

        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = "GET /oauth2/callback?code=abc123&state=wrong-state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        client.write_all(req.as_bytes()).await.unwrap();

        let mut resp = String::new();
        client.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 400 Bad Request"));

        let err = server_task.await.unwrap().unwrap_err();
        assert!(matches!(err, SyncError::InvalidState { .. }));
    }
}
