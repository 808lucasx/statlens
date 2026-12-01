//! Bed Wars statistics extracted from a Hypixel `/v2/player` response.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BedwarsMode {
    #[default]
    Overall,
    Solo,
    Doubles,
    Threes,
    Fours,
}

impl BedwarsMode {
    pub const ALL: [Self; 5] =
        [Self::Overall, Self::Solo, Self::Doubles, Self::Threes, Self::Fours];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overall => "Overall",
            Self::Solo => "Solo",
            Self::Doubles => "Doubles",
            Self::Threes => "3v3v3v3",
            Self::Fours => "4v4v4v4",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Overall => "",
            Self::Solo => "eight_one_",
            Self::Doubles => "eight_two_",
            Self::Threes => "four_three_",
            Self::Fours => "four_four_",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModeStats {
    pub wins: u64,
    pub losses: u64,
    pub final_kills: u64,
    pub final_deaths: u64,
    pub beds_broken: u64,
    pub beds_lost: u64,
    pub kills: u64,
    pub deaths: u64,
    pub games_played: u64,
    /// `None` when the player has hidden their winstreak via Hypixel's API settings.
    pub winstreak: Option<u64>,
}

impl ModeStats {
    fn from_bedwars(bw: &Value, mode: BedwarsMode) -> Self {
        let p = mode.prefix();
        let n = |key: &str| number(bw, &format!("{p}{key}"));

        Self {
            wins: n("wins_bedwars"),
            losses: n("losses_bedwars"),
            final_kills: n("final_kills_bedwars"),
            final_deaths: n("final_deaths_bedwars"),
            beds_broken: n("beds_broken_bedwars"),
            beds_lost: n("beds_lost_bedwars"),
            kills: n("kills_bedwars"),
            deaths: n("deaths_bedwars"),
            games_played: n("games_played_bedwars"),
            winstreak: bw.get(format!("{p}winstreak")).and_then(Value::as_f64).map(|v| v as u64),
        }
    }

    pub fn fkdr(&self) -> f64 {
        ratio(self.final_kills, self.final_deaths)
    }

    pub fn kdr(&self) -> f64 {
        ratio(self.kills, self.deaths)
    }

    pub fn wlr(&self) -> f64 {
        ratio(self.wins, self.losses)
    }

    pub fn bblr(&self) -> f64 {
        ratio(self.beds_broken, self.beds_lost)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerStats {
    pub name: String,
    /// Rank tag split into coloured parts, e.g. `[("[MVP", aqua), ("+", red), ("]", aqua)]`.
    pub rank: Vec<(String, Rgb)>,
    pub name_color: Rgb,
    pub star: u32,
    #[serde(default)]
    pub network_level: f64,
    modes: [ModeStats; 5],
}

impl PlayerStats {
    pub fn from_player_json(fallback_name: &str, player: &Value) -> Self {
        let name =
            player.get("displayname").and_then(Value::as_str).unwrap_or(fallback_name).to_owned();

        let empty = Value::Null;
        let bw = player.pointer("/stats/Bedwars").unwrap_or(&empty);

        let star = player
            .pointer("/achievements/bedwars_level")
            .and_then(Value::as_f64)
            .map(|v| v as u32)
            .unwrap_or_else(|| level_from_experience(number(bw, "Experience") as f64));

        let (rank, name_color) = rank_of(player);

        // Hypixel's published network level formula.
        let network_exp = player.get("networkExp").and_then(Value::as_f64).unwrap_or(0.0);
        let network_level = ((2.0 * network_exp + 30_625.0).sqrt() / 50.0 - 2.5).max(1.0);

        Self {
            name,
            rank,
            name_color,
            star,
            network_level,
            modes: BedwarsMode::ALL.map(|mode| ModeStats::from_bedwars(bw, mode)),
        }
    }

    pub fn mode(&self, mode: BedwarsMode) -> &ModeStats {
        &self.modes[mode.index()]
    }

    /// Common community "index": star × FKDR². Rough threat estimate, higher is scarier.
    pub fn index(&self, mode: BedwarsMode) -> f64 {
        let fkdr = self.mode(mode).fkdr();
        f64::from(self.star) * fkdr * fkdr
    }
}

fn number(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_f64).map(|v| v.max(0.0) as u64).unwrap_or(0)
}

fn ratio(numerator: u64, denominator: u64) -> f64 {
    numerator as f64 / denominator.max(1) as f64
}

/// Bed Wars level from raw experience (used only if `achievements.bedwars_level` is missing).
/// Each prestige is 487,000 XP: levels 1-4 cost 500/1000/2000/3500, every other level 5000.
pub fn level_from_experience(exp: f64) -> u32 {
    const PRESTIGE_XP: f64 = 487_000.0;
    let prestiges = (exp / PRESTIGE_XP).floor();
    let mut remaining = exp - prestiges * PRESTIGE_XP;
    let mut level = prestiges as u32 * 100;

    for cost in [500.0, 1000.0, 2000.0, 3500.0] {
        if remaining < cost {
            return level;
        }
        remaining -= cost;
        level += 1;
    }

    level + (remaining / 5000.0).floor() as u32
}

// ---------------------------------------------------------------------------------------------
// Minecraft colours & ranks
// ---------------------------------------------------------------------------------------------

pub const GRAY: Rgb = [170, 170, 170];
pub const WHITE: Rgb = [255, 255, 255];
pub const GOLD: Rgb = [255, 170, 0];
pub const AQUA: Rgb = [85, 255, 255];
pub const GREEN: Rgb = [85, 255, 85];
pub const RED: Rgb = [255, 85, 85];
pub const DARK_RED: Rgb = [170, 0, 0];
pub const DARK_GREEN: Rgb = [0, 170, 0];
pub const DARK_AQUA: Rgb = [0, 170, 170];
pub const LIGHT_PURPLE: Rgb = [255, 85, 255];
pub const DARK_PURPLE: Rgb = [170, 0, 170];
pub const BLUE: Rgb = [85, 85, 255];
pub const YELLOW: Rgb = [255, 255, 85];

pub fn color_from_code(code: char) -> Option<Rgb> {
    Some(match code.to_ascii_lowercase() {
        '0' => [0, 0, 0],
        '1' => [0, 0, 170],
        '2' => DARK_GREEN,
        '3' => DARK_AQUA,
        '4' => DARK_RED,
        '5' => DARK_PURPLE,
        '6' => GOLD,
        '7' => GRAY,
        '8' => [85, 85, 85],
        '9' => BLUE,
        'a' => GREEN,
        'b' => AQUA,
        'c' => RED,
        'd' => LIGHT_PURPLE,
        'e' => YELLOW,
        'f' => WHITE,
        _ => return None,
    })
}

fn color_from_name(name: &str) -> Option<Rgb> {
    let code = match name {
        "BLACK" => '0',
        "DARK_BLUE" => '1',
        "DARK_GREEN" => '2',
        "DARK_AQUA" => '3',
        "DARK_RED" => '4',
        "DARK_PURPLE" => '5',
        "GOLD" => '6',
        "GRAY" => '7',
        "DARK_GRAY" => '8',
        "BLUE" => '9',
        "GREEN" => 'a',
        "AQUA" => 'b',
        "RED" => 'c',
        "LIGHT_PURPLE" => 'd',
        "YELLOW" => 'e',
        "WHITE" => 'f',
        _ => return None,
    };
    color_from_code(code)
}

/// Splits a `§`-formatted string into coloured segments.
fn colored_segments(text: &str) -> Vec<(String, Rgb)> {
    let mut segments: Vec<(String, Rgb)> = Vec::new();
    let mut color = WHITE;
    let mut chars = text.chars();

    while let Some(c) = chars.next() {
        if c == '§' {
            if let Some(code) = chars.next()
                && let Some(new_color) = color_from_code(code)
            {
                color = new_color;
            }
            continue;
        }
        match segments.last_mut() {
            Some((s, last)) if *last == color => s.push(c),
            _ => segments.push((c.to_string(), color)),
        }
    }

    segments
}

fn rank_of(player: &Value) -> (Vec<(String, Rgb)>, Rgb) {
    let s = |key: &str| player.get(key).and_then(Value::as_str);

    // Custom prefixes (e.g. [OWNER], [MOJANG], [EVENTS]) take priority.
    if let Some(prefix) = s("prefix") {
        let segments = colored_segments(prefix);
        let color = segments.first().map(|(_, c)| *c).unwrap_or(WHITE);
        return (segments, color);
    }

    let single = |text: &str, color: Rgb| (vec![(text.to_owned(), color)], color);

    match s("rank").filter(|r| *r != "NORMAL" && *r != "NONE") {
        Some("ADMIN") => return single("[ADMIN]", RED),
        Some("GAME_MASTER") => return single("[GM]", DARK_GREEN),
        Some("YOUTUBER") => return single("[YOUTUBE]", RED),
        Some("STAFF") => return single("[STAFF]", RED),
        Some(other) => return single(&format!("[{other}]"), RED),
        None => {}
    }

    let plus = s("rankPlusColor").and_then(color_from_name).unwrap_or(RED);

    if s("monthlyPackageRank") == Some("SUPERSTAR") {
        let base = if s("monthlyRankColor") == Some("AQUA") { AQUA } else { GOLD };
        return (vec![("[MVP".into(), base), ("++".into(), plus), ("]".into(), base)], base);
    }

    let package = s("newPackageRank").or_else(|| s("packageRank")).filter(|r| *r != "NONE");

    match package {
        Some("MVP_PLUS") => {
            (vec![("[MVP".into(), AQUA), ("+".into(), plus), ("]".into(), AQUA)], AQUA)
        }
        Some("MVP") => single("[MVP]", AQUA),
        Some("VIP_PLUS") => {
            (vec![("[VIP".into(), GREEN), ("+".into(), GOLD), ("]".into(), GREEN)], GREEN)
        }
        Some("VIP") => single("[VIP]", GREEN),
        _ => (Vec::new(), GRAY),
    }
}

/// Colour of a Bed Wars star, by prestige.
pub fn star_color(star: u32) -> Rgb {
    match star / 100 {
        0 => GRAY,
        1 => WHITE,
        2 => GOLD,
        3 => AQUA,
        4 => DARK_GREEN,
        5 => DARK_AQUA,
        6 => DARK_RED,
        7 => LIGHT_PURPLE,
        8 => BLUE,
        9 => DARK_PURPLE,
        _ => YELLOW,
    }
}

/// Picks a colour for `value` from ascending thresholds.
pub fn tier_color(value: f64, thresholds: [f64; 5]) -> Rgb {
    const COLORS: [Rgb; 6] = [GRAY, WHITE, GOLD, AQUA, RED, DARK_PURPLE];
    let tier = thresholds.iter().take_while(|t| value >= **t).count();
    COLORS[tier]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn level_from_xp() {
        assert_eq!(level_from_experience(0.0), 0);
        assert_eq!(level_from_experience(500.0), 1);
        assert_eq!(level_from_experience(7_000.0), 4);
        assert_eq!(level_from_experience(12_000.0), 5);
        assert_eq!(level_from_experience(487_000.0), 100);
    }

    #[test]
    fn parses_player() {
        let player = json!({
            "displayname": "Example",
            "newPackageRank": "MVP_PLUS",
            "monthlyPackageRank": "SUPERSTAR",
            "rankPlusColor": "DARK_BLUE",
            "achievements": { "bedwars_level": 512 },
            "stats": { "Bedwars": {
                "final_kills_bedwars": 3000, "final_deaths_bedwars": 1000,
                "wins_bedwars": 900, "losses_bedwars": 300, "winstreak": 7,
                "eight_one_final_kills_bedwars": 10
            }}
        });
        let stats = PlayerStats::from_player_json("example", &player);
        assert_eq!(stats.name, "Example");
        assert_eq!(stats.star, 512);
        assert_eq!(stats.rank[1].0, "++");
        assert_eq!(stats.name_color, GOLD);
        assert!((stats.mode(BedwarsMode::Overall).fkdr() - 3.0).abs() < 1e-9);
        assert_eq!(stats.mode(BedwarsMode::Overall).winstreak, Some(7));
        assert_eq!(stats.mode(BedwarsMode::Solo).final_kills, 10);
        assert_eq!(stats.mode(BedwarsMode::Solo).winstreak, None);
        assert!((stats.index(BedwarsMode::Overall) - 4608.0).abs() < 1e-6);
    }

    #[test]
    fn no_rank_is_gray() {
        let stats = PlayerStats::from_player_json("x", &json!({}));
        assert!(stats.rank.is_empty());
        assert_eq!(stats.name_color, GRAY);
        assert_eq!(stats.star, 0);
    }

    /// The server only forwards trimmed profiles: they must produce identical stats.
    #[test]
    fn trimmed_profile_parses_identically() {
        let mut bedwars = serde_json::Map::new();
        bedwars.insert("Experience".into(), json!(1_234_567));
        bedwars.insert("coins".into(), json!(999));
        for (i, prefix) in
            ["", "eight_one_", "eight_two_", "four_three_", "four_four_"].iter().enumerate()
        {
            for (j, field) in [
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
            ]
            .iter()
            .enumerate()
            {
                bedwars.insert(format!("{prefix}{field}"), json!(i * 100 + j + 1));
            }
        }
        let full = json!({
            "displayname": "Example", "prefix": "§c[OWNER]", "rank": "NORMAL",
            "newPackageRank": "MVP_PLUS", "rankPlusColor": "GOLD", "networkExp": 5_000_000,
            "achievements": { "bedwars_level": 333, "unrelated": 1 },
            "socialMedia": { "x": 1 },
            "stats": { "Bedwars": bedwars, "SkyWars": { "wins": 3 } }
        });

        let a = PlayerStats::from_player_json("example", &full);
        let b = PlayerStats::from_player_json("example", &statlens_api::wire::trim_player(&full));
        assert_eq!(serde_json::to_value(&a).unwrap(), serde_json::to_value(&b).unwrap());
    }
}
