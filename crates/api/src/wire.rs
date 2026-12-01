//! What the StatLens server sends to overlays, and the player-data trimming it applies.
//!
//! The server only forwards the handful of fields the overlay displays, never the full Hypixel
//! profile: less data leaves the server and the responses stay small.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// URL path prefix of every server endpoint.
pub const PATH_PREFIX: &str = "/statlens/v1";

/// `GET {PATH_PREFIX}/player/{name}` response body (HTTP 200).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PlayerResponse {
    /// `player` is the trimmed Hypixel `player` object.
    Ok { uuid: String, player: Value, fetched: u64 },
    /// No Mojang account with that name, or the account never joined Hypixel.
    Nicked { fetched: u64 },
}

/// Body of every non-200 response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    /// Seconds until a retry makes sense (for 429/503).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
}

/// `GET {PATH_PREFIX}/health` response body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub version: String,
    /// The server has a Hypixel key that hasn't been rejected.
    pub hypixel_ready: bool,
}

const PLAYER_FIELDS: [&str; 9] = [
    "displayname",
    "prefix",
    "rank",
    "rankPlusColor",
    "monthlyPackageRank",
    "monthlyRankColor",
    "newPackageRank",
    "packageRank",
    "networkExp",
];

const MODE_PREFIXES: [&str; 5] = ["", "eight_one_", "eight_two_", "four_three_", "four_four_"];

const BEDWARS_FIELDS: [&str; 10] = [
    "wins_bedwars",
    "losses_bedwars",
    "final_kills_bedwars",
    "final_deaths_bedwars",
    "beds_broken_bedwars",
    "beds_lost_bedwars",
    "kills_bedwars",
    "deaths_bedwars",
    "games_played_bedwars",
    "winstreak",
];

/// Keeps only the fields the overlay shows: name, rank, network level, Bed Wars star and the
/// Bed Wars stats for the modes it supports.
pub fn trim_player(player: &Value) -> Value {
    let mut out = Map::new();

    for field in PLAYER_FIELDS {
        if let Some(value) = player.get(field) {
            out.insert(field.to_owned(), value.clone());
        }
    }

    if let Some(level) = player.pointer("/achievements/bedwars_level") {
        out.insert("achievements".into(), serde_json::json!({ "bedwars_level": level }));
    }

    if let Some(bedwars) = player.pointer("/stats/Bedwars").and_then(Value::as_object) {
        let mut kept = Map::new();
        if let Some(exp) = bedwars.get("Experience") {
            kept.insert("Experience".into(), exp.clone());
        }
        for prefix in MODE_PREFIXES {
            for field in BEDWARS_FIELDS {
                let key = format!("{prefix}{field}");
                if let Some(value) = bedwars.get(&key) {
                    kept.insert(key, value.clone());
                }
            }
        }
        out.insert("stats".into(), serde_json::json!({ "Bedwars": kept }));
    }

    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trims_to_displayed_fields() {
        let player = json!({
            "displayname": "Example",
            "newPackageRank": "MVP_PLUS",
            "socialMedia": { "links": { "DISCORD": "private" } },
            "achievements": { "bedwars_level": 512, "other": 1 },
            "stats": {
                "Bedwars": { "wins_bedwars": 9, "eight_one_winstreak": 3, "coins": 100 },
                "SkyWars": { "wins": 1 }
            }
        });
        let trimmed = trim_player(&player);
        assert_eq!(
            trimmed,
            json!({
                "displayname": "Example",
                "newPackageRank": "MVP_PLUS",
                "achievements": { "bedwars_level": 512 },
                "stats": { "Bedwars": { "wins_bedwars": 9, "eight_one_winstreak": 3 } }
            })
        );
    }

    #[test]
    fn wire_format() {
        let ok = PlayerResponse::Ok { uuid: "u".into(), player: json!({}), fetched: 5 };
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({ "status": "ok", "uuid": "u", "player": {}, "fetched": 5 })
        );
        let nick: PlayerResponse =
            serde_json::from_value(json!({ "status": "nicked", "fetched": 1 })).unwrap();
        assert!(matches!(nick, PlayerResponse::Nicked { fetched: 1 }));
    }
}
