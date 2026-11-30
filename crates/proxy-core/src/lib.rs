use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_socks::tcp::Socks5Stream;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const IP_API_URL: &str =
    "http://ip-api.com/json/?fields=status,message,country,countryCode,timezone,lat,lon,query";
const IP_WHOIS_URL: &str = "https://ipwho.is/";

/// Supported upstream proxy protocol schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyScheme {
    Http,
    Https,
    Socks5,
}

impl ProxyScheme {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProxyScheme::Http => "http",
            ProxyScheme::Https => "https",
            ProxyScheme::Socks5 => "socks5",
        }
    }
}

impl fmt::Display for ProxyScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProxyScheme {
    type Err = ProxyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "http" => Ok(ProxyScheme::Http),
            "https" => Ok(ProxyScheme::Https),
            "socks5" | "socks5h" => Ok(ProxyScheme::Socks5),
            other => Err(ProxyError::ParseError(format!(
                "unsupported proxy scheme: {other}"
            ))),
        }
    }
}

/// Errors produced by proxy parsing, validation, forwarding, or health checking.
#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("invalid proxy configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid proxy format: {0}")]
    ParseError(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http client error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("socks5 error: {0}")]
    Socks5(String),
    #[error("proxy check failed: {0}")]
    CheckFailed(String),
}

/// Upstream proxy configuration.
///
/// The `Debug` implementation intentionally redacts `password` so credentials
/// never leak into logs or panic traces.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_password = self.password.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("ProxyConfig")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &redacted_password)
            .finish()
    }
}

impl ProxyConfig {
    /// Validates host, port, and credentials against empty values and control-character/CRLF injection.
    pub fn validate(&self) -> Result<(), ProxyError> {
        if self.host.trim().is_empty() {
            return Err(ProxyError::InvalidConfig("host must not be empty".into()));
        }
        if self.port == 0 {
            return Err(ProxyError::InvalidConfig("port must not be 0".into()));
        }
        if self
            .host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '@')
        {
            return Err(ProxyError::InvalidConfig(
                "host contains forbidden characters".into(),
            ));
        }
        if let Some(ref user) = self.username {
            if user.chars().any(|c| c.is_control()) {
                return Err(ProxyError::InvalidConfig(
                    "username contains control characters".into(),
                ));
            }
        }
        if let Some(ref pass) = self.password {
            if pass.chars().any(|c| c.is_control()) {
                return Err(ProxyError::InvalidConfig(
                    "password contains control characters".into(),
                ));
            }
        }
        Ok(())
    }

    /// Parses common anti-detect proxy line formats:
    /// - `scheme://user:pass@host:port`
    /// - `scheme://host:port`
    /// - `host:port:user:pass` (defaults to `Http`)
    /// - `host:port` (defaults to `Http`)
    pub fn parse_line(line: &str) -> Result<Self, ProxyError> {
        if line.chars().any(|c| c.is_control()) {
            return Err(ProxyError::InvalidConfig(
                "proxy line contains control characters or CRLF".into(),
            ));
        }

        let trimmed = line.trim_matches(' ');
        if trimmed.is_empty() {
            return Err(ProxyError::ParseError("empty proxy line".into()));
        }

        let config = if let Some((scheme_str, _)) = trimmed.split_once("://") {
            let scheme = ProxyScheme::from_str(scheme_str)?;
            let parsed = url::Url::parse(trimmed)
                .map_err(|e| ProxyError::ParseError(format!("invalid proxy URL: {e}")))?;

            let host = parsed
                .host_str()
                .ok_or_else(|| ProxyError::ParseError("missing host in proxy URL".into()))?
                .to_string();

            let port = parsed
                .port_or_known_default()
                .ok_or_else(|| ProxyError::ParseError("missing port in proxy URL".into()))?;

            let raw_user = parsed.username();
            let username = if !raw_user.is_empty() || parsed.password().is_some() {
                Some(raw_user.to_string())
            } else {
                None
            };
            let password = parsed.password().map(|p| p.to_string());

            Self {
                scheme,
                host,
                port,
                username,
                password,
            }
        } else {
            parse_colon_format(trimmed)?
        };

        config.validate()?;
        Ok(config)
    }

    fn basic_auth_header_value(&self) -> Option<String> {
        let user = self.username.as_deref()?;
        let pass = self.password.as_deref().unwrap_or("");
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        Some(format!("Basic {encoded}"))
    }
}

fn parse_colon_format(input: &str) -> Result<ProxyConfig, ProxyError> {
    // Support bracketed IPv6 like `[::1]:8080` or `[::1]:8080:user:pass`
    if let Some(rest) = input.strip_prefix('[') {
        let (host_part, after_bracket) = rest
            .split_once("]:")
            .ok_or_else(|| ProxyError::ParseError("invalid IPv6 proxy format".into()))?;
        let host = format!("[{host_part}]");
        return parse_port_and_creds(host, after_bracket);
    }

    let (host, rest) = input
        .split_once(':')
        .ok_or_else(|| ProxyError::ParseError("expected host:port format".into()))?;
    parse_port_and_creds(host.to_string(), rest)
}

fn parse_port_and_creds(host: String, rest: &str) -> Result<ProxyConfig, ProxyError> {
    let mut parts = rest.splitn(3, ':');
    let port_str = parts
        .next()
        .ok_or_else(|| ProxyError::ParseError("missing port".into()))?;
    let port: u16 = port_str
        .parse()
        .map_err(|_| ProxyError::ParseError(format!("invalid port: {port_str}")))?;

    let (username, password) = match (parts.next(), parts.next()) {
        (None, None) => (None, None),
        (Some(user), Some(pass)) => (Some(user.to_string()), Some(pass.to_string())),
        (Some(_), None) => {
            return Err(ProxyError::ParseError(
                "expected host:port:user:pass format".into(),
            ));
        }
        (None, Some(_)) => unreachable!(),
    };

    Ok(ProxyConfig {
        scheme: ProxyScheme::Http,
        host,
        port,
        username,
        password,
    })
}

/// Result returned by [`check_proxy`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ProxyCheckResult {
    pub ip: String,
    pub country: String,
    pub country_code: String,
    pub timezone: String,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub latency_ms: u64,
}

/// Local HTTP proxy forwarder bound strictly to `127.0.0.1:0` that tunnels traffic
/// to an upstream HTTP, HTTPS, or SOCKS5 proxy (with optional authentication).
pub struct LocalProxyForwarder {
    local_addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task_handle: Option<JoinHandle<()>>,
}

impl LocalProxyForwarder {
    /// Starts a new local proxy forwarder on `127.0.0.1:0`.
    pub async fn start(upstream: ProxyConfig) -> Result<Self, ProxyError> {
        upstream.validate()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local_addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let upstream = Arc::new(upstream);

        let task_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => {
                        break;
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let cfg = Arc::clone(&upstream);
                                tokio::spawn(async move {
                                    let _ = handle_client(stream, cfg).await;
                                });
                            }
                            Err(_) => {
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shutdown_tx: Some(shutdown_tx),
            task_handle: Some(task_handle),
        })
    }

    /// Returns the local ephemeral address (`127.0.0.1:<port>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the Chromium/Edge CLI argument for routing browser traffic through this forwarder.
    pub fn browser_arg(&self) -> String {
        format!("--proxy-server=http://{}", self.local_addr)
    }

    /// Takes the raw oneshot shutdown sender if the caller wants to trigger shutdown externally.
    pub fn take_shutdown_handle(&mut self) -> Option<oneshot::Sender<()>> {
        self.shutdown_tx.take()
    }

    /// Stops the accept loop and releases the listening socket cleanly.
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.task_handle.take() {
            handle.abort();
        }
    }
}

impl Drop for LocalProxyForwarder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn handle_client(mut client: TcpStream, upstream: Arc<ProxyConfig>) -> Result<(), ProxyError> {
    let (raw_head, leftover) = match read_http_head(&mut client).await {
        Ok(Some(res)) => res,
        Ok(None) => return Ok(()),
        Err(e) => {
            let _ = send_error_response(&mut client, "400 Bad Request").await;
            return Err(e);
        }
    };

    let head_str = std::str::from_utf8(&raw_head)
        .map_err(|_| ProxyError::ParseError("non-UTF8 HTTP request header".into()))?;

    let mut lines = head_str.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| ProxyError::ParseError("missing HTTP request line".into()))?;

    let mut req_parts = request_line.split_whitespace();
    let method = req_parts
        .next()
        .ok_or_else(|| ProxyError::ParseError("missing HTTP method".into()))?;
    let target = req_parts
        .next()
        .ok_or_else(|| ProxyError::ParseError("missing HTTP target".into()))?;
    let version = req_parts.next().unwrap_or("HTTP/1.1");

    let headers: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();

    if method.eq_ignore_ascii_case("CONNECT") {
        handle_connect(client, upstream, target, version, &headers, &leftover).await
    } else {
        handle_plain_http(client, upstream, method, target, version, &headers, &leftover).await
    }
}

async fn handle_connect(
    mut client: TcpStream,
    upstream: Arc<ProxyConfig>,
    target: &str,
    version: &str,
    headers: &[&str],
    leftover: &[u8],
) -> Result<(), ProxyError> {
    match upstream.scheme {
        ProxyScheme::Socks5 => {
            let (target_host, target_port) = split_host_port(target, 443)?;
            let mut upstream_stream =
                connect_socks5(&upstream, &target_host, target_port).await?;

            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            client.flush().await?;

            if !leftover.is_empty() {
                upstream_stream.write_all(leftover).await?;
            }

            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream_stream).await;
            Ok(())
        }
        ProxyScheme::Http | ProxyScheme::Https => {
            let mut upstream_stream = match TcpStream::connect((upstream.host.as_str(), upstream.port)).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = send_error_response(&mut client, "502 Bad Gateway").await;
                    return Err(ProxyError::Io(e));
                }
            };

            let mut out = format!("CONNECT {target} {version}\r\n");
            for h in headers {
                if !is_header_named(h, "proxy-authorization") {
                    out.push_str(h);
                    out.push_str("\r\n");
                }
            }
            if let Some(auth) = upstream.basic_auth_header_value() {
                out.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
            }
            out.push_str("\r\n");

            upstream_stream.write_all(out.as_bytes()).await?;
            if !leftover.is_empty() {
                upstream_stream.write_all(leftover).await?;
            }
            upstream_stream.flush().await?;

            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream_stream).await;
            Ok(())
        }
    }
}

async fn handle_plain_http(
    mut client: TcpStream,
    upstream: Arc<ProxyConfig>,
    method: &str,
    target: &str,
    version: &str,
    headers: &[&str],
    leftover: &[u8],
) -> Result<(), ProxyError> {
    match upstream.scheme {
        ProxyScheme::Socks5 => {
            let parsed = url::Url::parse(target).map_err(|e| {
                ProxyError::ParseError(format!("invalid HTTP proxy request URL '{target}': {e}"))
            })?;
            let host = parsed
                .host_str()
                .ok_or_else(|| ProxyError::ParseError("missing host in HTTP request URL".into()))?
                .to_string();
            let port = parsed.port_or_known_default().unwrap_or(80);

            let mut path_and_query = parsed.path().to_string();
            if path_and_query.is_empty() {
                path_and_query.push('/');
            }
            if let Some(q) = parsed.query() {
                path_and_query.push('?');
                path_and_query.push_str(q);
            }

            let mut upstream_stream = match connect_socks5(&upstream, &host, port).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = send_error_response(&mut client, "502 Bad Gateway").await;
                    return Err(e);
                }
            };

            let mut out = format!("{method} {path_and_query} {version}\r\n");
            let mut has_host = false;
            for h in headers {
                if is_header_named(h, "proxy-authorization")
                    || is_header_named(h, "proxy-connection")
                {
                    continue;
                }
                if is_header_named(h, "host") {
                    has_host = true;
                }
                out.push_str(h);
                out.push_str("\r\n");
            }
            if !has_host {
                if port == 80 {
                    out.push_str(&format!("Host: {host}\r\n"));
                } else {
                    out.push_str(&format!("Host: {host}:{port}\r\n"));
                }
            }
            out.push_str("\r\n");

            upstream_stream.write_all(out.as_bytes()).await?;
            if !leftover.is_empty() {
                upstream_stream.write_all(leftover).await?;
            }
            upstream_stream.flush().await?;

            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream_stream).await;
            Ok(())
        }
        ProxyScheme::Http | ProxyScheme::Https => {
            let mut upstream_stream = match TcpStream::connect((upstream.host.as_str(), upstream.port)).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = send_error_response(&mut client, "502 Bad Gateway").await;
                    return Err(ProxyError::Io(e));
                }
            };

            let mut out = format!("{method} {target} {version}\r\n");
            for h in headers {
                if !is_header_named(h, "proxy-authorization") {
                    out.push_str(h);
                    out.push_str("\r\n");
                }
            }
            if let Some(auth) = upstream.basic_auth_header_value() {
                out.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
            }
            out.push_str("\r\n");

            upstream_stream.write_all(out.as_bytes()).await?;
            if !leftover.is_empty() {
                upstream_stream.write_all(leftover).await?;
            }
            upstream_stream.flush().await?;

            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream_stream).await;
            Ok(())
        }
    }
}

async fn connect_socks5(
    upstream: &ProxyConfig,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, ProxyError> {
    let proxy_addr = (upstream.host.as_str(), upstream.port);
    let target_addr = (target_host, target_port);

    let stream = if let Some(ref user) = upstream.username {
        let pass = upstream.password.as_deref().unwrap_or("");
        Socks5Stream::connect_with_password(proxy_addr, target_addr, user, pass)
            .await
            .map_err(|e| ProxyError::Socks5(e.to_string()))?
    } else {
        Socks5Stream::connect(proxy_addr, target_addr)
            .await
            .map_err(|e| ProxyError::Socks5(e.to_string()))?
    };

    Ok(stream.into_inner())
}

async fn read_http_head(stream: &mut TcpStream) -> Result<Option<(Vec<u8>, Vec<u8>)>, ProxyError> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 2048];

    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(ProxyError::ParseError(
                "unexpected EOF before end of HTTP headers".into(),
            ));
        }

        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&buf) {
            let head = buf[..pos].to_vec();
            let leftover = buf[pos + 4..].to_vec();
            return Ok(Some((head, leftover)));
        }

        if buf.len() > MAX_HEADER_BYTES {
            return Err(ProxyError::ParseError(
                "HTTP request headers exceed maximum size".into(),
            ));
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn is_header_named(line: &str, name: &str) -> bool {
    line.split_once(':')
        .map(|(k, _)| k.trim().eq_ignore_ascii_case(name))
        .unwrap_or(false)
}

fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16), ProxyError> {
    if let Some(rest) = authority.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            let port = if let Some(port_str) = after.strip_prefix(':') {
                port_str
                    .parse::<u16>()
                    .map_err(|_| ProxyError::ParseError(format!("invalid port: {port_str}")))?
            } else {
                default_port
            };
            return Ok((host.to_string(), port));
        }
        return Err(ProxyError::ParseError(format!(
            "invalid IPv6 target: {authority}"
        )));
    }

    if let Some((host, port_str)) = authority.rsplit_once(':') {
        let port = port_str
            .parse::<u16>()
            .map_err(|_| ProxyError::ParseError(format!("invalid port: {port_str}")))?;
        Ok((host.to_string(), port))
    } else {
        Ok((authority.to_string(), default_port))
    }
}

async fn send_error_response(stream: &mut TcpStream, status: &str) -> Result<(), std::io::Error> {
    let resp = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

#[derive(Deserialize)]
struct IpApiResponse {
    status: String,
    message: Option<String>,
    country: Option<String>,
    #[serde(rename = "countryCode")]
    country_code: Option<String>,
    timezone: Option<String>,
    lat: Option<f64>,
    lon: Option<f64>,
    query: Option<String>,
}

#[derive(Deserialize)]
struct IpWhoIsTimezone {
    id: Option<String>,
}

#[derive(Deserialize)]
struct IpWhoIsResponse {
    success: Option<bool>,
    message: Option<String>,
    ip: Option<String>,
    country: Option<String>,
    country_code: Option<String>,
    timezone: Option<IpWhoIsTimezone>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

/// Checks an upstream proxy by routing an IP geolocation lookup through a temporary
/// [`LocalProxyForwarder`].
///
/// Queries `ip-api.com` first and falls back to `https://ipwho.is/` on failure.
pub async fn check_proxy(
    config: &ProxyConfig,
    timeout: Duration,
) -> Result<ProxyCheckResult, ProxyError> {
    config.validate()?;

    let mut forwarder = LocalProxyForwarder::start(config.clone()).await?;
    let proxy_url = format!("http://{}", forwarder.local_addr());

    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(&proxy_url)?)
        .timeout(timeout)
        .build()?;

    let result = query_geo_providers(&client).await;
    forwarder.shutdown();
    result
}

async fn query_geo_providers(client: &reqwest::Client) -> Result<ProxyCheckResult, ProxyError> {
    let primary_err = match query_ip_api(client).await {
        Ok(res) => return Ok(res),
        Err(e) => e,
    };

    match query_ip_whois(client).await {
        Ok(res) => Ok(res),
        Err(fallback_err) => Err(ProxyError::CheckFailed(format!(
            "primary (ip-api.com) failed: {primary_err}; fallback (ipwho.is) failed: {fallback_err}"
        ))),
    }
}

async fn query_ip_api(client: &reqwest::Client) -> Result<ProxyCheckResult, ProxyError> {
    let start = Instant::now();
    let resp = client.get(IP_API_URL).send().await?.error_for_status()?;
    let data: IpApiResponse = resp.json().await?;
    let latency_ms = start.elapsed().as_millis() as u64;

    if data.status != "success" {
        return Err(ProxyError::CheckFailed(
            data.message
                .unwrap_or_else(|| format!("ip-api status: {}", data.status)),
        ));
    }

    let ip = data
        .query
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProxyError::CheckFailed("ip-api response missing ip".into()))?;

    Ok(ProxyCheckResult {
        ip,
        country: data.country.unwrap_or_default(),
        country_code: data.country_code.unwrap_or_default(),
        timezone: data.timezone.unwrap_or_default(),
        latitude: data.lat,
        longitude: data.lon,
        latency_ms,
    })
}

async fn query_ip_whois(client: &reqwest::Client) -> Result<ProxyCheckResult, ProxyError> {
    let start = Instant::now();
    let resp = client.get(IP_WHOIS_URL).send().await?.error_for_status()?;
    let data: IpWhoIsResponse = resp.json().await?;
    let latency_ms = start.elapsed().as_millis() as u64;

    if data.success == Some(false) {
        return Err(ProxyError::CheckFailed(
            data.message
                .unwrap_or_else(|| "ipwho.is returned success=false".into()),
        ));
    }

    let ip = data
        .ip
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProxyError::CheckFailed("ipwho.is response missing ip".into()))?;

    Ok(ProxyCheckResult {
        ip,
        country: data.country.unwrap_or_default(),
        country_code: data.country_code.unwrap_or_default(),
        timezone: data.timezone.and_then(|tz| tz.id).unwrap_or_default(),
        latitude: data.latitude,
        longitude: data.longitude,
        latency_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[test]
    fn parse_line_supports_all_four_formats() {
        let p1 = ProxyConfig::parse_line("socks5://alice:s3cr3t@10.0.0.1:1080").unwrap();
        assert_eq!(p1.scheme, ProxyScheme::Socks5);
        assert_eq!(p1.host, "10.0.0.1");
        assert_eq!(p1.port, 1080);
        assert_eq!(p1.username.as_deref(), Some("alice"));
        assert_eq!(p1.password.as_deref(), Some("s3cr3t"));

        let p2 = ProxyConfig::parse_line("https://proxy.example.com:8443").unwrap();
        assert_eq!(p2.scheme, ProxyScheme::Https);
        assert_eq!(p2.host, "proxy.example.com");
        assert_eq!(p2.port, 8443);
        assert_eq!(p2.username, None);
        assert_eq!(p2.password, None);

        let p3 = ProxyConfig::parse_line("192.168.1.50:8080:bob:pa:ss").unwrap();
        assert_eq!(p3.scheme, ProxyScheme::Http);
        assert_eq!(p3.host, "192.168.1.50");
        assert_eq!(p3.port, 8080);
        assert_eq!(p3.username.as_deref(), Some("bob"));
        assert_eq!(p3.password.as_deref(), Some("pa:ss"));

        let p4 = ProxyConfig::parse_line("127.0.0.1:3128").unwrap();
        assert_eq!(p4.scheme, ProxyScheme::Http);
        assert_eq!(p4.host, "127.0.0.1");
        assert_eq!(p4.port, 3128);
        assert_eq!(p4.username, None);
        assert_eq!(p4.password, None);
    }

    #[test]
    fn rejects_crlf_injection_and_invalid_configs() {
        assert!(ProxyConfig::parse_line("http://user:pass\r\nX-Evil: 1@host:8080").is_err());
        assert!(ProxyConfig::parse_line("host.com:8080:user:pass\r\nInjected: yes").is_err());
        assert!(ProxyConfig::parse_line("host\n.com:8080").is_err());
        assert!(ProxyConfig::parse_line("127.0.0.1:0").is_err());

        let bad_host = ProxyConfig {
            scheme: ProxyScheme::Http,
            host: "example.com\r\nEvil: 1".into(),
            port: 8080,
            username: None,
            password: None,
        };
        assert!(bad_host.validate().is_err());

        let bad_pass = ProxyConfig {
            scheme: ProxyScheme::Http,
            host: "example.com".into(),
            port: 8080,
            username: Some("user".into()),
            password: Some("pass\r\n".into()),
        };
        assert!(bad_pass.validate().is_err());

        let empty_host = ProxyConfig {
            scheme: ProxyScheme::Http,
            host: "   ".into(),
            port: 8080,
            username: None,
            password: None,
        };
        assert!(empty_host.validate().is_err());
    }

    #[test]
    fn debug_redacts_password() {
        let cfg = ProxyConfig {
            scheme: ProxyScheme::Socks5,
            host: "proxy.internal".into(),
            port: 1080,
            username: Some("admin".into()),
            password: Some("SuperSecretPassword123!".into()),
        };

        let dbg = format!("{cfg:?}");
        let pretty = format!("{cfg:#?}");
        assert!(!dbg.contains("SuperSecretPassword123!"));
        assert!(!pretty.contains("SuperSecretPassword123!"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("admin"));
    }

    async fn spawn_tcp_echo_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    loop {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if socket.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn loopback_http_proxy_connect_with_auth_and_shutdown() {
        let echo_addr = spawn_tcp_echo_server().await;

        let expected_auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("testuser:testpass")
        );
        let (auth_tx, auth_rx) = oneshot::channel::<bool>();
        let auth_tx = Arc::new(tokio::sync::Mutex::new(Some(auth_tx)));

        // Mock upstream HTTP proxy verifying Proxy-Authorization header.
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let expected_auth_clone = expected_auth.clone();
        let auth_tx_clone = Arc::clone(&auth_tx);
        tokio::spawn(async move {
            if let Ok((mut client, _)) = upstream_listener.accept().await {
                let (head, leftover) = read_http_head(&mut client).await.unwrap().unwrap();
                let head_str = std::str::from_utf8(&head).unwrap();
                let mut lines = head_str.split("\r\n");
                let req_line = lines.next().unwrap();
                let target = req_line.split_whitespace().nth(1).unwrap();

                let auth_ok = lines.any(|line| {
                    line.split_once(':')
                        .map(|(k, v)| {
                            k.trim().eq_ignore_ascii_case("proxy-authorization")
                                && v.trim() == expected_auth_clone
                        })
                        .unwrap_or(false)
                });
                if let Some(tx) = auth_tx_clone.lock().await.take() {
                    let _ = tx.send(auth_ok);
                }
                assert!(auth_ok, "missing or invalid Proxy-Authorization header");

                let mut target_stream = TcpStream::connect(target).await.unwrap();
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .unwrap();
                if !leftover.is_empty() {
                    target_stream.write_all(&leftover).await.unwrap();
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut target_stream).await;
            }
        });

        let cfg = ProxyConfig {
            scheme: ProxyScheme::Http,
            host: "127.0.0.1".into(),
            port: upstream_addr.port(),
            username: Some("testuser".into()),
            password: Some("testpass".into()),
        };

        let mut forwarder = LocalProxyForwarder::start(cfg).await.unwrap();
        assert_eq!(
            forwarder.browser_arg(),
            format!("--proxy-server=http://{}", forwarder.local_addr())
        );

        // Connect to local forwarder and issue HTTP CONNECT.
        let mut client = TcpStream::connect(forwarder.local_addr()).await.unwrap();
        let connect_req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        client.write_all(connect_req.as_bytes()).await.unwrap();

        let (resp_head, _) = read_http_head(&mut client).await.unwrap().unwrap();
        let resp_str = std::str::from_utf8(&resp_head).unwrap();
        assert!(
            resp_str.starts_with("HTTP/1.1 200"),
            "unexpected CONNECT response: {resp_str}"
        );

        let payload = b"hello through http proxy";
        client.write_all(payload).await.unwrap();
        let mut echoed = vec![0u8; payload.len()];
        client.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, payload);

        assert!(auth_rx.await.unwrap());

        let bound_addr = forwarder.local_addr();
        forwarder.shutdown();
        tokio::task::yield_now().await;
        // Brief check that forwarder stopped accepting new connections.
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(TcpStream::connect(bound_addr).await.is_err());
    }

    #[tokio::test]
    async fn loopback_socks5_upstream_with_rfc1929_auth() {
        let echo_addr = spawn_tcp_echo_server().await;
        let (auth_tx, auth_rx) = oneshot::channel::<(String, String)>();
        let auth_tx = Arc::new(tokio::sync::Mutex::new(Some(auth_tx)));

        // Mock SOCKS5 server implementing RFC 1928 + RFC 1929 username/password auth.
        let socks_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socks_addr = socks_listener.local_addr().unwrap();
        let auth_tx_clone = Arc::clone(&auth_tx);
        tokio::spawn(async move {
            if let Ok((mut s, _)) = socks_listener.accept().await {
                // 1. Greeting: VER(1) | NMETHODS(1) | METHODS(NMETHODS)
                let mut header = [0u8; 2];
                s.read_exact(&mut header).await.unwrap();
                assert_eq!(header[0], 0x05);
                let mut methods = vec![0u8; header[1] as usize];
                s.read_exact(&mut methods).await.unwrap();
                assert!(methods.contains(&0x02), "client did not offer user/pass auth");
                // Select method 0x02 (Username/Password)
                s.write_all(&[0x05, 0x02]).await.unwrap();

                // 2. RFC 1929 auth: VER(1)=0x01 | ULEN(1) | UNAME | PLEN(1) | PASSWD
                let mut ver_ulen = [0u8; 2];
                s.read_exact(&mut ver_ulen).await.unwrap();
                assert_eq!(ver_ulen[0], 0x01);
                let mut uname = vec![0u8; ver_ulen[1] as usize];
                s.read_exact(&mut uname).await.unwrap();

                let mut plen = [0u8; 1];
                s.read_exact(&mut plen).await.unwrap();
                let mut passwd = vec![0u8; plen[0] as usize];
                s.read_exact(&mut passwd).await.unwrap();

                let u = String::from_utf8(uname).unwrap();
                let p = String::from_utf8(passwd).unwrap();
                if let Some(tx) = auth_tx_clone.lock().await.take() {
                    let _ = tx.send((u, p));
                }
                // Auth success
                s.write_all(&[0x01, 0x00]).await.unwrap();

                // 3. CONNECT request: VER(1) | CMD(1) | RSV(1) | ATYP(1) | DST.ADDR | DST.PORT(2)
                let mut req = [0u8; 4];
                s.read_exact(&mut req).await.unwrap();
                assert_eq!(req[0], 0x05);
                assert_eq!(req[1], 0x01); // CONNECT
                let target_host = match req[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        s.read_exact(&mut ip).await.unwrap();
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        s.read_exact(&mut len).await.unwrap();
                        let mut domain = vec![0u8; len[0] as usize];
                        s.read_exact(&mut domain).await.unwrap();
                        String::from_utf8(domain).unwrap()
                    }
                    other => panic!("unexpected ATYP {other}"),
                };
                let mut port_bytes = [0u8; 2];
                s.read_exact(&mut port_bytes).await.unwrap();
                let target_port = u16::from_be_bytes(port_bytes);

                let mut target_stream = TcpStream::connect((target_host.as_str(), target_port))
                    .await
                    .unwrap();

                // Reply succeeded (0x00), bound 0.0.0.0:0
                s.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                    .await
                    .unwrap();

                let _ = tokio::io::copy_bidirectional(&mut s, &mut target_stream).await;
            }
        });

        let cfg = ProxyConfig {
            scheme: ProxyScheme::Socks5,
            host: "127.0.0.1".into(),
            port: socks_addr.port(),
            username: Some("socksuser".into()),
            password: Some("sockspass".into()),
        };

        let mut forwarder = LocalProxyForwarder::start(cfg).await.unwrap();

        let mut client = TcpStream::connect(forwarder.local_addr()).await.unwrap();
        let connect_req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        client.write_all(connect_req.as_bytes()).await.unwrap();

        let (resp_head, _) = read_http_head(&mut client).await.unwrap().unwrap();
        let resp_str = std::str::from_utf8(&resp_head).unwrap();
        assert!(
            resp_str.starts_with("HTTP/1.1 200"),
            "unexpected CONNECT response: {resp_str}"
        );

        let payload = b"hello through socks5 proxy";
        client.write_all(payload).await.unwrap();
        let mut echoed = vec![0u8; payload.len()];
        client.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, payload);

        let (seen_user, seen_pass) = auth_rx.await.unwrap();
        assert_eq!(seen_user, "socksuser");
        assert_eq!(seen_pass, "sockspass");

        forwarder.shutdown();
    }
}
