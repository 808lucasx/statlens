//! Turns Minecraft `latest.log` lines into lobby events.
//!
//! This only reads what the game client itself writes to its log file. Nothing is injected into
//! Minecraft and no packets are read, which is how log-based overlays stay within the rules.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogEvent {
    /// `Setting user: <name>` written by the launcher when the game starts.
    SelfName(String),
    /// `Sending you to <server>!` – a new game/lobby instance, the old player list is stale.
    ServerChange,
    /// Bed Wars game started. Pre-game names can be hidden, so a `/who` is needed.
    GameStart,
    /// Output of `/who`: `ONLINE: a, b, c`.
    WhoList(Vec<String>),
    /// `<name> has joined (x/y)!`
    Join(String),
    /// `<name> has quit!`
    Quit(String),
    /// `<victim> ... FINAL KILL!`
    FinalKill(String),
    /// Players known to be in your party (from `/p list`, joins, party chat).
    PartyAdd(Vec<String>),
    /// A player left / was removed from your party.
    PartyRemove(String),
    /// You left, were kicked, or the party was disbanded.
    PartyClear,
}

/// `"[MVP+] Name"` / `"Name"` -> `"Name"`.
fn strip_rank(text: &str) -> Option<&str> {
    // A ':' means this is someone's chat message quoting the phrase, not a server message.
    if text.contains(':') || text.split_whitespace().count() > 2 {
        return None;
    }
    let name = text.trim().rsplit(' ').next()?;
    is_valid_name(name).then_some(name)
}

fn parse_party(message: &str) -> Option<LogEvent> {
    // `/p list` output: "Party Leader: [MVP+] A ●", "Party Members: B ● [VIP] C ●"
    for prefix in ["Party Leader: ", "Party Moderators: ", "Party Members: "] {
        if let Some(list) = message.strip_prefix(prefix) {
            let names: Vec<String> =
                list.split('●').filter_map(strip_rank).map(str::to_owned).collect();
            return (!names.is_empty()).then_some(LogEvent::PartyAdd(names));
        }
    }

    // Party chat: "Party > [MVP+] Name: hello"
    if let Some(rest) = message.strip_prefix("Party > ") {
        let (sender, _) = rest.split_once(':')?;
        return strip_rank(sender).map(|n| LogEvent::PartyAdd(vec![n.to_owned()]));
    }

    if let Some(who) = message.strip_suffix(" joined the party.") {
        return strip_rank(who).map(|n| LogEvent::PartyAdd(vec![n.to_owned()]));
    }

    if let Some(leader) =
        message.strip_prefix("You have joined ").and_then(|r| r.strip_suffix("'s party!"))
    {
        return strip_rank(leader).map(|n| LogEvent::PartyAdd(vec![n.to_owned()]));
    }

    for suffix in [" has left the party.", " has been removed from the party."] {
        if let Some(who) = message.strip_suffix(suffix) {
            return strip_rank(who).map(|n| LogEvent::PartyRemove(n.to_owned()));
        }
    }

    let cleared = !message.contains(':')
        && (message == "You left the party."
            || message.starts_with("You have been kicked from the party")
            || message.starts_with("The party was disbanded")
            || message.ends_with(" has disbanded the party!"));

    cleared.then_some(LogEvent::PartyClear)
}

/// Decodes raw log bytes. Vanilla/Forge on Windows writes the `§` colour marker as a single
/// Latin-1 byte (0xA7) rather than UTF-8, so fall back to Latin-1 when the bytes are not UTF-8.
pub fn decode_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Removes `§x` formatting codes.
pub fn strip_formatting(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();

    while let Some(c) = chars.next() {
        if c == '§' || c == '\u{FFFD}' {
            chars.next();
        } else {
            out.push(c);
        }
    }

    out
}

pub fn is_valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn parse_line(line: &str) -> Option<LogEvent> {
    let Some(chat_index) = line.find("[CHAT] ") else {
        let (_, name) = line.split_once("Setting user: ")?;
        let name = name.trim();
        return is_valid_name(name).then(|| LogEvent::SelfName(name.to_owned()));
    };

    let message = strip_formatting(&line[chat_index + "[CHAT] ".len()..]);
    let message = message.trim();

    if let Some(list) = message.strip_prefix("ONLINE: ") {
        let names: Vec<String> = list
            .split(',')
            .map(str::trim)
            .filter(|name| is_valid_name(name))
            .map(str::to_owned)
            .collect();
        return (!names.is_empty()).then_some(LogEvent::WhoList(names));
    }

    if message.starts_with("Sending you to ") {
        return Some(LogEvent::ServerChange);
    }

    if message == "Protect your bed and destroy the enemy beds." {
        return Some(LogEvent::GameStart);
    }

    if message.ends_with(")!")
        && let Some((name, _)) = message.split_once(" has joined (")
    {
        return is_valid_name(name).then(|| LogEvent::Join(name.to_owned()));
    }

    if let Some(name) = message.strip_suffix(" has quit!") {
        return is_valid_name(name).then(|| LogEvent::Quit(name.to_owned()));
    }

    if message.ends_with("FINAL KILL!") {
        let victim = message.split(' ').next()?.trim_end_matches("'s");
        return is_valid_name(victim).then(|| LogEvent::FinalKill(victim.to_owned()));
    }

    parse_party(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "[11:09:47] [Client thread/INFO]: [CHAT] ";

    fn chat(message: &str) -> Option<LogEvent> {
        parse_line(&format!("{PREFIX}{message}"))
    }

    #[test]
    fn latin1_section_sign() {
        let bytes = b"[CHAT] \xA7b[MVP\xA71+\xA7b] TestPlayer\xA7f \xA76joined the lobby!";
        let line = decode_line(bytes);
        assert_eq!(strip_formatting(&line), "[CHAT] [MVP+] TestPlayer joined the lobby!");
    }

    #[test]
    fn self_name() {
        assert_eq!(
            parse_line("[11:00:30] [Client thread/INFO]: Setting user: TestPlayer"),
            Some(LogEvent::SelfName("TestPlayer".into()))
        );
    }

    #[test]
    fn join_and_quit() {
        assert_eq!(chat("TestPlayer has joined (1/16)!"), Some(LogEvent::Join("TestPlayer".into())));
        assert_eq!(
            chat("§7leo5 §ehas joined (§b2§e/§b16§e)!"),
            Some(LogEvent::Join("leo5".into()))
        );
        assert_eq!(chat("leo5 has quit!"), Some(LogEvent::Quit("leo5".into())));
    }

    #[test]
    fn who_list() {
        assert_eq!(
            chat("§bONLINE: §7Alpha§7, §7Beta_2§7, §7c"),
            Some(LogEvent::WhoList(vec!["Alpha".into(), "Beta_2".into(), "c".into()]))
        );
    }

    #[test]
    fn server_and_game() {
        assert_eq!(chat("Sending you to mini31CQ!"), Some(LogEvent::ServerChange));
        assert_eq!(
            chat("     Protect your bed and destroy the enemy beds."),
            Some(LogEvent::GameStart)
        );
    }

    #[test]
    fn final_kill() {
        assert_eq!(
            chat("ThineGPS was struck down by leo5. FINAL KILL!"),
            Some(LogEvent::FinalKill("ThineGPS".into()))
        );
        assert_eq!(
            chat("Tqyla's bed was... FINAL KILL!"),
            Some(LogEvent::FinalKill("Tqyla".into()))
        );
    }

    #[test]
    fn player_chat_cannot_spoof() {
        assert_eq!(chat("[MVP+] someone: ONLINE: fake"), None);
        assert_eq!(chat("[VIP] someone: x has quit!"), None);
        assert_eq!(chat("§b[MVP§1+§b] TestPlayer§f §6joined the lobby!"), None);
        assert_eq!(chat("[VIP] someone: x joined the party."), None);
        assert_eq!(chat("[VIP] someone: You left the party."), None);
    }

    #[test]
    fn party() {
        let add = |names: &[&str]| {
            Some(LogEvent::PartyAdd(names.iter().map(|n| n.to_string()).collect()))
        };
        assert_eq!(chat("Party Leader: [MVP+] Alpha ●"), add(&["Alpha"]));
        assert_eq!(chat("Party Members: Beta ● [VIP+] Gamma ●"), add(&["Beta", "Gamma"]));
        assert_eq!(chat("Party > [MVP++] Delta: gg"), add(&["Delta"]));
        assert_eq!(chat("[VIP] Eps joined the party."), add(&["Eps"]));
        assert_eq!(chat("You have joined [MVP+] Zeta's party!"), add(&["Zeta"]));
        assert_eq!(
            chat("[VIP] Eps has left the party."),
            Some(LogEvent::PartyRemove("Eps".into()))
        );
        assert_eq!(chat("You left the party."), Some(LogEvent::PartyClear));
        assert_eq!(chat("[MVP+] Alpha has disbanded the party!"), Some(LogEvent::PartyClear));
    }
}
