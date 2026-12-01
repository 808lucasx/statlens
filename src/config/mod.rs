use serde::{Deserialize, Serialize};

use crate::stats::BedwarsMode;

const STORAGE_KEY: &str = "overlay_settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortKey {
    #[default]
    Index,
    Star,
    Name,
    Winstreak,
    Fkdr,
    Wlr,
    Bblr,
    Kdr,
    Finals,
    Wins,
    Level,
}

/// Which stat columns are shown.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Columns {
    pub winstreak: bool,
    pub fkdr: bool,
    pub wlr: bool,
    pub bblr: bool,
    pub kdr: bool,
    pub finals: bool,
    pub wins: bool,
    pub network_level: bool,
    pub index: bool,
}

impl Default for Columns {
    fn default() -> Self {
        Self {
            winstreak: true,
            fkdr: true,
            wlr: true,
            bblr: true,
            kdr: false,
            finals: true,
            wins: true,
            network_level: false,
            index: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySettings {
    pub locked: bool,
    pub opacity: f32,
    pub ui_scale: f32,
    /// Empty = auto-detect the most recently used Minecraft client log.
    pub log_path: String,
    pub mode: BedwarsMode,
    pub sort: SortKey,
    pub columns: Columns,
    /// How long fetched stats are reused before asking Hypixel again. Hypixel's policy asks
    /// overlays to cache for hours, so the minimum is one hour.
    pub cache_hours: u32,
    /// Clear the list when Hypixel sends you to a different server.
    pub clear_on_server_change: bool,
    /// Show yourself in the list.
    pub show_self: bool,
    /// Where stats come from.
    pub connection: Connection,
    /// Origin of the StatLens server, e.g. `https://example.com`.
    pub server_url: String,
}

/// Where the overlay gets stats from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Connection {
    /// The private StatLens server (holds the Hypixel key; you only need an access token).
    #[default]
    Server,
    /// Talk to Hypixel directly with your own API key.
    OwnKey,
}

pub const DEFAULT_SERVER_URL: &str = "https://89.144.42.173";

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            connection: Connection::Server,
            server_url: DEFAULT_SERVER_URL.to_owned(),
            locked: false,
            opacity: 0.92,
            ui_scale: 1.0,
            log_path: String::new(),
            mode: BedwarsMode::Overall,
            sort: SortKey::Index,
            columns: Columns::default(),
            cache_hours: 3,
            clear_on_server_change: true,
            show_self: true,
        }
    }
}

pub const CACHE_HOURS_MIN: u32 = 1;
pub const CACHE_HOURS_MAX: u32 = 24;

impl OverlaySettings {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut settings = storage
            .and_then(|storage| eframe::get_value::<Self>(storage, STORAGE_KEY))
            .unwrap_or_default();

        settings.sanitize();
        settings
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, self);
    }

    pub fn log_path(&self) -> Option<std::path::PathBuf> {
        let trimmed = self.log_path.trim().trim_matches('"');
        (!trimmed.is_empty()).then(|| trimmed.into())
    }

    pub fn cache_secs(&self) -> u64 {
        u64::from(self.cache_hours.clamp(CACHE_HOURS_MIN, CACHE_HOURS_MAX)) * 3600
    }

    /// Server origin without trailing slash; falls back to the default when empty.
    pub fn server_origin(&self) -> String {
        let url = self.server_url.trim().trim_end_matches('/');
        if url.is_empty() { DEFAULT_SERVER_URL.to_owned() } else { url.to_owned() }
    }

    fn sanitize(&mut self) {
        self.opacity = self.opacity.clamp(0.35, 1.0);
        self.ui_scale = self.ui_scale.clamp(0.80, 1.25);
        self.cache_hours = self.cache_hours.clamp(CACHE_HOURS_MIN, CACHE_HOURS_MAX);
    }
}
