# Hexfield

Rust crate with a build-free HTML/CSS/JS client in `static/` (no bundler or npm deps; Node is used only for JS checks and Playwright E2E). See `CONTRIBUTING.md` and `README.md` ("Deploying hex.vaari.dev").

## Checks

Enable the pre-commit hook once: `git config core.hooksPath .githooks`. It runs:

- `cargo fmt --check`
- `cargo clippy --workspace --all-targets -- -D warnings` (plus `cargo clippy -p hexfield-wasm --target wasm32-unknown-unknown -- -D warnings` when touching core/session/wasm code)
- `cargo test --locked`
- `node --test tests/js/*.test.mjs` and `node --check static/js/*.js static/sw.js`

For `static/` or `wasm/` changes, build `cargo build --release --locked -p hexfield-wasm --target wasm32-unknown-unknown` and also run `node tools/e2e.mjs`, `node tools/e2e-accounts.mjs http://localhost:<port>/ <host-key>`, and `node tools/e2e-offline.mjs http://localhost:<port>/` against `hexfield-web --accounts --host-key <host-key> --no-browser` (`localhost` is required for WebAuthn passkeys and Service Workers).

## Code & Storage Invariants

- **Save and seed compatibility:** Saved games (v2/v3 in `src/record.rs`) and CPython-compatible MT19937 board generation (`src/rng.rs`) must replay identically. Put new game rules behind off-by-default options, and store additive metadata in `Record.meta`.
- **Browser UI invariants:** Keep zero unsolicited hints whenever Coach is off (`No Coach` / `Kid Mode`), keep the 5-card trade picker DOM & WebP `<img>` elements persistent in `renderPickGrid` (no mobile flicker), keep mobile toasts above `.tray` (never covering `#btn-undo`), emit `X-Hexfield-Build` when `HEXFIELD_BUILD` is set for live client update notifications, keep `SHELL_ASSETS` in `static/sw.js` in sync with `static/` files, and keep `#btn-new` hidden on `--accounts` servers until a user is approved to host or explicitly enters offline mode.
- **Storage rollbacks:** Live deploys overlap old/new containers and rollbacks run the old image on new data. Make `accounts.db` and save-format changes backward-compatible across releases: stop reading in one release, remove in a later one.
- **Bot strength:** Bot-strength changes require `cargo run --release --bin selfplay -- ...` showing 95% CI > 50%.
- **SQL & formatting:** Prefer one atomic SQL statement over read-then-write (see `Accounts::used_at` in `src/web/accounts.rs`). Use `#[rustfmt::skip]` only where layout carries meaning (`BEGINNER_TILES` in `src/constants.rs`).
- **Docs in sync:** Update `README.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `.env.example`, and `AGENTS.md` in the same PR when changing behavior or settings.

## CI, Container & Dependencies

- **Required checks:** The `main` ruleset requires `test`, `browser`, and `image`. Keep those job names and add new checks inside them rather than unrequired jobs.
- **Workflow hardening (`.github/workflows/ci.yml`):** Keep top-level `permissions: contents: read` (elevate per job only), `persist-credentials: false` on every checkout, and `timeout-minutes` on every job.
- **Single image build:** `image` runs on all events (tagged with the 7-character short SHA `${GITHUB_SHA::7}`, build-arg `HEXFIELD_BUILD=${{ github.sha }}` so `/healthz` reports the full SHA); login, push, and provenance attestation run on `main` only. Keep `packages`, `id-token`, and `attestations` write permissions on `image` so PRs don't require a second build.
- **Runtime image (`Dockerfile`):** Keep slim Debian matching the Rust builder's glibc series (not `scratch`/distroless): `hexfield-web --healthcheck` probes `127.0.0.1:8765/healthz` without `curl`/`wget`, while `sh`, `tar`, and `ls` are required by CI smoke tests and backup restores.
- **Pinning & Renovate:** Pin actions to commit SHAs (`# vX.Y.Z`), Docker base images to `@sha256:` digests, Rust deps via `Cargo.lock` (`--locked`), and inline CI tool versions with `# renovate:` comments (`RUST_VERSION`, `PLAYWRIGHT_VERSION`). Never hand-bump what `renovate.json` manages; fix `renovate.json` instead.

## Deploy & Backups

- **Server boundary:** CI deploys only `compose.yaml` and a CI-rendered `.env` (from `oracle-cloud`, matching `.env.example` with `APP_IMAGE` first; rejects `HEXFIELD_HOST_KEY` < 16 chars to match `MIN_HOST_KEY`). Keep all logic and rollback in CI — no server-side scripts, polling loops, downloads, `mkdir`, `sudo`, or registry login.
- **Networking:** `compose.yaml` publishes no host ports; Caddy reaches the `app` service as `hexfield:8765` (its alias on the external `edge` network). `compose.override.yaml` is local-only and never deployed.
- **Public GHCR pulls:** Pull with `docker --config /nonexistent` so another app's expired credentials on the shared host cannot break public pulls.
- **Backup & zero-gap rollout:** `backup` (`hexfield-web --backup /data /backups`; local retention 30 days, min 7) runs via `docker compose run -T --rm --no-deps backup` before `docker compose up -d --no-build --wait --no-deps --remove-orphans app` because plain `up` stops the old server before dependencies run. Keep the compose `healthcheck` as the deploy gate; never add a curl polling loop in CI.
- **Rollback:** Only healthy releases overwrite `compose.yaml.good` and `.env.good`. Rollback runs `docker compose up -d --no-build --wait --no-deps --remove-orphans` without naming a service so it works across service renames. On SSH exit `255` (unknown outcome), fail without rolling back.
- **Adding a setting:** Update `.env.example`, `compose.yaml` (secrets use `${VAR:?}` with no default), the `image` job's smoke test, and the `deploy` job's `Write .env` step.
