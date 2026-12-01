use std::cmp::Ordering;

use eframe::egui::{self, Color32, RichText, text::LayoutJob};

use super::{
    LobbyEntry, MIN_MANUAL_REFRESH_SECS, OverlayApp, PlayerRecord, PlayerState, SettingsTab,
};
use crate::{
    cache,
    config::{CACHE_HOURS_MAX, CACHE_HOURS_MIN, Columns, Connection, DEFAULT_SERVER_URL, SortKey},
    fetcher::{Fetcher, SourceStatus},
    keystore::KeySource,
    logwatch::WatchStatus,
    stats::{self, BedwarsMode, PlayerStats, Rgb},
};

const PANEL_FILL: [u8; 3] = [16, 16, 20];
const TEXT_SECONDARY: Color32 = Color32::from_gray(165);
const TEXT_MUTED: Color32 = Color32::from_gray(115);
const OK_GREEN: Color32 = Color32::from_rgb(110, 220, 140);
const WARN_YELLOW: Color32 = Color32::from_rgb(235, 190, 100);
const ERROR_RED: Color32 = Color32::from_rgb(255, 110, 110);
const ACCENT_BLUE: Color32 = Color32::from_rgb(100, 180, 255);

const STAT_FONT: f32 = 13.5;
const TAG_FONT: f32 = 10.5;

const DEVELOPER_DASHBOARD: &str = "https://developer.hypixel.net";
const POLICIES_URL: &str = "https://developer.hypixel.net/policies";

pub(super) fn draw_overlay(app: &mut OverlayApp, ui: &mut egui::Ui) {
    let alpha = (app.settings.opacity * 255.0).round() as u8;

    let panel = egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(PANEL_FILL[0], PANEL_FILL[1], PANEL_FILL[2], alpha))
        .stroke(egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 25)))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(12, 9));

    panel.show(ui, |ui| {
        ui.set_min_size(ui.available_size());

        draw_title_bar(app, ui);
        if app.collapsed {
            return;
        }

        draw_status(app, ui);
        ui.separator();

        let footer_height = 18.0;

        if app.show_settings && !app.settings.locked {
            egui::ScrollArea::vertical()
                .id_salt("settings")
                .auto_shrink([false, false])
                .max_height((ui.available_height() - footer_height).max(40.0))
                .show(ui, |ui| draw_settings(app, ui));
        } else {
            if app.awaiting_who {
                ui.label(
                    RichText::new("⚠ Game started: type /who to load everyone's stats")
                        .color(WARN_YELLOW)
                        .size(12.0),
                );
            }
            egui::ScrollArea::vertical()
                .id_salt("players")
                .auto_shrink([false, false])
                .max_height((ui.available_height() - footer_height).max(40.0))
                .show(ui, |ui| draw_table(app, ui));
        }

        draw_footer(app, ui);
    });
}

// ---------------------------------------------------------------------------------------------
// Title & status
// ---------------------------------------------------------------------------------------------

fn draw_title_bar(app: &mut OverlayApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        let title = ui.add(
            egui::Label::new(RichText::new("StatLens").size(16.0).strong().color(Color32::WHITE))
                .sense(egui::Sense::click_and_drag()),
        );
        if !app.settings.locked {
            if title.drag_started() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if title.double_clicked() {
                app.toggle_collapsed();
            }
        }

        let players = app.lobby.len();
        let alive = app.lobby.iter().filter(|e| !e.final_killed).count();
        let count = if alive == players {
            format!("{players} players")
        } else {
            format!("{alive}/{players} alive")
        };
        ui.label(RichText::new(count).color(TEXT_MUTED));

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.settings.locked {
                ui.label(RichText::new("🔒").color(ACCENT_BLUE)).on_hover_text("Locked (F8)");
                ui.label(RichText::new(app.settings.mode.label()).color(TEXT_SECONDARY));
                return;
            }

            if ui.button("✕").on_hover_text("Close StatLens").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            if ui.selectable_label(app.show_settings, "⚙").on_hover_text("Settings").clicked() {
                app.show_settings = !app.show_settings;
                if app.collapsed {
                    app.toggle_collapsed();
                }
            }
            let collapse_icon = if app.collapsed { "▼" } else { "▲" };
            if ui.button(collapse_icon).on_hover_text("Collapse / expand (F7)").clicked() {
                app.toggle_collapsed();
            }
            if ui.button("Clear").on_hover_text("Clear the player list").clicked() {
                app.clear_lobby();
            }

            egui::ComboBox::from_id_salt("mode")
                .selected_text(app.settings.mode.label())
                .width(84.0)
                .show_ui(ui, |ui| {
                    for mode in BedwarsMode::ALL {
                        ui.selectable_value(&mut app.settings.mode, mode, mode.label());
                    }
                });
        });
    });
}

fn small(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text.into()).size(11.0).color(color)
}

fn draw_status(app: &mut OverlayApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        match &app.watch_status {
            WatchStatus::Watching(path) => {
                ui.label(small(format!("● {}", client_name(path)), OK_GREEN))
                    .on_hover_text(format!("Reading {}", path.display()));
            }
            WatchStatus::Searching => {
                ui.label(small("● No Minecraft log found", WARN_YELLOW))
                    .on_hover_text("Start Minecraft, or set the log file in ⚙ → Lobby");
            }
            WatchStatus::Error(error) => {
                ui.label(small(format!("● {error}"), ERROR_RED));
            }
        }

        ui.label(small("·", TEXT_MUTED));

        let (text, color, hover) = match app.api.fetcher.as_ref().map(Fetcher::status) {
            None => {
                let what = match app.settings.connection {
                    Connection::Server => "No access token",
                    Connection::OwnKey => "No API key",
                };
                (
                    format!("● {what}, click to add"),
                    ERROR_RED,
                    app.api.problem.clone().unwrap_or_default(),
                )
            }
            Some(SourceStatus::ServerOk) => (
                "● Server connected".into(),
                OK_GREEN,
                "Stats come from the StatLens server".into(),
            ),
            Some(SourceStatus::ServerUnreachable) => (
                "● Server".into(),
                TEXT_SECONDARY,
                "Not contacted yet, or currently unreachable".into(),
            ),
            Some(SourceStatus::TokenRejected) => (
                "● Access token rejected".into(),
                ERROR_RED,
                "The server doesn't accept this token. Enter a new one in ⚙ → Connection.".into(),
            ),
            Some(SourceStatus::KeyRejected) => (
                "● API key rejected".into(),
                ERROR_RED,
                "Hypixel says this key is invalid or expired. Enter a new one in ⚙ → Connection."
                    .into(),
            ),
            Some(SourceStatus::DirectReady(quota)) => {
                let text = match quota {
                    Some((remaining, Some(limit))) => format!("● API {remaining}/{limit}"),
                    Some((remaining, None)) => format!("● API {remaining} left"),
                    None => "● API ready".into(),
                };
                let color = match quota {
                    Some((remaining, _)) if remaining < 10 => WARN_YELLOW,
                    _ => OK_GREEN,
                };
                (text, color, "Requests left in Hypixel's current rate-limit window".into())
            }
        };
        let status = ui.add(egui::Label::new(small(text, color)).sense(egui::Sense::click()));
        if status.on_hover_text(hover).clicked() && !app.settings.locked {
            app.show_settings = true;
            app.settings_tab = SettingsTab::Connection;
        }

        if !app.party.is_empty() {
            ui.label(small("·", TEXT_MUTED));
            let mut members: Vec<&str> = app.party.iter().map(String::as_str).collect();
            members.sort_unstable();
            ui.label(small(format!("Party {}", app.party.len()), ACCENT_BLUE))
                .on_hover_text(members.join(", "));
        }
    });
}

fn client_name(path: &std::path::Path) -> &'static str {
    let p = path.to_string_lossy().to_lowercase();
    [
        ("lunarclient", "Lunar Client"),
        ("blclient", "Badlion Client"),
        ("oneclient", "OneClient"),
        ("prismlauncher", "Prism Launcher"),
        ("modrinth", "Modrinth App"),
        ("feather", "Feather"),
    ]
    .into_iter()
    .find(|(needle, _)| p.contains(needle))
    .map_or("Minecraft", |(_, name)| name)
}

// ---------------------------------------------------------------------------------------------
// Player table
// ---------------------------------------------------------------------------------------------

struct Column {
    label: &'static str,
    key: SortKey,
    tip: &'static str,
}

fn stat_columns(columns: &Columns) -> Vec<Column> {
    let all = [
        (columns.winstreak, "WS", SortKey::Winstreak, "Winstreak"),
        (columns.fkdr, "FKDR", SortKey::Fkdr, "Final kill / final death ratio"),
        (columns.wlr, "WLR", SortKey::Wlr, "Win / loss ratio"),
        (columns.bblr, "BBLR", SortKey::Bblr, "Beds broken / beds lost"),
        (columns.kdr, "KDR", SortKey::Kdr, "Kill / death ratio"),
        (columns.finals, "Finals", SortKey::Finals, "Final kills"),
        (columns.wins, "Wins", SortKey::Wins, "Wins"),
        (columns.network_level, "Lvl", SortKey::Level, "Hypixel network level"),
        (columns.index, "Index", SortKey::Index, "Threat index: star × FKDR²"),
    ];
    all.into_iter()
        .filter(|(shown, ..)| *shown)
        .map(|(_, label, key, tip)| Column { label, key, tip })
        .collect()
}

struct Row<'a> {
    entry: &'a LobbyEntry,
    record: Option<&'a PlayerRecord>,
    is_self: bool,
    in_party: bool,
}

impl Row<'_> {
    fn state(&self) -> Option<&PlayerState> {
        self.record.map(|r| &r.state)
    }
}

enum RowAction {
    Remove(String),
    Refresh(String),
}

fn sort_value(row: &Row<'_>, key: SortKey, mode: BedwarsMode) -> f64 {
    let stats = match row.state() {
        // Nicks are the unknowns you most want to see: keep them at the top.
        Some(PlayerState::Nicked) => return f64::INFINITY,
        Some(PlayerState::Loaded(stats)) => stats,
        _ => return f64::NEG_INFINITY,
    };
    let m = stats.mode(mode);
    match key {
        SortKey::Index | SortKey::Name => stats.index(mode),
        SortKey::Star => f64::from(stats.star),
        SortKey::Winstreak => m.winstreak.map_or(-1.0, |w| w as f64),
        SortKey::Fkdr => m.fkdr(),
        SortKey::Wlr => m.wlr(),
        SortKey::Bblr => m.bblr(),
        SortKey::Kdr => m.kdr(),
        SortKey::Finals => m.final_kills as f64,
        SortKey::Wins => m.wins as f64,
        SortKey::Level => stats.network_level,
    }
}

fn draw_table(app: &mut OverlayApp, ui: &mut egui::Ui) {
    if app.lobby.is_empty() {
        draw_empty_state(app, ui);
        return;
    }

    let mode = app.settings.mode;
    let sort = app.settings.sort;
    let columns = stat_columns(&app.settings.columns);

    let mut rows: Vec<Row<'_>> = app
        .lobby
        .iter()
        .map(|entry| {
            let key = entry.name.to_lowercase();
            Row {
                entry,
                record: app.records.get(&key),
                is_self: app.is_self(&entry.name),
                in_party: app.party.contains(&key),
            }
        })
        .collect();

    if sort == SortKey::Name {
        rows.sort_by_key(|r| r.entry.name.to_lowercase());
    } else {
        rows.sort_by(|a, b| {
            sort_value(b, sort, mode)
                .partial_cmp(&sort_value(a, sort, mode))
                .unwrap_or(Ordering::Equal)
        });
    }

    let mut new_sort = sort;
    let mut actions = Vec::new();

    egui::Grid::new("players").striped(true).spacing([14.0, 3.0]).min_col_width(0.0).show(
        ui,
        |ui| {
            ui.label("");
            let fixed = [
                ("Star", SortKey::Star, "Bed Wars star"),
                ("Player", SortKey::Name, "Hover for details, right-click for options"),
            ];
            let headers = fixed.into_iter().chain(columns.iter().map(|c| (c.label, c.key, c.tip)));
            for (label, key, tip) in headers {
                let active = sort == key;
                let text = if active { format!("{label} ▼") } else { label.to_owned() };
                let color = if active { Color32::WHITE } else { TEXT_SECONDARY };
                let response = ui
                    .add(
                        egui::Label::new(RichText::new(text).size(12.0).strong().color(color))
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(tip);
                if response.clicked() {
                    new_sort = key;
                }
            }
            ui.end_row();

            for row in &rows {
                draw_row(ui, row, mode, &columns, &mut actions);
                ui.end_row();
            }
        },
    );

    app.settings.sort = new_sort;

    for action in actions {
        match action {
            RowAction::Remove(name) => app.remove_player(&name),
            RowAction::Refresh(name) => app.refresh_player(&name),
        }
    }
}

fn draw_empty_state(app: &mut OverlayApp, ui: &mut egui::Ui) {
    ui.add_space(10.0);
    if app.api.fetcher.is_none() {
        ui.label(RichText::new("Connect StatLens to get started").color(Color32::WHITE));
        ui.label(small(
            "Open ⚙ → Connection and paste your access token (or your own Hypixel key).",
            TEXT_MUTED,
        ));
        if !app.settings.locked && ui.button("Open connection settings").clicked() {
            app.show_settings = true;
            app.settings_tab = SettingsTab::Connection;
        }
        return;
    }
    ui.label(RichText::new("Waiting for players…").color(TEXT_SECONDARY));
    ui.label(small(
        "Join a Bed Wars game, or type /who in chat once it starts. \
         Players are read from your Minecraft log.",
        TEXT_MUTED,
    ));
}

fn rgb(color: Rgb, dim: bool) -> Color32 {
    // Minecraft's darkest colours (black, dark blue, dark gray) vanish on the dark panel, so
    // lift them toward white while keeping their hue.
    let luma =
        0.299 * f32::from(color[0]) + 0.587 * f32::from(color[1]) + 0.114 * f32::from(color[2]);
    let lift = |v: u8| if luma < 70.0 { (f32::from(v) * 0.55 + 255.0 * 0.45) as u8 } else { v };
    let c = Color32::from_rgb(lift(color[0]), lift(color[1]), lift(color[2]));
    if dim { c.gamma_multiply(0.4) } else { c }
}

fn draw_row(
    ui: &mut egui::Ui,
    row: &Row<'_>,
    mode: BedwarsMode,
    columns: &[Column],
    actions: &mut Vec<RowAction>,
) {
    let dim = row.entry.final_killed;
    let state = row.state();
    let cell = |ui: &mut egui::Ui, text: String, color: Rgb| {
        ui.label(RichText::new(text).size(STAT_FONT).color(rgb(color, dim)))
    };

    // Threat stripe.
    let stripe = match state {
        Some(PlayerState::Loaded(stats)) => {
            stats::tier_color(stats.index(mode), [100.0, 500.0, 1_000.0, 3_000.0, 10_000.0])
        }
        Some(PlayerState::Nicked) => stats::RED,
        _ => [60, 60, 60],
    };
    ui.label(RichText::new("▌").size(STAT_FONT).color(rgb(stripe, dim)));

    // Star.
    match state {
        Some(PlayerState::Loaded(stats)) => {
            star_badge(ui, &stats.star.to_string(), rgb(stats::star_color(stats.star), dim));
        }
        Some(PlayerState::Nicked) => {
            star_badge(ui, "?", rgb(stats::RED, dim));
        }
        Some(PlayerState::Loading) => {
            ui.add(egui::Spinner::new().size(12.0));
        }
        _ => {
            cell(ui, "-".into(), stats::GRAY);
        }
    }

    // Player name with rank and tags.
    let mut job = LayoutJob::default();
    match state {
        Some(PlayerState::Loaded(stats)) => {
            for (text, color) in &stats.rank {
                append(&mut job, text, rgb(*color, dim), STAT_FONT);
            }
            if !stats.rank.is_empty() {
                append(&mut job, " ", Color32::WHITE, STAT_FONT);
            }
            append(&mut job, &stats.name, rgb(stats.name_color, dim), STAT_FONT);
        }
        _ => append(&mut job, &row.entry.name, rgb(stats::WHITE, dim), STAT_FONT),
    }
    let mut tag = |text: &str, color: Rgb| {
        append(&mut job, &format!("  {text}"), rgb(color, dim), TAG_FONT);
    };
    if matches!(state, Some(PlayerState::Nicked)) {
        tag("NICK", stats::RED);
    }
    if row.is_self {
        tag("YOU", stats::GREEN);
    } else if row.in_party {
        tag("PARTY", stats::BLUE);
    }
    if dim {
        tag("FINAL", stats::GRAY);
    }

    let name_response = ui.add(egui::Label::new(job).sense(egui::Sense::click()));
    let name_response = match state {
        Some(PlayerState::Loaded(stats)) => {
            let fetched = row.record.map_or(0, |r| r.at);
            name_response.on_hover_ui(|ui| player_tooltip(ui, stats, mode, fetched))
        }
        Some(PlayerState::Nicked) => name_response
            .on_hover_text("No Hypixel stats for this name: almost certainly a nicked player."),
        Some(PlayerState::Failed(error)) => {
            name_response.on_hover_text(format!("Lookup failed: {error}"))
        }
        _ => name_response,
    };
    name_response.context_menu(|ui| {
        let name = row.entry.name.clone();
        if ui.button("📋 Copy name").clicked() {
            ui.ctx().copy_text(name.clone());
            ui.close();
        }
        let age = row.record.map_or(u64::MAX, |r| cache::now().saturating_sub(r.at));
        let can_refresh =
            age >= MIN_MANUAL_REFRESH_SECS && !matches!(state, Some(PlayerState::Loading));
        if ui
            .add_enabled(can_refresh, egui::Button::new("⟳ Refresh stats"))
            .on_disabled_hover_text("Stats were fetched less than a minute ago")
            .clicked()
        {
            actions.push(RowAction::Refresh(name.clone()));
            ui.close();
        }
        if ui.button("🗑 Remove from list").clicked() {
            actions.push(RowAction::Remove(name.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button("🌐 View on plancke.io").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                "https://plancke.io/hypixel/player/stats/{name}"
            )));
            ui.close();
        }
    });

    // Stat columns.
    match state {
        Some(PlayerState::Loaded(stats)) => {
            for column in columns {
                let (text, color) = stat_cell(stats, column.key, mode);
                let response = cell(ui, text, color);
                if column.key == SortKey::Winstreak && stats.mode(mode).winstreak.is_none() {
                    response.on_hover_text("Winstreak hidden in the player's API settings");
                }
            }
        }
        other => {
            let note = match other {
                Some(PlayerState::Nicked) => "nicked".to_owned(),
                Some(PlayerState::Failed(error)) => error.to_string(),
                Some(PlayerState::Loading) => "loading…".to_owned(),
                _ => "no API key".to_owned(),
            };
            let color =
                if matches!(other, Some(PlayerState::Failed(_))) { ERROR_RED } else { TEXT_MUTED };
            for i in 0..columns.len() {
                if i == 0 {
                    ui.label(RichText::new(&note).size(11.0).color(color));
                } else {
                    ui.label("");
                }
            }
        }
    }
}

/// `[1043✫]` with the star painted as a shape: egui's bundled fonts have no star glyph.
fn star_badge(ui: &mut egui::Ui, value: &str, color: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let text = |t: &str| RichText::new(t).size(STAT_FONT).color(color);
        ui.label(text(&format!("[{value}")));

        let size = STAT_FONT * 0.8;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(size + 2.0, size), egui::Sense::hover());
        let center = rect.center() + egui::vec2(0.0, 0.5);
        let outer = size / 2.0;
        let inner = outer * 0.45;

        // Triangle fan from the centre; works because a star is star-shaped around it.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(center, color);
        for i in 0..10 {
            let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let radius = if i % 2 == 0 { outer } else { inner };
            mesh.colored_vertex(center + radius * egui::vec2(angle.cos(), angle.sin()), color);
        }
        for i in 0..10u32 {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
        }
        ui.painter().add(egui::Shape::mesh(mesh));

        ui.label(text("]"));
    });
}

fn stat_cell(stats: &PlayerStats, key: SortKey, mode: BedwarsMode) -> (String, Rgb) {
    let m = stats.mode(mode);
    let ratio = |v: f64, t: [f64; 5]| (format!("{v:.2}"), stats::tier_color(v, t));
    let count = |v: u64, t: [f64; 5]| (thousands(v), stats::tier_color(v as f64, t));

    match key {
        SortKey::Winstreak => match m.winstreak {
            Some(ws) => count(ws, [1.0, 5.0, 10.0, 25.0, 50.0]),
            None => ("?".into(), stats::GRAY),
        },
        SortKey::Fkdr => ratio(m.fkdr(), [1.0, 2.0, 3.5, 5.0, 10.0]),
        SortKey::Wlr => ratio(m.wlr(), [0.5, 1.0, 2.0, 3.0, 5.0]),
        SortKey::Bblr => ratio(m.bblr(), [0.5, 1.0, 2.0, 3.0, 5.0]),
        SortKey::Kdr => ratio(m.kdr(), [1.0, 1.5, 2.0, 3.0, 5.0]),
        SortKey::Finals => count(m.final_kills, [1e3, 5e3, 1e4, 2.5e4, 5e4]),
        SortKey::Wins => count(m.wins, [500.0, 1e3, 3e3, 5e3, 1e4]),
        SortKey::Level => {
            let level = stats.network_level;
            (format!("{level:.0}"), stats::tier_color(level, [25.0, 50.0, 100.0, 200.0, 300.0]))
        }
        SortKey::Index => {
            let index = stats.index(mode);
            count(index.round() as u64, [100.0, 500.0, 1e3, 3e3, 1e4])
        }
        SortKey::Star | SortKey::Name => (String::new(), stats::WHITE),
    }
}

fn player_tooltip(ui: &mut egui::Ui, stats: &PlayerStats, mode: BedwarsMode, fetched: u64) {
    let m = stats.mode(mode);
    let pair = |a: u64, b: u64, r: f64| format!("{} / {}  ({r:.2})", thousands(a), thousands(b));

    ui.label(RichText::new(format!("{} · {}", stats.name, mode.label())).strong());
    egui::Grid::new("tooltip").num_columns(2).spacing([16.0, 2.0]).show(ui, |ui| {
        let mut line = |label: &str, value: String| {
            ui.label(RichText::new(label).color(TEXT_SECONDARY));
            ui.label(value);
            ui.end_row();
        };
        line("Star", stats.star.to_string());
        line("Network level", format!("{:.1}", stats.network_level));
        line("Games played", thousands(m.games_played));
        line("Wins / Losses", pair(m.wins, m.losses, m.wlr()));
        line("Finals / F. deaths", pair(m.final_kills, m.final_deaths, m.fkdr()));
        line("Kills / Deaths", pair(m.kills, m.deaths, m.kdr()));
        line("Beds broken / lost", pair(m.beds_broken, m.beds_lost, m.bblr()));
        line("Winstreak", m.winstreak.map_or("hidden".into(), |w| w.to_string()));
    });
    ui.label(small(format!("Fetched {}", ago(cache::now().saturating_sub(fetched))), TEXT_MUTED));
}

fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        _ => format!("{:.1} h ago", secs as f64 / 3600.0),
    }
}

fn append(job: &mut LayoutJob, text: &str, color: Color32, size: f32) {
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(size),
            color,
            valign: egui::Align::Center,
            ..Default::default()
        },
    );
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------------------------

fn draw_settings(app: &mut OverlayApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        for (tab, label) in [
            (SettingsTab::General, "General"),
            (SettingsTab::Connection, "Connection"),
            (SettingsTab::Lobby, "Lobby"),
            (SettingsTab::About, "About"),
        ] {
            ui.selectable_value(&mut app.settings_tab, tab, label);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Done").clicked() {
                app.show_settings = false;
            }
        });
    });
    ui.add_space(6.0);

    match app.settings_tab {
        SettingsTab::General => draw_general_settings(app, ui),
        SettingsTab::Connection => draw_connection_settings(app, ui),
        SettingsTab::Lobby => draw_lobby_settings(app, ui),
        SettingsTab::About => draw_about(ui),
    }
}

fn percent(value: f64, _: std::ops::RangeInclusive<usize>) -> String {
    format!("{:.0}%", value * 100.0)
}

fn draw_general_settings(app: &mut OverlayApp, ui: &mut egui::Ui) {
    egui::Grid::new("general").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Opacity");
        ui.add(egui::Slider::new(&mut app.settings.opacity, 0.35..=1.0).custom_formatter(percent));
        ui.end_row();

        ui.label("UI scale");
        let scale = ui.add(
            egui::Slider::new(&mut app.settings.ui_scale, 0.80..=1.25).custom_formatter(percent),
        );
        if scale.changed() {
            ui.ctx().set_zoom_factor(app.settings.ui_scale);
        }
        ui.end_row();

        ui.label("Columns");
        ui.horizontal_wrapped(|ui| {
            let c = &mut app.settings.columns;
            ui.checkbox(&mut c.winstreak, "WS");
            ui.checkbox(&mut c.fkdr, "FKDR");
            ui.checkbox(&mut c.wlr, "WLR");
            ui.checkbox(&mut c.bblr, "BBLR");
            ui.checkbox(&mut c.kdr, "KDR");
            ui.checkbox(&mut c.finals, "Finals");
            ui.checkbox(&mut c.wins, "Wins");
            ui.checkbox(&mut c.network_level, "Level");
            ui.checkbox(&mut c.index, "Index");
        });
        ui.end_row();

        ui.label("Cache stats for");
        ui.horizontal(|ui| {
            ui.add(
                egui::Slider::new(&mut app.settings.cache_hours, CACHE_HOURS_MIN..=CACHE_HOURS_MAX)
                    .suffix(" h"),
            );
            let count = app.cached_player_count();
            if ui
                .add_enabled(count > 0, egui::Button::new(format!("Clear cache ({count})")))
                .on_hover_text("Forget all cached stats (they'll be fetched again when seen)")
                .clicked()
            {
                app.clear_cache();
            }
        });
        ui.end_row();

        ui.label("");
        ui.label(small(
            "Hypixel's API policy asks overlays to cache player stats for hours. \
             Cached stats are kept on disk between restarts.",
            TEXT_MUTED,
        ));
        ui.end_row();
    });
}

fn draw_connection_settings(app: &mut OverlayApp, ui: &mut egui::Ui) {
    let server_mode = app.settings.connection == Connection::Server;

    ui.horizontal(|ui| {
        ui.label(RichText::new("Get stats from").strong());
        if ui.radio(server_mode, "StatLens server").clicked() {
            app.set_connection(Connection::Server);
        }
        if ui.radio(!server_mode, "My own Hypixel API key").clicked() {
            app.set_connection(Connection::OwnKey);
        }
    });
    ui.add_space(6.0);

    let server_mode = app.settings.connection == Connection::Server;
    if server_mode {
        ui.horizontal(|ui| {
            ui.label("Server");
            let edit = ui.add(
                egui::TextEdit::singleline(&mut app.server_url_input)
                    .hint_text(DEFAULT_SERVER_URL)
                    .desired_width(240.0),
            );
            let submitted = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Apply").clicked() || submitted {
                app.apply_server_url();
            }
            if ui.button("Default").clicked() {
                app.server_url_input = DEFAULT_SERVER_URL.to_owned();
                app.apply_server_url();
            }
        });
    }

    // Current credential.
    ui.horizontal(|ui| {
        let label = if server_mode { "Access token:" } else { "API key:" };
        ui.label(RichText::new(label).strong());
        match &app.api.masked {
            Some(masked) => {
                ui.monospace(masked);
                let rejected = app.api.fetcher.as_ref().is_some_and(Fetcher::rejected);
                if rejected {
                    let by =
                        if server_mode { "rejected by the server" } else { "rejected by Hypixel" };
                    ui.label(small(by, ERROR_RED));
                } else if let Some(source) = app.api.key_source {
                    ui.label(small(source.label(), OK_GREEN));
                } else {
                    ui.label(small("saved securely", OK_GREEN));
                }
            }
            None => {
                let problem = app.api.problem.clone().unwrap_or_else(|| "none".into());
                ui.label(RichText::new(problem).color(ERROR_RED));
            }
        }
    });

    ui.add_space(4.0);

    ui.horizontal(|ui| {
        let hint = if server_mode {
            "Paste the access token you were given"
        } else {
            "Paste your key: xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
        };
        let edit = ui.add(
            egui::TextEdit::singleline(&mut app.key_input)
                .password(!app.key_visible)
                .hint_text(hint)
                .desired_width(340.0)
                .font(egui::TextStyle::Monospace),
        );
        if ui.selectable_label(app.key_visible, "👁").on_hover_text("Show / hide").clicked() {
            app.key_visible = !app.key_visible;
        }
        let submitted = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let can_save = !app.key_input.trim().is_empty();
        let clicked = ui.add_enabled(can_save, egui::Button::new("Save")).clicked();
        if can_save && (clicked || submitted) {
            app.save_secret();
        }
    });

    ui.horizontal(|ui| {
        let connected = app.api.fetcher.is_some();
        if ui
            .add_enabled(connected && !app.key_test_pending, egui::Button::new("Test connection"))
            .on_hover_text("Makes one lookup to check everything works")
            .clicked()
        {
            app.test_connection();
        }
        let removable = if server_mode {
            app.api.masked.is_some()
        } else {
            app.api.key_source == Some(KeySource::CredentialStore)
        };
        let remove_label = if server_mode { "Remove token" } else { "Remove saved key" };
        if ui.add_enabled(removable, egui::Button::new(remove_label)).clicked() {
            app.remove_secret();
        }
        if !server_mode {
            ui.hyperlink_to("Get a key ↗", DEVELOPER_DASHBOARD);
        }
    });

    if let Some((message, ok)) = &app.key_feedback {
        ui.label(RichText::new(message).color(if *ok { OK_GREEN } else { ERROR_RED }));
    }
    if app.key_test_pending {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(12.0));
            ui.label(RichText::new("Testing…").color(TEXT_SECONDARY));
        });
    } else if let Some((message, ok)) = &app.key_test_result {
        ui.label(RichText::new(message).color(if *ok { OK_GREEN } else { ERROR_RED }));
    }

    ui.add_space(8.0);
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 8))
        .corner_radius(6)
        .inner_margin(8)
        .show(ui, |ui| {
            let (title, lines): (&str, &[&str]) = if server_mode {
                (
                    "About the StatLens server",
                    &[
                        "• The server holds the Hypixel API key, so you don't need one. Your \
                         access token only works with this server. It is not a Hypixel key.",
                        "• Keep your token to yourself. If it leaks, ask the server owner to \
                         revoke it and give you a new one.",
                        "• The token is stored in your system's credential manager and sent \
                         only to the server, over HTTPS.",
                    ],
                )
            } else {
                (
                    "Keep your key safe",
                    &[
                        "• Use only your own key. Never share it, and never use a key someone \
                         else gave you. Hypixel's API policy forbids sharing keys.",
                        "• The key is stored in your system's credential manager (not a text \
                         file), is never shown in full, and is only sent to api.hypixel.net.",
                        "• StatLens follows Hypixel's rate limits automatically and caches \
                         stats for hours to keep requests low.",
                    ],
                )
            };
            ui.label(RichText::new(title).strong().color(WARN_YELLOW));
            for line in lines {
                ui.label(small(*line, TEXT_SECONDARY));
            }
        });
}

fn draw_lobby_settings(app: &mut OverlayApp, ui: &mut egui::Ui) {
    egui::Grid::new("lobby").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Log file");
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut app.log_path_input)
                    .hint_text("auto-detect")
                    .desired_width(280.0),
            );
            let submitted = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Apply").clicked() || submitted {
                app.apply_log_path();
            }
            if ui.button("Auto").clicked() {
                app.log_path_input.clear();
                app.apply_log_path();
            }
        });
        ui.end_row();

        ui.label("");
        let current = match &app.watch_status {
            WatchStatus::Watching(path) => format!("Reading: {}", path.display()),
            WatchStatus::Searching => "No log file found yet".into(),
            WatchStatus::Error(e) => e.clone(),
        };
        ui.label(small(current, TEXT_MUTED));
        ui.end_row();

        ui.label("Add player");
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut app.manual_name)
                    .hint_text("username")
                    .desired_width(160.0),
            );
            let submitted = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Add").clicked() || submitted {
                let name = app.manual_name.trim().to_owned();
                app.add_player(&name);
                app.manual_name.clear();
            }
        });
        ui.end_row();

        ui.label("Behaviour");
        ui.vertical(|ui| {
            ui.checkbox(
                &mut app.settings.clear_on_server_change,
                "Clear the list when switching servers",
            );
            ui.checkbox(&mut app.settings.show_self, "Show myself in the list");
        });
        ui.end_row();

        ui.label("Party");
        ui.horizontal(|ui| {
            if app.party.is_empty() {
                ui.label(small("None detected (type /p list in game)", TEXT_MUTED));
            } else {
                let mut members: Vec<&str> = app.party.iter().map(String::as_str).collect();
                members.sort_unstable();
                ui.label(small(members.join(", "), TEXT_SECONDARY));
                if ui.small_button("Clear").clicked() {
                    app.party.clear();
                }
            }
        });
        ui.end_row();
    });
}

fn draw_about(ui: &mut egui::Ui) {
    ui.label(RichText::new(concat!("StatLens v", env!("CARGO_PKG_VERSION"))).strong());
    ui.label(small(
        "A free Bed Wars stats overlay. Not affiliated with or endorsed by Hypixel Inc. or \
         Mojang Studios.",
        TEXT_SECONDARY,
    ));
    ui.add_space(6.0);
    for line in [
        "• Reads player names only from your own Minecraft log file. It never modifies the game.",
        "• Looks names up via Mojang, then fetches public stats from the official Hypixel API.",
        "• Never tries to reveal who is behind a nick, and never polls or tracks players.",
        "• Nothing is sent anywhere except Hypixel and Mojang. No ads, accounts or telemetry.",
    ] {
        ui.label(small(line, TEXT_SECONDARY));
    }
    ui.add_space(6.0);
    ui.label(RichText::new("Hotkeys").strong());
    ui.label(small("F8: lock (click-through) / unlock    F7: collapse / expand", TEXT_SECONDARY));
    ui.label(small(
        "Hover a player's name for detailed stats. Right-click for options.",
        TEXT_SECONDARY,
    ));
    ui.add_space(6.0);
    ui.hyperlink_to("Hypixel API policies ↗", POLICIES_URL);
}

// ---------------------------------------------------------------------------------------------
// Footer
// ---------------------------------------------------------------------------------------------

fn draw_footer(app: &OverlayApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(
            small("F8 lock · F7 collapse · Not affiliated with Hypixel", TEXT_MUTED).size(10.0),
        );

        if !app.settings.locked {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let grip = ui.add(
                    egui::Label::new(RichText::new("◢").color(TEXT_MUTED))
                        .sense(egui::Sense::drag()),
                );
                if grip.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(
                        egui::viewport::ResizeDirection::SouthEast,
                    ));
                }
                grip.on_hover_cursor(egui::CursorIcon::ResizeSouthEast);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn thousands() {
        assert_eq!(super::thousands(0), "0");
        assert_eq!(super::thousands(999), "999");
        assert_eq!(super::thousands(1000), "1,000");
        assert_eq!(super::thousands(1234567), "1,234,567");
    }

    #[test]
    fn ago() {
        assert_eq!(super::ago(5), "just now");
        assert_eq!(super::ago(125), "2 min ago");
        assert_eq!(super::ago(5400), "1.5 h ago");
    }
}
