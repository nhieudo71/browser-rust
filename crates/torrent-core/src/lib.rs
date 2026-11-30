pub mod sanitize;

use std::any::TypeId;
use std::collections::HashMap;
use std::io::IoSlice;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use librqbit::api::TorrentIdOrHash;
use librqbit::storage::filesystem::{FilesystemStorage, FilesystemStorageFactory};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ManagedTorrent,
    ManagedTorrentShared, Magnet, Session, SessionOptions, TorrentMetadata, TorrentStatsState,
    torrent_from_bytes,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use sanitize::{sanitize_path_component, sanitize_relative_path, validate_magnet_uri};

/// Errors produced by `torrent-core` validation, sanitization, and session operations.
#[derive(Debug, Error)]
pub enum TorrentError {
    #[error("Invalid magnet URI: {0}")]
    InvalidMagnet(String),
    #[error("Unsafe torrent path blocked: {0}")]
    PathTraversal(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid .torrent metadata: {0}")]
    InvalidTorrent(String),
    #[error("Torrent session error: {0}")]
    Session(String),
    #[error("Torrent {0} not found")]
    NotFound(u64),
    #[error("Invalid torrent state transition: {0}")]
    InvalidState(String),
}

/// Lifecycle status of a managed torrent download.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TorrentStatus {
    Initializing,
    Downloading,
    Paused,
    Completed,
    Cancelled,
    Error,
}

/// Real-time telemetry snapshot for a managed torrent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TorrentSnapshot {
    pub id: u64,
    pub name: String,
    pub save_path: PathBuf,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub progress_pct: f64,
    pub speed_bytes_per_sec: u64,
    pub peers: u32,
    pub seeds: u32,
    pub status: TorrentStatus,
    pub error: Option<String>,
}

/// Storage factory wrapper that validates every torrent relative file path and
/// subfolder against `base_dir` via [`sanitize_relative_path`] before creating any
/// directory or file on disk.
#[derive(Clone)]
struct SanitizingStorageFactory {
    base_dir: PathBuf,
    output_folder: PathBuf,
    inner: FilesystemStorageFactory,
}

impl SanitizingStorageFactory {
    fn new(base_dir: PathBuf, output_folder: PathBuf) -> Self {
        Self {
            base_dir,
            output_folder,
            inner: FilesystemStorageFactory::default(),
        }
    }
}

struct SanitizingStorage {
    base_dir: PathBuf,
    output_folder: PathBuf,
    inner: FilesystemStorage,
}

impl StorageFactory for SanitizingStorageFactory {
    type Storage = SanitizingStorage;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<Self::Storage> {
        let inner = self.inner.create(shared, metadata)?;
        Ok(SanitizingStorage {
            base_dir: self.base_dir.clone(),
            output_folder: self.output_folder.clone(),
            inner,
        })
    }

    fn is_type_id(&self, type_id: TypeId) -> bool {
        self.inner.is_type_id(type_id)
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl TorrentStorage for SanitizingStorage {
    fn init(
        &mut self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<()> {
        let output_folder = &self.output_folder;
        if let (Ok(canon_base), Ok(canon_out)) = (
            std::fs::canonicalize(&self.base_dir),
            std::fs::canonicalize(output_folder),
        ) && !canon_out.starts_with(&canon_base)
        {
            anyhow::bail!(
                "Torrent output folder escapes base directory: {}",
                canon_out.display()
            );
        } else if !output_folder.starts_with(&self.base_dir) {
            anyhow::bail!(
                "Torrent output folder outside base directory: {}",
                output_folder.display()
            );
        }

        if let Ok(rel_out) = output_folder.strip_prefix(&self.base_dir) {
            for comp in rel_out.components() {
                let std::path::Component::Normal(seg) = comp else {
                    anyhow::bail!("Unsafe non-normal output subfolder component in torrent");
                };
                let seg_str = seg
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("non-UTF-8 output subfolder"))?;
                if sanitize_path_component(seg_str).is_none() {
                    anyhow::bail!("Unsafe output subfolder name blocked: {seg_str}");
                }
            }
        }

        if metadata.file_infos.len() >= 2
            && let Some(name) = metadata.info.name()
        {
            let name_str = name.as_ref();
            if !name_str.is_empty() && sanitize_path_component(name_str).is_none() {
                anyhow::bail!("Unsafe torrent folder name blocked: {name_str}");
            }
        }

        for file_info in &metadata.file_infos {
            if file_info.attrs.padding {
                continue;
            }
            let rel_str = file_info
                .relative_filename
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("non-UTF-8 relative filename in torrent"))?;
            sanitize_relative_path(output_folder, rel_str).map_err(|e| anyhow::anyhow!("{e}"))?;
        }

        self.inner.init(shared, metadata)
    }

    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.inner.pread_exact(file_id, offset, buf)
    }

    fn pwrite_all(&self, file_id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.inner.pwrite_all(file_id, offset, buf)
    }

    fn pwrite_all_vectored(
        &self,
        file_id: usize,
        offset: u64,
        bufs: [IoSlice<'_>; 2],
    ) -> anyhow::Result<usize> {
        self.inner.pwrite_all_vectored(file_id, offset, bufs)
    }

    fn remove_file(&self, file_id: usize, filename: &Path) -> anyhow::Result<()> {
        self.inner.remove_file(file_id, filename)
    }

    fn remove_directory_if_empty(&self, path: &Path) -> anyhow::Result<()> {
        self.inner.remove_directory_if_empty(path)
    }

    fn ensure_file_length(&self, file_id: usize, length: u64) -> anyhow::Result<()> {
        self.inner.ensure_file_length(file_id, length)
    }

    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        self.inner.take()
    }
}

#[derive(Clone)]
struct ManagedEntry {
    snapshot: TorrentSnapshot,
    is_incognito: bool,
    rqbit_id: Option<usize>,
    handle: Option<Arc<ManagedTorrent>>,
    pending_pause: bool,
    pending_cancel: bool,
}

struct SessionSlot {
    base_dir: PathBuf,
    session: Arc<Session>,
}

/// Manages `librqbit` BitTorrent & Magnet downloads across normal and incognito windows.
pub struct TorrentManager {
    runtime: tokio::runtime::Runtime,
    normal_session: Mutex<Option<SessionSlot>>,
    incognito_session: Mutex<Option<SessionSlot>>,
    entries: Arc<RwLock<HashMap<u64, ManagedEntry>>>,
    next_id: AtomicU64,
    offline_only: bool,
}

impl TorrentManager {
    /// Creates a new `TorrentManager` with a dedicated multi-threaded Tokio runtime
    /// and lazy-initialized `librqbit::Session` instances.
    pub fn new() -> Result<Self, TorrentError> {
        Self::with_mode(false)
    }

    fn with_mode(offline_only: bool) -> Result<Self, TorrentError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .thread_name("torrent-core")
            .build()?;
        Ok(Self {
            runtime,
            normal_session: Mutex::new(None),
            incognito_session: Mutex::new(None),
            entries: Arc::new(RwLock::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            offline_only,
        })
    }

    fn build_session_options(&self, is_incognito: bool) -> SessionOptions {
        if self.offline_only {
            return SessionOptions {
                dht: None,
                persistence: None,
                disable_trackers: true,
                fastresume: false,
                disable_local_service_discovery: true,
                ..Default::default()
            };
        }

        if is_incognito {
            SessionOptions {
                dht: Some(DhtSessionConfig {
                    persistence: None,
                    ..Default::default()
                }),
                persistence: None,
                fastresume: false,
                disable_local_service_discovery: true,
                ..Default::default()
            }
        } else {
            // BrowserRust persists download history in SQLite, so keep librqbit's own
            // session JSON persistence disabled to prevent duplicate background restores.
            SessionOptions {
                dht: Some(DhtSessionConfig {
                    persistence: None,
                    ..Default::default()
                }),
                persistence: None,
                fastresume: false,
                ..Default::default()
            }
        }
    }

    async fn get_or_init_session(
        &self,
        output_dir: &Path,
        is_incognito: bool,
    ) -> Result<(Arc<Session>, PathBuf), TorrentError> {
        let slot_mutex = if is_incognito {
            &self.incognito_session
        } else {
            &self.normal_session
        };

        {
            let guard = slot_mutex
                .lock()
                .map_err(|_| TorrentError::Session("session mutex poisoned".to_string()))?;
            if let Some(existing) = guard.as_ref() {
                return Ok((Arc::clone(&existing.session), existing.base_dir.clone()));
            }
        }

        std::fs::create_dir_all(output_dir)?;
        let opts = self.build_session_options(is_incognito);
        let session = Session::new_with_opts(output_dir.to_path_buf(), opts)
            .await
            .map_err(|e| TorrentError::Session(e.to_string()))?;

        let mut guard = slot_mutex
            .lock()
            .map_err(|_| TorrentError::Session("session mutex poisoned".to_string()))?;
        if let Some(existing) = guard.as_ref() {
            return Ok((Arc::clone(&existing.session), existing.base_dir.clone()));
        }
        *guard = Some(SessionSlot {
            base_dir: output_dir.to_path_buf(),
            session: Arc::clone(&session),
        });
        Ok((session, output_dir.to_path_buf()))
    }

    fn get_existing_session(&self, is_incognito: bool) -> Option<Arc<Session>> {
        let slot_mutex = if is_incognito {
            &self.incognito_session
        } else {
            &self.normal_session
        };
        slot_mutex
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| Arc::clone(&s.session)))
    }

    /// Starts downloading a validated `magnet:?` URI into `output_dir`.
    ///
    /// Returns immediately with an `Initializing` snapshot while metadata resolution
    /// and peer connections run asynchronously on the internal Tokio runtime.
    pub fn start_magnet(
        self: &Arc<Self>,
        uri: &str,
        output_dir: &Path,
        is_incognito: bool,
    ) -> Result<TorrentSnapshot, TorrentError> {
        let clean_uri = validate_magnet_uri(uri)?;
        let parsed = Magnet::parse(&clean_uri)
            .map_err(|e| TorrentError::InvalidMagnet(e.to_string()))?;

        let display_name = parsed
            .name
            .as_deref()
            .and_then(sanitize_path_component)
            .or_else(|| parsed.as_id20().map(|id| format!("magnet-{}", id.as_string())))
            .or_else(|| parsed.as_id32().map(|id| format!("magnet-{}", id.as_string())))
            .unwrap_or_else(|| "Magnet Torrent".to_string());

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let snapshot = TorrentSnapshot {
            id,
            name: display_name,
            save_path: output_dir.to_path_buf(),
            total_bytes: 0,
            downloaded_bytes: 0,
            progress_pct: 0.0,
            speed_bytes_per_sec: 0,
            peers: 0,
            seeds: 0,
            status: TorrentStatus::Initializing,
            error: None,
        };

        {
            let mut entries = self
                .entries
                .write()
                .map_err(|_| TorrentError::Session("entries lock poisoned".to_string()))?;
            entries.insert(
                id,
                ManagedEntry {
                    snapshot: snapshot.clone(),
                    is_incognito,
                    rqbit_id: None,
                    handle: None,
                    pending_pause: false,
                    pending_cancel: false,
                },
            );
        }

        let manager = Arc::clone(self);
        let out_dir = output_dir.to_path_buf();
        self.runtime.spawn(async move {
            manager
                .spawn_add_torrent(
                    id,
                    AddTorrent::from_url(clean_uri),
                    out_dir,
                    None,
                    is_incognito,
                )
                .await;
        });

        Ok(snapshot)
    }

    /// Starts downloading a local `.torrent` file into `output_dir`, validating all
    /// embedded file paths via [`sanitize_relative_path`] before creating any files.
    pub fn start_torrent_file(
        self: &Arc<Self>,
        path: &Path,
        output_dir: &Path,
        is_incognito: bool,
    ) -> Result<TorrentSnapshot, TorrentError> {
        let bytes = std::fs::read(path)?;
        let parsed = torrent_from_bytes(&bytes)
            .map_err(|e| TorrentError::InvalidTorrent(format!("{e:#}")))?;

        if let Some(raw_name_bytes) = parsed.info.data.name.as_ref() {
            let raw_name = std::str::from_utf8(raw_name_bytes.as_ref()).map_err(|_| {
                TorrentError::PathTraversal("Torrent name is not valid UTF-8".to_string())
            })?;
            if sanitize_path_component(raw_name).is_none() {
                return Err(TorrentError::PathTraversal(format!(
                    "Unsafe torrent name blocked: {raw_name}"
                )));
            }
        }
        if let Some(files) = parsed.info.data.files.as_ref() {
            for f in files {
                let mut parts = Vec::with_capacity(f.path.len());
                for seg in &f.path {
                    let s = std::str::from_utf8(seg.as_ref()).map_err(|_| {
                        TorrentError::PathTraversal(
                            "Torrent file path component is not valid UTF-8".to_string(),
                        )
                    })?;
                    parts.push(s);
                }
                let joined_rel = parts.join("/");
                sanitize_relative_path(output_dir, &joined_rel)?;
            }
        }

        let validated = parsed
            .info
            .data
            .validate()
            .map_err(|e| TorrentError::InvalidTorrent(format!("{e:#}")))?;

        let mut total_bytes = 0u64;
        let mut file_count = 0usize;
        for fd in validated.iter_file_details() {
            file_count += 1;
            total_bytes = total_bytes.saturating_add(fd.len);
            if fd.attrs().padding {
                continue;
            }
            let rel_pb = fd.filename.to_pathbuf();
            let rel_str = rel_pb.to_str().ok_or_else(|| {
                TorrentError::PathTraversal("Torrent contains non-UTF-8 file path".to_string())
            })?;
            sanitize_relative_path(output_dir, rel_str)?;
        }

        let raw_name = validated
            .name()
            .map(|n| n.into_owned())
            .or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "torrent".to_string());

        let safe_name = sanitize_path_component(&raw_name)
            .ok_or_else(|| TorrentError::PathTraversal(format!("Unsafe torrent name: {raw_name}")))?;

        let sub_folder = if file_count >= 2 {
            Some(safe_name.clone())
        } else {
            None
        };

        let initial_save_path = match &sub_folder {
            Some(sub) => sanitize_relative_path(output_dir, sub)?,
            None => output_dir.to_path_buf(),
        };

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let snapshot = TorrentSnapshot {
            id,
            name: safe_name,
            save_path: initial_save_path,
            total_bytes,
            downloaded_bytes: 0,
            progress_pct: 0.0,
            speed_bytes_per_sec: 0,
            peers: 0,
            seeds: 0,
            status: TorrentStatus::Initializing,
            error: None,
        };

        {
            let mut entries = self
                .entries
                .write()
                .map_err(|_| TorrentError::Session("entries lock poisoned".to_string()))?;
            entries.insert(
                id,
                ManagedEntry {
                    snapshot: snapshot.clone(),
                    is_incognito,
                    rqbit_id: None,
                    handle: None,
                    pending_pause: false,
                    pending_cancel: false,
                },
            );
        }

        let manager = Arc::clone(self);
        let out_dir = output_dir.to_path_buf();
        self.runtime.spawn(async move {
            manager
                .spawn_add_torrent(
                    id,
                    AddTorrent::from_bytes(bytes),
                    out_dir,
                    sub_folder,
                    is_incognito,
                )
                .await;
        });

        Ok(snapshot)
    }

    async fn spawn_add_torrent(
        &self,
        id: u64,
        add_torrent: AddTorrent<'static>,
        output_dir: PathBuf,
        sub_folder: Option<String>,
        is_incognito: bool,
    ) {
        let (session, session_base_dir) = match self.get_or_init_session(&output_dir, is_incognito).await {
            Ok(s) => s,
            Err(err) => {
                self.set_error(id, err.to_string());
                return;
            }
        };

        let explicit_output_folder = if output_dir != session_base_dir {
            let folder = match &sub_folder {
                Some(sub) => output_dir.join(sub),
                None => output_dir.clone(),
            };
            Some(folder.to_string_lossy().into_owned())
        } else {
            None
        };

        let expected_output_folder = match &sub_folder {
            Some(sub) => output_dir.join(sub),
            None => output_dir.clone(),
        };
        let storage_factory =
            SanitizingStorageFactory::new(output_dir.clone(), expected_output_folder).boxed();
        let opts = AddTorrentOptions {
            overwrite: false,
            output_folder: explicit_output_folder,
            sub_folder: if output_dir == session_base_dir {
                sub_folder
            } else {
                None
            },
            storage_factory: Some(storage_factory),
            ..Default::default()
        };

        match session.add_torrent(add_torrent, Some(opts)).await {
            Ok(resp) => {
                let (rqbit_id, handle) = match resp {
                    AddTorrentResponse::Added(rid, h) => (rid, h),
                    AddTorrentResponse::AlreadyManaged(rid, h) => (rid, h),
                    AddTorrentResponse::ListOnly(_) => {
                        self.set_error(id, "Unexpected list-only torrent response".to_string());
                        return;
                    }
                };

                let (pending_cancel, pending_pause) = {
                    let mut entries = match self.entries.write() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    if let Some(entry) = entries.get_mut(&id) {
                        entry.rqbit_id = Some(rqbit_id);
                        entry.handle = Some(Arc::clone(&handle));
                        (entry.pending_cancel, entry.pending_pause)
                    } else {
                        (true, false)
                    }
                };

                if pending_cancel {
                    let _ = session.delete(TorrentIdOrHash::Id(rqbit_id), false).await;
                    return;
                }

                if pending_pause {
                    let _ = session.pause(&handle).await;
                }

                self.refresh_entry_from_handle(id);
            }
            Err(err) => {
                self.set_error(id, format!("{err:#}"));
            }
        }
    }

    fn set_error(&self, id: u64, err: String) {
        if let Ok(mut entries) = self.entries.write()
            && let Some(entry) = entries.get_mut(&id)
        {
            if entry.pending_cancel || entry.snapshot.status == TorrentStatus::Cancelled {
                return;
            }
            entry.snapshot.status = TorrentStatus::Error;
            entry.snapshot.speed_bytes_per_sec = 0;
            entry.snapshot.error = Some(err);
        }
    }

    /// Pauses a torrent download cleanly.
    pub fn pause(&self, id: u64) -> Result<TorrentSnapshot, TorrentError> {
        let (handle, is_incognito, status) = {
            let mut entries = self
                .entries
                .write()
                .map_err(|_| TorrentError::Session("entries lock poisoned".to_string()))?;
            let entry = entries.get_mut(&id).ok_or(TorrentError::NotFound(id))?;
            match entry.snapshot.status {
                TorrentStatus::Completed | TorrentStatus::Cancelled => {
                    return Err(TorrentError::InvalidState(format!(
                        "Cannot pause torrent in {:?} state",
                        entry.snapshot.status
                    )));
                }
                TorrentStatus::Paused => {
                    return Ok(entry.snapshot.clone());
                }
                _ => {}
            }
            entry.pending_pause = true;
            if entry.handle.is_none() {
                entry.snapshot.status = TorrentStatus::Paused;
                entry.snapshot.speed_bytes_per_sec = 0;
                return Ok(entry.snapshot.clone());
            }
            (
                entry.handle.clone(),
                entry.is_incognito,
                entry.snapshot.status,
            )
        };

        let _ = status;
        if let (Some(handle), Some(session)) = (handle, self.get_existing_session(is_incognito)) {
            self.runtime
                .block_on(session.pause(&handle))
                .map_err(|e| TorrentError::Session(format!("pause failed: {e:#}")))?;
        }

        if let Ok(mut entries) = self.entries.write()
            && let Some(entry) = entries.get_mut(&id)
        {
            entry.snapshot.status = TorrentStatus::Paused;
            entry.snapshot.speed_bytes_per_sec = 0;
            return Ok(entry.snapshot.clone());
        }

        Err(TorrentError::NotFound(id))
    }

    /// Resumes a paused (or errored) torrent download.
    pub fn resume(&self, id: u64) -> Result<TorrentSnapshot, TorrentError> {
        let (handle, is_incognito) = {
            let mut entries = self
                .entries
                .write()
                .map_err(|_| TorrentError::Session("entries lock poisoned".to_string()))?;
            let entry = entries.get_mut(&id).ok_or(TorrentError::NotFound(id))?;
            match entry.snapshot.status {
                TorrentStatus::Completed | TorrentStatus::Cancelled => {
                    return Err(TorrentError::InvalidState(format!(
                        "Cannot resume torrent in {:?} state",
                        entry.snapshot.status
                    )));
                }
                TorrentStatus::Downloading => {
                    return Ok(entry.snapshot.clone());
                }
                _ => {}
            }
            entry.pending_pause = false;
            if entry.handle.is_none() {
                entry.snapshot.status = TorrentStatus::Initializing;
                return Ok(entry.snapshot.clone());
            }
            (entry.handle.clone(), entry.is_incognito)
        };

        if let (Some(handle), Some(session)) = (handle, self.get_existing_session(is_incognito)) {
            self.runtime
                .block_on(session.unpause(&handle))
                .map_err(|e| TorrentError::Session(format!("resume failed: {e:#}")))?;
        }

        self.refresh_entry_from_handle(id);
        self.snapshot(id).ok_or(TorrentError::NotFound(id))
    }

    /// Cancels a torrent download and detaches it from the active `librqbit::Session`.
    pub fn cancel(&self, id: u64) -> Result<TorrentSnapshot, TorrentError> {
        let (rqbit_id, is_incognito, snap) = {
            let mut entries = self
                .entries
                .write()
                .map_err(|_| TorrentError::Session("entries lock poisoned".to_string()))?;
            let entry = entries.get_mut(&id).ok_or(TorrentError::NotFound(id))?;
            entry.pending_cancel = true;
            entry.pending_pause = false;
            entry.snapshot.status = TorrentStatus::Cancelled;
            entry.snapshot.speed_bytes_per_sec = 0;
            entry.snapshot.peers = 0;
            entry.snapshot.seeds = 0;
            (entry.rqbit_id, entry.is_incognito, entry.snapshot.clone())
        };

        if let (Some(rid), Some(session)) = (rqbit_id, self.get_existing_session(is_incognito)) {
            let _ = self
                .runtime
                .block_on(session.delete(TorrentIdOrHash::Id(rid), false));
        }

        Ok(snap)
    }

    fn refresh_entry_from_handle(&self, id: u64) {
        let handle_opt = {
            let entries = match self.entries.read() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(entry) = entries.get(&id) else {
                return;
            };
            if entry.pending_cancel || entry.snapshot.status == TorrentStatus::Cancelled {
                return;
            }
            entry.handle.clone()
        };

        let Some(handle) = handle_opt else {
            return;
        };

        let stats = handle.stats();
        let resolved_name = handle
            .name()
            .as_deref()
            .and_then(sanitize_path_component);
        let output_folder = handle.output_folder().to_path_buf();

        if let Ok(mut entries) = self.entries.write()
            && let Some(entry) = entries.get_mut(&id)
        {
            if entry.pending_cancel || entry.snapshot.status == TorrentStatus::Cancelled {
                return;
            }
            if let Some(name) = resolved_name {
                entry.snapshot.name = name;
            }
            entry.snapshot.save_path = output_folder;
            entry.snapshot.total_bytes = stats.total_bytes;
            entry.snapshot.downloaded_bytes = stats.progress_bytes;
            entry.snapshot.progress_pct = if stats.total_bytes > 0 {
                ((stats.progress_bytes as f64 / stats.total_bytes as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };

            if let Some(live) = stats.live.as_ref() {
                entry.snapshot.speed_bytes_per_sec = live.download_speed.as_bytes();
                entry.snapshot.peers = live.snapshot.peer_stats.live;
                entry.snapshot.seeds = live.snapshot.peer_stats.live_seeders;
            } else {
                entry.snapshot.speed_bytes_per_sec = 0;
                entry.snapshot.peers = 0;
                entry.snapshot.seeds = 0;
            }

            entry.snapshot.status = if entry.pending_pause {
                TorrentStatus::Paused
            } else {
                match stats.state {
                    TorrentStatsState::Initializing { paused } => {
                        if paused {
                            TorrentStatus::Paused
                        } else {
                            TorrentStatus::Initializing
                        }
                    }
                    TorrentStatsState::Paused => {
                        if stats.finished {
                            TorrentStatus::Completed
                        } else {
                            TorrentStatus::Paused
                        }
                    }
                    TorrentStatsState::Live => {
                        if stats.finished {
                            TorrentStatus::Completed
                        } else {
                            TorrentStatus::Downloading
                        }
                    }
                    TorrentStatsState::Error => TorrentStatus::Error,
                }
            };
            entry.snapshot.error = stats.error;
        }
    }

    /// Refreshes and returns the latest snapshot for `id`.
    pub fn snapshot(&self, id: u64) -> Option<TorrentSnapshot> {
        self.refresh_entry_from_handle(id);
        self.entries
            .read()
            .ok()
            .and_then(|g| g.get(&id).map(|e| e.snapshot.clone()))
    }

    /// Refreshes and returns snapshots for all managed torrents.
    pub fn snapshot_all(&self) -> Vec<TorrentSnapshot> {
        let ids: Vec<u64> = self
            .entries
            .read()
            .map(|g| g.keys().copied().collect())
            .unwrap_or_default();
        for id in &ids {
            self.refresh_entry_from_handle(*id);
        }
        self.entries
            .read()
            .map(|g| g.values().map(|e| e.snapshot.clone()).collect())
            .unwrap_or_default()
    }

    /// Returns `true` if any torrent is currently initializing, downloading, or paused.
    pub fn has_active(&self) -> bool {
        self.snapshot_all().into_iter().any(|s| {
            matches!(
                s.status,
                TorrentStatus::Initializing | TorrentStatus::Downloading | TorrentStatus::Paused
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_test_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "browserrust_torrent_core_{name}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn bencode_bytes(data: &[u8]) -> Vec<u8> {
        let mut out = format!("{}:", data.len()).into_bytes();
        out.extend_from_slice(data);
        out
    }

    fn build_single_file_torrent(name: &str, len: u64) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"d4:infod");
        out.extend_from_slice(format!("6:lengthi{len}e").as_bytes());
        out.extend_from_slice(b"4:name");
        out.extend_from_slice(&bencode_bytes(name.as_bytes()));
        out.extend_from_slice(b"12:piece lengthi16384e");
        out.extend_from_slice(b"6:pieces20:");
        out.extend_from_slice(&[0u8; 20]);
        out.extend_from_slice(b"ee");
        out
    }

    fn build_multi_file_torrent(root_name: &str, path_parts: &[&str], len: u64) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"d4:infod5:filesld");
        out.extend_from_slice(format!("6:lengthi{len}e").as_bytes());
        out.extend_from_slice(b"4:pathl");
        for part in path_parts {
            out.extend_from_slice(&bencode_bytes(part.as_bytes()));
        }
        out.extend_from_slice(b"eee");
        out.extend_from_slice(b"4:name");
        out.extend_from_slice(&bencode_bytes(root_name.as_bytes()));
        out.extend_from_slice(b"12:piece lengthi16384e");
        out.extend_from_slice(b"6:pieces20:");
        out.extend_from_slice(&[0u8; 20]);
        out.extend_from_slice(b"ee");
        out
    }

    #[test]
    fn torrent_file_blocks_path_traversal_and_reserved_names() {
        let dir = temp_test_dir("traversal_block");
        let downloads_dir = dir.join("downloads");
        std::fs::create_dir_all(&downloads_dir).expect("downloads dir");

        let manager = Arc::new(TorrentManager::with_mode(true).expect("manager"));

        let evil_torrent_path = dir.join("evil.torrent");
        let evil_bytes = build_multi_file_torrent(
            "evil",
            &["..", "..", "Windows", "System32", "evil.dll"],
            16,
        );
        std::fs::write(&evil_torrent_path, evil_bytes).expect("write evil torrent");
        let err = manager
            .start_torrent_file(&evil_torrent_path, &downloads_dir, false)
            .expect_err("must reject traversal torrent");
        assert!(matches!(err, TorrentError::PathTraversal(_)));

        let reserved_torrent_path = dir.join("reserved.torrent");
        let reserved_bytes = build_single_file_torrent("CON", 16);
        std::fs::write(&reserved_torrent_path, reserved_bytes).expect("write reserved torrent");
        let err = manager
            .start_torrent_file(&reserved_torrent_path, &downloads_dir, false)
            .expect_err("must reject reserved Windows device name");
        assert!(matches!(err, TorrentError::PathTraversal(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_resume_cancel_transitions_work_offline() {
        let dir = temp_test_dir("state_transitions");
        let downloads_dir = dir.join("downloads");
        std::fs::create_dir_all(&downloads_dir).expect("downloads dir");

        let torrent_path = dir.join("sample.torrent");
        std::fs::write(&torrent_path, build_single_file_torrent("sample.bin", 16))
            .expect("write sample torrent");

        let manager = Arc::new(TorrentManager::with_mode(true).expect("manager"));
        let started = manager
            .start_torrent_file(&torrent_path, &downloads_dir, true)
            .expect("start local torrent offline");
        assert_eq!(started.name, "sample.bin");
        assert_eq!(started.total_bytes, 16);

        // Wait briefly for librqbit's async initialization to attach the ManagedTorrentHandle.
        let mut ready = false;
        for _ in 0..40 {
            if let Some(snap) = manager.snapshot(started.id)
                && matches!(
                    snap.status,
                    TorrentStatus::Downloading | TorrentStatus::Completed
                )
            {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(ready, "torrent did not reach Downloading state in time");

        let paused = manager.pause(started.id).expect("pause torrent");
        assert_eq!(paused.status, TorrentStatus::Paused);
        assert_eq!(paused.speed_bytes_per_sec, 0);

        // Pause is idempotent when already paused.
        let paused_again = manager.pause(started.id).expect("pause idempotent");
        assert_eq!(paused_again.status, TorrentStatus::Paused);

        let resumed = manager.resume(started.id).expect("resume torrent");
        assert_eq!(resumed.status, TorrentStatus::Downloading);

        let cancelled = manager.cancel(started.id).expect("cancel torrent");
        assert_eq!(cancelled.status, TorrentStatus::Cancelled);
        assert_eq!(cancelled.speed_bytes_per_sec, 0);

        // Cannot pause or resume after cancellation.
        assert!(matches!(
            manager.pause(started.id),
            Err(TorrentError::InvalidState(_))
        ));
        assert!(matches!(
            manager.resume(started.id),
            Err(TorrentError::InvalidState(_))
        ));
        assert!(!manager.has_active());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn magnet_pending_pause_resume_cancel_transitions_without_peers() {
        let dir = temp_test_dir("magnet_pending");
        let downloads_dir = dir.join("downloads");
        std::fs::create_dir_all(&downloads_dir).expect("downloads dir");

        let manager = Arc::new(TorrentManager::with_mode(true).expect("manager"));
        let snap = manager
            .start_magnet(
                "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&dn=OfflineTest",
                &downloads_dir,
                true,
            )
            .expect("start magnet");
        assert_eq!(snap.status, TorrentStatus::Initializing);
        assert_eq!(snap.name, "OfflineTest");

        let paused = manager.pause(snap.id).expect("pause initializing magnet");
        assert_eq!(paused.status, TorrentStatus::Paused);

        let resumed = manager.resume(snap.id).expect("resume initializing magnet");
        assert!(matches!(
            resumed.status,
            TorrentStatus::Initializing | TorrentStatus::Downloading | TorrentStatus::Error
        ));

        let cancelled = manager.cancel(snap.id).expect("cancel magnet");
        assert_eq!(cancelled.status, TorrentStatus::Cancelled);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
