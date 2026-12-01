mod ui;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::{
    api::{FetchError, HypixelApiClient},
    cache::{self, CachedPlayer, DiskCache},
    config::{Connection, OverlaySettings},
    fetcher::{FetchOutcome, Fetcher, FetcherMessage, ServerClient, Source, UuidCache},
    keystore::{self, KeySource},
    logwatch::{LogEvent, LogWatcher, WatchStatus, WatcherMessage, parser::is_valid_name},
    stats::PlayerStats,
};

/// Failed lookups are retried after this long at the earliest.
const RETRY_AFTER_SECS: u64 = 30;
/// A manual "Refresh" is only offered once a result is at least this old.
pub(crate) const MIN_MANUAL_REFRESH_SECS: u64 = 60;

/// Height of the window while collapsed with F7 (title bar only).
const COLLAPSED_HEIGHT: f32 = 46.0;
pub const DEFAULT_SIZE: [f32; 2] = [780.0, 400.0];
const MIN_EXPANDED_HEIGHT: f32 = 140.0;
const MIN_EXPANDED_WIDTH: f32 = 600.0;

pub(crate) enum PlayerState {
    Loading,
    Loaded(Box<PlayerStats>),
    Nicked,
    Failed(FetchError),
}

pub(crate) struct PlayerRecord {
    pub state: PlayerState,
    /// Unix seconds when the request was made / the result arrived.
    pub at: u64,
}

pub(crate) struct LobbyEntry {
    pub name: String,
    pub final_killed: bool,
}

pub(crate) struct ApiState {
    pub fetcher: Option<Fetcher>,
    /// Where the Hypixel key came from (own-key mode only).
    pub key_source: Option<KeySource>,
    /// The active key or access token, masked for display.
    pub masked: Option<String>,
    /// Why there is no usable connection (no token, malformed key, ...).
    pub problem: Option<String>,
}

impl ApiState {
    fn unavailable(problem: impl Into<String>, key_source: Option<KeySource>) -> Self {
        Self { fetcher: None, key_source, masked: None, problem: Some(problem.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Connection,
    Lobby,
    About,
}

pub(crate) struct Hotkeys {
    pub lock: u32,
    pub collapse: u32,
}

pub struct OverlayApp {
    pub(super) settings: OverlaySettings,
    ctx: egui::Context,
    hotkeys: Hotkeys,
    // Must remain alive for the lifetime of the application.
    _hotkey_manager: GlobalHotKeyManager,
    initial_settings_applied: bool,

    watcher: LogWatcher,
    pub(super) watch_status: WatchStatus,
    pub(super) api: ApiState,
    uuid_cache: UuidCache,
    cache_dirty: bool,

    pub(super) lobby: Vec<LobbyEntry>,
    pub(super) records: HashMap<String, PlayerRecord>,
    pub(super) party: HashSet<String>,
    pub(super) self_name: Option<String>,
    /// Set when a game started and the pre-game list may contain hidden names.
    pub(super) awaiting_who: bool,

    pub(super) collapsed: bool,
    expanded_height: f32,
    pub(super) show_settings: bool,
    pub(super) settings_tab: SettingsTab,
    pub(super) manual_name: String,
    pub(super) log_path_input: String,
    pub(super) server_url_input: String,
    pub(super) key_input: String,
    pub(super) key_visible: bool,
    /// Feedback shown in the API key tab: (message, is_ok).
    pub(super) key_feedback: Option<(String, bool)>,
    /// A key test request is in flight.
    pub(super) key_test_pending: bool,
    /// Result of the last key test: (message, is_ok).
    pub(super) key_test_result: Option<(String, bool)>,
}

impl OverlayApp {
    pub fn new(
        creation_context: &eframe::CreationContext<'_>,
        hotkeys: Hotkeys,
        hotkey_manager: GlobalHotKeyManager,
    ) -> Self {
        let settings = OverlaySettings::load(creation_context.storage);
        let ctx = creation_context.egui_ctx.clone();
        ctx.set_zoom_factor(settings.ui_scale);

        let disk = DiskCache::load(settings.cache_secs());
        let uuid_cache: UuidCache = Arc::new(Mutex::new(disk.uuids));
        let records = disk
            .players
            .into_iter()
            .map(|(key, cached)| {
                let state = match cached.stats {
                    Some(stats) => PlayerState::Loaded(Box::new(stats)),
                    None => PlayerState::Nicked,
                };
                (key, PlayerRecord { state, at: cached.fetched })
            })
            .collect();

        let api = build_api(&settings, &uuid_cache, &ctx);
        let watcher = LogWatcher::spawn(settings.log_path(), ctx.clone());
        let show_settings = api.fetcher.is_none();

        Self {
            log_path_input: settings.log_path.clone(),
            server_url_input: settings.server_origin(),
            settings,
            ctx,
            hotkeys,
            _hotkey_manager: hotkey_manager,
            initial_settings_applied: false,
            watcher,
            watch_status: WatchStatus::Searching,
            api,
            uuid_cache,
            cache_dirty: false,
            lobby: Vec::new(),
            records,
            party: HashSet::new(),
            self_name: None,
            awaiting_who: false,
            collapsed: false,
            expanded_height: 380.0,
            // First run without a key: open straight on the API key tab.
            show_settings,
            settings_tab: if show_settings {
                SettingsTab::Connection
            } else {
                SettingsTab::General
            },
            manual_name: String::new(),
            key_input: String::new(),
            key_visible: false,
            key_feedback: None,
            key_test_pending: false,
            key_test_result: None,
        }
    }

    fn apply_initial_settings(&mut self, ctx: &egui::Context) {
        if self.initial_settings_applied {
            return;
        }
        ctx.set_zoom_factor(self.settings.ui_scale);
        ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(self.settings.locked));

        // The window size is persisted but the collapsed flag is not: if the overlay was closed
        // while collapsed (or from an older, smaller version), restore a usable size.
        if let Some(size) = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()))
            && (size.y < MIN_EXPANDED_HEIGHT || size.x < MIN_EXPANDED_WIDTH)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                size.x.max(DEFAULT_SIZE[0]),
                size.y.max(DEFAULT_SIZE[1]),
            )));
        }
        self.initial_settings_applied = true;
    }

    fn toggle_lock(&mut self) {
        self.settings.locked = !self.settings.locked;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(self.settings.locked));
        self.ctx.request_repaint();
    }

    pub(super) fn toggle_collapsed(&mut self) {
        let size = self.ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        let width = size.map_or(760.0, |s| s.x);

        self.collapsed = !self.collapsed;
        let height = if self.collapsed {
            if let Some(size) = size {
                self.expanded_height = size.y.max(COLLAPSED_HEIGHT * 3.0);
            }
            COLLAPSED_HEIGHT
        } else {
            self.expanded_height
        };
        self.ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(width, height)));
        self.ctx.request_repaint();
    }

    fn process_global_hotkeys(&mut self) {
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state != HotKeyState::Pressed {
                continue;
            }
            if event.id == self.hotkeys.lock {
                self.toggle_lock();
            } else if event.id == self.hotkeys.collapse {
                self.toggle_collapsed();
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Log events
    // -----------------------------------------------------------------------------------------

    fn process_log_events(&mut self) {
        while let Some(message) = self.watcher.try_recv() {
            match message {
                WatcherMessage::Status(status) => self.watch_status = status,
                WatcherMessage::Event(event) => self.handle_event(event),
            }
        }
    }

    fn handle_event(&mut self, event: LogEvent) {
        match event {
            LogEvent::SelfName(name) => self.self_name = Some(name),
            LogEvent::ServerChange => {
                if self.settings.clear_on_server_change {
                    self.lobby.clear();
                }
                self.awaiting_who = false;
            }
            LogEvent::GameStart => self.awaiting_who = true,
            LogEvent::WhoList(names) => {
                self.awaiting_who = false;
                let previous = std::mem::take(&mut self.lobby);
                for name in names {
                    let final_killed = previous
                        .iter()
                        .any(|e| e.final_killed && e.name.eq_ignore_ascii_case(&name));
                    self.add_player(&name);
                    if let Some(entry) = self.lobby.last_mut() {
                        entry.final_killed = final_killed;
                    }
                }
            }
            LogEvent::Join(name) => self.add_player(&name),
            LogEvent::Quit(name) => self.remove_player(&name),
            LogEvent::FinalKill(name) => {
                for entry in self.lobby.iter_mut().filter(|e| e.name.eq_ignore_ascii_case(&name)) {
                    entry.final_killed = true;
                }
            }
            LogEvent::PartyAdd(names) => {
                self.party.extend(names.iter().map(|n| n.to_lowercase()));
            }
            LogEvent::PartyRemove(name) => {
                self.party.remove(&name.to_lowercase());
            }
            LogEvent::PartyClear => self.party.clear(),
        }
    }

    pub(super) fn is_self(&self, name: &str) -> bool {
        self.self_name.as_deref().is_some_and(|me| me.eq_ignore_ascii_case(name))
    }

    pub(super) fn add_player(&mut self, name: &str) {
        if !is_valid_name(name) || self.lobby.iter().any(|e| e.name.eq_ignore_ascii_case(name)) {
            return;
        }
        if !self.settings.show_self && self.is_self(name) {
            return;
        }
        self.lobby.push(LobbyEntry { name: name.to_owned(), final_killed: false });
        self.ensure_fetched(name);
    }

    pub(super) fn remove_player(&mut self, name: &str) {
        self.lobby.retain(|e| !e.name.eq_ignore_ascii_case(name));
    }

    pub(super) fn clear_lobby(&mut self) {
        self.lobby.clear();
        self.awaiting_who = false;
    }

    // -----------------------------------------------------------------------------------------
    // Fetching
    // -----------------------------------------------------------------------------------------

    /// Requests stats unless a fresh (or in-flight) result already exists.
    fn ensure_fetched(&mut self, name: &str) {
        let key = name.to_lowercase();
        let now = cache::now();
        let ttl = self.settings.cache_secs();

        let up_to_date = self.records.get(&key).is_some_and(|record| {
            let age = now.saturating_sub(record.at);
            match &record.state {
                PlayerState::Loading => true,
                PlayerState::Failed(FetchError::InvalidKey | FetchError::TokenRejected) => {
                    self.credential_rejected()
                }
                PlayerState::Failed(_) => age < RETRY_AFTER_SECS,
                PlayerState::Loaded(_) | PlayerState::Nicked => age < ttl,
            }
        });

        if !up_to_date {
            self.request(name);
        }
    }

    fn request(&mut self, name: &str) {
        let Some(fetcher) = &self.api.fetcher else { return };
        fetcher.request(name);
        self.records.insert(
            name.to_lowercase(),
            PlayerRecord { state: PlayerState::Loading, at: cache::now() },
        );
    }

    /// Manual refresh from the row menu, ignoring the cache (but never more than once a minute).
    pub(super) fn refresh_player(&mut self, name: &str) {
        let age = self
            .records
            .get(&name.to_lowercase())
            .map(|r| cache::now().saturating_sub(r.at))
            .unwrap_or(u64::MAX);
        if age >= MIN_MANUAL_REFRESH_SECS {
            self.request(name);
        }
    }

    fn credential_rejected(&self) -> bool {
        self.api.fetcher.as_ref().is_some_and(Fetcher::rejected)
    }

    fn process_fetch_results(&mut self) {
        let Some(fetcher) = &self.api.fetcher else { return };
        let mut messages = Vec::new();
        while let Some(message) = fetcher.try_recv() {
            messages.push(message);
        }

        for message in messages {
            let result = match message {
                FetcherMessage::Player(result) => result,
                FetcherMessage::Test(outcome) => {
                    self.key_test_pending = false;
                    self.key_test_result = Some(match outcome {
                        Ok(message) => (format!("✔ {message}"), true),
                        Err(FetchError::InvalidKey) => {
                            ("✖ Hypixel rejected this key (invalid or expired)".into(), false)
                        }
                        Err(FetchError::TokenRejected) => {
                            ("✖ The server rejected this access token".into(), false)
                        }
                        Err(error) => (format!("✖ Couldn't connect: {error}"), false),
                    });
                    continue;
                }
            };

            let state = match result.outcome {
                FetchOutcome::Loaded(stats) => PlayerState::Loaded(stats),
                FetchOutcome::Nicked => PlayerState::Nicked,
                FetchOutcome::Failed(error) => PlayerState::Failed(error),
            };

            if matches!(state, PlayerState::Loaded(_) | PlayerState::Nicked) {
                self.cache_dirty = true;
            }
            self.records.insert(result.key, PlayerRecord { state, at: cache::now() });
        }
    }

    // -----------------------------------------------------------------------------------------
    // Connection management (server token / own key)
    // -----------------------------------------------------------------------------------------

    fn rebuild_api(&mut self) {
        self.api = build_api(&self.settings, &self.uuid_cache, &self.ctx);
        self.reset_pending();
    }

    pub(super) fn set_connection(&mut self, connection: Connection) {
        if self.settings.connection == connection {
            return;
        }
        self.settings.connection = connection;
        self.key_input.clear();
        self.key_feedback = None;
        self.rebuild_api();
    }

    pub(super) fn apply_server_url(&mut self) {
        self.settings.server_url = self.server_url_input.trim().trim_end_matches('/').to_owned();
        self.server_url_input = self.settings.server_origin();
        self.rebuild_api();
    }

    /// Saves whatever is in the secret field: an access token (server mode) or a Hypixel key.
    pub(super) fn save_secret(&mut self) {
        let secret = self.key_input.trim().to_owned();
        match self.settings.connection {
            Connection::Server => self.save_token(&secret),
            Connection::OwnKey => self.save_key(&secret),
        }
        self.key_input.clear();
        self.key_visible = false;
        self.test_connection();
    }

    fn save_token(&mut self, token: &str) {
        let looks_valid =
            token.len() >= 16 && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !looks_valid {
            self.key_feedback = Some(("That doesn't look like an access token".into(), false));
            return;
        }
        match keystore::save_token(token) {
            Ok(()) => {
                self.rebuild_api();
                self.key_feedback = Some(("Access token saved securely.".into(), true));
            }
            Err(error) => {
                let client = ServerClient::new(&self.settings.server_origin(), token);
                self.install(Source::Server(client), None, token);
                self.key_feedback = Some((
                    format!("Using the token for this session only (couldn't save it: {error})"),
                    false,
                ));
            }
        }
    }

    fn save_key(&mut self, key: &str) {
        let client = match HypixelApiClient::new(key) {
            Ok(client) => client,
            Err(error) => {
                self.key_feedback = Some((error.to_string(), false));
                return;
            }
        };
        match keystore::save(key) {
            Ok(()) => {
                self.rebuild_api();
                self.key_feedback = Some(("Key saved securely.".into(), true));
            }
            Err(error) => {
                self.install(Source::Direct(client), Some(KeySource::Session), key);
                self.key_feedback = Some((
                    format!("Using the key for this session only (couldn't save it: {error})"),
                    false,
                ));
            }
        }
    }

    pub(super) fn remove_secret(&mut self) {
        let result = match self.settings.connection {
            Connection::Server => keystore::delete_token(),
            Connection::OwnKey => keystore::delete(),
        };
        self.rebuild_api();
        self.key_feedback = Some(match result {
            Ok(()) if self.api.fetcher.is_some() => {
                ("Saved key removed. Still using HYPIXEL_API_KEY from .env.".into(), true)
            }
            Ok(()) => ("Removed.".into(), true),
            Err(error) => (format!("Couldn't remove it: {error}"), false),
        });
    }

    /// One real request to check the connection: looks up your own profile (or a well-known
    /// account).
    pub(super) fn test_connection(&mut self) {
        let Some(fetcher) = &self.api.fetcher else { return };
        let name = self.self_name.clone().unwrap_or_else(|| "Hypixel".to_owned());
        fetcher.test(&name);
        self.key_test_pending = true;
        self.key_test_result = None;
    }

    fn install(&mut self, source: Source, key_source: Option<KeySource>, secret: &str) {
        self.api = ApiState {
            fetcher: Some(Fetcher::new(source, Arc::clone(&self.uuid_cache), self.ctx.clone())),
            key_source,
            masked: Some(keystore::masked(secret)),
            problem: None,
        };
        self.reset_pending();
    }

    /// After the key changed: forget in-flight/failed lookups and re-request the lobby.
    fn reset_pending(&mut self) {
        // Results from the previous fetcher can no longer arrive.
        self.key_test_pending = false;
        self.key_test_result = None;
        self.records.retain(|_, r| matches!(r.state, PlayerState::Loaded(_) | PlayerState::Nicked));
        let names: Vec<String> = self.lobby.iter().map(|e| e.name.clone()).collect();
        for name in names {
            self.ensure_fetched(&name);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Misc
    // -----------------------------------------------------------------------------------------

    pub(super) fn apply_log_path(&mut self) {
        self.settings.log_path = self.log_path_input.trim().to_owned();
        self.watch_status = WatchStatus::Searching;
        self.watcher.set_path(self.settings.log_path());
    }

    pub(super) fn clear_cache(&mut self) {
        self.records.retain(|_, r| matches!(r.state, PlayerState::Loading));
        if let Ok(mut uuids) = self.uuid_cache.lock() {
            uuids.clear();
        }
        DiskCache::delete_file();
        self.cache_dirty = false;
    }

    pub(super) fn cached_player_count(&self) -> usize {
        self.records
            .values()
            .filter(|r| matches!(r.state, PlayerState::Loaded(_) | PlayerState::Nicked))
            .count()
    }

    fn save_cache(&mut self) {
        if !self.cache_dirty {
            return;
        }
        let ttl = self.settings.cache_secs();
        let now = cache::now();

        let players = self
            .records
            .iter()
            .filter(|(_, r)| now.saturating_sub(r.at) < ttl)
            .filter_map(|(key, record)| {
                let stats = match &record.state {
                    PlayerState::Loaded(stats) => Some((**stats).clone()),
                    PlayerState::Nicked => None,
                    _ => return None,
                };
                Some((key.clone(), CachedPlayer { stats, fetched: record.at }))
            })
            .collect();
        let uuids = self.uuid_cache.lock().map(|u| u.clone()).unwrap_or_default();

        let disk = DiskCache { version: 0, players, uuids };
        if disk.save().is_ok() {
            self.cache_dirty = false;
        }
    }
}

fn build_api(settings: &OverlaySettings, uuid_cache: &UuidCache, ctx: &egui::Context) -> ApiState {
    let fetcher = |source| Some(Fetcher::new(source, Arc::clone(uuid_cache), ctx.clone()));

    match settings.connection {
        Connection::Server => match keystore::load_token() {
            Some(token) => ApiState {
                fetcher: fetcher(Source::Server(ServerClient::new(
                    &settings.server_origin(),
                    &token,
                ))),
                key_source: None,
                masked: Some(keystore::masked(&token)),
                problem: None,
            },
            None => ApiState::unavailable("No access token set", None),
        },
        Connection::OwnKey => {
            let Some((key, source)) = keystore::load() else {
                return ApiState::unavailable("No API key set", None);
            };
            match HypixelApiClient::new(&key) {
                Ok(client) => ApiState {
                    fetcher: fetcher(Source::Direct(client)),
                    key_source: Some(source),
                    masked: Some(keystore::masked(&key)),
                    problem: None,
                },
                Err(error) => {
                    ApiState::unavailable(format!("Saved key is unusable: {error}"), Some(source))
                }
            }
        }
    }
}

impl eframe::App for OverlayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.apply_initial_settings(ui.ctx());
        self.process_global_hotkeys();
        self.process_log_events();
        self.process_fetch_results();

        // Keep polling the global hotkey receiver so F7/F8 work while mouse passthrough is on.
        ui.ctx().request_repaint_after(Duration::from_millis(50));

        ui::draw_overlay(self, ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
        self.save_cache();
    }

    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(5)
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}
