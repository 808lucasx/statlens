//! Where the user's Hypixel API key lives.
//!
//! Priority: the key saved from the overlay settings (stored in the operating system's credential
//! store, e.g. Windows Credential Manager, never in a plain-text settings file), then the
//! `HYPIXEL_API_KEY` environment variable / `.env` file for people who prefer that.

use std::env;

const SERVICE: &str = "StatLens";
// Tests use their own entry so they can never touch a real saved key.
const ACCOUNT: &str = if cfg!(test) { "hypixel-api-key-test" } else { "hypixel-api-key" };
const ENV_VAR: &str = "HYPIXEL_API_KEY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    CredentialStore,
    Environment,
    /// Entered in settings but the credential store was unavailable; forgotten on exit.
    Session,
}

impl KeySource {
    pub fn label(self) -> &'static str {
        match self {
            Self::CredentialStore => {
                if cfg!(windows) {
                    "saved in Windows Credential Manager"
                } else {
                    "saved in the system keychain"
                }
            }
            Self::Environment => "from HYPIXEL_API_KEY / .env",
            Self::Session => "for this session only (not saved)",
        }
    }
}

fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// StatLens server access token (not a Hypixel key: it only works against the StatLens server)
// ---------------------------------------------------------------------------------------------

const TOKEN_ACCOUNT: &str =
    if cfg!(test) { "server-access-token-test" } else { "server-access-token" };

fn token_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, TOKEN_ACCOUNT).map_err(|e| e.to_string())
}

pub fn load_token() -> Option<String> {
    token_entry().ok()?.get_password().ok().filter(|t| !t.trim().is_empty())
}

pub fn save_token(token: &str) -> Result<(), String> {
    token_entry()?.set_password(token.trim()).map_err(|e| e.to_string())
}

pub fn delete_token() -> Result<(), String> {
    match token_entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Finds the configured key, if any.
pub fn load() -> Option<(String, KeySource)> {
    if let Ok(key) = entry().and_then(|e| e.get_password().map_err(|e| e.to_string()))
        && !key.trim().is_empty()
    {
        return Some((key, KeySource::CredentialStore));
    }

    load_dotenv();
    env::var(ENV_VAR)
        .ok()
        .filter(|key| !key.trim().is_empty())
        .map(|key| (key, KeySource::Environment))
}

pub fn save(key: &str) -> Result<(), String> {
    entry()?.set_password(key.trim()).map_err(|e| e.to_string())
}

pub fn delete() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Loads `.env` from the working directory (or a parent) and, failing that, from next to the
/// executable so double-clicking the `.exe` works too. Missing files are fine.
fn load_dotenv() {
    if dotenvy::dotenv().is_ok() {
        return;
    }
    if let Some(dir) = env::current_exe().ok().and_then(|exe| exe.parent().map(|p| p.to_owned())) {
        let _ = dotenvy::from_path(dir.join(".env"));
    }
}

/// Shows only the last four characters, e.g. `••••••••-…-1a2b`.
pub fn masked(secret: &str) -> String {
    let secret = secret.trim();
    let tail: String = secret.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("••••••••-…-{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_key() {
        assert_eq!(masked("12345678-1234-1234-1234-123456789abc"), "••••••••-…-9abc");
    }

    /// Touches the real OS credential store (under a test-only entry), so it is opt-in.
    #[test]
    #[ignore]
    fn credential_store_round_trip() {
        let key = "00000000-0000-4000-8000-000000000000";
        save(key).expect("save");
        assert_eq!(load(), Some((key.to_owned(), KeySource::CredentialStore)));
        delete().expect("delete");
        assert!(entry().unwrap().get_password().is_err());

        save_token("abc123").expect("save token");
        assert_eq!(load_token().as_deref(), Some("abc123"));
        delete_token().expect("delete token");
        assert_eq!(load_token(), None);
    }
}
