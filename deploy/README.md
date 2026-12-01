# StatLens server: deployment & operations

The server holds the single Hypixel API key and serves cached, trimmed Bed Wars stats to the
overlays of people you give an access token. It's live at
`https://89.144.42.173/statlens/v1/`.

## Layout on the VPS

| What | Where |
|---|---|
| Binary | `/usr/local/bin/statlens-server` |
| Service | `statlens.service` (runs as user `statlens`, 128 MB memory cap, hardened) |
| Hypixel key | `/etc/statlens/server.env` (root-only, `HYPIXEL_API_KEY=...`) |
| Access tokens | `/etc/statlens/tokens/tokens` (owned by `statlens`, mode 600) |
| Cache | `/var/lib/statlens/cache.json` (flushed every 5 min) |
| Listens on | `127.0.0.1:8787` (not exposed directly) |
| Public route | Apache `blacklist-ip-ssl.conf`: `ProxyPass /statlens/` → 8787, plus `statlens` added to the allow-list `RewriteCond` |
| Build dir | `/opt/statlens-build/statlens-src` (Rust in `/root/.cargo`) |

## Everyday commands (on the VPS)

```sh
statlens-set-key                 # set/replace the Hypixel key (input hidden), restarts service
statlens-token add alex          # create a token for a friend, prints it once
statlens-token list
statlens-token revoke alex       # takes effect immediately
journalctl -u statlens -f        # logs (lookup counts only; no tokens/keys)
curl -s https://89.144.42.173/statlens/v1/health
```

## Updating the server

From the project root on your PC:

```sh
# package (from a folder containing crates/, server/, deploy/ and server/Cargo.lock)
scp statlens-src.tgz root@89.144.42.173:/root/
ssh root@89.144.42.173 '
  rm -rf /opt/statlens-build && mkdir -p /opt/statlens-build &&
  tar -C /opt/statlens-build -xzf /root/statlens-src.tgz &&
  cd /opt/statlens-build/statlens-src/server &&
  systemd-run --scope --quiet -p MemoryMax=1G -p MemorySwapMax=0 nice -n 19 \
    env CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
    /root/.cargo/bin/cargo build --release -j 2 &&
  install -m 755 target/release/statlens-server /usr/local/bin/statlens-server &&
  systemctl restart statlens'
```

The build runs in a 1 GB memory-capped scope: the VPS has no swap and runs Minecraft servers,
so an out-of-memory build kills only the build, never a game server.

## API

| Endpoint | Auth | Response |
|---|---|---|
| `GET /statlens/v1/health` | none | `{"version","hypixel_ready"}` |
| `GET /statlens/v1/player/{name}` | `Authorization: Bearer <token>` | `{"status":"ok","uuid","player","fetched"}` or `{"status":"nicked","fetched"}` |

Errors: `401` bad or missing token, `429` more than 60 lookups/min per token or the Hypixel
limit was hit, `503` no or rejected Hypixel key, `502` upstream failure. Every error body is
`{"error", "retry_after"?}`.

`player` holds only the fields the overlay shows (name, rank, network XP, Bed Wars star and the
Bed Wars stats for Overall/Solo/Doubles/3s/4s), not the full Hypixel profile.
