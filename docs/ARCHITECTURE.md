# Eule Architecture

This document records the project-level decisions made before implementation.
Detailed API contracts and the feature/scope matrix are owned by follow-up
documents (`docs/API_CONTRACT.md`, `docs/FEATURE_MATRIX.md`).

## Goals

- Eule is a modern MotionEye-inspired camera hub in Rust: local V4L2
  camera management, live view, motion detection, snapshots/clips, and a
  self-contained web UI.
- Single self-hosted service with reproducible builds, strict lint gates, and
  a small operational surface.

## Stack and runtime decisions

- **Backend**: Rust with `axum` on `tokio`. All crates use edition 2024,
  toolchain pinned to `1.100.1`, and workspace lint policy (no `unsafe`,
  no `unwrap` in production, no library stdout/stderr printing).
- **Web UI**: static ES-module SPA served from `web/` by the backend, with SPA
  fallback (non-API GET requests fall back to `index.html`). No Node build
  toolchain is required for the served assets.
- **Local cameras**: one `ustreamer` subprocess per local V4L2 camera, managed
  by the axum backend and bound to loopback only. The hub proxies/serves the
  stream rather than exposing ustreamer directly.
- **Media processing**: `ffmpeg` child jobs (snapshots, clips, thumbnails) run
  with concurrency bounded by a semaphore so a burst of motion events cannot
  exhaust the host.
- **Persistence**: SQLite via `rusqlite` (bundled feature), stored under the
  runtime data directory. No external database service.
- **Auth**: authentication is enabled by default. First-run onboarding uses a
  one-time setup token stored in `~/.local/share/camera-hub/setup-token`
  (file mode `0600`) and is completed through `/setup`. There are no default
  credentials.

## Filesystem and deployment layout

- Runtime data: `~/.local/share/camera-hub/data`.
- Setup token: `~/.local/share/camera-hub/setup-token` (mode `0600`).
- Releases: `~/.local/share/camera-hub/releases/<sha>`, with
  `~/.local/share/camera-hub/current` pointing at the deployed release and
  `~/.local/share/camera-hub/data` holding persistent state.
- Deployment is release-based: the new build is started on port `8081`,
  verified, then promoted/cut over to port `8080`. Old services are disabled
  and retained for rollback until the new deployment is confirmed healthy.
- No repo slice changes the production host; deployment changes are separate,
  explicitly approved operations.

## Crate responsibilities

| Crate | Responsibility |
|-------|----------------|
| `hub-core` | Shared domain types, configuration and errors |
| `hub-store` | SQLite schema and persistence via `rusqlite` |
| `hub-auth` | Setup-token onboarding, sessions and authorization |
| `hub-capture` | V4L2 discovery, ustreamer supervision on loopback |
| `hub-motion` | Motion detection pipeline and event bookkeeping |
| `hub-media` | Snapshots, clips, media library, bounded `ffmpeg` jobs |
| `hub-integrations` | System monitor/logs, notifications (webhook, shell, email, Telegram) and uploads (FTP, FTPS, WebDAV) |
| `hub-api` | axum HTTP API, auth middleware, static SPA + fallback |
| `camera-hub` | Binary entry point and crate wiring |

## Repository gates

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`
- `cargo test --workspace --locked`
- `python3 scripts/check-size-budget.py` (production LOC/function budget)
- Shared policy: `.cargo/config.toml` caps build jobs at 2; `Cargo.lock` is
  committed; runtime data, secrets, media, backups and setup tokens are
  git-ignored.

## Contracts and scope

- The versioned API contract lives in `docs/API_CONTRACT.md`; the MotionEye
  parity and v1 scope matrix lives in `docs/FEATURE_MATRIX.md`.
- The web UI is documented in `docs/UI.md`; deployment, cutover and rollback
  are documented in `docs/DEPLOYMENT.md`.
