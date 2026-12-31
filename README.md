# Hexfield

[![CI](https://github.com/pungoyal/hexfield/actions/workflows/ci.yml/badge.svg)](https://github.com/pungoyal/hexfield/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A hex-board settling and trading strategy game for 3–6 players with tough bots, an optional built-in coach, replays, and multiplayer — playable in the browser (online or offline as a PWA) or a 256-colour terminal. Built in Rust with a build-free vanilla HTML/CSS/JS client.

**[Play live at hex.vaari.dev →](https://hex.vaari.dev)**

---

## Highlights

- **Strong, varied bots** — Beam search with multi-trade macros, exact bounded win-now search, counter-offers, five distinct play styles, and a rotating 24-name roster.
- **Optional coach, Kid Profile & Fun Kid Coach** — Hints with board highlights, per-move reviews in fame-equivalents, and cross-game progress stats — or switch coaching off completely (`Shift+K`), choose **🌟 Kid Profile** in Preferences (`Shift+P`) for a kid-only experience with expressive narrator voices and an optional **🦉 Fun Kid Coach** helper, and sync all preferences & game defaults automatically to your account.
- **Offline bot play & PWA** — The exact same Rust engine compiles to WebAssembly (`hexfield.wasm`) with zero extra dependencies and runs in a Web Worker backed by IndexedDB and a Service Worker, including airplane mode.
- **Fair dice, fair bots** — Rolls, steals, and venture draws come from the OS/browser CSPRNG on the fly; bots and the coach evaluate strictly from public card trackers.
- **Saves, undo & replays** — Auto-saved after every decision (lossless v3 JSON shared across browser, offline, and terminal), with free solo undo, move-by-move replay, and branching from any position.
- **Multiplayer & self-hosting** — Pass-and-play on one screen, LAN/online play with one-click rematch, friendly turn clocks, mid-game bot takeover for absent seats, preset table emotes, opt-in background turn alerts, read-only spectator links, and WebAuthn passkey accounts with one-click offline-save sync.

## Quick Start

Requires Rust 1.100.1+ (Edition 2024).

```sh
cargo install --path .
hexfield-web            # browser UI at http://127.0.0.1:8765
hexfield                # terminal UI (you + 3 hard bots)
```

Or run with Docker:

```sh
docker build -t hexfield .
docker run -p 8765:8765 -v hexfield-data:/data hexfield
```

Common CLI flags (`hexfield --help` for all options):

```sh
hexfield -o 5 -l hard                      # 6 players (30-hex board + special building phase)
hexfield --seed 1234 --seat 1              # fixed board layout, fresh dice, you go first
hexfield --dice balanced --layout beginner # dealt 36-roll deck + fixed beginner map
hexfield --resume | --games | --stats      # resume, browse/replay saves, or view accuracy stats
```

## Controls & Modes

- **Browser shortcuts:** `R` roll · `1`/`2`/`3` trail/village/town · `D` venture · `T` trade · `E` end turn · `H` hint · `U` undo · `Space` spot codes / obvious move · `Shift+P` preferences · `Shift+G` games & replays · `Shift+K` coach on/off · `Shift+X` Kid Mode · `Shift+Z` full screen · `Shift+C` colour-blind marks · `?` help.
- **Offline mode:** Visiting while offline (or clicking **Play offline against bots** on an `--accounts` server) switches seamlessly to the in-browser WASM engine with local IndexedDB saves and portable JSON export/import.

<details>
<summary>Terminal commands reference</summary>

Best at 132×40 (`--no-color` or `NO_COLOR=1` disables 256-colour ANSI).

| Command | Action |
|---|---|
| `r` | Roll (`--no-autoroll` disables auto-roll) |
| `v <id>` / `tn <id>` / `tr <id>` | Build village / town / trail (omit `<id>` to show legal IDs) |
| `vn` / `rg` / `pf` / `hoard <res>` / `windfall <r1> <r2>` | Buy or play ventures |
| `t <give> <get> [n]` | Bank/dock trade at best rate (`n` repeats all-or-none) |
| `offer <cards> for <cards>` / `c <cards> for <cards>` | Offer or counter-offer a trade |
| `e` / `undo` | End turn / take back last decision (dice stay fixed) |
| `h` / `eval` / `review [on\|off]` / `reason [on\|off]` | Coach hints, player evals, toggles |
| `b` / `ids` / `log [n]` / `stats` / `cost` / `help` / `q` | Board, IDs, log, stats, costs, help, quit |

</details>

## Rules & AI

Standard 3–4p (19 hexes, 9 docks) and 5–6p (30 hexes, 11 docks, special building phase) hex-island rules: snake-draft setup, 25/34-card venture deck, bandit on `7`, Great Trail (5+) & Great Patrol (3+) awards, first to 10 fame on their own turn wins. Optional balanced dice, beginner map, configurable victory target (`8`/`10`/`12`, `--target`), friendly bandit (`--friendly-bandit`), safe-hands discard limit (`--discard-limit`), Harbormaster (+2 fame at 3+ dock points, `--harbormaster`), and counter-offers are off by default to preserve seed compatibility.

All bot and coach logic lives in [`src/ai.rs`](src/ai.rs) (38 evaluation weights in `EvalParams`). Over 180 seat-rotated games (`cargo run --release --bin selfplay -- --levels hard,medium,easy --games 180`), `hard` wins **73.9%** (95% CI 67–80%, baseline 33.3%).

## Self-Hosting

Run behind a TLS reverse proxy (Caddy/nginx, ≥60 s read timeout for long-polling) with a 16+ char host key:

```sh
export HEXFIELD_HOST_KEY="$(openssl rand -hex 32)"
hexfield-web --lan --no-browser --allow-host play.example.com --accounts
```

Open `https://play.example.com/#host=<key>` once to claim admin/host privileges (30-day cookie; fragment is stripped client-side). `--accounts` enables passwordless WebAuthn passkeys stored in `$HEXFIELD_HOME/accounts.db` (pass `--behind-proxy` only when all traffic comes from your trusted proxy); admins can also create or sign into their own auto-approved passkey account from **Accounts & Admin** to play and sync games/preferences across devices while approving or rejecting other users.

<details>
<summary>Deploying hex.vaari.dev &amp; backups</summary>

### Deploying hex.vaari.dev

`hex.vaari.dev` runs on an Oracle Cloud ARM VM behind shared Caddy ([vaari-dev/edge](https://github.com/vaari-dev/edge)) on the external `edge` Docker network ([`compose.yaml`](compose.yaml); `compose.override.yaml` is local-only).

Pushes to `main` run `test`, `browser`, and `image` (builds, smoke-tests, pushes `ghcr.io/pungoyal/hexfield:<short-sha>` with build provenance attestation), then `deploy`:

1. Renders `.env` from the `oracle-cloud` GitHub environment matching [`.env.example`](.env.example).
2. Copies `compose.yaml` and `.env` to `/opt/hexfield`, pulls the public image (`docker --config /nonexistent`), runs `backup` (`hexfield-web --backup /data /backups`, 30-day / min-7 retention) while the old container stays up, and swaps `app` via `docker compose up -d --wait --no-deps app`.
3. Saves `*.good` on success and rolls back automatically on failure (except SSH exit `255`).

**Restore a backup:**

```sh
cd /opt/hexfield && docker compose stop app
docker compose run --rm --no-deps -v hexfield_backups:/backups --entrypoint sh app \
  -c 'cd /data && tar -xzf /backups/hexfield-<time>.tar.gz && rm -f accounts.db-wal accounts.db-shm'
docker compose up -d --wait app
```

**Environment config (`oracle-cloud`):** `DOCKER_NETWORK` (repo var: `edge`), `DEPLOY_HOST`, `DEPLOY_USER`, `DEPLOY_KNOWN_HOSTS`, `HEXFIELD_DOMAIN` (`hex.vaari.dev`), and secrets `DEPLOY_SSH_KEY`, `HEXFIELD_HOST_KEY`.

</details>

## Development

```text
src/        Rust engine (board, game, ai, rng, record, store, cli, web/)
wasm/       Zero-dep `cdylib` (`hexfield-wasm`) for wasm32-unknown-unknown
static/     Build-free ES-module web UI, CSS, WebP art, Service Worker & manifest
tests/      Rust integration/golden parity tests and Node JS tests
tools/      Headless Chromium E2E suites (e2e, e2e-accounts, e2e-offline)
```

```sh
git config core.hooksPath .githooks
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p hexfield-wasm --target wasm32-unknown-unknown -- -D warnings
cargo test --locked
cargo build --release --locked -p hexfield-wasm --target wasm32-unknown-unknown
node --test tests/js/*.test.mjs && node --check static/js/*.js static/sw.js
```

See [CONTRIBUTING.md](CONTRIBUTING.md), [CHANGELOG.md](CHANGELOG.md), and [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
