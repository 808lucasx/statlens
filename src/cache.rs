//! Persistent on-disk cache of player stats and name -> UUID lookups.
//!
//! Hypixel's API policy asks projects to "utilize caching to the best of their abilities", with
//! lobby-style overlays expected to cache for hours. Keeping the cache across restarts means
//! re-opening the overlay or meeting the same players again costs no API requests.
//!
//! Only data Hypixel and Mojang already return publicly is stored, on your own machine. It never
//! includes the API key.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::stats::PlayerStats;

const FILE_NAME: &str = "player-cache.json";
const VERSION: u32 = 1;
const MAX_ENTRIES: usize = 5_000;

/// Real accounts rarely change name, so a found UUID is kept for a while.
pub const UUID_TTL_SECS: u64 = 3 * 24 * 3600;
/// Names with no account (usually nicks) are re-checked sooner.
pub const MISSING_UUID_TTL_SECS: u64 = 3600;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedPlayer {
    /// `None` = nicked / never joined Hypixel.
    pub stats: Option<PlayerStats>,
    pub fetched: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedUuid {
    pub uuid: Option<String>,
    pub fetched: u64,
}

impl CachedUuid {
    pub fn is_fresh(&self, now: u64) -> bool {
        let ttl = if self.uuid.is_some() { UUID_TTL_SECS } else { MISSING_UUID_TTL_SECS };
        now.saturating_sub(self.fetched) < ttl
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DiskCache {
    pub version: u32,
    /// Keyed by lower-case name.
    pub players: HashMap<String, CachedPlayer>,
    /// Keyed by lower-case name.
    pub uuids: HashMap<String, CachedUuid>,
}

fn path() -> Option<PathBuf> {
    eframe::storage_dir(crate::APP_ID).map(|dir| dir.join(FILE_NAME))
}

impl DiskCache {
    /// Loads the cache, dropping anything older than `stats_ttl` seconds.
    pub fn load(stats_ttl: u64) -> Self {
        let Some(path) = path() else { return Self::default() };
        let Ok(text) = fs::read_to_string(path) else { return Self::default() };
        let Ok(mut cache) = serde_json::from_str::<Self>(&text) else { return Self::default() };

        if cache.version != VERSION {
            return Self::default();
        }

        let now = now();
        cache.players.retain(|_, p| now.saturating_sub(p.fetched) < stats_ttl);
        cache.uuids.retain(|_, u| u.is_fresh(now));
        cache
    }

    pub fn save(mut self) -> Result<(), String> {
        let path = path().ok_or("no storage directory")?;
        self.version = VERSION;

        // Keep the newest entries if the cache ever grows large.
        if self.players.len() > MAX_ENTRIES {
            let mut entries: Vec<_> = self.players.into_iter().collect();
            entries.sort_by_key(|(_, p)| std::cmp::Reverse(p.fetched));
            entries.truncate(MAX_ENTRIES);
            self.players = entries.into_iter().collect();
        }
        if self.uuids.len() > MAX_ENTRIES * 2 {
            let mut entries: Vec<_> = self.uuids.into_iter().collect();
            entries.sort_by_key(|(_, u)| std::cmp::Reverse(u.fetched));
            entries.truncate(MAX_ENTRIES * 2);
            self.uuids = entries.into_iter().collect();
        }

        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string(&self).map_err(|e| e.to_string())?;

        // Write then rename so a crash mid-write can't corrupt the cache.
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    pub fn delete_file() {
        if let Some(path) = path() {
            let _ = fs::remove_file(path);
        }
    }
}
