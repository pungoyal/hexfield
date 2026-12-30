# Contributing

Thanks for helping. A few things keep Hexfield easy to work on:

* **Minimal pinned dependencies.** Hexfield is a Rust crate (Edition 2024, `rustc 1.100.1+`)
  with a small, audited set of pinned Cargo dependencies (`Cargo.lock`, including bundled
  SQLite via `rusqlite`, Axum/Tokio HTTP, pure-Rust `p256` WebAuthn, and `flate2`/`tar`)
  and a plain HTML/CSS/JS browser client in `static/` with no build step or npm
  dependencies. Avoid adding new crates unnecessarily and keep the browser client
  build-free.
* **Tests and lint.** Run `git config core.hooksPath .githooks` once; the pre-commit hook
  then runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --locked`,
  and (with Node 26 installed) `node --test tests/js/*.test.mjs` and
  `node --check static/js/*.js static/sw.js`. To build the offline WASM engine locally, add
  `rustup target add wasm32-unknown-unknown` and run
  `cargo build --release --locked -p hexfield-wasm --target wasm32-unknown-unknown`. For changes
  to the browser client (`static/`), also run `node tools/e2e.mjs`, `node tools/e2e-accounts.mjs`,
  and `node tools/e2e-offline.mjs` against a running `hexfield-web` (needs Chrome or Chromium;
  accounts and offline Service Worker E2E require `http://localhost:<port>/`).
* **Saved games and seeds stay valid.** A saved game is a seed (the board), a list of
  decisions, and the chance outcomes drawn so far (v3), while v2 saves draw dice from the
  seed. Board generation keeps bit-for-bit CPython MT19937 compatibility (including
  129-bit+ seeds). A change to the rules or to how the board is dealt must not change what
  an existing save replays to. New rules go behind an option that is off by default.
* **Bot strength is measured, not guessed.** If a change is meant to make the bots
  stronger, show a `cargo run --release --bin selfplay -- ...` result whose 95% interval
  is above 50%.
* **Keep commits focused.** Describe what changed and why, and add a line to
  `CHANGELOG.md` for anything a player or self-hoster would notice.
