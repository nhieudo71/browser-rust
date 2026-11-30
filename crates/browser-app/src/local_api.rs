//! Localhost-only REST automation API (`127.0.0.1`) for BrowserRust v5.
//!
//! Exposes a Bearer-authenticated HTTP/1.1 JSON API allowing local automation
//! scripts (Playwright, Puppeteer, curl) to list, create, start, and stop
//! isolated browser profiles and retrieve their CDP endpoints.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use storage::{NewProfileInput, ProfileRecord, Storage, StorageError};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// DPAPI token identifier stored in `api_tokens` for the localhost automation API.
pub const LOCAL_API_TOKEN_ID: &str = "local_api";

/// Current local automation API version reported by `GET /api/v1/health`.
pub const LOCAL_API_VERSION: &str = "0.5.0";

static SEED_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Runtime connection details for a launched browser profile instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileLaunchInfo {
    pub profile_id: String,
    pub cdp_port: u16,
    pub ws_endpoint: String,
    pub http_endpoint: String,
}

/// Bridge implemented by the browser runtime to control profile lifecycles.
pub trait LocalApiHandler: Send + Sync + 'static {
    fn start_profile(&self, profile_id: String) -> Result<ProfileLaunchInfo, String>;
    fn stop_profile(&self, profile_id: String) -> Result<(), String>;
    fn running_profiles(&self) -> Vec<ProfileLaunchInfo>;
}

/// Shared state injected into the Axum router.
pub struct LocalApiState {
    pub storage: Arc<Storage>,
    pub handler: Arc<dyn LocalApiHandler>,
    pub token: String,
}

/// Handle to a running localhost automation API server.
///
/// Signals graceful shutdown automatically when dropped.
pub struct LocalApiHandle {
    addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl LocalApiHandle {
    /// Returns the actual bound localhost socket address (`127.0.0.1:<port>`).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Signals the background Axum server to shut down gracefully.
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for LocalApiHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Constant-time byte-slice equality comparison for Bearer token verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, Serialize, Deserialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
}

#[derive(Debug, Serialize, Deserialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct StopResponse {
    stopped: bool,
}

/// Profile record enriched with live runtime status for `GET /api/v1/profiles`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiProfileItem {
    #[serde(flatten)]
    pub profile: ProfileRecord,
    pub running: bool,
    pub cdp_port: Option<u16>,
    pub ws_endpoint: Option<String>,
}

/// JSON body accepted by `POST /api/v1/profiles`.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateProfileRequest {
    pub name: String,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub proxy_id: Option<String>,
    #[serde(default)]
    pub sync_enabled: bool,
}

/// Builds the Axum router with public health check and Bearer-protected profile endpoints.
pub fn build_router(state: Arc<LocalApiState>) -> Router {
    let protected = Router::new()
        .route("/api/v1/profiles", get(list_profiles).post(create_profile))
        .route("/api/v1/profiles/{id}/start", post(start_profile))
        .route("/api/v1/profiles/{id}/stop", post(stop_profile))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            require_bearer_auth,
        ));

    Router::new()
        .route("/api/v1/health", get(health))
        .merge(protected)
        .with_state(state)
}

/// Starts the localhost automation API strictly bound to `127.0.0.1:<port>`.
///
/// Loads (or creates) the DPAPI-protected Bearer token from `storage` under key `"local_api"`.
pub async fn start_local_api(
    port: u16,
    storage: Arc<Storage>,
    handler: Arc<dyn LocalApiHandler>,
) -> Result<LocalApiHandle, String> {
    let token = storage
        .get_or_create_dpapi_token(LOCAL_API_TOKEN_ID)
        .map_err(|e| format!("failed to load local API token: {e}"))?;

    let bind_addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|e| format!("failed to bind local API on {bind_addr}: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("failed to read local API address: {e}"))?;

    let state = Arc::new(LocalApiState {
        storage,
        handler,
        token,
    });
    let app = build_router(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Ok(LocalApiHandle {
        addr,
        shutdown_tx: Some(shutdown_tx),
    })
}

async fn require_bearer_auth(
    State(state): State<Arc<LocalApiState>>,
    req: Request,
    next: Next,
) -> Response {
    let authorized = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), state.token.as_bytes()));

    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ErrorResponse {
                error: "unauthorized".to_string(),
            }),
        )
            .into_response();
    }

    next.run(req).await
}

async fn health() -> (StatusCode, Json<HealthResponse>) {
    (
        StatusCode::OK,
        Json(HealthResponse {
            status: "ok",
            version: LOCAL_API_VERSION,
        }),
    )
}

async fn list_profiles(
    State(state): State<Arc<LocalApiState>>,
) -> Result<Json<Vec<ApiProfileItem>>, (StatusCode, Json<ErrorResponse>)> {
    let profiles = state.storage.list_profiles().map_err(map_storage_error)?;
    let running_map: HashMap<String, ProfileLaunchInfo> = state
        .handler
        .running_profiles()
        .into_iter()
        .map(|info| (info.profile_id.clone(), info))
        .collect();

    let items = profiles
        .into_iter()
        .map(|profile| {
            if let Some(info) = running_map.get(&profile.id) {
                ApiProfileItem {
                    profile,
                    running: true,
                    cdp_port: Some(info.cdp_port),
                    ws_endpoint: Some(info.ws_endpoint.clone()),
                }
            } else {
                ApiProfileItem {
                    profile,
                    running: false,
                    cdp_port: None,
                    ws_endpoint: None,
                }
            }
        })
        .collect();

    Ok(Json(items))
}

async fn create_profile(
    State(state): State<Arc<LocalApiState>>,
    Json(req): Json<CreateProfileRequest>,
) -> Result<(StatusCode, Json<ProfileRecord>), (StatusCode, Json<ErrorResponse>)> {
    let trimmed_name = req.name.trim();
    if trimmed_name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "profile name must not be empty".to_string(),
            }),
        ));
    }

    let seed = generate_positive_seed();
    let fp = fingerprint_core::generate_fingerprint(seed as u64);
    let fp_json = serde_json::to_string(&fp).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: format!("failed to serialize fingerprint: {e}"),
            }),
        )
    })?;

    let input = NewProfileInput {
        name: trimmed_name.to_string(),
        group_id: req.group_id,
        tags: req.tags,
        color: req.color,
        notes: req.notes,
        proxy_id: req.proxy_id,
        fingerprint_seed: Some(seed),
        fingerprint_json: Some(fp_json),
        sync_enabled: req.sync_enabled,
    };

    let created = state
        .storage
        .create_profile(&input)
        .map_err(map_storage_error)?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn start_profile(
    State(state): State<Arc<LocalApiState>>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<ProfileLaunchInfo>), (StatusCode, Json<ErrorResponse>)> {
    let handler = Arc::clone(&state.handler);
    let result = tokio::task::spawn_blocking(move || handler.start_profile(id))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: format!("start_profile task failed: {e}"),
                }),
            )
        })?;

    match result {
        Ok(info) => Ok((StatusCode::OK, Json(info))),
        Err(err) => Err(map_handler_error(err)),
    }
}

async fn stop_profile(
    State(state): State<Arc<LocalApiState>>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<StopResponse>), (StatusCode, Json<ErrorResponse>)> {
    let handler = Arc::clone(&state.handler);
    let result = tokio::task::spawn_blocking(move || handler.stop_profile(id))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: format!("stop_profile task failed: {e}"),
                }),
            )
        })?;

    match result {
        Ok(()) => Ok((StatusCode::OK, Json(StopResponse { stopped: true }))),
        Err(err) => Err(map_handler_error(err)),
    }
}

fn generate_positive_seed() -> i64 {
    let seq = SEED_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(nanos);
    hasher.write_u64(seq);
    hasher.write_u32(std::process::id());
    let raw = (hasher.finish() & (i64::MAX as u64)) as i64;
    if raw == 0 { 1 } else { raw }
}

fn map_storage_error(err: StorageError) -> (StatusCode, Json<ErrorResponse>) {
    let status = match &err {
        StorageError::InvalidSetting { .. } => StatusCode::BAD_REQUEST,
        StorageError::NotFound(_) => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(ErrorResponse {
            error: err.to_string(),
        }),
    )
}

fn map_handler_error(err: String) -> (StatusCode, Json<ErrorResponse>) {
    let lower = err.to_ascii_lowercase();
    let status = if lower.contains("not found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(ErrorResponse { error: err }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Mutex;

    struct MockHandler {
        running: Mutex<HashMap<String, ProfileLaunchInfo>>,
        started: Mutex<Vec<String>>,
        stopped: Mutex<Vec<String>>,
    }

    impl MockHandler {
        fn new() -> Self {
            Self {
                running: Mutex::new(HashMap::new()),
                started: Mutex::new(Vec::new()),
                stopped: Mutex::new(Vec::new()),
            }
        }
    }

    impl LocalApiHandler for MockHandler {
        fn start_profile(&self, profile_id: String) -> Result<ProfileLaunchInfo, String> {
            let info = ProfileLaunchInfo {
                profile_id: profile_id.clone(),
                cdp_port: 9222,
                ws_endpoint: format!("ws://127.0.0.1:9222/devtools/browser/{profile_id}"),
                http_endpoint: "http://127.0.0.1:9222".to_string(),
            };
            self.started.lock().unwrap().push(profile_id.clone());
            self.running.lock().unwrap().insert(profile_id, info.clone());
            Ok(info)
        }

        fn stop_profile(&self, profile_id: String) -> Result<(), String> {
            self.stopped.lock().unwrap().push(profile_id.clone());
            self.running.lock().unwrap().remove(&profile_id);
            Ok(())
        }

        fn running_profiles(&self) -> Vec<ProfileLaunchInfo> {
            self.running.lock().unwrap().values().cloned().collect()
        }
    }

    async fn send_http_request(
        addr: SocketAddr,
        method: &str,
        path: &str,
        auth_header: Option<&str>,
        body: Option<&str>,
    ) -> (u16, String) {
        let method = method.to_string();
        let path = path.to_string();
        let auth_header = auth_header.map(str::to_string);
        let body = body.map(str::to_string);

        tokio::task::spawn_blocking(move || {
            let mut stream = TcpStream::connect(addr).expect("connect to local API");
            let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
            if let Some(auth) = auth_header {
                raw.push_str(&format!("Authorization: {auth}\r\n"));
            }
            if let Some(ref b) = body {
                raw.push_str("Content-Type: application/json\r\n");
                raw.push_str(&format!("Content-Length: {}\r\n", b.len()));
            }
            raw.push_str("\r\n");
            if let Some(ref b) = body {
                raw.push_str(b);
            }

            stream.write_all(raw.as_bytes()).expect("write HTTP request");
            let mut resp = String::new();
            stream.read_to_string(&mut resp).expect("read HTTP response");

            let (head, resp_body) = resp
                .split_once("\r\n\r\n")
                .expect("HTTP response should contain header/body separator");
            let status_line = head.lines().next().expect("HTTP status line");
            let status_code: u16 = status_line
                .split_whitespace()
                .nth(1)
                .expect("HTTP status code")
                .parse()
                .expect("numeric HTTP status code");

            (status_code, resp_body.to_string())
        })
        .await
        .expect("HTTP client task panicked")
    }

    #[test]
    fn test_constant_time_eq() {
        assert!(constant_time_eq(b"secret-token-123", b"secret-token-123"));
        assert!(constant_time_eq(b"", b""));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-124"));
        assert!(!constant_time_eq(b"aaaa", b"aaab"));
        assert!(!constant_time_eq(b"short", b"longer-token"));
        assert!(!constant_time_eq(b"longer-token", b"short"));
    }

    #[tokio::test]
    async fn test_local_api_endpoints_and_bearer_auth() {
        let storage = Arc::new(Storage::open_in_memory().expect("open in-memory storage"));
        let handler = Arc::new(MockHandler::new());

        let mut handle = start_local_api(0, Arc::clone(&storage), handler.clone())
            .await
            .expect("start local API on ephemeral localhost port");
        let addr = handle.addr();
        assert_eq!(addr.ip(), std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));

        let token = storage
            .get_or_create_dpapi_token(LOCAL_API_TOKEN_ID)
            .expect("read DPAPI local_api token");
        let valid_auth = format!("Bearer {token}");

        // 1. GET /api/v1/health -> 200 without auth
        let (status, body) = send_http_request(addr, "GET", "/api/v1/health", None, None).await;
        assert_eq!(status, 200);
        let health_json: serde_json::Value = serde_json::from_str(&body).expect("valid health JSON");
        assert_eq!(health_json["status"], "ok");
        assert_eq!(health_json["version"], "0.5.0");

        // 2. GET /api/v1/profiles without Bearer -> 401
        let (status, body) = send_http_request(addr, "GET", "/api/v1/profiles", None, None).await;
        assert_eq!(status, 401);
        let err_json: serde_json::Value = serde_json::from_str(&body).expect("valid 401 JSON");
        assert_eq!(err_json["error"], "unauthorized");

        // 3. GET /api/v1/profiles with wrong Bearer -> 401
        let (status, body) = send_http_request(
            addr,
            "GET",
            "/api/v1/profiles",
            Some("Bearer wrong-token"),
            None,
        )
        .await;
        assert_eq!(status, 401);
        let err_json: serde_json::Value = serde_json::from_str(&body).expect("valid 401 JSON");
        assert_eq!(err_json["error"], "unauthorized");

        // 4. GET /api/v1/profiles with valid Bearer -> 200 (contains default profile)
        let (status, body) =
            send_http_request(addr, "GET", "/api/v1/profiles", Some(&valid_auth), None).await;
        assert_eq!(status, 200);
        let profiles: Vec<ApiProfileItem> =
            serde_json::from_str(&body).expect("valid profiles JSON");
        assert!(!profiles.is_empty());
        assert_eq!(profiles[0].profile.id, "default");
        assert!(!profiles[0].running);
        assert!(profiles[0].cdp_port.is_none());
        assert!(profiles[0].ws_endpoint.is_none());

        // 5. POST /api/v1/profiles creates a new profile with generated fingerprint
        let create_payload = serde_json::json!({
            "name": "Automation Profile",
            "color": "#10b981",
            "notes": "Created via local API"
        })
        .to_string();
        let (status, body) = send_http_request(
            addr,
            "POST",
            "/api/v1/profiles",
            Some(&valid_auth),
            Some(&create_payload),
        )
        .await;
        assert_eq!(status, 201);
        let created: ProfileRecord =
            serde_json::from_str(&body).expect("valid created profile JSON");
        assert_eq!(created.name, "Automation Profile");
        assert_eq!(created.color, "#10b981");
        assert_eq!(created.notes, "Created via local API");
        assert!(created.fingerprint_seed > 0);
        let fp: fingerprint_core::FingerprintProfile =
            serde_json::from_str(&created.fingerprint_json).expect("valid fingerprint JSON");
        assert!(fingerprint_core::validate_fingerprint(&fp).is_ok());

        // 6. POST /api/v1/profiles/{id}/start invokes mock handler and enriches GET /api/v1/profiles
        let start_path = format!("/api/v1/profiles/{}/start", created.id);
        let (status, body) =
            send_http_request(addr, "POST", &start_path, Some(&valid_auth), None).await;
        assert_eq!(status, 200);
        let launch_info: ProfileLaunchInfo =
            serde_json::from_str(&body).expect("valid launch info JSON");
        assert_eq!(launch_info.profile_id, created.id);
        assert_eq!(launch_info.cdp_port, 9222);
        assert_eq!(
            handler.started.lock().unwrap().as_slice(),
            &[created.id.clone()]
        );

        let (status, body) =
            send_http_request(addr, "GET", "/api/v1/profiles", Some(&valid_auth), None).await;
        assert_eq!(status, 200);
        let profiles: Vec<ApiProfileItem> =
            serde_json::from_str(&body).expect("valid enriched profiles JSON");
        let launched = profiles
            .iter()
            .find(|p| p.profile.id == created.id)
            .expect("created profile should be listed");
        assert!(launched.running);
        assert_eq!(launched.cdp_port, Some(9222));
        assert_eq!(
            launched.ws_endpoint.as_deref(),
            Some(launch_info.ws_endpoint.as_str())
        );

        // 7. POST /api/v1/profiles/{id}/stop invokes mock handler and returns {"stopped": true}
        let stop_path = format!("/api/v1/profiles/{}/stop", created.id);
        let (status, body) =
            send_http_request(addr, "POST", &stop_path, Some(&valid_auth), None).await;
        assert_eq!(status, 200);
        let stop_json: serde_json::Value = serde_json::from_str(&body).expect("valid stop JSON");
        assert_eq!(stop_json["stopped"], true);
        assert_eq!(
            handler.stopped.lock().unwrap().as_slice(),
            &[created.id.clone()]
        );

        handle.shutdown();
    }
}
