# Eule

**Eule** – Selbstgehostete Kameraüberwachung mit Weitblick. A modern
MotionEye-inspired camera hub in Rust: manage local V4L2 and network cameras,
detect motion, record snapshots and clips, generate timelapses, send
notifications and upload media, and serve a self-hosted German web UI from a
single service.

The product name is Eule; the historical `camera-hub`/`hub-*` crate,
binary, environment, API and path identifiers remain for compatibility.

Status: v1 feature scope is implemented across the workspace crates (see
[`docs/FEATURE_MATRIX.md`](docs/FEATURE_MATRIX.md) for the implemented,
adapted, deferred and excluded rows). The motion detector is a simple
frame-diff engine adapted from MotionEye, not the Motion C daemon.

## Repository layout

| Path | Purpose |
|------|---------|
| `crates/hub-core` | Shared domain types, settings, validation and errors |
| `crates/hub-store` | SQLite persistence (rusqlite) |
| `crates/hub-auth` | Setup-token onboarding, login sessions, CSRF, API keys and authorization |
| `crates/hub-capture` | V4L2 discovery, camera supervision and loopback ustreamer children |
| `crates/hub-motion` | Simple frame-diff motion detection pipeline and events |
| `crates/hub-media` | Snapshots, clips, timelapse, media library, bounded ffmpeg jobs |
| `crates/hub-integrations` | System monitor/logs, notifications (webhook, shell, email, Telegram) and uploads (FTP, FTPS, WebDAV) |
| `crates/hub-api` | axum HTTP API, auth middleware, static SPA serving and fallback |
| `crates/camera-hub` | Server binary entry point (`serve`, `reset-setup-token`, `version`, `help`) |
| `web/` | Complete static German ES-module SPA (no npm build, no CDN) |
| `deploy/` | systemd user unit and staged deployment/rollback helper |
| `docs/` | API contract, feature matrix, architecture, deployment, UI and UI evidence |
| `scripts/` | Repo checks (`check-size-budget.py`) |
| `.forgejo/workflows/` | CI gates (fmt, size budget, clippy, tests) |

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for design decisions and
[`AGENTS.md`](AGENTS.md) for the branch, worktree and build-lock workflow.

## Quickstart (development)

Toolchain: Rust `1.100.1` (pinned in `rust-toolchain.toml`), edition 2024,
`Cargo.lock` committed. Cargo is capped at 2 build jobs via `.cargo/config.toml`.

Gates:

```sh
# Format
cargo fmt --all --check

# Lint (warnings are errors)
cargo clippy --workspace --all-targets --locked -- -D warnings

# Tests
cargo test --workspace --locked

# File/function size budget
python3 scripts/check-size-budget.py
```

On the workstation, run Cargo under the global build lock with the shared
target directory (see `AGENTS.md`):

```sh
flock /tmp/omp-global-build.lock -c 'CARGO_TARGET_DIR="$HOME/.cache/camera-hub-target" CARGO_BUILD_JOBS=2 cargo check --workspace --locked'
```

Build and run the server:

```sh
flock /tmp/omp-global-build.lock -c 'CARGO_TARGET_DIR="$HOME/.cache/camera-hub-target" CARGO_BUILD_JOBS=2 cargo build --release --locked'
target/release/camera-hub serve
```

`serve` is also the default subcommand. Configuration is environment-only (no
CLI flags); defaults are derived from `$HOME` at runtime, so override them as
needed:

| Env var | Default | Purpose |
|---------|---------|---------|
| `CAMERA_HUB_BIND` | `0.0.0.0:8080` | Listen address |
| `CAMERA_HUB_DATA_DIR` | `$HOME/.local/share/camera-hub/data` | SQLite DB, media, logs |
| `CAMERA_HUB_WEB_DIR` | `$HOME/.local/share/camera-hub/current/web` | Static SPA directory |
| `CAMERA_HUB_SETUP_TOKEN_PATH` | `$HOME/.local/share/camera-hub/setup-token` | First-run token file (mode `0600`) |
| `CAMERA_HUB_TLS_CERT` | (unset) | PEM certificate path; with `CAMERA_HUB_TLS_KEY` serves HTTPS on `CAMERA_HUB_BIND` and `308`-redirects plaintext HTTP on that port (deployed unit sets `tls/server.crt`) |
| `CAMERA_HUB_TLS_KEY` | (unset) | PEM private key paired with `CAMERA_HUB_TLS_CERT`; startup fails fast if either file is missing/unreadable |
| `CAMERA_HUB_USTREAMER_BIN` | `$HOME/.local/bin/ustreamer` | ustreamer binary |
| `CAMERA_HUB_FFMPEG_BIN` | `/usr/bin/ffmpeg` | ffmpeg binary |
| `CAMERA_HUB_V4L2_CTL_BIN` | `v4l2-ctl` | v4l2-ctl binary |
| `CAMERA_HUB_TRUSTED_PROXIES` | (empty) | Comma-separated IP/CIDR peers allowed to set `X-Forwarded-For`, `X-Real-IP`, `X-Forwarded-Proto` and `Forwarded` |

Development run pointing at the working tree's `web/` and a scratch data dir:

```sh
CAMERA_HUB_BIND=127.0.0.1:8080 \
CAMERA_HUB_DATA_DIR=/tmp/camera-hub-dev \
CAMERA_HUB_WEB_DIR="$PWD/web" \
CAMERA_HUB_SETUP_TOKEN_PATH=/tmp/camera-hub-dev/setup-token \
target/release/camera-hub serve
```

Then open `http://127.0.0.1:8080/` (SPA fallback serves `index.html`, and
`/setup` handles first-run onboarding) and check `http://127.0.0.1:8080/api/v1/health`.
The same binary also provides `reset-setup-token` and `version`/`--version`.

## Auth and first-run setup

- Authentication is enabled by default; there are no default credentials.
- First-run onboarding happens at `/setup` using the one-time token file at
  `CAMERA_HUB_SETUP_TOKEN_PATH` (default
  `~/.local/share/camera-hub/setup-token`, mode `0600`). The token is never
  logged; only its path is.
- Sessions use an HttpOnly `SameSite=Lax` session cookie and a CSRF token for
  cookie-authenticated mutations. API keys (`ch_` prefix, hashed at rest) use
  `Authorization: Bearer` or `X-API-Key` and are restricted from
  backup/restore, user/auth management, API-key management and settings dump.
- Roles are `admin` and read-only `guest`; auth-off mode (anonymous admin) is
  an explicit opt-in requiring the current admin password.
- `camera-hub reset-setup-token` rotates the token and clears users, sessions,
  API keys and auth settings so `/setup` can create a new admin.

## Deployment summary

Full runbook: [`docs/DEPLOYMENT.md`](docs/DEPLOYMENT.md). Host layout on the
deployment host: `~/.local/share/camera-hub/{releases/<sha>,current,data}` with
the release binary, `web/`, `README.md`, `docs/FEATURE_MATRIX.md` and
`SHA256SUMS`; runtime data lives in `~/.local/share/camera-hub/data`. The
systemd user unit is `deploy/camera-hub.service`, a template whose
`__HUB_HOME__` placeholder is replaced with the remote user's `$HOME` by
`deploy/deploy.sh stage`.

`deploy/deploy.sh` requires `CAMERA_HUB_DEPLOY_HOST` (SSH target `user@host`;
`CAMERA_HUB_PUBLIC_HOST` optionally overrides the host shown in printed URLs)
and supports `stage`, `cutover --confirm`, `rollback` and `status`:

- `stage` builds under the global lock, uploads/verifies the release, swaps
  `current`, and starts `camera-hub.service` on port `8081` while the legacy
  ustreamer stack keeps serving `8080`.
- `cutover --confirm` backs up legacy state, stops/disables the legacy units
  (`ustreamer-camera`, `ustreamer-motion`, `ustreamer-system-stats`), clears
  `/dev/video0` and port `8080`, then promotes the hub to `8080` and verifies
  `/api/v1/health` and `/`.
- `rollback` restores the legacy stack on `8080` and keeps all hub data,
  releases, `current`, setup token and backups intact.
- Backups are written automatically at the start of every cutover to
  `~/.local/share/camera-hub-backups/<timestamp>/` (mode `0700`) containing
  the legacy webroot/snapshots, legacy unit files and `state/before.txt`; they
  are never deleted by the scripts.

## Feature matrix summary

[`docs/FEATURE_MATRIX.md`](docs/FEATURE_MATRIX.md) maps every scanned MotionEye
capability plus new Eule capabilities. In short:

- Implemented/adapted: local V4L2 and network (RTSP/HTTP/MJPEG) cameras,
  MJPEG stream proxy, still images, movies, timelapse, simple frame-diff
  motion detection with a static 32×18 mask, schedules, webhook/shell/email/
  Telegram notifications, FTP/FTPS/WebDAV uploads, custom actions, media
  browser, admin/guest auth with login/setup failed-attempt rate limiting,
  system stats, logs and backup/restore.
- Deferred (owner sign-off required): RTMP netcams, V4L2 hardware controls,
  cloud OAuth uploads (Google Drive/Photos, Dropbox), S3, SFTP, SMB mounts,
  remote MotionEye federation, full UI localization, trusted-proxy allowlist,
  configurable session expiry, HEAD/ETag.
- Excluded: Raspberry Pi MMAL, motionEyeOS system management, Motion daemon
  tuning parity, smart adaptive mask, `PASSWORD_HOOK`, host power controls.

## Web UI and clean view

`web/` is a complete static German ES-module SPA with no npm build, CDN or
external assets. Routes: `/login`, `/setup`, `/live`, `/live/:id`, `/cameras`,
`/cameras/:id/:tab`, `/media`, `/automations` and `/system`; details are in
[`docs/UI.md`](docs/UI.md).

The Live view includes a clean/zen button (`UI ausblenden`) that opens a
full-viewport black stage with the camera stream (or a 2 s snapshot fallback
when the stream fails), wheel/pointer/pinch zoom and pan, keyboard shortcuts
and an auto-fading HUD with `Beenden`/`Esc`/`F` exit. Static design boards and
judgment notes are in [`docs/ui/JUDGMENT.md`](docs/ui/JUDGMENT.md) and
[`docs/ui/prerenders/`](docs/ui/prerenders/); real-browser screenshots are in
[`docs/screenshots/`](docs/screenshots/).

## Documentation

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — architecture decisions and crate responsibilities
- [`docs/API_CONTRACT.md`](docs/API_CONTRACT.md) — versioned `/api/v1` API contract
- [`docs/FEATURE_MATRIX.md`](docs/FEATURE_MATRIX.md) — MotionEye parity/scope matrix
- [`docs/UI.md`](docs/UI.md) — German SPA routes, components and UI evidence
- [`docs/ui/JUDGMENT.md`](docs/ui/JUDGMENT.md) — UI judgment and SVG prerender pass
- [`docs/DEPLOYMENT.md`](docs/DEPLOYMENT.md) — release deployment, cutover, rollback and backups
- [`docs/SECURITY.md`](docs/SECURITY.md) — repository privacy/secret policy and publication checklist
- [`AGENTS.md`](AGENTS.md) — contributor and agent workflow

## License

MIT — see [`LICENSE`](LICENSE).
