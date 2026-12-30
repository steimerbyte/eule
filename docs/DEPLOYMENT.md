# Eule Deployment Runbook

Target host: the deployment host configured through `CAMERA_HUB_DEPLOY_HOST`
(`user@host`; the reference host uses a fish login shell, so remote scripts are
piped to `bash -s`). `CAMERA_HUB_PUBLIC_HOST` (default: host part of
`CAMERA_HUB_DEPLOY_HOST`) is used for printed URLs. The legacy camera stack on
that host is:

- `ustreamer-camera.service` — `/dev/video0` MJPEG stream on `0.0.0.0:8080`,
  static UI `~/.local/share/ustreamer-web`
- `ustreamer-motion.service` — motion detector polling the legacy stream
- `ustreamer-system-stats.service` — system stats JSON for the legacy UI

`camera-hub` replaces all three units and becomes the sole owner of
`/dev/video0` via hub-managed `ustreamer` children. The migration is staged:
deploy on port `8081` first while the legacy stack keeps serving `8080`, then
cut over with an explicit `--confirm`.

## Release layout on the deployment host

```
~/.local/share/camera-hub/
  releases/<full-git-sha>/
    camera-hub            # release binary (0755)
    web/                  # static SPA
    README.md             # optional
    docs/FEATURE_MATRIX.md# optional if present in repo
    SHA256SUMS            # sha256sum -c verifies the release contents
  current -> releases/<full-git-sha>   # atomic symlink
  data/                                 # SQLite DB, media, cache, logs
  setup-token                           # first-run token (0600, app-managed)
~/.local/share/camera-hub-backups/<timestamp>/  # 0700
  ustreamer-web/          # copy of legacy webroot incl. snapshots/
  units/                  # legacy ustreamer-*.service unit files
  state/before.txt        # unit/port/release state before cutover
~/.config/systemd/user/camera-hub.service
~/.config/systemd/user/camera-hub.service.d/10-stage-8081.conf
```

The service unit is `deploy/camera-hub.service` in this repo. It is a template:
`__HUB_HOME__` is replaced with the remote user's `$HOME` by
`deploy/deploy.sh stage` when installing the unit, so all effective paths
resolve under the deploying user's home directory (for example
`$HOME/.local/share/camera-hub`). `deploy/deploy.sh` derives its remote paths
from `$HOME` as well; no host, user, or home directory is hard-coded. Override
the deployment target and local build settings through the environment
variables listed under [Commands](#commands).

## Binary contract used by the unit

`camera-hub serve` is the default subcommand; `reset-setup-token` and
`version` also exist.

| Env var | Default (binary) / unit value |
|---|---|
| `CAMERA_HUB_BIND` | `0.0.0.0:8080` (`0.0.0.0:8081` via stage drop-in) |
| `CAMERA_HUB_DATA_DIR` | `$HOME/.local/share/camera-hub/data` |
| `CAMERA_HUB_WEB_DIR` | `$HOME/.local/share/camera-hub/current/web` |
| `CAMERA_HUB_SETUP_TOKEN_PATH` | `$HOME/.local/share/camera-hub/setup-token` |
| `CAMERA_HUB_USTREAMER_BIN` | `$HOME/.local/bin/ustreamer` |
| `CAMERA_HUB_FFMPEG_BIN` | `/usr/bin/ffmpeg` |
| `CAMERA_HUB_TRUSTED_PROXIES` | (empty; comma-separated IP/CIDR reverse-proxy allowlist) |

The binary derives its `$HOME` defaults at runtime; the rendered unit sets the
same paths explicitly. Application logs go to journald
(`StandardOutput=journal`, `StandardError=journal`) and, if implemented by the
server, to `${CAMERA_HUB_DATA_DIR}/logs/hub.log`.

## Prerequisites (workstation)

- Clean git checkout on the release commit (the `stage` command refuses a dirty
  working tree so `releases/<sha>` matches the built sources).
- `web/index.html` present (static SPA assets).
- `flock`, `ssh`/`scp` with key auth to `$CAMERA_HUB_DEPLOY_HOST`
  (`BatchMode=yes`), `tar`, `sha256sum`.
- Rust toolchain pinned by the repo (`1.100.1`); all builds run under the
  global build lock with exactly 2 jobs and the shared target dir.

## Commands

Deployment configuration comes from environment variables; there are no
personal defaults in `deploy/deploy.sh`:

| Variable | Required | Default | Purpose |
|---|---|---|---|
| `CAMERA_HUB_DEPLOY_HOST` | yes | — | SSH target (`user@host`) of the deployment host |
| `CAMERA_HUB_PUBLIC_HOST` | no | host part of `CAMERA_HUB_DEPLOY_HOST` | Host/IP used in printed URLs (`http://<host>:8080/`) |
| `CAMERA_HUB_BUILD_LOCK` | no | `/tmp/omp-global-build.lock` | Global build lock file |
| `CARGO_TARGET_DIR` | no | `$HOME/.cache/camera-hub-target` | Local Cargo target directory |

Run from the repo root (or any path; the script resolves its repo root):

```sh
export CAMERA_HUB_DEPLOY_HOST='user@host'
export CAMERA_HUB_PUBLIC_HOST='host'   # optional; defaults to the host part of the target

# Plan only — prints every local step and remote script, changes nothing.
deploy/deploy.sh stage --dry-run
deploy/deploy.sh cutover --dry-run
deploy/deploy.sh rollback --dry-run
deploy/deploy.sh status --dry-run

# 1. Build, upload, verify, switch current, start staged hub on :8081.
deploy/deploy.sh stage

# 2. Inspect and test the staged hub (legacy stack still on :8080).
deploy/deploy.sh status
curl -fsS "http://${CAMERA_HUB_PUBLIC_HOST}:8081/api/v1/health"

# 3. Promote to production on :8080. Stops/disables legacy units.
deploy/deploy.sh cutover --confirm

# 4. Verify after cutover.
deploy/deploy.sh status
curl -fsS "http://${CAMERA_HUB_PUBLIC_HOST}:8080/api/v1/health"
curl -sS -o /dev/null -w '%{http_code}\n' "http://${CAMERA_HUB_PUBLIC_HOST}:8080/"

# Emergency rollback (also available as deploy/rollback.sh).
deploy/deploy.sh rollback
```

`stage`, `cutover`, `rollback`, `status` are the only accepted subcommands;
running the script without a subcommand prints usage and exits non-zero.
`cutover` additionally requires `--confirm` (`-y`) and never runs automatically.
A missing `CAMERA_HUB_DEPLOY_HOST` is rejected with a clear error before any
remote operation. No command prints the setup token or other secrets.

## Stage (non-destructive)

`deploy/deploy.sh stage`:

1. Verifies a clean worktree and `web/index.html`.
2. Builds the release binary:
   ```sh
   flock /tmp/omp-global-build.lock -c \
     'CARGO_TARGET_DIR=$HOME/.cache/camera-hub-target CARGO_BUILD_JOBS=2 cargo build --release --locked'
   ```
   and takes `$HOME/.cache/camera-hub-target/release/camera-hub` (or
   `$CARGO_TARGET_DIR/release/camera-hub` when overridden).
3. Resolves the remote `$HOME` via SSH, creates
   `~/.local/share/camera-hub/.incoming/` on the deployment host, packages
   `camera-hub`, `web/`, `README.md`, `docs/FEATURE_MATRIX.md` (if present)
   and generates `SHA256SUMS`; uploads the archive and the
   `deploy/camera-hub.service` template to `.incoming/`.
4. Extracts into `releases/.tmp-<sha>-$$`, verifies `sha256sum -c SHA256SUMS`,
   moves it to `releases/<sha>`, and atomically swaps `current` via
   `ln -sfn releases/<sha> current.next && mv -Tf current.next current`.
5. Installs `camera-hub.service` with `__HUB_HOME__` replaced by the remote
   `$HOME`, writes the stage drop-in
   `camera-hub.service.d/10-stage-8081.conf` overriding
   `CAMERA_HUB_BIND=0.0.0.0:8081`, reloads systemd and enables the unit.
6. Stops any previously running staged hub, checks port `8081` is free,
   starts `camera-hub.service`, waits up to 20 s for
   `http://127.0.0.1:8081/api/v1/health`, and confirms the legacy units are
   still active.
7. Removes the uploaded incoming archive and unit copy.

Safety guard: if `camera-hub.service` is active while
`ustreamer-camera.service` is inactive, the deployment is considered live
(post-cutover) and `stage` refuses to run so it cannot disrupt production on
`:8080`.

### Why the local camera is offline in stage

The legacy `ustreamer-camera.service` still holds `/dev/video0` and port
`8080`. The staged hub on `8081` is intentionally not allowed to take the
device away. Its API, auth/setup flow, UI and media endpoints are testable on
`http://${CAMERA_HUB_PUBLIC_HOST}:8081/`, but the hub-managed local camera will
log failures to open `/dev/video0` and stay offline;
`/api/v1/cameras/{id}/snapshot` is unavailable until cutover. The legacy UI
remains fully functional on
`http://${CAMERA_HUB_PUBLIC_HOST}:8080/`. `stage` never stops, disables, or
reconfigures the `ustreamer-*` units.

The unit is enabled during stage because the drop-in keeps it on `:8081`; if
the host reboots before cutover, both stacks come up (legacy on `8080`, staged
hub on `8081` with local camera offline). That is harmless but still staged;
run `cutover --confirm` or `rollback` to leave the split state.

## Cutover

`deploy/deploy.sh cutover --confirm` runs the following on the deployment host:

1. **Preflight**: requires `current/camera-hub` and
   `~/.config/systemd/user/camera-hub.service`; requires the legacy
   `ustreamer-camera.service` to be active and the staged hub to answer
   `GET http://127.0.0.1:8081/api/v1/health`. If the legacy camera is already
   inactive and hub is healthy on `:8080`, it reports "already live" and exits
   0 (safe retry). Otherwise it aborts without changing anything.
2. **Backup** (`0700`): `~/.local/share/camera-hub-backups/<UTC
   timestamp>/` containing `ustreamer-web/` (HTML, `snapshots/index.json`, any
   JPEGs), `units/ustreamer-*.service`, and `state/before.txt` (release, unit
   active/enabled states, `:8080` listener).
3. **Stop the staged hub**: `systemctl --user stop camera-hub.service` and
   wait until inactive. This happens before legacy units are stopped so the
   staged hub's managed ustreamer child cannot grab `/dev/video0` the moment
   the legacy process releases it. `KillMode=control-group` takes the child
   down with the unit.
4. **Stop/disable legacy units**: `ustreamer-motion.service`,
   `ustreamer-system-stats.service`, then `ustreamer-camera.service` via
   `systemctl --user disable --now`; unit files stay in
   `~/.config/systemd/user/` for rollback. Verifies all three are inactive and
   disabled.
5. **Free resources**: confirms no `ustreamer` process remains (`pgrep -x`),
   waits up to 15 s for port `8080` (`ss`) and (via `fuser`) for
   `/dev/video0` to have no holders. If anything is still busy, it stops and
   prints diagnostics; run `rollback` or inspect manually.
6. **Promote**: removes `camera-hub.service.d/10-stage-8081.conf`, reloads
   systemd, enables and starts `camera-hub.service` (unit env now binds
   `0.0.0.0:8080`).
7. **Verify**: polls `/api/v1/health` on `127.0.0.1:8080` for up to 30 s and
   requires `GET /` to return 2xx/3xx (SPA or setup redirect). On failure it
   prints `systemctl status`/journal tail and tells you to run `rollback`.

### Legacy snapshots

Legacy `motion-YYYYMMDD-HHMMSS.jpg` files (if any) are preserved intact in the
timestamped backup under `ustreamer-web/snapshots/` and in the original
`~/.local/share/ustreamer-web/`. They are **not** auto-imported into hub media
because hub media is organized per camera id
(`<media_root>/<camera_id>/<YYYY-MM-DD>/pictures/...`) and camera ids only
exist after hub setup. They can be copied manually into the right camera/day
folder after setup; the backup is the source of truth. Currently there are no
snapshot JPEGs, only `snapshots/index.json`.

## Initial authentication setup

Auth is enabled by default; there are no default credentials. After cutover
(also available in stage on `:8081`):

```sh
ssh "$CAMERA_HUB_DEPLOY_HOST" 'bash -lc "cat ~/.local/share/camera-hub/setup-token"'
```

Read the token locally, never paste it into logs/tickets, then open
`http://${CAMERA_HUB_PUBLIC_HOST}:8080/setup`, complete onboarding (create
admin credentials), log in, and verify live view, snapshot and stream in the
UI. The token file is owned by the app and mode `0600`. To issue a new token
later while the hub is running:

```sh
ssh "$CAMERA_HUB_DEPLOY_HOST" 'bash -lc "~/.local/share/camera-hub/current/camera-hub reset-setup-token"'
```

## Healthchecks, ports, and device conflicts

| Check | Command (on deployment host) | Expected |
|---|---|---|
| Staged health | `curl -fsS http://127.0.0.1:8081/api/v1/health` | 200 JSON |
| Live health | `curl -fsS http://127.0.0.1:8080/api/v1/health` | 200 JSON |
| Live UI | `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8080/` | 200 (or 3xx to `/setup`) |
| Staged UI | `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8081/` | 200 |
| Ports | `ss -ltnp \| grep -E ':(8080\|8081)'` | only intended listener |
| Device holder | `fuser -v /dev/video0` | empty before start; ustreamer child after |
| Unit states | `systemctl --user status camera-hub.service` | active (running) |

`/api/v1/health` is public; snapshot/stream endpoints require a logged-in
session and can only be checked interactively after setup. `/dev/video0`
conflicts are the main failure mode: only one process (the legacy
`ustreamer-camera` or the hub's ustreamer child) may hold it. `cutover` waits
for the legacy holder to exit and aborts if it does not.

## systemd unit and hardening

`deploy/camera-hub.service` (`WantedBy=default.target`, user service) is a
template whose `__HUB_HOME__` placeholder is rendered with the remote user's
`$HOME` at stage time:

- `ExecStart=.../current/camera-hub serve`; `Restart=on-failure`,
  `RestartSec=3`; `StartLimitBurst=5` / `StartLimitIntervalSec=60` (in `[Unit]`).
- `KillMode=control-group`, `TimeoutStopSec=15`: stopping the unit also stops
  hub-managed `ustreamer`/`ffmpeg` children before legacy services restart.
  `rollback` explicitly verifies no `camera-hub`/`ustreamer` processes and a
  free port `8080` before starting the legacy stack.
- `StandardOutput=journal` / `StandardError=journal` (journald) plus the app
  file log.
- `NoNewPrivileges=true`, `PrivateTmp=true`, `ProtectSystem=strict`,
  `ReadWritePaths=$HOME/.local/share/camera-hub` (and optional
  `-$HOME/.config/camera-hub` if it exists; both rendered from `__HUB_HOME__`).
- `ProtectProc=invisible` and `ProcSubset=pid` hide other users' `/proc/<pid>`
  entries (including `/proc/<pid>/cmdline`, where ffmpeg input URLs may contain
  network camera credentials) and non-process proc files. They are supported by
  modern systemd (v247+) and require per-mount `hidepid=` support in the kernel.
  Caveat: systemd still documents and applies `ProtectProc`/`ProcSubset` only
  for system services; in a per-user unit (`systemctl --user`) they are accepted
  syntax but silently ignored (verified on systemd 263). They take effect if the
  unit is installed as a system service with `User=<deploy-user>`.
- `UMask=0077` makes every file created by the service owner-only (SQLite
  database and `-wal`/`-shm` sidecars, `hub.log`/`hub.log.1`, media and
  cache). The binary also tightens existing DB/WAL/SHM and log files to `0600`
  on open, independent of the process umask. Existing deployments should
  tighten old state files once: `chmod 0600` on `data/hub.sqlite3*` and
  `data/logs/hub.log*` (and `chmod 0700 data data/logs` if stricter directories
  are wanted).
- **Do not set `PrivateDevices=true`**: the hub-managed ustreamer child needs
  `/dev/video0`. `ProtectSystem=strict` only makes filesystems read-only; it
  does not restrict `/dev`.
- Limits: `TasksMax=64`, `LimitNOFILE=1024`, `MemoryHigh=512M`,
  `MemoryMax=1G`, `CPUQuota=200%`, `Nice=5`.

User services need lingering so they start without an interactive login (check
with `loginctl show-user <user> -p Linger` → `Linger=yes`).

## Rollback

`deploy/deploy.sh rollback` (or `deploy/rollback.sh`) is safe in both states:

- Pre-cutover (legacy stack still active): stops and disables
  `camera-hub.service`, leaves the running legacy camera alone, ensures all
  legacy units are enabled/active and `http://127.0.0.1:8080/` returns 200.
- Post-cutover: restores any missing legacy unit files from the latest backup
  in `~/.local/share/camera-hub-backups/`, stops and disables
  `camera-hub.service`, removes any stage drop-in, waits for
  `camera-hub.service` to become inactive and disabled, verifies no
  `camera-hub` process and no `ustreamer` child process remain, waits for port
  `8080` to be free, then `systemctl --user enable` + `start` the three legacy
  units and verifies each is active and `http://127.0.0.1:8080/` returns 200.

Rollback preserves all hub data (`data/`), releases (`releases/`), `current`,
`setup-token`, and the legacy webroot/backups. It does not delete anything.
If rollback reports a lingering process or busy port, inspect with
`deploy/deploy.sh status`, `ss -ltnp`, and `pgrep -a -x ustreamer`, then stop
the stray process and re-run rollback (the script fails safe rather than
starting legacy ustreamer on an occupied port).

Post-rollback validation:

```sh
ssh "$CAMERA_HUB_DEPLOY_HOST" 'bash -lc "
  systemctl --user is-active ustreamer-camera.service ustreamer-motion.service ustreamer-system-stats.service
  systemctl --user is-active camera-hub.service || true
  curl -s -o /dev/null -w \"%{http_code}\n\" http://127.0.0.1:8080/
  fuser -v /dev/video0
"'
```

## If camera-hub fails after cutover

1. Check status/logs from the workstation:
   `deploy/deploy.sh status` (or on the host:
   `journalctl --user -u camera-hub.service -n 100 --no-pager`).
2. Common causes: `/dev/video0` still held by a leftover ustreamer process,
   another process on `:8080`, missing/incorrect `web/` in the release, missing
   `CAMERA_HUB_*` env in the unit, or setup token permissions.
3. If the service is unhealthy or the UI/camera cannot be restored quickly,
   run `deploy/deploy.sh rollback` (legacy units were only disabled, never
   deleted) and confirm `http://${CAMERA_HUB_PUBLIC_HOST}:8080/` returns 200.
   The hub release and data remain on disk for debugging.
4. If `cutover` failed because `/` returned an unexpected status or
   `/api/v1/health` never became ready, it already prints the rollback command;
   run it.
5. Restore individual legacy files manually from
   `~/.local/share/camera-hub-backups/<timestamp>/ustreamer-web/` if needed.

## Backup and restore of legacy state

Backups are created automatically at the start of every cutover and never
deleted by these scripts. To list or inspect them on the deployment host:

```sh
ssh "$CAMERA_HUB_DEPLOY_HOST" 'bash -lc "ls -1dt ~/.local/share/camera-hub-backups/*/ ; cat ~/.local/share/camera-hub-backups/<ts>/state/before.txt"'
```

Manual restore of the old web UI (only if rollback cannot start legacy units):

```sh
ssh "$CAMERA_HUB_DEPLOY_HOST" 'bash -lc "
  cp -a ~/.local/share/camera-hub-backups/<ts>/ustreamer-web/. ~/.local/share/ustreamer-web/
  cp -a ~/.local/share/camera-hub-backups/<ts>/units/. ~/.config/systemd/user/
  systemctl --user daemon-reload
"'
```

## Status

`deploy/deploy.sh status` reports the `current` symlink/release, stage drop-in
presence, active/enabled state of `camera-hub.service` and the three legacy
units, listeners on `8080`/`8081`, health codes on both ports, state directory
permissions (`setup-token` mode), the latest backups, and the last 20/10
journal lines for the hub and legacy camera.
