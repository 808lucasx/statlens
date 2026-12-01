//! Background thread that tails the Minecraft log file and emits [`LogEvent`]s.

pub mod parser;

use std::{
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::{Duration, Instant, SystemTime},
};

use eframe::egui;

pub use parser::LogEvent;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const AUTO_DETECT_INTERVAL: Duration = Duration::from_secs(5);
const MAX_READ_PER_POLL: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchStatus {
    Searching,
    Watching(PathBuf),
    Error(String),
}

pub enum WatcherMessage {
    Event(LogEvent),
    Status(WatchStatus),
}

pub struct LogWatcher {
    commands: Sender<Option<PathBuf>>,
    messages: Receiver<WatcherMessage>,
}

impl LogWatcher {
    /// `path == None` means auto-detect the most recently used client log.
    pub fn spawn(path: Option<PathBuf>, ctx: egui::Context) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (message_tx, message_rx) = mpsc::channel();

        thread::Builder::new()
            .name("log-watcher".into())
            .spawn(move || run(path, command_rx, message_tx, ctx))
            .expect("failed to spawn log watcher thread");

        Self { commands: command_tx, messages: message_rx }
    }

    pub fn set_path(&self, path: Option<PathBuf>) {
        let _ = self.commands.send(path);
    }

    pub fn try_recv(&self) -> Option<WatcherMessage> {
        self.messages.try_recv().ok()
    }
}

struct Tail {
    path: PathBuf,
    position: u64,
    created: Option<SystemTime>,
    partial: Vec<u8>,
}

fn run(
    mut configured: Option<PathBuf>,
    commands: Receiver<Option<PathBuf>>,
    messages: Sender<WatcherMessage>,
    ctx: egui::Context,
) {
    let mut tail: Option<Tail> = None;
    let mut last_status: Option<WatchStatus> = None;
    let mut last_detect: Option<Instant> = None;

    let send_status = |status: WatchStatus, last: &mut Option<WatchStatus>| {
        if last.as_ref() != Some(&status) {
            *last = Some(status.clone());
            let _ = messages.send(WatcherMessage::Status(status));
            ctx.request_repaint();
        }
    };

    loop {
        // Apply configuration changes; exit when the UI is gone.
        loop {
            match commands.try_recv() {
                Ok(path) => {
                    configured = path;
                    tail = None;
                    last_detect = None;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        // Resolve which file to follow (re-checked periodically in auto mode so switching
        // between clients just works).
        let should_resolve = tail.is_none()
            || (configured.is_none()
                && last_detect.is_none_or(|t| t.elapsed() >= AUTO_DETECT_INTERVAL));

        if should_resolve {
            last_detect = Some(Instant::now());
            let target = configured.clone().or_else(auto_detect_log);

            match target {
                Some(path) if tail.as_ref().map(|t| &t.path) != Some(&path) => {
                    if let Some(name) = find_self_name(&path) {
                        let _ = messages.send(WatcherMessage::Event(LogEvent::SelfName(name)));
                    }
                    let meta = fs::metadata(&path).ok();
                    let len = meta.as_ref().map_or(0, |m| m.len());
                    // Opened mid-game? Rebuild the current lobby from the recent log.
                    let replay = replay_current_lobby(&path, len);
                    if !replay.is_empty() {
                        for event in replay {
                            let _ = messages.send(WatcherMessage::Event(event));
                        }
                        ctx.request_repaint();
                    }
                    tail = Some(Tail {
                        position: len,
                        created: meta.and_then(|m| m.created().ok()),
                        path,
                        partial: Vec::new(),
                    });
                }
                Some(_) => {}
                None => {
                    tail = None;
                    send_status(WatchStatus::Searching, &mut last_status);
                }
            }
        }

        if let Some(t) = tail.as_mut() {
            match poll(t) {
                Ok(events) => {
                    send_status(WatchStatus::Watching(t.path.clone()), &mut last_status);
                    if !events.is_empty() {
                        for event in events {
                            let _ = messages.send(WatcherMessage::Event(event));
                        }
                        ctx.request_repaint();
                    }
                }
                Err(error) => send_status(WatchStatus::Error(error), &mut last_status),
            }
        }

        thread::sleep(POLL_INTERVAL);
    }
}

/// Reads anything appended since the last poll. Opening per poll keeps us from holding a handle
/// that could get in the way of Minecraft rotating `latest.log`.
fn poll(tail: &mut Tail) -> Result<Vec<LogEvent>, String> {
    let meta = fs::metadata(&tail.path).map_err(|e| format!("cannot read log: {e}"))?;
    let created = meta.created().ok();

    // Truncated or replaced (game restarted): start over from the beginning of the new file.
    if meta.len() < tail.position || (created.is_some() && created != tail.created) {
        tail.position = 0;
        tail.created = created;
        tail.partial.clear();
    }

    if meta.len() == tail.position {
        return Ok(Vec::new());
    }

    let mut file = File::open(&tail.path).map_err(|e| format!("cannot open log: {e}"))?;
    file.seek(SeekFrom::Start(tail.position)).map_err(|e| e.to_string())?;

    let to_read = (meta.len() - tail.position).min(MAX_READ_PER_POLL);
    let mut buffer = Vec::with_capacity(to_read as usize);
    file.take(to_read).read_to_end(&mut buffer).map_err(|e| e.to_string())?;
    tail.position += buffer.len() as u64;

    tail.partial.extend_from_slice(&buffer);

    let mut events = Vec::new();
    while let Some(newline) = tail.partial.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = tail.partial.drain(..=newline).collect();
        let text = parser::decode_line(&line);
        if let Some(event) = parser::parse_line(text.trim_end()) {
            events.push(event);
        }
    }

    Ok(events)
}

/// Only replay a log Minecraft wrote to this recently; anything older is a finished session.
const REPLAY_MAX_AGE: Duration = Duration::from_secs(10 * 60);
const REPLAY_MAX_BYTES: u64 = 512 * 1024;

/// Events since the most recent server switch in the last part of the log, so opening the
/// overlay mid-game shows the current lobby instead of an empty list.
fn replay_current_lobby(path: &Path, len: u64) -> Vec<LogEvent> {
    let fresh = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age <= REPLAY_MAX_AGE);
    if !fresh {
        return Vec::new();
    }

    let start = len.saturating_sub(REPLAY_MAX_BYTES);
    let Ok(mut file) = File::open(path) else { return Vec::new() };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.take(len - start).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }

    let mut lines = bytes.split(|&b| b == b'\n');
    if start > 0 {
        lines.next(); // probably a partial line
    }

    let mut events: Vec<LogEvent> = Vec::new();
    for line in lines {
        let text = parser::decode_line(line);
        match parser::parse_line(text.trim_end()) {
            // New server: the lobby so far is stale, but the party carries over.
            Some(LogEvent::ServerChange) => events.retain(|e| {
                matches!(e, LogEvent::PartyAdd(_) | LogEvent::PartyRemove(_) | LogEvent::PartyClear)
            }),
            Some(LogEvent::SelfName(_)) | None => {}
            Some(event) => events.push(event),
        }
    }
    events
}

/// Looks for `Setting user: <name>` near the start of the log so we know who "you" are.
fn find_self_name(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    File::open(path).ok()?.take(256 * 1024).read_to_end(&mut head).ok()?;

    parser::decode_line(&head).lines().find_map(|line| match parser::parse_line(line) {
        Some(LogEvent::SelfName(name)) => Some(name),
        _ => None,
    })
}

/// Known log locations for common 1.8.9 clients/launchers on Windows, macOS and Linux.
pub fn candidate_logs() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).map(PathBuf::from);
    let appdata = env::var_os("APPDATA").map(PathBuf::from);

    let minecraft_dir = appdata.as_ref().map(|a| a.join(".minecraft")).or_else(|| {
        home.as_ref().map(|h| {
            if cfg!(target_os = "macos") {
                h.join("Library/Application Support/minecraft")
            } else {
                h.join(".minecraft")
            }
        })
    });

    let mut logs: Vec<PathBuf> = Vec::new();

    if let Some(mc) = &minecraft_dir {
        logs.push(mc.join("logs/latest.log")); // Vanilla / Forge / Feather
        logs.push(mc.join("logs/blclient/minecraft/latest.log")); // Badlion
    }

    if let Some(home) = &home {
        logs.push(home.join(".lunarclient/offline/multiver/logs/latest.log")); // Lunar
        logs.push(home.join(".lunarclient/offline/1.8/logs/latest.log")); // Lunar (old)
        logs.push(home.join(".lunarclient/logs/game/latest.log"));
    }

    // Launchers with per-instance folders.
    if let Some(appdata) = &appdata {
        roots.push(appdata.join("Polyfrost/OneClient/clusters"));
        roots.push(appdata.join("PrismLauncher/instances"));
        roots.push(appdata.join("ModrinthApp/profiles"));
        roots.push(appdata.join(".feather/user-mods"));
    }

    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            let dir = entry.path();
            logs.push(dir.join("logs/latest.log"));
            logs.push(dir.join(".minecraft/logs/latest.log"));
            logs.push(dir.join("minecraft/logs/latest.log"));
        }
    }

    logs
}

/// The candidate log that was written to most recently.
pub fn auto_detect_log() -> Option<PathBuf> {
    candidate_logs()
        .into_iter()
        .filter_map(|path| {
            let modified = fs::metadata(&path).ok()?.modified().ok()?;
            Some((modified, path))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn replays_current_lobby_only() {
        let dir = env::temp_dir().join(format!("statlens-replay-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("latest.log");
        let chat = |m: &str| format!("[10:00:00] [Client thread/INFO]: [CHAT] {m}\n");
        let log = [
            chat("OldGame has joined (1/8)!"),
            chat("Party Members: Buddy ●"),
            chat("Sending you to mini12A!"),
            chat("Alpha has joined (1/8)!"),
            chat("Beta has joined (2/8)!"),
            chat("Beta has quit!"),
        ]
        .concat();
        fs::write(&path, &log).unwrap();

        let events = replay_current_lobby(&path, log.len() as u64);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(
            events,
            vec![
                LogEvent::PartyAdd(vec!["Buddy".into()]),
                LogEvent::Join("Alpha".into()),
                LogEvent::Join("Beta".into()),
                LogEvent::Quit("Beta".into()),
            ]
        );
    }

    #[test]
    fn tails_appended_lines() {
        let dir = env::temp_dir().join(format!("statlens-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("latest.log");
        fs::write(&path, "[10:00:00] [Client thread/INFO]: Setting user: TestUser\n").unwrap();

        let watcher = LogWatcher::spawn(Some(path.clone()), egui::Context::default());
        thread::sleep(Duration::from_millis(400));

        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "[10:01:02] [Client thread/INFO]: [CHAT] ONLINE: Alpha, Beta").unwrap();
        writeln!(file, "[10:01:03] [Client thread/INFO]: [CHAT] Gamma has joined (3/8)!").unwrap();
        drop(file);
        thread::sleep(Duration::from_millis(500));

        let mut events = Vec::new();
        while let Some(message) = watcher.try_recv() {
            match message {
                WatcherMessage::Event(event) => events.push(event),
                WatcherMessage::Status(status) => eprintln!("status: {status:?}"),
            }
        }
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(
            events,
            vec![
                LogEvent::SelfName("TestUser".into()),
                LogEvent::WhoList(vec!["Alpha".into(), "Beta".into()]),
                LogEvent::Join("Gamma".into()),
            ]
        );
    }
}
