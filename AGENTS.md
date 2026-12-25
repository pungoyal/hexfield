# Working on Hexfield

Read CONTRIBUTING.md first: minimal pinned dependencies (zero browser build step), seeds
and saves stay valid, bot strength is measured. The rules below are for CI, the image, the
deploy and dependencies; README's "Deploying hex.vaari.dev" says how they fit together.

These rules follow the build, deploy and dependency principles in
https://gist.github.com/pungoyal/85b5f6c693b98267d5939c55caa9ba04. Where Hexfield departs
from them, it is on purpose:

- No registry login or `docker logout` on the server: the GHCR package is public, and the
  pull runs with `--config /nonexistent` so that a login another app left on the shared
  server (an expired token is refused even for a public image) can't break it.
- Rust, not Node: `rustfmt` and `clippy` instead of Biome, Cargo and `Cargo.lock` instead
  of pnpm and `packageManager`, `rustc` handles typechecking, and the hook is turned on
  with `git config core.hooksPath .githooks` instead of a `prepare` script. Node 26 is
  used only to run the build-free browser client's unit, syntax, and Playwright E2E checks.
- No database server and no migrations: `backup` (`hexfield-web --backup /data /backups`)
  tars the games and takes SQLite's online backup of `accounts.db` into
  `hexfield-YYYYMMDDTHHMMSSZ.tar.gz`.
- The healthcheck uses `hexfield-web --healthcheck` (a built-in HTTP probe to
  `127.0.0.1:8765/healthz` with a 2 s timeout), because the slim Debian runtime image has
  no `curl` or `wget`. Keep a slim Debian runtime (not scratch/distroless) so `sh`, `tar`,
  and `ls` remain available for CI smoke checks and manual backup restores.
- The gist's `verify` is the `test` job, since the ruleset requires `test`, `browser` and `image`.
- The `.env` step also refuses a host key shorter than 16 characters, as the server does.
- Backups stay on the server's disk, kept 30 days and never fewer than 7: they guard against
  a bad release, not against losing the VM.
- The `image` job holds `packages`, `id-token` and `attestations` write on pull requests too:
  job permissions can't depend on the branch, and splitting the push into its own job would
  mean building twice. Only steps limited to `main` use them.

## Deploy

- The deploy is two files, `compose.yaml` and `.env`, and one command
  (`docker compose up --wait`). CI renders `.env` from the `oracle-cloud` environment, with
  `APP_IMAGE=ghcr.io/pungoyal/hexfield:<short sha>` first. All branching, including the
  rollback, stays in CI. The deploy step does not have to match the gist; change it where
  Hexfield needs something different.
- Keep logic off the server: no scripts, polling loops, downloads, `mkdir` or `sudo`, and no
  registry login (the package is public). If the server needs to know something, it goes
  in one of the two files.
- Deploy one compose file that publishes no host port: the server is shared, and Caddy
  reaches the `app` service as `hexfield:8765`, its alias on the edge network.
  `compose.override.yaml` only adds the loopback port for local use and is never copied to
  the server.
- The app's compose healthcheck is the deploy gate. Never add a curl loop to CI.
- `backup` runs before the server on every `up`. Keep it: updates merge and deploy
  themselves, so a manual backup step would be skipped. The deploy runs it on its own
  (`run --rm --no-deps backup`) and then `up --no-deps app`, because `up` alone stops the
  old server before running its dependencies.
- The rollback goes to the `*.good` files, kept only after a healthy release. It runs `up`
  without naming a service, so it works whatever the services in those files are called. An
  ssh exit of 255 means the outcome is unknown: fail without rolling back.
- A change to what is stored (accounts.db's schema, the saved-game format) must not break
  the release running now: the old server keeps serving while the new one starts, and a
  rolled-back image runs on whatever the new one wrote. Stop reading something in one
  release; remove it in a later one.
- A new setting is one line in each of `.env.example`, `compose.yaml`, the `image` job's smoke
  test and the deploy job's `Write .env` step. Secrets use `${VAR:?}` in compose, never a default.

## CI

- The ruleset on `main` requires `test`, `browser` and `image`. Keep those job names, and
  put new checks inside them rather than in a new job nobody requires.
- `image` is the only build. It runs on every event; login, push and the attestation run
  only on `main`. One tag: the full commit sha, also passed in as `HEXFIELD_BUILD`.
- `permissions: contents: read` at the top, more only per job; `persist-credentials: false`
  on every checkout; `timeout-minutes` on every job.

## Dependencies

- Every action is pinned to a commit sha with `# vX.Y.Z`, every Docker base image (builder
  and runtime) to a digest, and every Rust dependency via `Cargo.lock`. A tool installed in
  a `run:` line gets a `# renovate:` comment (see `PLAYWRIGHT_VERSION`).
- Renovate (renovate.json) is the only updater. Don't bump by hand what it would bump; if
  it's wrong, fix renovate.json.
- Keep Cargo, Docker, and GitHub Actions rules in `renovate.json` aligned (7-day
  `minimumReleaseAge` except Docker digests, automerge short of a major, `0.x` minors
  ungrouped and un-automerged, `lockFileMaintenance` automerged). The slim Debian runtime
  image must match the Rust builder image's glibc series.

## Code and docs

- Lint and format with rustfmt and clippy (`cargo fmt --check && cargo clippy --all-targets -- -D warnings`);
  the pre-commit hook in `.githooks` runs them along with `cargo test` and the Node JS
  checks. Use `#[rustfmt::skip]` only where the layout means something (`BEGINNER_TILES`
  in `src/constants.rs`).
- Prefer one atomic SQL statement to read-then-write (see `Accounts::used_at` in
  `src/web/accounts.rs`).
- Comment only what the code can't say: why, or what not to change back. No
  "keep in step with X": make it one source instead.
- Update README, CONTRIBUTING, CHANGELOG, `.env.example` and this file in the same pull request as
  the change they describe. A doc that no longer matches the code is a bug.
- Pull request titles state the end state; commit bodies give the why.
