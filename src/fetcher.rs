//! Worker threads that turn player names into Bed Wars stats without blocking the UI.
//!
//! Stats come from one of two sources:
//! * [`Source::Server`]: the private StatLens server, authenticated with an access token. The
//!   server holds the Hypixel key, so the user never needs one.
//! * [`Source::Direct`]: Hypixel directly, with the user's own key (names resolved via Mojang).

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use eframe::egui;
use serde_json::Value;

use crate::{
    api::{
        FetchError, HypixelApiClient, build_agent, mojang,
        wire::{self, ErrorResponse, PlayerResponse},
    },
    cache::{self, CachedUuid},
    stats::PlayerStats,
};

/// Few workers on purpose: plenty for a 16-player lobby, gentle on every API involved.
const WORKERS: usize = 3;

/// name (lower-case) -> UUID lookup results, shared with the app so they can be saved to disk.
pub type UuidCache = Arc<Mutex<HashMap<String, CachedUuid>>>;

pub enum FetchOutcome {
    Loaded(Box<PlayerStats>),
    /// No Mojang account with that name, or the account has never joined Hypixel.
    Nicked,
    Failed(FetchError),
}

pub struct FetchResult {
    /// Lower-cased name the request was made for.
    pub key: String,
    pub outcome: FetchOutcome,
}

pub enum FetcherMessage {
    Player(FetchResult),
    /// Result of an explicit connection test: `Ok` carries a short success message.
    Test(Result<String, FetchError>),
}

enum Job {
    Player(String),
    Test(String),
}

// ---------------------------------------------------------------------------------------------
// StatLens server client
// ---------------------------------------------------------------------------------------------

pub struct ServerClient {
    agent: ureq::Agent,
    origin: String,
    token: String,
    rejected: AtomicBool,
    healthy: AtomicBool,
}

impl ServerClient {
    pub fn new(origin: &str, token: &str) -> Self {
        Self {
            agent: build_agent(),
            origin: origin.trim_end_matches('/').to_owned(),
            token: token.trim().to_owned(),
            rejected: AtomicBool::new(false),
            healthy: AtomicBool::new(false),
        }
    }

    fn player(&self, name: &str) -> FetchOutcome {
        if self.rejected.load(Ordering::Relaxed) {
            return FetchOutcome::Failed(FetchError::TokenRejected);
        }

        let url = format!("{}{}/player/{name}", self.origin, wire::PATH_PREFIX);
        let response = self
            .agent
            .get(&url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/json")
            .call();

        match response {
            Ok(response) => {
                self.healthy.store(true, Ordering::Relaxed);
                match response.into_json::<PlayerResponse>() {
                    Ok(PlayerResponse::Ok { player, .. }) => {
                        FetchOutcome::Loaded(Box::new(PlayerStats::from_player_json(name, &player)))
                    }
                    Ok(PlayerResponse::Nicked { .. }) => FetchOutcome::Nicked,
                    Err(error) => FetchOutcome::Failed(FetchError::Parse(error.to_string())),
                }
            }
            Err(ureq::Error::Status(status, response)) => {
                self.healthy.store(true, Ordering::Relaxed);
                let message = response
                    .into_json::<ErrorResponse>()
                    .map(|e| e.error)
                    .unwrap_or_else(|_| format!("HTTP {status}"));
                FetchOutcome::Failed(match status {
                    401 | 403 => {
                        self.rejected.store(true, Ordering::Relaxed);
                        FetchError::TokenRejected
                    }
                    429 => FetchError::RateLimited,
                    _ => FetchError::Server(message),
                })
            }
            Err(error) => {
                self.healthy.store(false, Ordering::Relaxed);
                FetchOutcome::Failed(FetchError::Network(error.to_string()))
            }
        }
    }

    /// Checks reachability and the token with one lookup (served from the server's cache when
    /// possible).
    fn test(&self, name: &str) -> Result<String, FetchError> {
        self.rejected.store(false, Ordering::Relaxed);
        match self.player(name) {
            FetchOutcome::Loaded(_) | FetchOutcome::Nicked => {
                Ok("Connected: the server accepted your access token".into())
            }
            // Auth passed, the server just can't reach Hypixel right now.
            FetchOutcome::Failed(FetchError::Server(message)) => {
                Ok(format!("Token accepted, but the server says: {message}"))
            }
            FetchOutcome::Failed(error) => Err(error),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sources & status
// ---------------------------------------------------------------------------------------------

pub enum Source {
    Server(ServerClient),
    Direct(HypixelApiClient),
}

/// What the status bar shows about the active source.
pub enum SourceStatus {
    ServerOk,
    ServerUnreachable,
    TokenRejected,
    DirectReady(Option<(u32, Option<u32>)>),
    KeyRejected,
}

/// Dropping the `Fetcher` closes the request channel, which ends its worker threads.
pub struct Fetcher {
    source: Arc<Source>,
    requests: Sender<Job>,
    results: Receiver<FetcherMessage>,
}

impl Fetcher {
    pub fn new(source: Source, uuid_cache: UuidCache, ctx: egui::Context) -> Self {
        let source = Arc::new(source);
        let (request_tx, request_rx) = mpsc::channel::<Job>();
        let (result_tx, result_rx) = mpsc::channel();
        let request_rx = Arc::new(Mutex::new(request_rx));

        for index in 0..WORKERS {
            let source = Arc::clone(&source);
            let request_rx = Arc::clone(&request_rx);
            let uuid_cache = Arc::clone(&uuid_cache);
            let result_tx = result_tx.clone();
            let ctx = ctx.clone();

            thread::Builder::new()
                .name(format!("fetch-{index}"))
                .spawn(move || {
                    let agent = build_agent();
                    loop {
                        let next = request_rx.lock().ok().and_then(|rx| rx.recv().ok());
                        let Some(job) = next else { return };

                        let message = match job {
                            Job::Player(name) => {
                                let outcome = match &*source {
                                    Source::Server(server) => server.player(&name),
                                    Source::Direct(client) => {
                                        fetch_direct(client, &agent, &uuid_cache, &name)
                                    }
                                };
                                FetcherMessage::Player(FetchResult {
                                    key: name.to_lowercase(),
                                    outcome,
                                })
                            }
                            Job::Test(name) => FetcherMessage::Test(match &*source {
                                Source::Server(server) => server.test(&name),
                                Source::Direct(client) => test_direct(client, &agent, &name),
                            }),
                        };
                        if result_tx.send(message).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("failed to spawn fetch worker");
        }

        Self { source, requests: request_tx, results: result_rx }
    }

    pub fn request(&self, name: &str) {
        let _ = self.requests.send(Job::Player(name.to_owned()));
    }

    /// Makes one request (for `name`'s profile) to check the connection / key.
    pub fn test(&self, name: &str) {
        let _ = self.requests.send(Job::Test(name.to_owned()));
    }

    pub fn try_recv(&self) -> Option<FetcherMessage> {
        self.results.try_recv().ok()
    }

    /// True when the credential (token or key) has been rejected.
    pub fn rejected(&self) -> bool {
        match &*self.source {
            Source::Server(server) => server.rejected.load(Ordering::Relaxed),
            Source::Direct(client) => client.key_rejected(),
        }
    }

    pub fn status(&self) -> SourceStatus {
        match &*self.source {
            Source::Server(server) if server.rejected.load(Ordering::Relaxed) => {
                SourceStatus::TokenRejected
            }
            Source::Server(server) if server.healthy.load(Ordering::Relaxed) => {
                SourceStatus::ServerOk
            }
            Source::Server(_) => SourceStatus::ServerUnreachable,
            Source::Direct(client) if client.key_rejected() => SourceStatus::KeyRejected,
            Source::Direct(client) => SourceStatus::DirectReady(client.quota()),
        }
    }
}

fn test_direct(
    client: &HypixelApiClient,
    agent: &ureq::Agent,
    name: &str,
) -> Result<String, FetchError> {
    let (uuid, _) = mojang::uuid_for_name(agent, name)?
        .ok_or_else(|| FetchError::Mojang(format!("test account {name} not found")))?;
    // A `null` player still means Hypixel accepted the key.
    client.player(&uuid).map(|_| "Key works: Hypixel accepted it".to_owned())
}

fn fetch_direct(
    client: &HypixelApiClient,
    agent: &ureq::Agent,
    uuid_cache: &UuidCache,
    name: &str,
) -> FetchOutcome {
    if client.key_rejected() {
        return FetchOutcome::Failed(FetchError::InvalidKey);
    }

    let key = name.to_lowercase();
    let now = cache::now();
    let cached = uuid_cache
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).filter(|c| c.is_fresh(now)).map(|c| c.uuid.clone()));

    let uuid = match cached {
        Some(uuid) => uuid,
        None => match mojang::uuid_for_name(agent, name) {
            Ok(found) => {
                let uuid = found.map(|(uuid, _)| uuid);
                if let Ok(mut cache) = uuid_cache.lock() {
                    cache.insert(key, CachedUuid { uuid: uuid.clone(), fetched: now });
                }
                uuid
            }
            Err(error) => return FetchOutcome::Failed(error),
        },
    };

    let Some(uuid) = uuid else { return FetchOutcome::Nicked };

    match client.player(&uuid) {
        Ok(Some(player)) => loaded(name, &player),
        Ok(None) => FetchOutcome::Nicked,
        Err(error) => FetchOutcome::Failed(error),
    }
}

fn loaded(name: &str, player: &Value) -> FetchOutcome {
    FetchOutcome::Loaded(Box::new(PlayerStats::from_player_json(name, player)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Talks to the real StatLens server: proves TLS to its IP certificate works and that a
    /// wrong token is rejected. Opt-in because it needs the network.
    #[test]
    #[ignore]
    fn live_server_rejects_bad_token() {
        let client = ServerClient::new(crate::config::DEFAULT_SERVER_URL, "0000000000000000bad");
        match client.player("Hypixel") {
            FetchOutcome::Failed(FetchError::TokenRejected) => {}
            FetchOutcome::Failed(other) => panic!("expected TokenRejected, got {other}"),
            _ => panic!("expected TokenRejected"),
        }
        assert!(client.rejected.load(Ordering::Relaxed));
    }
}
