//! Minimal, policy-conscious Hypixel API v2 client.
//!
//! * The key is supplied by the caller (overlay keystore or server config). It is never compiled into the binary, never logged,
//!   and only ever sent to `api.hypixel.net` over HTTPS in the `API-Key` header (never in the
//!   query string, so it cannot leak into URLs or logs).
//! * The `RateLimit-Remaining` / `RateLimit-Reset` headers are honoured: when the quota is used up
//!   every worker waits for the window to reset instead of sending requests that would fail.
//! * A 429 response backs off until the reset, and a 403 (invalid key) stops all further requests
//!   until a different key is entered.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

use super::{ApiClientError, FetchError};

pub const HYPIXEL_API_BASE_URL: &str = "https://api.hypixel.net/v2";

const USER_AGENT: &str = concat!("StatLens/", env!("CARGO_PKG_VERSION"));

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Used when Hypixel throttles us without telling us when the window resets.
const FALLBACK_BACKOFF: Duration = Duration::from_secs(60);

/// Shared HTTP agent configuration (HTTPS via rustls, no redirects, sane timeouts).
pub fn build_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirects(0)
        .build()
}

#[derive(Default)]
struct RateState {
    limit: Option<u32>,
    remaining: Option<u32>,
    reset_at: Option<Instant>,
}

pub struct HypixelApiClient {
    agent: ureq::Agent,
    api_key: String,
    rate: Mutex<RateState>,
    key_rejected: AtomicBool,
}

impl std::fmt::Debug for HypixelApiClient {
    // Deliberately never prints the key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HypixelApiClient").field("api_key", &"<redacted>").finish()
    }
}

impl HypixelApiClient {
    pub fn new(api_key: &str) -> Result<Self, ApiClientError> {
        let api_key = api_key.trim();

        if api_key.is_empty() {
            return Err(ApiClientError::EmptyKey);
        }

        // Hypixel keys are UUIDs; rejecting anything else locally avoids sending garbage.
        let looks_like_uuid = api_key.len() == 36
            && api_key.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
            && api_key.matches('-').count() == 4;

        if !looks_like_uuid {
            return Err(ApiClientError::MalformedKey);
        }

        Ok(Self {
            agent: build_agent(),
            api_key: api_key.to_owned(),
            rate: Mutex::new(RateState::default()),
            key_rejected: AtomicBool::new(false),
        })
    }

    pub fn key_rejected(&self) -> bool {
        self.key_rejected.load(Ordering::Relaxed)
    }

    /// `(remaining, limit)` as last reported by Hypixel.
    pub fn quota(&self) -> Option<(u32, Option<u32>)> {
        let rate = self.rate.lock().ok()?;
        rate.remaining.map(|remaining| (remaining, rate.limit))
    }

    /// `GET /v2/player?uuid=...`. Returns `Ok(None)` if the account has never joined Hypixel.
    pub fn player(&self, uuid: &str) -> Result<Option<Value>, FetchError> {
        for attempt in 0..2 {
            if self.key_rejected() {
                return Err(FetchError::InvalidKey);
            }

            self.wait_for_quota();

            let response = self
                .agent
                .get(&format!("{HYPIXEL_API_BASE_URL}/player"))
                .query("uuid", uuid)
                .set("API-Key", &self.api_key)
                .set("Accept", "application/json")
                .call();

            match response {
                Ok(response) => {
                    self.update_rate(&response, false);

                    let body: Value =
                        response.into_json().map_err(|e| FetchError::Parse(e.to_string()))?;

                    if body.get("success").and_then(Value::as_bool) != Some(true) {
                        let cause = body
                            .get("cause")
                            .and_then(Value::as_str)
                            .unwrap_or("request was not successful");
                        return Err(FetchError::Parse(cause.to_owned()));
                    }

                    return Ok(body.get("player").filter(|player| !player.is_null()).cloned());
                }

                Err(ureq::Error::Status(code, response)) => match code {
                    403 => {
                        self.key_rejected.store(true, Ordering::Relaxed);
                        return Err(FetchError::InvalidKey);
                    }
                    429 => {
                        self.update_rate(&response, true);
                        if attempt == 0 {
                            continue;
                        }
                        return Err(FetchError::RateLimited);
                    }
                    other => {
                        self.update_rate(&response, false);
                        return Err(FetchError::Http(other));
                    }
                },

                Err(error) => return Err(FetchError::Network(error.to_string())),
            }
        }

        Err(FetchError::RateLimited)
    }

    /// Blocks while the current rate-limit window is exhausted, then reserves one request.
    fn wait_for_quota(&self) {
        loop {
            let wait = {
                let Ok(mut rate) = self.rate.lock() else { return };
                let now = Instant::now();

                match (rate.remaining, rate.reset_at) {
                    (Some(0), Some(reset_at)) if reset_at > now => Some(reset_at - now),
                    (Some(0), _) => {
                        // Window has reset; the new count arrives with the next response.
                        rate.remaining = None;
                        None
                    }
                    (Some(remaining), _) => {
                        rate.remaining = Some(remaining - 1);
                        None
                    }
                    (None, _) => None,
                }
            };

            match wait {
                Some(duration) => thread::sleep(duration.min(Duration::from_secs(5))),
                None => return,
            }
        }
    }

    fn update_rate(&self, response: &ureq::Response, throttled: bool) {
        let header = |name: &str| response.header(name).and_then(|v| v.trim().parse::<u64>().ok());

        let Ok(mut rate) = self.rate.lock() else { return };

        if let Some(limit) = header("RateLimit-Limit") {
            rate.limit = Some(limit as u32);
        }

        let reset = header("RateLimit-Reset").map(Duration::from_secs);

        if throttled {
            rate.remaining = Some(0);
            rate.reset_at = Some(Instant::now() + reset.unwrap_or(FALLBACK_BACKOFF));
            return;
        }

        if let Some(remaining) = header("RateLimit-Remaining") {
            rate.remaining = Some(remaining as u32);
        }
        if let Some(reset) = reset {
            rate.reset_at = Some(Instant::now() + reset);
        }
    }
}
