//! Username -> UUID resolution through Mojang's public profile API.
//! Hypixel API v2 only accepts UUIDs, so every name seen in chat is resolved here first.

use std::{thread, time::Duration};

use serde_json::Value;

use super::FetchError;

const ENDPOINTS: [&str; 2] = [
    "https://api.minecraftservices.com/minecraft/profile/lookup/name/",
    "https://api.mojang.com/users/profiles/minecraft/",
];

/// Returns `Ok(Some((uuid, correctly_cased_name)))`, or `Ok(None)` if no account has that name
/// (which on Hypixel almost always means the player is nicked).
///
/// `name` must already be validated (`[A-Za-z0-9_]{1,16}`), so it is safe to put in a URL.
pub fn uuid_for_name(
    agent: &ureq::Agent,
    name: &str,
) -> Result<Option<(String, String)>, FetchError> {
    let mut last_error = FetchError::Mojang("no endpoint reachable".into());

    for endpoint in ENDPOINTS {
        for attempt in 0..3u64 {
            match agent.get(&format!("{endpoint}{name}")).call() {
                Ok(response) if response.status() == 204 => return Ok(None),
                Ok(response) => {
                    let body: Value =
                        response.into_json().map_err(|e| FetchError::Mojang(e.to_string()))?;
                    let id = body.get("id").and_then(Value::as_str);
                    let real_name = body.get("name").and_then(Value::as_str).unwrap_or(name);
                    return match id {
                        Some(id) => Ok(Some((id.to_owned(), real_name.to_owned()))),
                        None => Ok(None),
                    };
                }
                Err(ureq::Error::Status(404, _)) => return Ok(None),
                Err(ureq::Error::Status(429, _)) => {
                    last_error = FetchError::Mojang("rate limited".into());
                    thread::sleep(Duration::from_secs(2 * (attempt + 1)));
                }
                Err(ureq::Error::Status(code, _)) => {
                    last_error = FetchError::Mojang(format!("HTTP {code}"));
                    break;
                }
                Err(error) => {
                    last_error = FetchError::Mojang(error.to_string());
                    break;
                }
            }
        }
    }

    Err(last_error)
}
