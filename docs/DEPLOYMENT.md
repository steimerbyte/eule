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
deploy on port `8081` first while the legacy stack keeps serving plain-HTTP
`8080`, then cut over with an explicit `--confirm`. Both the staged and live
hub serve **HTTPS only** on their single port (built-in TLS, local CA generated
by `deploy.sh`); after cutover the old `http://<host>:8080/` bookmarks no longer
work — use `https://<host>:8080/` and trust the local CA on client devices (see
[TLS / HTTPS](#tls--https)). The browser microphone for voice push-to-talk
requires a secure context, so HTTPS is mandatory for the voice feature. On a
host where the hub is already live post-cutover, `stage` + `cutover --confirm`
also performs a rolling upgrade between releases: the live hub is briefly
replaced by the staged `:8081` instance and then promoted back to `:8080`
(legacy units stay inactive).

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
  tls/                                  # 0700; local CA + server leaf, all 0600
    ca.key  ca.crt                      # local CA private key / public certificate
    server.key  server.crt              # server leaf signed by the local CA
~/.local/share/camera-hub-backups/<timestamp>/  # 0700
  ustreamer-web/          # copy of legacy webroot incl. snapshots/
  units/                  # legacy ustreamer-*.service unit files
  state/before.txt        # unit/port/release state before cutover
~/.config/systemd/user/camera-hub.service
~/.config/systemd/user/camera-hub.service.d/10-stage-8081.conf
```

Certificate and key files live only on the deployment host under
`~/.local/share/camera-hub/tls/`; never copy them into the repo, logs, tickets
or backups shared outside the host. `.gitignore` ignores `/tls/` as well.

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
| `CAMERA_HUB_TLS_CERT` | unit: `$HOME/.local/share/camera-hub/tls/server.crt` |
| `CAMERA_HUB_TLS_KEY` | unit: `$HOME/.local/share/camera-hub/tls/server.key` |
| `CAMERA_HUB_USTREAMER_BIN` | `$HOME/.local/bin/ustreamer` |
| `CAMERA_HUB_FFMPEG_BIN` | `/usr/bin/ffmpeg` |
| `CAMERA_HUB_TRUSTED_PROXIES` | (empty; comma-separated IP/CIDR reverse-proxy allowlist) |

When **both** `CAMERA_HUB_TLS_CERT` and `CAMERA_HUB_TLS_KEY` are set, the server
serves TLS-only HTTPS on `CAMERA_HUB_BIND` (same port: `8080` production,
`8081` stage), forces `Secure` session cookies and HSTS, and fails fast at
startup if either file is missing or unreadable. It never falls back to
plaintext HTTP when TLS is configured. Unset both variables to run plain HTTP
(for local development). The rendered unit always sets both paths so the
deployed service is HTTPS-only.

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
- On the deployment host: `openssl` (local CA + server certificate generation,
  no sudo required), `curl` (health checks), `systemctl --user`, `ss`; `ip` is
  used as fallback for LAN IP detection when `hostname -I` is unavailable.
- Rust toolchain pinned by the repo (`1.100.1`); all builds run under the
  global build lock with exactly 2 jobs and the shared target dir.

## Commands

Deployment configuration comes from environment variables; there are no
personal defaults in `deploy/deploy.sh`:

| Variable | Required | Default | Purpose |
|---|---|---|---|
| `CAMERA_HUB_DEPLOY_HOST` | yes | — | SSH target (`user@host`) of the deployment host |
| `CAMERA_HUB_PUBLIC_HOST` | no | host part of `CAMERA_HUB_DEPLOY_HOST` | Host/IP used in printed URLs (`https://<host>:8080/`, stage `:8081`) |
| `CAMERA_HUB_TLS_IP` | no | (empty) | Extra comma/space-separated IP SAN(s) for the generated server certificate; the remote host's detected IPs are always included (`--host-ip` adds more) |
| `CAMERA_HUB_BUILD_LOCK` | no | `/tmp/omp-global-build.lock` | Global build lock file |
| `CARGO_TARGET_DIR` | no | `$HOME/.cache/camera-hub-target` | Local Cargo target directory |

Additional options: `--regen-tls` re-issues the server leaf certificate (keeps
the existing local CA) on the next `stage`/`cutover`; `--host-ip <ip[,ip]>`
adds IP SANs (combined with `CAMERA_HUB_TLS_IP`). `--dry-run` never connects or
changes anything, including remote TLS files.

Run from the repo root (or any path; the script resolves its repo root):

```sh
export CAMERA_HUB_DEPLOY_HOST='user@host'
export CAMERA_HUB_PUBLIC_HOST='host'   # optional; defaults to the host part of the target

# Plan only — prints every local step and remote script, changes nothing.
deploy/deploy.sh stage --dry-run
deploy/deploy.sh cutover --dry-run
deploy/deploy.sh rollback --dry-run
deploy/deploy.sh status --dry-run

# 1. Build, upload, verify, switch current, ensure TLS certs, start staged hub
#    over HTTPS on :8081.
deploy/deploy.sh stage

# 2. Inspect and test the staged hub (legacy stack still on :8080 plain HTTP).
deploy/deploy.sh status
curl -kfsS "https://${CAMERA_HUB_PUBLIC_HOST}:8081/api/v1/health"

# 3. Promote to production over HTTPS on :8080. Stops/disables legacy units.
deploy/deploy.sh cutover --confirm

# 4. Verify after cutover (use --cacert once the CA is trusted on the client
#    instead of -k).
deploy/deploy.sh status
curl -kfsS "https://${CAMERA_HUB_PUBLIC_HOST}:8080/api/v1/health"
curl -ksS -o /dev/null -w '%{http_code}\n' "https://${CAMERA_HUB_PUBLIC_HOST}:8080/"

# Copy the public CA certificate to clients and trust it (never copy ca.key).
ssh "${CAMERA_HUB_DEPLOY_HOST}" 'cat ~/.local/share/camera-hub/tls/ca.crt' > ./eule-local-ca.crt

# Emergency rollback (also available as deploy/rollback.sh); restores the
# legacy plain-HTTP stack on :8080 and keeps hub data, releases and TLS certs.
deploy/deploy.sh rollback
```

`stage`, `cutover`, `rollback`, `status` are the only accepted subcommands;
running the script without a subcommand prints usage and exits non-zero.
`cutover` additionally requires `--confirm` (`-y`) and never runs automatically.
A missing `CAMERA_HUB_DEPLOY_HOST` is rejected with a clear error before any
remote operation. No command prints the setup token, private keys or other
secrets; only the public `ca.crt` path is printed.

## Stage

On a first-time migration from the legacy stack, `stage` is non-destructive.
On a post-cutover host (`camera-hub.service` active, `ustreamer-camera.service`
inactive), `stage` is a rolling upgrade: it stops the live hub, swaps in the
new release and TLS unit, starts the new release on `:8081` and health-checks
it (the staged hub owns `/dev/video0` while the old hub is stopped). Finish the
upgrade promptly with `cutover --confirm`, which promotes it back to `:8080`.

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
4. **Ensures TLS certificates** on the deployment host before upload/install:
   creates `~/.local/share/camera-hub/tls/` (`0700`) and generates the local CA
   and server leaf via `openssl` if absent (existing valid cert/key are kept;
   see [TLS / HTTPS](#tls--https)). `--dry-run` only prints this remote script
   and does not touch the host.
5. Extracts into `releases/.tmp-<sha>-$$`, verifies `sha256sum -c SHA256SUMS`,
   moves it to `releases/<sha>`, and atomically swaps `current` via
   `ln -sfn releases/<sha> current.next && mv -Tf current.next current`.
   Before stopping any prior staged or live hub it verifies all four TLS files
   exist.
6. Installs `camera-hub.service` with `__HUB_HOME__` replaced by the remote
   `$HOME` (including `CAMERA_HUB_TLS_CERT`/`CAMERA_HUB_TLS_KEY`), writes the
   stage drop-in `camera-hub.service.d/10-stage-8081.conf` overriding
   `CAMERA_HUB_BIND=0.0.0.0:8081`, reloads systemd and enables the unit.
7. Stops any previously running staged hub, checks port `8081` is free,
   starts `camera-hub.service`, waits up to 20 s for an HTTPS healthcheck on
   `https://127.0.0.1:8081/api/v1/health` (`curl -k`; plain-HTTP fallback is
   only used for an older binary that ignores the TLS env vars), and reports
   whether the legacy units are still active (first-time migration) or inactive
   (rolling upgrade).
8. Removes the uploaded incoming archive and unit copy.

Rolling-upgrade downtime: when a post-cutover hub is already live, `stage`
stops it and serves the staged release on `:8081` until `cutover --confirm`;
the host has brief downtime during both commands. The previous release stays
under `releases/`, and `cutover` records the `camera-hub.service` unit in its
backup; `rollback` still restores only the legacy plain-HTTP stack.

### Why the local camera is offline in first-time stage

The legacy `ustreamer-camera.service` still holds `/dev/video0` and port
`8080`. The staged hub on `8081` is intentionally not allowed to take the
device away. Its API, auth/setup flow, UI and media endpoints are testable on
`https://${CAMERA_HUB_PUBLIC_HOST}:8081/` (trust the local CA first or use
`curl -k`), but the hub-managed local camera will log failures to open
`/dev/video0` and stay offline; `/api/v1/cameras/{id}/snapshot` is unavailable
until cutover. The legacy UI remains fully functional on plain-HTTP
`http://${CAMERA_HUB_PUBLIC_HOST}:8080/`. During a first-time migration
`stage` never stops, disables, or reconfigures the `ustreamer-*` units. During
a rolling upgrade of a live hub, the staged instance owns `/dev/video0` because
the previous hub was stopped.

The unit is enabled during stage because the drop-in keeps it on `:8081`; if
the host reboots before cutover on a first-time migration, both stacks come up
(legacy on `8080`, staged hub on `8081` with local camera offline). On a
rolling upgrade, only the staged hub on `:8081` comes up until `cutover
--confirm` promotes it to `:8080`. Run `cutover --confirm` (or `rollback` to
return to the legacy stack) to leave the split state.

## Cutover

`deploy/deploy.sh cutover --confirm` runs the following on the deployment host:

0. **TLS ensure**: runs the same idempotent CA/leaf ensure step as `stage`
   before touching anything (it exits non-zero without stopping legacy units if
   `openssl` or certificate generation fails).
1. **Preflight**: requires `current/camera-hub` and
   `~/.config/systemd/user/camera-hub.service`; requires the unit to set
   `CAMERA_HUB_BIND=0.0.0.0:8080`, `CAMERA_HUB_TLS_CERT` and
   `CAMERA_HUB_TLS_KEY`, and `tls/server.crt`/`tls/server.key` to exist;
   requires the staged hub to answer `GET
   https://127.0.0.1:8081/api/v1/health` (`curl -k`, HTTP fallback for old
   binaries). For a first cutover the legacy `ustreamer-camera.service` must be
   active; for a rolling upgrade (legacy inactive) the staged hub must be
   running on `:8081`. If the legacy camera is already inactive and the hub is
   healthy on `:8080`, it reports "already live" and exits 0 (safe retry).
   Otherwise it aborts without changing anything.
2. **Backup** (`0700`): `~/.local/share/camera-hub-backups/<UTC
   timestamp>/` containing `ustreamer-web/` (HTML, `snapshots/index.json`, any
   JPEGs), `units/ustreamer-*.service`, and `state/before.txt` (release, unit
   active/enabled states, `:8080` listener). For a rolling upgrade it also
   copies `units/camera-hub.service` into the backup. TLS files are not copied
   into the backup; they stay in `~/.local/share/camera-hub/tls/` untouched.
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
5. **Free resources**: waits up to 15 s for `ustreamer` processes to vanish
   (`pgrep -x`) and for port `8080` (`ss`) and (via `fuser`) `/dev/video0` to
   have no holders. If anything is still busy, it stops and prints diagnostics;
   run `rollback` or inspect manually.
6. **Promote**: removes `camera-hub.service.d/10-stage-8081.conf`, reloads
   systemd, enables and starts `camera-hub.service` (unit env now binds
   `0.0.0.0:8080` with `CAMERA_HUB_TLS_CERT`/`CAMERA_HUB_TLS_KEY`, serving
   HTTPS-only).
7. **Verify**: polls `https://127.0.0.1:8080/api/v1/health` (`curl -k`, HTTP
   fallback for old binaries) for up to 30 s and requires `GET /` over HTTPS to
   return 2xx/3xx (SPA or setup redirect). On failure it prints
   `systemctl status`/journal tail and tells you to run `rollback`. After
   cutover, old `http://<host>:8080/` bookmarks fail; use
   `https://<host>:8080/` with the local CA trusted.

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
`https://${CAMERA_HUB_PUBLIC_HOST}:8080/setup` (or `:8081/setup` for the staged
hub; trust the local CA or accept the one-time browser warning), complete
onboarding (create admin credentials), log in, and verify live view, snapshot
and stream in the UI. Voice push-to-talk additionally needs the browser
microphone permission, which browsers only grant in a secure context (HTTPS).
The token file is owned by the app and mode `0600`. To issue a new token
later while the hub is running:

```sh
ssh "$CAMERA_HUB_DEPLOY_HOST" 'bash -lc "~/.local/share/camera-hub/current/camera-hub reset-setup-token"'
```

## Healthchecks, ports, and device conflicts

| Check | Command (on deployment host) | Expected |
|---|---|---|
| Staged health | `curl -kfsS https://127.0.0.1:8081/api/v1/health` | 200 JSON |
| Live health | `curl -kfsS https://127.0.0.1:8080/api/v1/health` | 200 JSON |
| Live UI | `curl -ksS -o /dev/null -w '%{http_code}' https://127.0.0.1:8080/` | 200 (or 3xx to `/setup`) |
| Staged UI | `curl -ksS -o /dev/null -w '%{http_code}' https://127.0.0.1:8081/` | 200 |
| TLS files | `ls -l ~/.local/share/camera-hub/tls/` | dir `0700`, 4 files `0600` |
| Ports | `ss -ltnp \| grep -E ':(8080\|8081)'` | only intended listener |
| Device holder | `fuser -v /dev/video0` | empty before start; ustreamer child after |
| Unit states | `systemctl --user status camera-hub.service` | active (running) |

`curl -k` skips verification for the local CA; once the CA is trusted on the
client, `curl --cacert ca.crt https://...` verifies normally. Plain HTTP on the
hub ports is expected to fail after cutover (`https://` is TLS-only); plain
HTTP on `:8080` only works again after `rollback` restores the legacy
`ustreamer-*` stack. `deploy/deploy.sh status` prints both `https://` and
`http://` health codes per port.

`/api/v1/health` is public; snapshot/stream endpoints require a logged-in
session and can only be checked interactively after setup. `/dev/video0`
conflicts are the main failure mode: only one process (the legacy
`ustreamer-camera` or the hub's ustreamer child) may hold it. `cutover` waits
for the legacy holder to exit and aborts if it does not.

## TLS / HTTPS

The deployed hub serves **HTTPS only** on its single bind port (`8080`
production, `8081` staged) with built-in TLS; there is no plaintext fallback.
`deploy/deploy.sh stage` and `cutover` run an idempotent `openssl` step on the
deployment host before starting/installing the unit:

- `~/.local/share/camera-hub/tls/` is created with mode `0700`.
- Local CA: `ca.key`/`ca.crt` (`0600`), RSA 2048, valid 3650 days (~10 years),
  subject `CN=Eule Local CA, O=Eule Local CA`, `basicConstraints=critical,CA:TRUE`,
  `keyUsage=critical,keyCertSign,cRLSign`.
- Server leaf: `server.key`/`server.crt` (`0600`), RSA 2048 signed by the local
  CA, subject `CN=Eule, O=Eule`, valid 825 days, `extendedKeyUsage=serverAuth`,
  `basicConstraints=critical,CA:FALSE`, `keyUsage=critical,digitalSignature,
  keyEncipherment`.
- SANs: `DNS:localhost`, `DNS:<hostname>` (and `DNS:<fqdn>` if available),
  `IP:127.0.0.1`, all global host IPs detected on the remote host via
  `hostname -I` (with `ip -o addr show scope global` fallback), plus any
  `--host-ip <ip[,ip]>` / `CAMERA_HUB_TLS_IP` values (IPv4 and IPv6 accepted).
- Idempotent: existing valid `ca.crt`/`ca.key`/`server.crt`/`server.key` are
  never overwritten by a re-deploy; if a file is missing, the missing piece
  (and leaf, when the CA was regenerated) is created. Use
  `deploy/deploy.sh stage --regen-tls` (or `cutover --regen-tls`) to re-issue
  the leaf with the existing CA, e.g. after the host IP changed (combine with
  `--host-ip`/`CAMERA_HUB_TLS_IP` if needed).
- `--dry-run` only prints the TLS script and never creates or changes remote
  certs; `status` is read-only and lists the TLS dir/files and modes.
- Failure to find `openssl` or to generate/sign aborts before the release is
  installed or legacy units are stopped (temp files cleaned up).

The rendered unit sets:

```ini
Environment="CAMERA_HUB_TLS_CERT=__HUB_HOME__/.local/share/camera-hub/tls/server.crt"
Environment="CAMERA_HUB_TLS_KEY=__HUB_HOME__/.local/share/camera-hub/tls/server.key"
```

When both env vars are set the server serves TLS-only on `CAMERA_HUB_BIND`
(fails fast if one is missing/unreadable), forces `Secure` session cookies and
HSTS. Do not remove them from the deployed unit; rollback stops the hub and
restores the legacy plain-HTTP stack, so only the legacy UI on `:8080` works
over HTTP after rollback.

### Trusting the local CA on client devices

The CA certificate is public; `ca.key` and `server.key` are private and must
stay on the deployment host (never commit, paste into logs/tickets, or copy to
clients). Copy only `ca.crt`:

```sh
ssh "${CAMERA_HUB_DEPLOY_HOST}" 'cat ~/.local/share/camera-hub/tls/ca.crt' > ./eule-local-ca.crt
```

- **Firefox**: Settings → Privacy & Security → Certificates → View
  Certificates → Authorities → Import → select `ca.crt`, trust for websites.
- **Chrome/Chromium (Linux)**: import into the NSS DB (`certutil -d
  sql:$HOME/.pki/nssdb -A -t "C,," -n "Eule Local CA" -i ca.crt`) or use the
  OS trust store (Chrome uses it on most platforms).
- **Linux system store (Debian/Ubuntu)**: copy to
  `/usr/local/share/ca-certificates/eule-local-ca.crt` and run
  `sudo update-ca-certificates`. On Arch: `sudo trust anchor ca.crt`.
- **macOS**: `sudo security add-trusted-cert -d -r trustRoot -k
  /Library/Keychains/System.keychain ca.crt` (or Keychain Access → System →
  import and set "Always Trust").
- **Android**: Settings → Security → Encryption & credentials → Install a
  certificate → CA certificate → select `ca.crt` (user-installed CA; some
  browsers use their own store).
- **iOS/iPadOS**: transfer `ca.crt` to the device, install the profile, then
  Settings → General → About → Certificate Trust Settings → enable full trust
  for "Eule Local CA".
- **curl/scripts**: `curl --cacert ./eule-local-ca.crt https://<host>:8080/...`
  (or `-k` for one-off local checks before trusting the CA).

If no client trust store is touched, browsers show a certificate warning; the
browser microphone is only available in a secure context, so accepting the
warning manually or using `localhost` is not enough for voice push-to-talk on
other clients — import the CA.

### CA backup and rotation

- Back up the whole `~/.local/share/camera-hub/tls/` directory owner-only
  (e.g. `tar -C ~/.local/share/camera-hub -czf - tls | ...` to encrypted/private
  storage). It contains private keys (`0600` under a `0700` dir); never put it
  in the git repo, the release archive, or shared backups.
- The CA is valid ~10 years and the leaf 825 days. Renew the leaf with
  `deploy/deploy.sh stage --regen-tls` (then `cutover --confirm` if already
  live); clients that trust the CA do not need changes.
- Rotate the CA by removing/renaming `ca.crt` and `ca.key` in
  `~/.local/share/camera-hub/tls/` on the host, then run
  `deploy/deploy.sh stage` (it generates a fresh CA and leaf; clients must
  import the new `ca.crt`). Rollback does not delete `tls/`, so the same CA and
  leaf are reused after a subsequent `stage`/`cutover`.

## Audio output prerequisites (host)

Voice output plays through the host's default PipeWire/PulseAudio sink; no
extra groups or system packages are installed by the deploy scripts:

- The deployment user's PipeWire/PulseAudio session must be running with a
  default sink set: check `pactl info` (shows "Default Sink") and
  `pactl list short sinks`; set one with `pactl set-default-sink <name>` (or
  `wpctl status`/`wpctl set-default <id>`). If the services are not running:
  `systemctl --user status pipewire pipewire-pulse wireplumber`.
- The hub discovers the sink via `pactl` and plays with
  `ffmpeg -f pulse` using the default sink (override the ffmpeg binary with
  `CAMERA_HUB_FFMPEG_BIN=/usr/bin/ffmpeg` in the unit). The unit must not
  override `XDG_RUNTIME_DIR`: the systemd user manager passes the session's
  `/run/user/<uid>` to the service, which is what PipeWire/PulseAudio needs
  (`systemctl --user show-environment | grep XDG_RUNTIME_DIR`). No
  `audio`/`pulse-access` supplementary groups are required for the user's own
  session.
- Browsers only grant microphone capture (voice push-to-talk) in a secure
  context, so clients must use `https://<host>:8080/` with the local CA trusted
  (or `http://localhost` on the host itself).
- If playback fails, inspect `journalctl --user -u camera-hub.service` for
  `pactl`/`ffmpeg` errors and verify `pactl info` works in the same user
  session (e.g. `systemctl --user show-environment`).

## systemd unit and hardening

`deploy/camera-hub.service` (`WantedBy=default.target`, user service) is a
template whose `__HUB_HOME__` placeholder is rendered with the remote user's
`$HOME` at stage time:

- `ExecStart=.../current/camera-hub serve`; `Restart=on-failure`,
  `RestartSec=3`; `StartLimitBurst=5` / `StartLimitIntervalSec=60` (in `[Unit]`).
- TLS env: `CAMERA_HUB_TLS_CERT=.../tls/server.crt` and
  `CAMERA_HUB_TLS_KEY=.../tls/server.key` (rendered paths under
  `~/.local/share/camera-hub`); the server fails fast if either is missing or
  unreadable. `XDG_RUNTIME_DIR` is inherited from the user manager for
  PipeWire/PulseAudio access (see [Audio output prerequisites (host)](#audio-output-prerequisites-host)).
- `KillMode=control-group`, `TimeoutStopSec=15`: stopping the unit also stops
  hub-managed `ustreamer`/`ffmpeg` children before legacy services restart.
  `rollback` explicitly verifies no `camera-hub`/`ustreamer` processes and a
  free port `8080` before starting the legacy stack.
- `StandardOutput=journal` / `StandardError=journal` (journald) plus the app
  file log.
- `NoNewPrivileges=true`, `PrivateTmp=true`, `ProtectSystem=strict`,
  `ReadWritePaths=$HOME/.local/share/camera-hub` (includes `tls/`, whose
  `0600` owner files are readable by the service user; and optional
  `-$HOME/.config/camera-hub` if it exists; all rendered from `__HUB_HOME__`).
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
- Limits and memory tuning: `TasksMax=64`, `LimitNOFILE=1024`,
  `MemoryHigh=640M` (soft reclaim threshold, raised from `512M` to give
  voice/TTS and ffmpeg playback bursts headroom before throttling),
  `MemoryMax=1G` (hard cap), `CPUQuota=200%`, `Nice=5`.

User services need lingering so they start without an interactive login (check
with `loginctl show-user <user> -p Linger` → `Linger=yes`).

## Rollback

`deploy/deploy.sh rollback` (or `deploy/rollback.sh`) is safe in both states:

- Pre-cutover (legacy stack still active): stops and disables
  `camera-hub.service`, leaves the running legacy camera alone, ensures all
  legacy units are enabled/active and `http://127.0.0.1:8080/` returns 200.
- Post-cutover: restores any missing legacy unit files from the latest backup
  in `~/.local/share/camera-hub-backups/`, stops and disables
  `camera-hub.service` (removing the TLS-enabled unit from service), removes
  any stage drop-in, waits for `camera-hub.service` to become inactive and
  disabled, verifies no `camera-hub` process and no `ustreamer` child process
  remain, waits for port `8080` to be free, then `systemctl --user enable` +
  `start` the three legacy units (the old stack is plain HTTP, no TLS env) and
  verifies each is active and `http://127.0.0.1:8080/` returns 200.

Rollback restores the old plain-HTTP stack on `:8080`: `https://` on `:8080`
stops working and `http://<host>:8080/` works again. It preserves all hub data
(`data/`), releases (`releases/`), `current`, `setup-token`, the TLS
directory (`tls/` with CA and leaf, so a later `stage`/`cutover` reuses the same
certificate), and the legacy webroot/backups. It does not delete anything. The
installed `camera-hub.service` stays on disk disabled with its TLS env; the
next `stage` re-installs it and re-enables TLS on `:8081`/`:8080`. Rollback
does not run the TLS ensure step; if `tls/` is missing, `stage`/`cutover`
recreates it before starting the hub.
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
   `CAMERA_HUB_*` env in the unit, setup token permissions, missing or
   unreadable `tls/server.crt`/`tls/server.key` (the server fails fast when TLS
   is enabled), or a certificate SAN/trust mismatch on clients (check
   `openssl x509 -in ~/.local/share/camera-hub/tls/server.crt -noout -ext
   subjectAltName`; use `https://` and trust `ca.crt`). For audio failures see
   [Audio output prerequisites (host)](#audio-output-prerequisites-host).
3. If the service is unhealthy or the UI/camera cannot be restored quickly,
   run `deploy/deploy.sh rollback` (legacy units were only disabled, never
   deleted) and confirm `http://${CAMERA_HUB_PUBLIC_HOST}:8080/` returns 200
   (the legacy stack serves plain HTTP again). The hub release, data and TLS
   certs remain on disk for debugging.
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

`deploy/deploy.sh status` is read-only and reports the `current`
symlink/release, stage drop-in presence, the `tls/` directory and the four
CA/leaf files with modes (or missing markers), active/enabled state of
`camera-hub.service` and the three legacy units, listeners on `8080`/`8081`,
health codes on both ports for both `https://` and `http://`, state directory
permissions (`setup-token` mode), the latest backups, and the last 20/10
journal lines for the hub and legacy camera.
