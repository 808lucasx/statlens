# StatLens

A free, non-monetized Bed Wars stats overlay for Hypixel, in the style of Cubelify. It sits on top
of your game and shows everyone in your lobby with their star, rank, winstreak, FKDR, WLR, BBLR,
KDR, finals, wins, network level and a threat index.

Not affiliated with or endorsed by Hypixel Inc. or Mojang Studios.

## Features

- **Automatic lobby detection.** Reads your Minecraft `latest.log`: `/who`, joins, quits, server
  switches, game start and final kills. If you open it mid-game, it rebuilds the current lobby
  from the recent log.
- **Client auto-detect.** Vanilla/Forge, Lunar, Badlion, OneClient, Prism and Modrinth. Any other
  client can be set by path.
- **Cubelify-style table.**
  - Threat stripe and colour-coded stats, sortable columns, a gamemode selector
    (Overall/Solo/Doubles/3s/4s) and columns you can turn on and off.
  - Tags: `NICK` (sorted to the top), `PARTY`, `YOU`, and `FINAL` for players who were
    final-killed (dimmed).
  - Hover a name for detailed stats. Right-click a row to copy the name, refresh it, remove it,
    or open the player on plancke.io.
- **Party detection** from `/p list`, party joins/leaves and party chat.
- **Overlay controls:** click-through lock (F8), collapse to the title bar (F7), drag, resize,
  opacity and scale.
- **Two ways to connect** (⚙ → Connection):
  - **StatLens server (default):** a private server holds the one Hypixel key and serves cached
    stats. Friends only need an access token, never a Hypixel key. See `deploy/README.md`.
  - **Own Hypixel key:** talk to Hypixel directly.

  Tokens and keys are stored in Windows Credential Manager, and each mode has a "Test
  connection" button.

Hypixel hides real names in pre-game join messages, so **type `/who` once the game starts**.
The overlay reminds you.

## Setup

1. Build: `cargo build --release` (Rust stable). The exe is `target/release/statlens.exe`.
2. Start StatLens. On first run it opens **⚙ → Connection**.
3. Paste the access token the server owner gave you, then **Save**. It tests itself
   automatically.

The server owner creates tokens on the VPS with `statlens-token add <name>` and revokes them with
`statlens-token revoke <name>`.

### Project layout

| Path | What |
|---|---|
| `src/` | The overlay (egui) |
| `crates/api/` | Hypixel/Mojang client and server wire format, shared by both |
| `server/` | The StatLens server (`statlens-server`) |
| `deploy/` | systemd unit, helper scripts and the operations guide for the VPS |

## Controls

| Action | How |
|---|---|
| Lock (click-through) / unlock | **F8** |
| Collapse / expand | **F7**, ▲ button, or double-click the title |
| Move / resize | Drag the title / the ◢ corner (unlocked) |
| Sort | Click a column header |
| Detailed stats | Hover a player's name |
| Copy / refresh / remove / view | Right-click a player |

## Hypixel API policy compliance

Checked against the policy at <https://developer.hypixel.net/policies> (last updated
2026-11-18):

| Policy | How StatLens follows it |
|---|---|
| Don't share API keys | Friends never get a key: the server holds the only one, and friends use revocable access tokens. In own-key mode, each user enters their **own** key. It is stored in the OS credential manager, shown masked, never logged, and only sent to `api.hypixel.net` (in the `API-Key` header). The UI tells users never to share or borrow keys. |
| Cache as much as possible ("hours, or even days" for lobby overlays) | Stats are cached for 3 h by default (1–24 h, minimum 1 h) **on disk**, so restarts and rematches cost no requests. Name→UUID lookups are cached for 3 days. |
| Respect rate limits | Honours `RateLimit-Remaining`/`RateLimit-Reset`, pauses when the window is used up, backs off on `429`, and stops all requests on `403`. Only 3 worker threads. |
| No polling, session tracking or tracking specific players | One request per player when they appear in your lobby. Nothing is polled or tracked in the background. A manual refresh is limited to once a minute per player. |
| Don't de-anonymize nicked players | Nicks are shown as `NICK`. There is no attempt to work out who is behind them. |
| No unfair advantage | Reads only your own log file and public API data. No game modification, no auto-chat. |
| Not affiliated / no Hypixel branding | Disclaimer in the footer, the About tab and here. Own name and look. |
| Monetization | None. Free, no ads, no telemetry. |

### Getting a key

Create **one Personal** application on the developer dashboard (non-monetized projects are
allowed on Personal) and describe it accurately, for example:

> A free, non-monetized Bed Wars stats overlay used by me and a few friends. Each overlay reads
> its own player's Minecraft `latest.log` to see the names in their lobby. Lookups go through my
> private server, which holds the key, requires a per-friend access token, resolves names via
> Mojang and makes one `/v2/player` request per player. Results are cached for 3 hours and
> shared between us, the RateLimit headers are honoured, and nothing is polled, tracked or
> de-anonymized.

Put the key on the server with `statlens-set-key` (see `deploy/README.md`). Friends never see it.

### Why a server instead of everyone using their own key

The policy says not to share keys with third parties "such as entering them into a website or a
mod" (for publicly available mods), and allows one application per project. With the server
there is one application and one key, held only by its owner. Friends get access tokens that only
work with your server. It's also not an open proxy: only token holders can use it, each limited
to 60 lookups per minute. Tokens can be revoked instantly with `statlens-token revoke <name>`.
