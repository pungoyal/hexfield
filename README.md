# Hexfield

A hex-board settling and trading strategy game for 3–6 players with tough bots, a built-in coach, replays, and multiplayer — in the browser or a 256-colour terminal. Written in Rust with minimal audited Cargo dependencies (including bundled SQLite and pure-Rust P-256 WebAuthn) and a plain HTML/CSS/JS client with no build step.

Play online at **[hex.vaari.dev](https://hex.vaari.dev)**, or run it locally in seconds.

* **Strong, varied bots.** Each bot evaluates the board, plans multi-trade turns via beam search, finds exact wins-this-turn, trades with you and with each other, plays a distinct style, and draws from a rotating 24-name Indian roster.
* **Built-in coach (optional).** Hints with board highlights, player evaluations, per-decision reviews in fame-equivalents, end-of-game miss reports, and cross-game progress tracking — or switch coaching off completely (`Shift+K`) or jump into **Kid Mode** (`Shift+X`).
* **Fair dice, fair bots.** Every roll, steal, and venture draw comes from the OS CSPRNG at the moment it happens. Bots and the coach see only public information via per-player card trackers.
* **Saves, undo, and replays.** Every game saves on every decision. Undo freely solo (rewinding straight to your last real choice while keeping drawn dice fixed), resume in terminal or browser, replay move by move, or branch from any position.
* **Offline bot play & installable PWA.** The exact same Rust rules engine, bots, and coach compile to WebAssembly (`hexfield.wasm`) with zero extra dependencies and run inside a browser Web Worker backed by IndexedDB and a Service Worker cache. Play solo vs. bots or pass-and-play offline (including airplane mode or without signing in on a `--accounts` server), with full coach hints/reviews, replays, progress stats, and portable v3 JSON import/export.
* **Multiplayer, self-hosting & live update notices.** Pass-and-play on one screen, LAN play, or a self-hosted online server with WebAuthn passkey accounts and non-intrusive live **Update available → Refresh** notices after server deploys.

## Quick start

Requires Rust 1.100.1 or newer (Edition 2024).

```sh
cargo install --path .   # installs `hexfield`, `hexfield-web`, `selfplay`, and `tune`
hexfield-web             # browser UI at http://127.0.0.1:8765
hexfield                 # terminal UI (you + 3 hard bots)
```

Running from a checkout works identically (`cargo run --release --bin hexfield-web` and `cargo run --release --bin hexfield`).

```sh
hexfield -o 2                                # you + 2 bots
hexfield -o 5                                # 6 players: 30-hex board + special building phase
hexfield -l medium                           # easy | medium | hard
hexfield --seed 1234 --seat 1                # replay a board layout with fresh dice; you go first
hexfield --dice balanced --layout beginner   # dealt dice deck + fixed beginner map
hexfield --fast                              # no pause between bot actions
hexfield --no-review --no-reasoning          # play without coach hints or bot explanations
hexfield --resume                            # resume last unfinished game
hexfield --games                             # list saved games (--replay ID steps through one)
hexfield --stats                             # cross-game accuracy and leak breakdown
```

## In the browser

Start locally with `hexfield-web` (or `hexfield-web --port 9000 --no-browser`). Reloading the page or restarting the server resumes your game automatically, and active tabs detect server updates via `X-Hexfield-Build` and offer a persistent one-click **Refresh** toast without interrupting your turn.

* **Zero-chrome "Living Tabletop" Mediterranean slate-teal atlas.** An SVG hex board paired with 22 locally bundled Retina WebP illustrations (harmonized terrain biomes, high-contrast ivory number discs, vibrant coral/azure/amber/orchid/mint/rose pieces with crisp halos, and an engraved compass rose) floats edge-to-edge over a calm slate-teal ocean (`#264b57` → `#0e1d24`) with WCAG AAA contrast and glowing warm-amber build actions.
* **Adaptive layouts for every screen:**
  * **Desktop (`≥900px`) & Full Screen (`Shift+Z`):** No full-width navbar and no boxed footer bar — just floating corner top capsules (brand pill + utility capsule), leaving the center top open so the hex island rises to maximum vertical height. Sculpted smoked-glass **Player Medallions** (circular seat-colored initial avatars with glowing active rings, star scores, progress bars, and card counts) float cleanly on the left; a **3-zone floating bottom command stage** anchors the **Tactile Dice & Turn Stage** (bottom-left), **Elevated Physical Card Hand** where held cards rise above recessed `0` cards and playable golden Special Cards tilt beside them (bottom-center), and **Craft & Action Capsule** (bottom-right). Supports opt-in zoom (`+`/`-`/`0`, wheel, double-click) and drag-to-pan when zoomed.
  * **Wide monitors (`≥1680px`):** Three-column Living Tabletop — floating **Players**, **Your income**, 2×3 **Bank**, and live **Game Log** on the left; full-height island and 3-zone bottom stage in the center; collapsible **Table Desk** (**Trade Stage** swapping inline to incoming offers, **Discard**, or **Hoard/Windfall** picks above live **Coach**) on the right.
  * **Phones (`<900px`):** Fits one screen with safe-area padding — compact status pill, sleek circular seat-dot player strip with golden `★` scores, full-width board with dock-clear top-left dice pill, vivid resource-tinted card tiles, 5 labeled Craft/Trade tiles with color-coded cost pips, one full-width terracotta CTA, and toasts placed cleanly above the bottom tray (never covering Undo).
  * **Kid Mode (`Shift+X`) & Coach Off (`Shift+K`):** Switch coaching off completely (`Shift+K` — zero board pip numbers, heat shading, bandit chips, hover math, trade recommendations, or background reviews), or launch **Kid Mode** from **Set the Table**, the top capsule, or `Shift+X`: maximum-height island alongside only the floating left star player medallions, zero hints, manual dice rolling, joyful confetti celebrations, and plain jargon-free prompts.
* **Visual Trade & Swap Stage (`T`).** Both outgoing trades and incoming bot/player offers use a tactile smoked-glass **Exchange Stage**: live side-by-side **You give ⇄ You want** card wells with tap-to-remove chips and instant `+ Unlocks …` build-impact pills, persistent flicker-free 5-card resource-tinted selector strips, circular player-avatar **Table Responses** (one-click **Swap!** or brass counter-offer **Take it**), golden 1-click **Bank & Docks** pill bars, and segmented **Players / Bank & Docks** tabs on phones.
* **Information where you decide.** Hovering hand cards, income rows/numbers, bank icons, player medallions, or build buttons cross-highlights the board and previews hand costs in real time; **While you waited** summarizes opponent turns (Full Mode); and procedural Web Audio tabletop Foley cues (with mute and bot-speed toggles) bring every roll and build to life.
* **Keyboard-first & accessible.** `R` roll, `1/2/3` trail/village/town, `D` venture, `T` Trade, `E` end turn, `H` hint, `U` undo everywhere, `Shift+X` Kid Mode, `Shift+K` coach on/off, `Shift+Z` full screen, `+`/`-`/`0` zoom, `Shift+M` mute bot offers, `Shift+C` colour-blind **Marks** (safe palette + seat numbers on pieces), `?` help. During spot placement, **Space** reveals spot codes (ranked when Coach is on, reading order when Coach is off); **Space** again executes the obvious move. Every legal board spot is a focusable button, and animations respect `prefers-reduced-motion`.

## In the terminal

Best at **132 columns × 40 rows** (narrower terminals stack the side panel below the board). Uses 256-colour ANSI; disable with `--no-color` or `NO_COLOR=1`.

| Command | Action |
|---|---|
| `r` | Roll (auto-rolled unless you hold a playable ranger; `--no-autoroll` disables) |
| `v 23` / `v` | Build village at vertex 23 (`v` alone displays legal vertex IDs) |
| `tn 23` | Upgrade to town |
| `tr 41` / `tr` | Build trail on edge 41 (`tr` alone displays legal edge IDs) |
| `vn` | Buy a venture |
| `rg`, `pf`, `hoard stone`, `windfall grain stone` | Play ventures |
| `t timber stone [n]` | Bank/dock trade at best rate (`n` repeats all-or-none) |
| `offer 2 timber for stone` | Offer trade to bots (declining bots may counter) |
| `c timber for stone` | Counter-offer a bot's proposal |
| `e` | End turn (or pass in special building phase) |
| `h` / `eval` | Engine's top 5 lines with reasons / evaluation & pips for every seat |
| `review [on\|off]`, `reason [on\|off]` | Toggle post-move reviews / bot reasoning |
| `undo` | Take back your last decision at any prompt (drawn dice/cards stay fixed) |
| `b`, `ids`, `log 30`, `stats`, `cost`, `help`, `q` | Board, IDs, log, progress stats, costs, help, quit |

At the bandit prompt, hexes use fixed letters (`F` or `F vera`) that never clash with commands; at discard prompts, card names come first (`c t t`).

## Saved games, replays, and progress

Games save automatically under `~/.hexfield/games` (override with `HEXFIELD_HOME`). Each save records the board seed, table, decisions, and every drawn die, steal, and venture so saves (both v2 and v3, including 129-bit+ seeds via full CPython MT19937 compatibility) stay valid across bot changes and resume seamlessly across terminal and browser.

In the browser, **Games** (`Shift+G`) opens saved games, export/import, **Your progress** (accuracy over time, win rate, and top decision-category leaks), and **Replay** (`←`/`→` move by move, `[`/`]` between your decisions, `Space` play/pause, **All cards** reveal, and **Play on from here** branching with identical board and dice). In-progress online games restrict replay to your own seat until finished.

## Playing with other people

Seat any mix of humans and bots (3–6 players total):

* **Pass and play:** Single screen with a privacy curtain between turns so nobody sees another player's hand.
* **Online:** Start with `hexfield-web --lan` and share the lobby invite link. Each seat stores its own secret bearer key in its browser and receives only its own hand.
* **Shared undo & offers:** You can request a take-back on your own last decision before anyone else acts (requires table/all-player approval). Human-to-human offers support accept, decline, and counter-offers.

## Hosting

For a VM, container, or home server behind TLS, set a host key (16+ chars):

```sh
export HEXFIELD_HOST_KEY="$(openssl rand -hex 32)"
hexfield-web --lan --no-browser --allow-host play.example.com
```

Open `https://play.example.com/#host=<key>` once to claim host privileges (30-day cookie). The fragment never reaches server or proxy logs and is stripped from the address bar. When `HEXFIELD_HOST_KEY` is set, local machine requests are no longer privileged.

### Passkey accounts

Add `--accounts` (requires a host key and HTTPS or `localhost`, never a bare IP):

```sh
hexfield-web --lan --no-browser --allow-host play.example.com --accounts
```

Anyone can register a passwordless WebAuthn passkey account to join invited games. The host-key browser gets an **Admin** view to toggle *May host* per account or delete accounts (and their saves). Accounts live in `$HEXFIELD_HOME/accounts.db` and keep up to 50 saved games under `games/users/<account>` (5 sign-ups/hour per IP/IPv6 `/64`; max 4 live games per host).

### Docker & reverse proxy

Data lives in `/data`. The CI-published image on GHCR is `linux/arm64`; local builds match your host architecture.

```sh
# Standalone
docker build -t hexfield .
docker run -p 8765:8765 -v hexfield-data:/data -e HEXFIELD_HOST_KEY="$HEXFIELD_HOST_KEY" hexfield

# Local production-like Compose stack (uses compose.override.yaml for 127.0.0.1:8765)
docker build -t hexfield:dev .
cp .env.example .env           # set HEXFIELD_HOST_KEY and HEXFIELD_DOMAIN=localhost
docker network create edge     # once locally
docker compose up -d --wait    # open http://localhost:8765/#host=<key>
```

The server speaks plain HTTP; terminate TLS in a reverse proxy (Caddy: `reverse_proxy 127.0.0.1:8765`; nginx: `proxy_pass` with `Host`, `X-Forwarded-For`, and ≥60 s read timeout for long-polling). Pass `--behind-proxy` only when every peer reaching the container is your trusted proxy.

Built-in hardening: host-header allowlist, cross-site `POST` rejection, strict CSP (`default-src 'self'`), `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, per-IP/IPv6 `/64` rate limits (HTTP 429), 200 concurrent request cap, 30 s idle timeout, `X-Hexfield-Build` response header + `GET /healthz` returning `{"ok", "version", "build"}` for live client update notices, and graceful `SIGTERM` shutdown.

### Deploying hex.vaari.dev

`hex.vaari.dev` runs on an Oracle Cloud ARM VM behind shared Caddy ([vaari-dev/edge](https://github.com/vaari-dev/edge)) over the `edge` Docker network. [`compose.yaml`](compose.yaml) publishes no host port (`compose.override.yaml` is local-only).

Every push to `main` runs `test`, `browser`, and `image` (builds, smoke-tests, pushes `ghcr.io/pungoyal/hexfield:<sha>` with build provenance attestation), then runs `deploy`:

1. Renders `.env` from the `oracle-cloud` GitHub environment matching [`.env.example`](.env.example) (`APP_IMAGE` first; blank values abort).
2. Copies `compose.yaml` and `.env` to `/opt/hexfield`, pulls the public image without server registry login, runs `backup` while the old server keeps serving, and replaces `app` via `docker compose up -d --wait --no-deps app`.
3. Marks healthy releases as `*.good` and prunes old images; on failure rolls back to `*.good` (except SSH exit `255`, where outcome is unknown). Re-run a past `main` run's `deploy` job to roll back manually.

**Backups.** `backup` (`hexfield-web --backup /data /backups`) tars saved games and an online SQLite backup of `accounts.db` into `hexfield_backups` as `hexfield-YYYYMMDDTHHMMSSZ.tar.gz` before every start (retained 30 days, minimum 7). Restore on the server:

```sh
cd /opt/hexfield
docker compose stop app
docker compose run --rm --no-deps -v hexfield_backups:/backups --entrypoint sh app \
  -c 'cd /data && tar -xzf /backups/hexfield-<time>.tar.gz && rm -f accounts.db-wal accounts.db-shm'
docker compose up -d --wait app
```

**Environment config (`oracle-cloud`):**

| Name | Scope | Value |
|---|---|---|
| `DOCKER_NETWORK` | repo variable | `edge` |
| `DEPLOY_HOST` | env variable | server public IP |
| `DEPLOY_USER` | env variable | SSH user in `docker` group (`ubuntu`) |
| `DEPLOY_KNOWN_HOSTS` | env variable | `ssh-keyscan -t ed25519 <host>` |
| `HEXFIELD_DOMAIN` | env variable | `hex.vaari.dev` |
| `DEPLOY_SSH_KEY` | env secret | deploy private key |
| `HEXFIELD_HOST_KEY` | env secret | admin host key (`openssl rand -hex 32`) |

First-time server bootstrap: ensure `edge` is running, point DNS `A` record for `hex.vaari.dev`, mark the GHCR package public, create `/opt/hexfield` (`sudo install -d -o ubuntu -g ubuntu -m 700 /opt/hexfield`), and claim admin once at `https://hex.vaari.dev/#host=<HEXFIELD_HOST_KEY>`.

## Rules

* **Balanced board:** 19 hexes, 9 docks (four `3:1`, five `2:1`); `6` and `8` never touch, nor do duplicate numbers.
* **Snake-draft setup:** Second village pays starting resources. Distance rule forbids adjacent villages; trails must connect and opponent buildings split networks.
* **Production & 7s:** Bank-shortage rule applies when the bank can't pay everyone. Rolling `7` forces hands >7 to discard half, moves the bandit, and steals one card from an adjacent opponent.
* **Ventures (25 cards):** 14 rangers, 5 landmarks, 2 pathfinders, 2 hoards, 2 windfalls. Max one played per turn, never on the turn bought; rangers may be played before rolling.
* **Awards & win:** Great Patrol (3+ rangers) and Great Trail (5+ continuous trails) award 2 fame each. First to 10 fame **on their own turn** wins (hidden landmarks count).
* **Options (off by default to keep seeds compatible):**
  * **5–6 players:** 30-hex board (3-4-5-6-5-4-3), 2 badlands, 11 docks, 24 of each resource, 34-card venture deck, plus the **special building phase** after each turn.
  * **Beginner board:** Fixed balanced 3–4p layout.
  * **Balanced dice:** Shuffled 36-roll deck reshuffled below 13 cards.
  * **Counter-offers:** Declining players or bots may propose adjusted terms (up to 2 counter tries per bot offer).

## The coach & bots

Everything in the engine lives in `src/ai.rs` with all 38 evaluation weights in one table (`EvalParams` / `PARAM_NAMES`).

* **Evaluation:** Scores each player in fame-equivalents from fame, bandit-aware diminishing production (boosted by matching docks, penalized for gaps), expansion room within 2 trails, hand quality and 7-risk, ventures, and Great Trail / Great Patrol races — shifting weight from timber/clay early to grain/stone late. Leader and 8+ fame opponents draw higher negative weight so bots gang up on whoever is winning.
* **Search:** Beam search plans multi-step turns including *macro moves* (chained bank/dock trades into builds). At 7+ fame, an exact bounded win-now search (up to 4,000 nodes, typically <1 ms) finds forced wins without relying on steals. Opening setup uses snake-draft lookahead.
* **Styles:** *balanced*, *builder*, *citizen*, *general*, and *trader* (random per bot unless `--styles balanced`). Indistinguishable in strength over 96-game matches — they add table variety without handicapping bots.
* **Hidden information:** Per-player public card trackers estimate hands from public events; bots and the coach evaluate strictly from the acting player's tracked view.
* **Post-move review:** Measures fame-equivalents lost vs. the engine's best line: `✓ best` (<0.05), `✓ good` (<0.2), `?! inaccuracy` (<0.5), `? mistake` (<1.0), `?? blunder` (≥1.0).

**Benchmarks & tuning:**

```sh
cargo run --release --bin selfplay -- --levels hard,medium,easy --games 180
cargo run --release --bin tune -- --iterations 50 --games 48 --out tuned.json
```

Over 180 seat-rotated games, `hard` won **73.9%** (95% CI 67–80%) against one `medium` and one `easy` bot (33.3% baseline), running ~25× faster than the original Python implementation with identical AI decisions. Both SPSA-tuned weights (45.5% over 200 games) and next-round dice rollouts (48.8% over 480 games at 2× cost) scored inside noise and were not adopted.

## Development

```
src/constants.rs        rules data and fixed beginner board
src/rng.rs              CPython-compatible MT19937 RNG, OS CSPRNG, lossless arbitrary-precision seeds
src/board.rs            hex geometry, board and dock generation (3–4p and 5–6p)
src/game.rs             state, legal moves, transitions, great trail, rule options
src/ai.rs               evaluation weights & styles, beam search, win-now, setup, trading
src/match_runner.rs     seating, trade/counter-offer resolution, multi-core headless matches
src/record.rs           save format (v2 & v3: seed + decisions + chance outcomes)
src/store.rs            saved games on disk, cross-game statistics
src/backup.rs           atomic backup tarball (games + SQLite online backup)
src/render.rs           256-colour ANSI terminal board and panel
src/cli.rs              terminal game, coach, undo, resume, replay, stats
src/web/server.rs       Axum HTTP API, seat keys, long-polling, static ETag/gzip serving
src/web/session.rs      live games, offers, reviews, replays
src/web/local.rs        in-memory offline/local session engine (shared by tests & WASM)
src/web/accounts.rs     SQLite account & session store (bundled rusqlite)
src/web/passkey.rs      WebAuthn ES256 passkey verification (pure-Rust p256)
src/bin/                binaries: hexfield, hexfield-web, selfplay, tune
wasm/                   zero-dep `cdylib` (`hexfield-wasm`) compiled to `wasm32-unknown-unknown`
static/                 browser client root (index.html, app.css, sw.js, manifest.webmanifest — no build step)
static/art/             22 illustrated WebP terrain tiles, resource cards, venture plates, and PWA icons
static/js/              ES-module browser client:
                        app · state · board · art · panels · keys · coach · dialogs ·
                        effects · sound · games · account · offline · offline-worker · text · util · logic (DOM-free)
tests/                  Rust integration & golden parity tests, tests/fixtures/, tests/js/ Node tests
tools/                  browser.mjs, e2e.mjs, e2e-accounts.mjs, e2e-offline.mjs
```

```sh
git config core.hooksPath .githooks

cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p hexfield-wasm --target wasm32-unknown-unknown -- -D warnings
cargo test --locked                              # Rust unit, integration, and golden parity suite
cargo build --release --locked -p hexfield-wasm --target wasm32-unknown-unknown
node --test tests/js/*.test.mjs                  # JS logic & asset manifest tests
node --check static/js/*.js static/sw.js         # JS syntax check

# Headless Chrome/Chromium E2E against hexfield-web
cargo run --release --bin hexfield-web -- --port 8765 --no-browser &
node tools/e2e.mjs http://127.0.0.1:8765/
HEXFIELD_HOME=$(mktemp -d) cargo run --release --bin hexfield-web -- --port 8766 --accounts --host-key test-host-key-012345 --no-browser &
node tools/e2e-accounts.mjs http://localhost:8766/ test-host-key-012345
node tools/e2e-offline.mjs http://localhost:8766/
```

CI runs on arm64 (`test` with Rust formatting, clippy, test suite, release build, and Node 26 JS checks; `browser` Chromium E2E; `image` multi-stage Docker build + smoke test; and `deploy` on `main`). Dependencies, base images, and actions are pinned and updated automatically by [Renovate](renovate.json).

## Contributing & Security

See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines and [SECURITY.md](SECURITY.md) for private vulnerability reporting.

## License

[MIT](LICENSE)
