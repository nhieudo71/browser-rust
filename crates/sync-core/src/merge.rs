use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Synced bookmark entry. Never stores credentials or cookies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBookmark {
    pub profile_id: String,
    pub url: String,
    pub title: String,
    pub folder: Option<String>,
    pub updated_at: i64,
}

/// Synced history item. Never stores cookies or session tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncHistoryItem {
    pub profile_id: String,
    pub url: String,
    pub title: String,
    pub visit_count: u64,
    pub last_visited_at: i64,
}

/// Synced profile metadata (display metadata only; never includes cookies,
/// proxy passwords, or API keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncProfileMeta {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub updated_at: i64,
}

/// Entity category for tombstone records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncTombstoneKind {
    Bookmark,
    History,
    Setting,
    Profile,
}

/// Deletion tombstone for Last-Write-Wins (LWW) conflict resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTombstoneRecord {
    pub kind: SyncTombstoneKind,
    pub key: String,
    pub deleted_at: i64,
}

impl SyncTombstoneRecord {
    /// Canonical composite key for bookmark and history entities: `"{profile_id}\0{url}"`.
    pub fn composite_key(profile_id: &str, url: &str) -> String {
        format!("{profile_id}\0{url}")
    }

    pub fn bookmark(profile_id: &str, url: &str, deleted_at: i64) -> Self {
        Self {
            kind: SyncTombstoneKind::Bookmark,
            key: Self::composite_key(profile_id, url),
            deleted_at,
        }
    }

    pub fn history(profile_id: &str, url: &str, deleted_at: i64) -> Self {
        Self {
            kind: SyncTombstoneKind::History,
            key: Self::composite_key(profile_id, url),
            deleted_at,
        }
    }

    pub fn setting(key: impl Into<String>, deleted_at: i64) -> Self {
        Self {
            kind: SyncTombstoneKind::Setting,
            key: key.into(),
            deleted_at,
        }
    }

    pub fn profile(id: impl Into<String>, deleted_at: i64) -> Self {
        Self {
            kind: SyncTombstoneKind::Profile,
            key: id.into(),
            deleted_at,
        }
    }
}

/// Encrypted-at-rest sync snapshot payload.
///
/// Security invariant: `SyncSnapshot` explicitly NEVER includes cookies,
/// proxy passwords, or API keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSnapshot {
    pub version: u32,
    pub updated_at: i64,
    pub bookmarks: Vec<SyncBookmark>,
    pub history: Vec<SyncHistoryItem>,
    /// Map of setting key -> `(value, updated_at)`.
    pub settings: HashMap<String, (String, i64)>,
    pub profiles: Vec<SyncProfileMeta>,
    pub tombstones: Vec<SyncTombstoneRecord>,
}

impl Default for SyncSnapshot {
    fn default() -> Self {
        Self {
            version: 1,
            updated_at: 0,
            bookmarks: Vec::new(),
            history: Vec::new(),
            settings: HashMap::new(),
            profiles: Vec::new(),
            tombstones: Vec::new(),
        }
    }
}

/// Merge two [`SyncSnapshot`]s using Last-Write-Wins (LWW) per entity key:
/// - Bookmarks: keyed by `(profile_id, url)`, compared by `updated_at`.
/// - History: keyed by `(profile_id, url)`, compared by `last_visited_at`.
/// - Settings: keyed by setting `key`, compared by `updated_at`.
/// - Profiles: keyed by `id`, compared by `updated_at`.
///
/// Tombstone rules:
/// - A tombstone with `deleted_at >= entity_ts` removes the entity and is retained.
/// - A newer entity write with `entity_ts > deleted_at` supersedes and drops the older tombstone.
pub fn merge_snapshots(local: &SyncSnapshot, remote: &SyncSnapshot) -> SyncSnapshot {
    // 1. Merge tombstones, keeping the latest deleted_at per (kind, key).
    let mut tombstones: HashMap<(SyncTombstoneKind, String), i64> = HashMap::new();
    for t in local.tombstones.iter().chain(remote.tombstones.iter()) {
        tombstones
            .entry((t.kind, t.key.clone()))
            .and_modify(|ts| {
                if t.deleted_at > *ts {
                    *ts = t.deleted_at;
                }
            })
            .or_insert(t.deleted_at);
    }

    // 2. Merge bookmarks by (profile_id, url).
    let mut bookmark_map: HashMap<(String, String), SyncBookmark> = HashMap::new();
    for b in &local.bookmarks {
        let key = (b.profile_id.clone(), b.url.clone());
        bookmark_map
            .entry(key)
            .and_modify(|cur| {
                if b.updated_at > cur.updated_at {
                    *cur = b.clone();
                }
            })
            .or_insert_with(|| b.clone());
    }
    for b in &remote.bookmarks {
        let key = (b.profile_id.clone(), b.url.clone());
        bookmark_map
            .entry(key)
            .and_modify(|cur| {
                if b.updated_at > cur.updated_at {
                    *cur = b.clone();
                }
            })
            .or_insert_with(|| b.clone());
    }
    bookmark_map.retain(|(profile_id, url), b| {
        let tkey = (
            SyncTombstoneKind::Bookmark,
            SyncTombstoneRecord::composite_key(profile_id, url),
        );
        if let Some(&deleted_at) = tombstones.get(&tkey) {
            if deleted_at >= b.updated_at {
                return false;
            }
            // Newer re-creation supersedes older tombstone.
            tombstones.remove(&tkey);
        }
        true
    });

    // 3. Merge history by (profile_id, url).
    let mut history_map: HashMap<(String, String), SyncHistoryItem> = HashMap::new();
    for h in &local.history {
        let key = (h.profile_id.clone(), h.url.clone());
        history_map
            .entry(key)
            .and_modify(|cur| {
                if h.last_visited_at > cur.last_visited_at
                    || (h.last_visited_at == cur.last_visited_at && h.visit_count > cur.visit_count)
                {
                    *cur = h.clone();
                }
            })
            .or_insert_with(|| h.clone());
    }
    for h in &remote.history {
        let key = (h.profile_id.clone(), h.url.clone());
        history_map
            .entry(key)
            .and_modify(|cur| {
                if h.last_visited_at > cur.last_visited_at
                    || (h.last_visited_at == cur.last_visited_at && h.visit_count > cur.visit_count)
                {
                    *cur = h.clone();
                }
            })
            .or_insert_with(|| h.clone());
    }
    history_map.retain(|(profile_id, url), h| {
        let tkey = (
            SyncTombstoneKind::History,
            SyncTombstoneRecord::composite_key(profile_id, url),
        );
        if let Some(&deleted_at) = tombstones.get(&tkey) {
            if deleted_at >= h.last_visited_at {
                return false;
            }
            tombstones.remove(&tkey);
        }
        true
    });

    // 4. Merge settings by key.
    let mut settings: HashMap<String, (String, i64)> = local.settings.clone();
    for (k, (val, ts)) in &remote.settings {
        settings
            .entry(k.clone())
            .and_modify(|(cur_val, cur_ts)| {
                if *ts > *cur_ts {
                    *cur_val = val.clone();
                    *cur_ts = *ts;
                }
            })
            .or_insert_with(|| (val.clone(), *ts));
    }
    settings.retain(|k, (_, ts)| {
        let tkey = (SyncTombstoneKind::Setting, k.clone());
        if let Some(&deleted_at) = tombstones.get(&tkey) {
            if deleted_at >= *ts {
                return false;
            }
            tombstones.remove(&tkey);
        }
        true
    });

    // 5. Merge profiles by id.
    let mut profile_map: HashMap<String, SyncProfileMeta> = HashMap::new();
    for p in &local.profiles {
        profile_map
            .entry(p.id.clone())
            .and_modify(|cur| {
                if p.updated_at > cur.updated_at {
                    *cur = p.clone();
                }
            })
            .or_insert_with(|| p.clone());
    }
    for p in &remote.profiles {
        profile_map
            .entry(p.id.clone())
            .and_modify(|cur| {
                if p.updated_at > cur.updated_at {
                    *cur = p.clone();
                }
            })
            .or_insert_with(|| p.clone());
    }
    profile_map.retain(|id, p| {
        let tkey = (SyncTombstoneKind::Profile, id.clone());
        if let Some(&deleted_at) = tombstones.get(&tkey) {
            if deleted_at >= p.updated_at {
                return false;
            }
            tombstones.remove(&tkey);
        }
        true
    });

    // Deterministic ordering for output vectors.
    let mut bookmarks: Vec<SyncBookmark> = bookmark_map.into_values().collect();
    bookmarks.sort_by(|a, b| {
        a.profile_id
            .cmp(&b.profile_id)
            .then_with(|| a.url.cmp(&b.url))
    });

    let mut history: Vec<SyncHistoryItem> = history_map.into_values().collect();
    history.sort_by(|a, b| {
        a.profile_id
            .cmp(&b.profile_id)
            .then_with(|| a.url.cmp(&b.url))
    });

    let mut profiles: Vec<SyncProfileMeta> = profile_map.into_values().collect();
    profiles.sort_by(|a, b| a.id.cmp(&b.id));

    let mut merged_tombstones: Vec<SyncTombstoneRecord> = tombstones
        .into_iter()
        .map(|((kind, key), deleted_at)| SyncTombstoneRecord {
            kind,
            key,
            deleted_at,
        })
        .collect();
    merged_tombstones.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.key.cmp(&b.key)));

    SyncSnapshot {
        version: local.version.max(remote.version).max(1),
        updated_at: local.updated_at.max(remote.updated_at),
        bookmarks,
        history,
        settings,
        profiles,
        tombstones: merged_tombstones,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bm(profile: &str, url: &str, title: &str, updated_at: i64) -> SyncBookmark {
        SyncBookmark {
            profile_id: profile.into(),
            url: url.into(),
            title: title.into(),
            folder: None,
            updated_at,
        }
    }

    #[test]
    fn lww_remote_newer_wins() {
        let local = SyncSnapshot {
            updated_at: 100,
            bookmarks: vec![bm("p1", "https://rust-lang.org", "Old Title", 100)],
            settings: HashMap::from([("theme".into(), ("light".into(), 100))]),
            ..Default::default()
        };
        let remote = SyncSnapshot {
            updated_at: 200,
            bookmarks: vec![bm("p1", "https://rust-lang.org", "New Remote Title", 200)],
            settings: HashMap::from([("theme".into(), ("dark".into(), 200))]),
            ..Default::default()
        };

        let merged = merge_snapshots(&local, &remote);
        assert_eq!(merged.updated_at, 200);
        assert_eq!(merged.bookmarks.len(), 1);
        assert_eq!(merged.bookmarks[0].title, "New Remote Title");
        assert_eq!(merged.settings.get("theme"), Some(&("dark".into(), 200)));
    }

    #[test]
    fn lww_local_newer_wins() {
        let local = SyncSnapshot {
            updated_at: 300,
            bookmarks: vec![bm("p1", "https://example.com", "Local Fresh", 300)],
            profiles: vec![SyncProfileMeta {
                id: "p1".into(),
                name: "Work".into(),
                color: Some("#3366ff".into()),
                icon: None,
                updated_at: 300,
            }],
            ..Default::default()
        };
        let remote = SyncSnapshot {
            updated_at: 250,
            bookmarks: vec![bm("p1", "https://example.com", "Remote Stale", 150)],
            profiles: vec![SyncProfileMeta {
                id: "p1".into(),
                name: "Old Work".into(),
                color: None,
                icon: None,
                updated_at: 200,
            }],
            ..Default::default()
        };

        let merged = merge_snapshots(&local, &remote);
        assert_eq!(merged.bookmarks[0].title, "Local Fresh");
        assert_eq!(merged.profiles[0].name, "Work");
    }

    #[test]
    fn tombstone_deletes_older_or_equal_entry() {
        let local = SyncSnapshot {
            updated_at: 100,
            bookmarks: vec![bm("p1", "https://delete.me", "To Delete", 100)],
            history: vec![SyncHistoryItem {
                profile_id: "p1".into(),
                url: "https://old-history.test".into(),
                title: "Old".into(),
                visit_count: 3,
                last_visited_at: 100,
            }],
            ..Default::default()
        };
        let remote = SyncSnapshot {
            updated_at: 150,
            tombstones: vec![
                SyncTombstoneRecord::bookmark("p1", "https://delete.me", 150),
                SyncTombstoneRecord::history("p1", "https://old-history.test", 100),
            ],
            ..Default::default()
        };

        let merged = merge_snapshots(&local, &remote);
        assert!(merged.bookmarks.is_empty());
        assert!(merged.history.is_empty());
        assert_eq!(merged.tombstones.len(), 2);
    }

    #[test]
    fn newer_readd_overrides_older_tombstone() {
        let local = SyncSnapshot {
            updated_at: 500,
            bookmarks: vec![bm("p1", "https://reborn.dev", "Re-added", 500)],
            settings: HashMap::from([("homepage".into(), ("https://reborn.dev".into(), 500))]),
            ..Default::default()
        };
        let remote = SyncSnapshot {
            updated_at: 300,
            tombstones: vec![
                SyncTombstoneRecord::bookmark("p1", "https://reborn.dev", 300),
                SyncTombstoneRecord::setting("homepage", 300),
            ],
            ..Default::default()
        };

        let merged = merge_snapshots(&local, &remote);
        assert_eq!(merged.bookmarks.len(), 1);
        assert_eq!(merged.bookmarks[0].title, "Re-added");
        assert_eq!(
            merged.settings.get("homepage"),
            Some(&("https://reborn.dev".into(), 500))
        );
        // Superseded tombstones are cleaned up.
        assert!(merged.tombstones.is_empty());
    }
}
