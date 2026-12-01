//! StatLens server: holds the one Hypixel API key and serves cached, trimmed Bed Wars stats to
//! the overlays of a few trusted people, so nobody else ever needs or sees a key.
//!
//! Policy notes (https://developer.hypixel.net/policies):
//! * Only holders of an access token (issued with `add-token`) can use it. It is not an open
//!   proxy of the Public API.
//! * Results are cached for hours and shared between users, so a player seen by several friends
//!   costs one request. The Hypixel rate-limit headers are honoured by the shared API client.
//! * Each token is limited to `PER_TOKEN_PER_MINUTE` lookups per minute.
//!
//! Usage:
//!   statlens-server                  run the server (default)
//!   statlens-server add-token NAME   create an access token for NAME and print it
//!   statlens-server list-tokens      list token names
//!   statlens-server revoke-token NAME

use std::{
    collections::HashMap,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use statlens_api::{
    FetchError, HypixelApiClient, build_agent, mojang,
    wire::{self, ErrorResponse, HealthResponse, PlayerResponse},
};
use tiny_http::{Header, Method, Request, Response, Server};

const STATS_TTL_SECS: u64 = 3 * 3600;
const NICK_TTL_SECS: u64 = 3600;
const UUID_TTL_SECS: u64 = 3 * 24 * 3600;
const PER_TOKEN_PER_MINUTE: u32 = 60;
const WORKERS: usize = 8;
const LOCK_STRIPES: usize = 64;
const CACHE_FLUSH_INTERVAL: Duration = Duration::from_secs(300);
const MAX_CACHE_ENTRIES: usize = 20_000;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn is_valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ---------------------------------------------------------------------------------------------
// Configuration & tokens
// ---------------------------------------------------------------------------------------------

struct Config {
    bind: String,
    data_dir: PathBuf,
    tokens_file: PathBuf,
}

impl Config {
    fn from_env() -> Self {
        let var = |name: &str, default: &str| env::var(name).unwrap_or_else(|_| default.into());
        Self {
            bind: var("STATLENS_BIND", "127.0.0.1:8787"),
            data_dir: var("STATLENS_DATA_DIR", "/var/lib/statlens").into(),
            tokens_file: var("STATLENS_TOKENS", "/etc/statlens/tokens").into(),
        }
    }
}

/// `tokens` file: one `name token` pair per line. Re-read automatically when it changes.
struct Tokens {
    path: PathBuf,
    modified: Option<SystemTime>,
    by_token: HashMap<String, String>,
}

impl Tokens {
    fn new(path: PathBuf) -> Self {
        let mut tokens = Self { path, modified: None, by_token: HashMap::new() };
        tokens.reload_if_changed();
        tokens
    }

    fn reload_if_changed(&mut self) {
        let modified = fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if modified == self.modified && modified.is_some() {
            return;
        }
        self.modified = modified;
        self.by_token =
            read_token_file(&self.path).into_iter().map(|(name, token)| (token, name)).collect();
    }

    fn name_for(&mut self, token: &str) -> Option<String> {
        self.reload_if_changed();
        self.by_token.get(token).cloned()
    }
}

fn read_token_file(path: &Path) -> Vec<(String, String)> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            Some((parts.next()?.to_owned(), parts.next()?.to_owned()))
        })
        .collect()
}

fn write_token_file(path: &Path, entries: &[(String, String)]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut text = String::from("# StatLens access tokens: <name> <token>\n");
    for (name, token) in entries {
        text.push_str(&format!("{name} {token}\n"));
    }
    fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn random_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 24];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn run_token_command(config: &Config, args: &[String]) -> Result<(), String> {
    let mut entries = read_token_file(&config.tokens_file);
    let name_arg = || {
        args.get(1)
            .filter(|n| n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .cloned()
            .ok_or("give a name made of letters, digits, '_' or '-'")
    };

    match args[0].as_str() {
        "add-token" => {
            let name = name_arg()?;
            if entries.iter().any(|(n, _)| *n == name) {
                return Err(format!("{name} already has a token (revoke it first)"));
            }
            let token = random_token().map_err(|e| e.to_string())?;
            entries.push((name.clone(), token.clone()));
            write_token_file(&config.tokens_file, &entries).map_err(|e| e.to_string())?;
            println!("Access token for {name}:\n{token}");
        }
        "list-tokens" => {
            for (name, _) in &entries {
                println!("{name}");
            }
        }
        "revoke-token" => {
            let name = name_arg()?;
            let before = entries.len();
            entries.retain(|(n, _)| *n != name);
            if entries.len() == before {
                return Err(format!("no token named {name}"));
            }
            write_token_file(&config.tokens_file, &entries).map_err(|e| e.to_string())?;
            println!("Revoked {name}");
        }
        other => return Err(format!("unknown command {other}")),
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    uuid: Option<String>,
    uuid_fetched: u64,
    /// `None` = nicked / never joined Hypixel.
    player: Option<Value>,
    fetched: u64,
}

impl Entry {
    fn stats_fresh(&self, now: u64) -> bool {
        let ttl = if self.player.is_some() { STATS_TTL_SECS } else { NICK_TTL_SECS };
        self.fetched > 0 && now.saturating_sub(self.fetched) < ttl
    }

    fn uuid_fresh(&self, now: u64) -> bool {
        self.uuid.is_some() && now.saturating_sub(self.uuid_fetched) < UUID_TTL_SECS
    }

    fn response(&self) -> PlayerResponse {
        match (&self.uuid, &self.player) {
            (Some(uuid), Some(player)) => PlayerResponse::Ok {
                uuid: uuid.clone(),
                player: player.clone(),
                fetched: self.fetched,
            },
            _ => PlayerResponse::Nicked { fetched: self.fetched },
        }
    }
}

struct Cache {
    path: PathBuf,
    entries: Mutex<HashMap<String, Entry>>,
    dirty: AtomicBool,
}

impl Cache {
    fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("cache.json");
        let now = now();
        let mut entries: HashMap<String, Entry> = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        entries.retain(|_, e| e.stats_fresh(now) || e.uuid_fresh(now));
        eprintln!("cache: loaded {} entries", entries.len());
        Self { path, entries: Mutex::new(entries), dirty: AtomicBool::new(false) }
    }

    fn get(&self, key: &str) -> Option<Entry> {
        self.entries.lock().ok()?.get(key).cloned()
    }

    fn put(&self, key: String, entry: Entry) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(key, entry);
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    fn flush(&self) {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let now = now();
        let snapshot = {
            let Ok(mut entries) = self.entries.lock() else { return };
            entries.retain(|_, e| e.stats_fresh(now) || e.uuid_fresh(now));
            if entries.len() > MAX_CACHE_ENTRIES {
                let mut all: Vec<_> = entries.drain().collect();
                all.sort_by_key(|(_, e)| std::cmp::Reverse(e.fetched.max(e.uuid_fetched)));
                all.truncate(MAX_CACHE_ENTRIES);
                entries.extend(all);
            }
            serde_json::to_string(&*entries)
        };
        let Ok(json) = snapshot else { return };
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        if fs::write(&tmp, json).and_then(|_| fs::rename(&tmp, &self.path)).is_err() {
            eprintln!("cache: failed to write {}", self.path.display());
            self.dirty.store(true, Ordering::Relaxed);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Server state
// ---------------------------------------------------------------------------------------------

struct State {
    hypixel: Option<HypixelApiClient>,
    mojang: ureq::Agent,
    cache: Cache,
    tokens: Mutex<Tokens>,
    /// token name -> (window start, lookups in window)
    usage: Mutex<HashMap<String, (Instant, u32)>>,
    stripes: Vec<Mutex<()>>,
    lookups: AtomicU64,
    upstream: AtomicU64,
}

type Failure = (u16, ErrorResponse);

fn failure(status: u16, error: impl Into<String>, retry_after: Option<u64>) -> Failure {
    (status, ErrorResponse { error: error.into(), retry_after })
}

impl State {
    fn stripe(&self, key: &str) -> &Mutex<()> {
        let hash = key.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
        &self.stripes[hash % self.stripes.len()]
    }

    fn authorize(&self, request: &Request) -> Result<String, Failure> {
        let token = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
            .map(str::trim)
            .ok_or_else(|| failure(401, "missing access token", None))?;

        let name = self
            .tokens
            .lock()
            .ok()
            .and_then(|mut t| t.name_for(token))
            .ok_or_else(|| failure(401, "invalid access token", None))?;

        let mut usage = self.usage.lock().map_err(|_| failure(500, "internal error", None))?;
        let (start, count) = usage.entry(name.clone()).or_insert((Instant::now(), 0));
        if start.elapsed() >= Duration::from_secs(60) {
            *start = Instant::now();
            *count = 0;
        }
        if *count >= PER_TOKEN_PER_MINUTE {
            let retry = 60u64.saturating_sub(start.elapsed().as_secs()).max(1);
            return Err(failure(429, "too many lookups, slow down", Some(retry)));
        }
        *count += 1;
        Ok(name)
    }

    fn lookup(&self, name: &str) -> Result<PlayerResponse, Failure> {
        let key = name.to_lowercase();
        let now = now();

        if let Some(entry) = self.cache.get(&key).filter(|e| e.stats_fresh(now)) {
            return Ok(entry.response());
        }

        // One upstream lookup per name at a time; others wait and then hit the cache.
        let _guard = self.stripe(&key).lock().map_err(|_| failure(500, "internal error", None))?;
        if let Some(entry) = self.cache.get(&key).filter(|e| e.stats_fresh(now)) {
            return Ok(entry.response());
        }

        let client = self
            .hypixel
            .as_ref()
            .ok_or_else(|| failure(503, "the server has no Hypixel API key yet", Some(300)))?;
        if client.key_rejected() {
            return Err(failure(503, "the server's Hypixel API key was rejected", Some(300)));
        }

        self.upstream.fetch_add(1, Ordering::Relaxed);
        let previous = self.cache.get(&key);
        let uuid = match previous.as_ref().filter(|e| e.uuid_fresh(now)) {
            Some(entry) => entry.uuid.clone(),
            None => mojang::uuid_for_name(&self.mojang, name)
                .map_err(|e| failure(502, e.to_string(), Some(30)))?
                .map(|(uuid, _)| uuid),
        };

        let Some(uuid) = uuid else {
            let entry = Entry { uuid: None, uuid_fetched: now, player: None, fetched: now };
            self.cache.put(key, entry.clone());
            return Ok(entry.response());
        };

        let player = match client.player(&uuid) {
            Ok(player) => player.as_ref().map(wire::trim_player),
            Err(FetchError::InvalidKey) => {
                eprintln!("hypixel: API key rejected (403); lookups disabled until restart");
                return Err(failure(503, "the server's Hypixel API key was rejected", Some(300)));
            }
            Err(FetchError::RateLimited) => {
                return Err(failure(429, "Hypixel rate limit reached, try again soon", Some(60)));
            }
            Err(error) => return Err(failure(502, error.to_string(), Some(30))),
        };

        let entry = Entry { uuid: Some(uuid), uuid_fetched: now, player, fetched: now };
        self.cache.put(key, entry.clone());
        Ok(entry.response())
    }
}

// ---------------------------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------------------------

fn respond_json(request: Request, status: u16, body: &impl Serialize) {
    let json = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::from_data(json).with_status_code(status);
    for (field, value) in [
        ("Content-Type", "application/json"),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
    ] {
        if let Ok(header) = Header::from_bytes(field.as_bytes(), value.as_bytes()) {
            response.add_header(header);
        }
    }
    let _ = request.respond(response);
}

fn handle(state: &State, request: Request) {
    let path = request.url().split('?').next().unwrap_or("").to_owned();
    let Some(route) = path.strip_prefix(wire::PATH_PREFIX) else {
        return respond_json(request, 404, &failure(404, "not found", None).1);
    };

    if *request.method() != Method::Get {
        return respond_json(request, 405, &failure(405, "method not allowed", None).1);
    }

    if route == "/health" {
        let ready = state.hypixel.as_ref().is_some_and(|c| !c.key_rejected());
        let body =
            HealthResponse { version: env!("CARGO_PKG_VERSION").into(), hypixel_ready: ready };
        return respond_json(request, 200, &body);
    }

    let Some(name) = route.strip_prefix("/player/") else {
        return respond_json(request, 404, &failure(404, "not found", None).1);
    };
    if !is_valid_name(name) {
        return respond_json(request, 400, &failure(400, "invalid player name", None).1);
    }

    let result = state.authorize(&request).and_then(|_who| {
        state.lookups.fetch_add(1, Ordering::Relaxed);
        state.lookup(name)
    });
    match result {
        Ok(body) => respond_json(request, 200, &body),
        Err((status, body)) => respond_json(request, status, &body),
    }
}

fn serve(config: Config) -> Result<(), String> {
    let hypixel = match env::var("HYPIXEL_API_KEY").ok().filter(|k| !k.trim().is_empty()) {
        Some(key) => match HypixelApiClient::new(&key) {
            Ok(client) => Some(client),
            Err(error) => {
                eprintln!("hypixel: {error}; lookups disabled");
                None
            }
        },
        None => {
            eprintln!("hypixel: HYPIXEL_API_KEY not set; lookups disabled until it is");
            None
        }
    };

    let tokens = Tokens::new(config.tokens_file.clone());
    eprintln!("tokens: {} loaded from {}", tokens.by_token.len(), config.tokens_file.display());

    let state = Arc::new(State {
        hypixel,
        mojang: build_agent(),
        cache: Cache::load(&config.data_dir),
        tokens: Mutex::new(tokens),
        usage: Mutex::new(HashMap::new()),
        stripes: (0..LOCK_STRIPES).map(|_| Mutex::new(())).collect(),
        lookups: AtomicU64::new(0),
        upstream: AtomicU64::new(0),
    });

    let server = Arc::new(Server::http(&config.bind).map_err(|e| e.to_string())?);
    eprintln!("listening on {}", config.bind);

    {
        let state = Arc::clone(&state);
        thread::spawn(move || {
            loop {
                thread::sleep(CACHE_FLUSH_INTERVAL);
                state.cache.flush();
                eprintln!(
                    "stats: {} lookups, {} upstream since start",
                    state.lookups.load(Ordering::Relaxed),
                    state.upstream.load(Ordering::Relaxed)
                );
            }
        });
    }

    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let server = Arc::clone(&server);
            let state = Arc::clone(&state);
            thread::spawn(move || {
                for request in server.incoming_requests() {
                    handle(&state, request);
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
    state.cache.flush();
    Ok(())
}

fn main() {
    let config = Config::from_env();
    let args: Vec<String> = env::args().skip(1).collect();

    let result = match args.first().map(String::as_str) {
        None | Some("serve") => serve(config),
        Some(_) => run_token_command(&config, &args),
    };

    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_freshness() {
        let now = 10_000_000;
        let found = Entry {
            uuid: Some("u".into()),
            uuid_fetched: now,
            player: Some(Value::Null),
            fetched: now - STATS_TTL_SECS + 1,
        };
        assert!(found.stats_fresh(now));
        let nick =
            Entry { uuid: None, uuid_fetched: now, player: None, fetched: now - NICK_TTL_SECS };
        assert!(!nick.stats_fresh(now));
        assert!(!nick.uuid_fresh(now));
    }

    #[test]
    fn token_file_round_trip() {
        let dir = env::temp_dir().join(format!("statlens-tokens-{}", std::process::id()));
        let path = dir.join("tokens");
        let entries = vec![("alice".to_owned(), "aaa".to_owned()), ("bob".into(), "bbb".into())];
        write_token_file(&path, &entries).unwrap();
        let mut tokens = Tokens::new(path.clone());
        assert_eq!(tokens.name_for("bbb").as_deref(), Some("bob"));
        assert_eq!(tokens.name_for("nope"), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
