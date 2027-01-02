#!/usr/bin/env bash
# camera-hub release deployment helper for the deployment host.
#
#   stage    build + upload release, point `current` at it, ensure a local CA
#            and TLS server certificate, start hub over HTTPS on :8081
#            (legacy ustreamer-* units and their :8080 UI stay untouched)
#   cutover  backup legacy state, stop/disable legacy units, run hub over HTTPS
#            on :8080
#   rollback stop/disable hub, restore legacy ustreamer stack (plain HTTP) on
#            :8080; hub TLS certs and data are preserved
#   status   show units, ports, release symlink, TLS files and journal lines
#
# Nothing is changed without an explicit subcommand; cutover additionally
# requires --confirm. --dry-run prints the planned steps/scripts without
# executing anything locally or remotely.
set -euo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)

REMOTE_HOST=${CAMERA_HUB_DEPLOY_HOST:-}
PUBLIC_HOST=${CAMERA_HUB_PUBLIC_HOST:-}
BUILD_LOCK=${CAMERA_HUB_BUILD_LOCK:-/tmp/omp-global-build.lock}
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-${HOME:-.}/.cache/camera-hub-target}
SSH_OPTS=(-o BatchMode=yes -o ConnectTimeout=5)
TLS_EXTRA_IPS=${CAMERA_HUB_TLS_IP:-}

DRY_RUN=0
CONFIRM=0
REGEN_TLS=0
COMMAND=""
WORKDIR=""

usage() {
  cat <<'USAGE'
Usage: deploy/deploy.sh <command> [options]

Commands:
  stage     Build release (global lock, jobs=2), upload and verify checksum,
            atomically switch ~/.local/share/camera-hub/current, ensure a local
            CA + server certificate under ~/.local/share/camera-hub/tls/,
            install and enable camera-hub.service, start it over HTTPS on
            0.0.0.0:8081 without touching legacy ustreamer-* units, healthcheck
            /api/v1/health over HTTPS.
  cutover   Requires --confirm. Ensure TLS certs, back up legacy state/webroot/
            units, stop and disable legacy ustreamer-* units, remove stage
            drop-in, restart camera-hub over HTTPS on 0.0.0.0:8080, verify
            /api/v1/health and /.
  rollback  Stop and disable camera-hub.service, verify no hub/ustreamer child
            processes remain and port 8080 is free, re-enable/start legacy
            ustreamer-* units (plain HTTP) and verify http://127.0.0.1:8080/
            returns 200. Hub data, releases and TLS certs are preserved.
  status    Show unit states, ports 8080/8081, current release, TLS files,
            health checks and journal.

Options:
  --dry-run, -n          Print planned steps and remote scripts; change nothing.
  --confirm, -y          Required for cutover (confirms stopping legacy services).
  --regen-tls            Re-issue the server certificate (keeps existing CA).
  --host-ip <ip[,ip]>    Extra IP SAN(s) for the generated server certificate;
                         combined with auto-detected remote host IPs and
                         CAMERA_HUB_TLS_IP.
  -h, --help             Show this help.

Environment:
  CAMERA_HUB_DEPLOY_HOST   Required remote target, e.g. user@host.
  CAMERA_HUB_PUBLIC_HOST   Host/IP shown in printed URLs (defaults to the
                           host part of CAMERA_HUB_DEPLOY_HOST).
  CAMERA_HUB_TLS_IP        Extra comma/space-separated IP SAN(s) for the
                           generated server certificate (optional; the remote
                           host's `hostname -I` IPs are always included).
  CAMERA_HUB_BUILD_LOCK    Local build lock file (default /tmp/omp-global-build.lock).
  CARGO_TARGET_DIR         Local Cargo target dir (default $HOME/.cache/camera-hub-target).
USAGE
}

cleanup() {
  if [[ -n "$WORKDIR" && -d "$WORKDIR" ]]; then
    rm -rf -- "$WORKDIR"
  fi
}
trap cleanup EXIT

run_remote_script() {
  local label=$1 script=$2
  if (( DRY_RUN )); then
    printf '\n[dry-run] %s (on %s):\n' "$label" "$REMOTE_HOST"
    printf '%s\n' "$script" | sed 's/^/    /'
  else
    printf '==> %s\n' "$label"
    ssh "${SSH_OPTS[@]}" "$REMOTE_HOST" 'bash -s' <<<"$script"
  fi
}

resolve_remote_home() {
  local remote_home
  remote_home=$(ssh "${SSH_OPTS[@]}" "$REMOTE_HOST" 'printf "%s" "$HOME"')
  if [[ -z "$remote_home" || "$remote_home" != /* ]]; then
    echo "ERROR: could not resolve an absolute remote HOME on $REMOTE_HOST" >&2
    exit 1
  fi
  printf '%s' "${remote_home%/}"
}

# Shared remote helper: health probes. HTTPS is expected once TLS is enabled
# (self-signed local CA, so -k); plain HTTP is only a fallback for an older
# binary/unit that ignores the TLS env vars during a rolling upgrade.
remote_health_helpers() {
  cat <<'REMOTE'
health_code() {
  local port=$1 scheme=$2 code
  if [[ "$scheme" == https ]]; then
    code=$(curl -k -sS -o /dev/null -w '%{http_code}' --max-time 3 "https://127.0.0.1:$port/api/v1/health" 2>/dev/null || true)
  else
    code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 3 "http://127.0.0.1:$port/api/v1/health" 2>/dev/null || true)
  fi
  printf '%s' "$code"
}
probe_hub_health() {
  local port=$1 code
  code=$(health_code "$port" https)
  if [[ "$code" == 2?? ]]; then return 0; fi
  code=$(health_code "$port" http)
  if [[ "$code" == 2?? ]]; then return 0; fi
  return 1
}
fetch_root_code() {
  local port=$1 code
  code=$(curl -k -sS -o /dev/null -w '%{http_code}' --max-time 5 "https://127.0.0.1:$port/" 2>/dev/null || true)
  if [[ -n "$code" && "$code" != "000" ]]; then
    printf '%s' "$code"
    return 0
  fi
  curl -sS -o /dev/null -w '%{http_code}' --max-time 5 "http://127.0.0.1:$port/" 2>/dev/null || true
}
REMOTE
}

# Shared remote helper: idempotent local CA + leaf certificate management under
# ~/.local/share/camera-hub/tls/ (dir 0700, all PEM files 0600 owner-only).
# Existing valid cert/key are never overwritten unless --regen-tls (leaf only).
remote_tls_helpers() {
  cat <<'REMOTE'
is_ip_token() {
  local token=$1
  if [[ "$token" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]]; then return 0; fi
  if [[ "$token" =~ ^[0-9a-fA-F]*:[0-9a-fA-F:]*$ ]]; then return 0; fi
  return 1
}
tls_fail() {
  local tmp=$1 message=$2
  rm -rf -- "$tmp"
  echo "ERROR: $message" >&2
  exit 1
}
run_openssl() {
  local tmp=$1 action=$2
  shift 2
  if ! openssl "$@" 2>"$tmp/openssl.err"; then
    cat "$tmp/openssl.err" >&2 || true
    tls_fail "$tmp" "failed to $action"
  fi
}
detect_host_ips() {
  hostname -I 2>/dev/null || true
  if command -v ip >/dev/null 2>&1; then
    ip -o addr show scope global 2>/dev/null | awk '{print $4}' | cut -d/ -f1 || true
  fi
}
ensure_tls_certs() {
  local base=$1 regen=$2 extra_ips=$3
  local tls_dir=$base/tls
  local ca_crt=$tls_dir/ca.crt ca_key=$tls_dir/ca.key
  local srv_crt=$tls_dir/server.crt srv_key=$tls_dir/server.key
  install -d -m 0700 "$tls_dir"
  chmod 0700 "$tls_dir"
  if ! command -v openssl >/dev/null 2>&1; then
    echo "ERROR: openssl not found on deployment host; cannot create TLS certificates" >&2
    exit 1
  fi
  local ca_ok=0 leaf_ok=0
  if [[ -s "$ca_crt" && -s "$ca_key" ]] \
     && openssl x509 -checkend 86400 -noout -in "$ca_crt" >/dev/null 2>&1 \
     && openssl pkey -in "$ca_key" -noout >/dev/null 2>&1; then
    ca_ok=1
  fi
  if [[ "$ca_ok" -eq 1 && -s "$srv_crt" && -s "$srv_key" ]] \
     && openssl verify -CAfile "$ca_crt" "$srv_crt" >/dev/null 2>&1 \
     && openssl x509 -checkend 86400 -noout -in "$srv_crt" >/dev/null 2>&1 \
     && openssl pkey -in "$srv_key" -noout >/dev/null 2>&1; then
    leaf_ok=1
  fi
  if [[ "$ca_ok" -eq 1 && "$leaf_ok" -eq 1 && "$regen" != "1" ]]; then
    chmod 0600 "$ca_crt" "$ca_key" "$srv_crt" "$srv_key"
    echo "TLS: keeping existing CA and server certificate in $tls_dir"
    echo "TLS: CA certificate: $ca_crt (copy to client devices and trust it)"
    return 0
  fi
  local tmp
  tmp=$(mktemp -d "$tls_dir/.tmp-XXXXXX")
  if [[ "$ca_ok" -ne 1 ]]; then
    # Missing or partial CA: create a fresh CA and re-sign the leaf below.
    run_openssl "$tmp" "generate local CA" req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
      -keyout "$tmp/ca.key" -out "$tmp/ca.crt" \
      -subj "/CN=Eule Local CA/O=Eule Local CA" \
      -addext "basicConstraints=critical,CA:TRUE" \
      -addext "keyUsage=critical,keyCertSign,cRLSign"
    install -m 0600 "$tmp/ca.key" "$ca_key"
    install -m 0600 "$tmp/ca.crt" "$ca_crt"
    # Old leaf is signed by the previous CA; drop it before re-signing so a
    # failed signing leaves a missing leaf (reissued next run), not a mismatch.
    rm -f "$srv_crt" "$srv_key"
    echo "TLS: generated local CA $ca_crt (valid 10 years)"
  fi
  local san_entries="DNS:localhost"
  add_san() {
    case ",$san_entries," in
      *",$1,"*) ;;
      *) san_entries="$san_entries,$1" ;;
    esac
  }
  add_san "IP:127.0.0.1"
  local host_name fqdn detected_ip
  host_name=$(hostname 2>/dev/null || true)
  if [[ -n "$host_name" ]]; then add_san "DNS:$host_name"; fi
  fqdn=$(hostname -f 2>/dev/null || true)
  if [[ -n "$fqdn" ]]; then add_san "DNS:$fqdn"; fi
  for detected_ip in $(detect_host_ips); do
    if is_ip_token "$detected_ip"; then add_san "IP:$detected_ip"; fi
  done
  local -a extra_list=()
  if [[ -n "$extra_ips" ]]; then
    read -r -a extra_list <<< "${extra_ips//,/ }"
    if [[ ${#extra_list[@]} -gt 0 ]]; then
      for detected_ip in "${extra_list[@]}"; do
        if [[ -z "$detected_ip" ]]; then continue; fi
        if ! is_ip_token "$detected_ip"; then
          tls_fail "$tmp" "CAMERA_HUB_TLS_IP/--host-ip entry is not an IP address: $detected_ip"
        fi
        add_san "IP:$detected_ip"
      done
    fi
  fi
  run_openssl "$tmp" "generate server key/CSR" req -new -newkey rsa:2048 -nodes -sha256 \
    -keyout "$tmp/server.key" -out "$tmp/server.csr" \
    -subj "/CN=Eule/O=Eule"
  cat > "$tmp/server.ext" <<EXT
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=$san_entries
EXT
  run_openssl "$tmp" "sign server certificate" x509 -req -in "$tmp/server.csr" \
    -CA "$ca_crt" -CAkey "$ca_key" -sha256 -days 825 \
    -set_serial "0x$(openssl rand -hex 16)" \
    -extfile "$tmp/server.ext" -out "$tmp/server.crt"
  install -m 0600 "$tmp/server.key" "$srv_key"
  install -m 0600 "$tmp/server.crt" "$srv_crt"
  rm -rf -- "$tmp"
  chmod 0600 "$ca_crt" "$ca_key" "$srv_crt" "$srv_key"
  echo "TLS: generated server certificate for $san_entries (valid 825 days)"
  echo "TLS: CA certificate: $ca_crt (copy to client devices and trust it)"
}
REMOTE
}

script_tls_ensure() {
  printf '%s\n' "$(remote_tls_helpers)"
  printf 'REGEN_TLS=%s\n' "$REGEN_TLS"
  printf 'TLS_EXTRA_IPS=%q\n' "$TLS_EXTRA_IPS"
  cat <<'REMOTE'
set -euo pipefail
umask 077
BASE=$HOME/.local/share/camera-hub
ensure_tls_certs "$BASE" "$REGEN_TLS" "$TLS_EXTRA_IPS"
REMOTE
}

script_stage_prepare() {
  cat <<'REMOTE'
set -euo pipefail
BASE=$HOME/.local/share/camera-hub
umask 022
mkdir -p "$BASE/releases" "$BASE/data" "$BASE/.incoming"
chmod 0700 "$BASE/.incoming"
REMOTE
}

script_stage_finalize() {
  local sha=$1 script
  script=$(cat <<'REMOTE'
set -euo pipefail
umask 022
if [[ -z "${HOME:-}" || "$HOME" != /* ]]; then
  echo "ERROR: remote HOME must be an absolute path" >&2
  exit 1
fi
BASE=$HOME/.local/share/camera-hub
UNIT_DIR=$HOME/.config/systemd/user
SHA=@SHA@
INCOMING="$BASE/.incoming"
ARCHIVE="$INCOMING/$SHA.tar.gz"
UNIT_SRC="$INCOMING/camera-hub.service"

if systemctl --user is-active --quiet camera-hub.service \
   && ! systemctl --user is-active --quiet ustreamer-camera.service; then
  echo "note: post-cutover camera-hub is live on :8080; staging upgrade on :8081 stops it briefly."
fi
for f in "$ARCHIVE" "$UNIT_SRC"; do
  if [[ ! -f "$f" ]]; then
    echo "ERROR: missing uploaded file $f" >&2
    exit 1
  fi
done
TLS_DIR="$BASE/tls"
for f in ca.crt ca.key server.crt server.key; do
  if [[ ! -s "$TLS_DIR/$f" ]]; then
    echo "ERROR: missing TLS file $TLS_DIR/$f; TLS certificate setup did not run" >&2
    exit 1
  fi
done

# Stop any prior staged hub before swapping the release directory.
systemctl --user stop camera-hub.service 2>/dev/null || true

TMP="$BASE/releases/.tmp-$SHA-$$"
rm -rf -- "$TMP"
mkdir -p "$TMP"
tar -xzf "$ARCHIVE" -C "$TMP"
( cd "$TMP" && sha256sum -c SHA256SUMS >/dev/null )
chmod 0755 "$TMP" "$TMP/camera-hub"
chmod 0644 "$TMP/SHA256SUMS"

# Atomic release switch: replace releases/<sha> then symlink via rename.
rm -rf -- "$BASE/releases/$SHA"
mv "$TMP" "$BASE/releases/$SHA"
ln -sfn "releases/$SHA" "$BASE/current.next"
mv -Tf "$BASE/current.next" "$BASE/current"
mkdir -p "$BASE/data"

install -d -m 0755 "$UNIT_DIR" "$UNIT_DIR/camera-hub.service.d"
unit_tmp="$UNIT_DIR/camera-hub.service.tmp.$$"
while IFS= read -r line || [[ -n "$line" ]]; do
  printf '%s\n' "${line//__HUB_HOME__/$HOME}"
done < "$UNIT_SRC" > "$unit_tmp"
install -m 0644 "$unit_tmp" "$UNIT_DIR/camera-hub.service"
rm -f "$unit_tmp"
cat > "$UNIT_DIR/camera-hub.service.d/10-stage-8081.conf" <<'DROPIN'
[Service]
Environment=CAMERA_HUB_BIND=0.0.0.0:8081
DROPIN
systemctl --user daemon-reload
systemctl --user enable camera-hub.service >/dev/null

if ss -ltnH | awk '{print $4}' | grep -qE '[:.]8081$'; then
  echo "ERROR: port 8081 is still in use; not starting staged hub" >&2
  ss -ltnp 2>/dev/null | grep -E '[:.]8081[[:space:]]' >&2 || true
  exit 1
fi

systemctl --user start camera-hub.service
healthy=0
for _ in $(seq 1 20); do
  if probe_hub_health 8081; then
    healthy=1
    break
  fi
  if ! systemctl --user is-active --quiet camera-hub.service; then
    break
  fi
  sleep 1
done
if [[ "$healthy" -ne 1 ]]; then
  echo "ERROR: staged camera-hub healthcheck failed on https://127.0.0.1:8081/api/v1/health (HTTP fallback also failed)" >&2
  systemctl --user status --no-pager --lines=0 camera-hub.service >&2 || true
  journalctl --user -u camera-hub.service -n 40 --no-pager >&2 || true
  exit 1
fi

# Stage is non-destructive: legacy units must still be running.
for u in ustreamer-camera.service ustreamer-motion.service ustreamer-system-stats.service; do
  if systemctl --user is-active --quiet "$u"; then
    echo "legacy $u: active (untouched)"
  else
    echo "WARNING: legacy $u is not active (stage did not modify it)" >&2
  fi
done
rm -f "$ARCHIVE" "$UNIT_SRC"
echo "staged release $SHA over HTTPS on port 8081 (CA: $TLS_DIR/ca.crt)"
REMOTE
)
  script="$(remote_health_helpers)"$'\n'"$script"
  printf '%s\n' "${script//@SHA@/$sha}"
}

script_cutover() {
  local script
  script=$(cat <<'REMOTE'
set -euo pipefail
umask 077
BASE=$HOME/.local/share/camera-hub
BACKUP_ROOT=$HOME/.local/share/camera-hub-backups
OLD_WEBROOT=$HOME/.local/share/ustreamer-web
UNIT_DIR=$HOME/.config/systemd/user
OLD_UNITS=(ustreamer-motion.service ustreamer-system-stats.service ustreamer-camera.service)

if [[ ! -x "$BASE/current/camera-hub" ]]; then
  echo "ERROR: no deployed release at $BASE/current/camera-hub; run stage first" >&2
  exit 1
fi
if [[ ! -f "$UNIT_DIR/camera-hub.service" ]]; then
  echo "ERROR: $UNIT_DIR/camera-hub.service missing; run stage first" >&2
  exit 1
fi
if ! grep -q 'CAMERA_HUB_BIND=0.0.0.0:8080' "$UNIT_DIR/camera-hub.service"; then
  echo "ERROR: $UNIT_DIR/camera-hub.service does not set CAMERA_HUB_BIND=0.0.0.0:8080; run stage first" >&2
  exit 1
fi
if ! grep -q 'CAMERA_HUB_TLS_CERT=' "$UNIT_DIR/camera-hub.service" \
   || ! grep -q 'CAMERA_HUB_TLS_KEY=' "$UNIT_DIR/camera-hub.service"; then
  echo "ERROR: $UNIT_DIR/camera-hub.service does not set CAMERA_HUB_TLS_CERT/CAMERA_HUB_TLS_KEY; run stage first" >&2
  exit 1
fi
for f in server.crt server.key; do
  if [[ ! -s "$BASE/tls/$f" ]]; then
    echo "ERROR: missing TLS file $BASE/tls/$f; run deploy/deploy.sh stage first" >&2
    exit 1
  fi
done

old_camera_active=0
if systemctl --user is-active --quiet ustreamer-camera.service; then
  old_camera_active=1
fi
hub_active=0
if systemctl --user is-active --quiet camera-hub.service; then
  hub_active=1
fi

upgrade_existing_hub=0
if [[ "$old_camera_active" -eq 0 ]]; then
  if [[ "$hub_active" -eq 1 ]] && probe_hub_health 8080; then
    echo "camera-hub is already live and healthy on port 8080; nothing to cut over."
    exit 0
  fi
  if [[ "$hub_active" -eq 1 ]] && probe_hub_health 8081; then
    upgrade_existing_hub=1
    echo "detected post-cutover hub upgrade: staged release is healthy on :8081; promoting to :8080."
  else
    echo "ERROR: legacy ustreamer-camera.service is inactive and camera-hub is neither healthy on :8080 nor staged on :8081; inspect with deploy/deploy.sh status or rollback." >&2
    exit 1
  fi
fi

# Require a healthy staged hub before touching any running stack.
if [[ "$hub_active" -eq 0 ]] || ! probe_hub_health 8081; then
  echo "ERROR: staged camera-hub is not healthy on https://127.0.0.1:8081/api/v1/health (HTTP fallback also failed); run stage first" >&2
  exit 1
fi

if [[ ! -e /dev/video0 ]]; then
  echo "WARNING: /dev/video0 not present; hub will start without a local camera" >&2
fi

# Back up legacy state, webroot (incl. snapshots) and unit files before changes.
TS=$(date -u +%Y%m%dT%H%M%SZ)
BACKUP="$BACKUP_ROOT/$TS"
if [[ -e "$BACKUP" ]]; then
  BACKUP="$BACKUP_ROOT/$TS-$$"
fi
mkdir -p "$BACKUP_ROOT" "$BACKUP/units" "$BACKUP/state"
chmod 0700 "$BACKUP_ROOT" "$BACKUP"
if [[ -d "$OLD_WEBROOT" ]]; then
  cp -a "$OLD_WEBROOT" "$BACKUP/ustreamer-web"
fi
for u in "${OLD_UNITS[@]}"; do
  if [[ -f "$UNIT_DIR/$u" ]]; then
    cp -a "$UNIT_DIR/$u" "$BACKUP/units/$u"
  fi
done
if [[ "$upgrade_existing_hub" -eq 1 && -f "$UNIT_DIR/camera-hub.service" ]]; then
  cp -a "$UNIT_DIR/camera-hub.service" "$BACKUP/units/camera-hub.service"
fi
{
  echo "timestamp=$TS"
  echo "release=$(readlink -f "$BASE/current" 2>/dev/null || true)"
  echo "old_units:"
  for u in "${OLD_UNITS[@]}"; do
    printf '  %s active=%s enabled=%s\n' "$u" \
      "$(systemctl --user is-active "$u" 2>/dev/null || true)" \
      "$(systemctl --user is-enabled "$u" 2>/dev/null || true)"
  done
  echo "port_8080:"
  ss -ltnp 2>/dev/null | grep -E '[:.]8080[[:space:]]' || true
} > "$BACKUP/state/before.txt"
legacy_snapshots=0
if [[ -d "$OLD_WEBROOT/snapshots" ]]; then
  legacy_snapshots=$(find "$OLD_WEBROOT/snapshots" -type f -name '*.jpg' 2>/dev/null | wc -l | tr -d ' ')
fi
echo "backup: $BACKUP (legacy snapshot JPEGs: $legacy_snapshots)"
if [[ "$legacy_snapshots" -gt 0 ]]; then
  echo "NOTE: $legacy_snapshots legacy snapshots are preserved in $BACKUP/ustreamer-web/snapshots; they are not auto-imported into hub media (see docs/DEPLOYMENT.md)."
fi

# Stop the staged hub first so its managed ustreamer child cannot grab
# /dev/video0 while the legacy units release it.
systemctl --user stop camera-hub.service
for _ in $(seq 1 15); do
  if ! systemctl --user is-active --quiet camera-hub.service; then break; fi
  sleep 1
done
if systemctl --user is-active --quiet camera-hub.service; then
  echo "ERROR: staged camera-hub did not stop cleanly; run deploy/deploy.sh rollback" >&2
  exit 1
fi

# Stop and disable legacy units (unit files stay in place for rollback).
for u in "${OLD_UNITS[@]}"; do
  systemctl --user disable --now "$u" >/dev/null 2>&1 || true
done
for u in "${OLD_UNITS[@]}"; do
  if systemctl --user is-active --quiet "$u"; then
    echo "ERROR: failed to stop legacy unit $u; aborting cutover" >&2
    exit 1
  fi
  if systemctl --user is-enabled --quiet "$u" 2>/dev/null; then
    systemctl --user disable "$u" >/dev/null 2>&1 || true
  fi
done

port_free=0
for _ in $(seq 1 15); do
  if ! ss -ltnH | awk '{print $4}' | grep -qE '[:.]8080$'; then
    port_free=1
    break
  fi
  sleep 1
done
if [[ "$port_free" -ne 1 ]]; then
  echo "ERROR: port 8080 is still in use after stopping legacy units:" >&2
  ss -ltnp 2>/dev/null | grep -E '[:.]8080[[:space:]]' >&2 || true
  echo "Run deploy/deploy.sh rollback or inspect processes." >&2
  exit 1
fi

ustreamer_gone=0
for _ in $(seq 1 15); do
  if ! pgrep -x ustreamer >/dev/null 2>&1; then
    ustreamer_gone=1
    break
  fi
  sleep 1
done
if [[ "$ustreamer_gone" -ne 1 ]]; then
  echo "ERROR: stray ustreamer processes remain after stopping hub and legacy units:" >&2
  pgrep -a -x ustreamer >&2 || true
  echo "Run deploy/deploy.sh rollback or inspect processes." >&2
  exit 1
fi
if [[ -e /dev/video0 ]]; then
  if command -v fuser >/dev/null 2>&1; then
    device_free=0
    for _ in $(seq 1 15); do
      if ! fuser /dev/video0 >/dev/null 2>&1; then
        device_free=1
        break
      fi
      sleep 1
    done
    if [[ "$device_free" -ne 1 ]]; then
      echo "ERROR: /dev/video0 is still held after stopping hub and legacy units:" >&2
      fuser -v /dev/video0 >&2 || true
      echo "Run deploy/deploy.sh rollback or inspect holders." >&2
      exit 1
    fi
  else
    echo "WARNING: fuser not available; skipping /dev/video0 holder check" >&2
  fi
fi

# Promote: drop the stage bind override, enable and start on :8080.
rm -f "$UNIT_DIR/camera-hub.service.d/10-stage-8081.conf"
rmdir "$UNIT_DIR/camera-hub.service.d" 2>/dev/null || true
systemctl --user daemon-reload
systemctl --user enable camera-hub.service >/dev/null
systemctl --user start camera-hub.service

healthy=0
for _ in $(seq 1 30); do
  if probe_hub_health 8080; then
    healthy=1
    break
  fi
  if ! systemctl --user is-active --quiet camera-hub.service; then
    break
  fi
  sleep 1
done
if [[ "$healthy" -ne 1 ]]; then
  echo "ERROR: camera-hub healthcheck failed on https://127.0.0.1:8080/api/v1/health after cutover (HTTP fallback also failed)" >&2
  systemctl --user status --no-pager --lines=0 camera-hub.service >&2 || true
  journalctl --user -u camera-hub.service -n 60 --no-pager >&2 || true
  echo "Rollback with: deploy/deploy.sh rollback" >&2
  exit 1
fi

root_code=$(fetch_root_code 8080)
case "$root_code" in
  2??|3??) ;;
  *)
    echo "ERROR: GET / returned HTTP ${root_code:-none} (expected 2xx/3xx)" >&2
    echo "Rollback with: deploy/deploy.sh rollback" >&2
    exit 1
    ;;
esac

echo "cutover complete: camera-hub over HTTPS on :8080, release $(readlink -f "$BASE/current")"
echo "Initial setup: cat $BASE/setup-token  (do not paste into logs) and open https://@PUBLIC_HOST@:8080/setup"
echo "TLS: CA certificate $BASE/tls/ca.crt (copy to clients and trust it; old http:// URLs now redirect to https://)."
echo "Verify live view/snapshot/stream in the UI after setup completes."
REMOTE
)
  script="$(remote_health_helpers)"$'\n'"$script"
  printf '%s\n' "${script//@PUBLIC_HOST@/$PUBLIC_HOST}"
}

script_rollback() {
  cat <<'REMOTE'
set -euo pipefail
BASE=$HOME/.local/share/camera-hub
BACKUP_ROOT=$HOME/.local/share/camera-hub-backups
UNIT_DIR=$HOME/.config/systemd/user
OLD_UNITS=(ustreamer-camera.service ustreamer-motion.service ustreamer-system-stats.service)

# Resolve legacy unit files first; restore missing ones from the latest backup.
latest_backup=""
if [[ -d "$BACKUP_ROOT" ]]; then
  latest_backup=$(find "$BACKUP_ROOT" -mindepth 1 -maxdepth 1 -type d | sort | tail -n 1 || true)
fi
for u in "${OLD_UNITS[@]}"; do
  if [[ ! -f "$UNIT_DIR/$u" ]]; then
    if [[ -n "$latest_backup" && -f "$latest_backup/units/$u" ]]; then
      mkdir -p "$UNIT_DIR"
      cp -a "$latest_backup/units/$u" "$UNIT_DIR/$u"
      echo "restored legacy unit $u from $latest_backup/units/$u"
    else
      echo "ERROR: $UNIT_DIR/$u is missing and no backup copy exists under $BACKUP_ROOT" >&2
      exit 1
    fi
  fi
done

legacy_already_active=0
if systemctl --user is-active --quiet ustreamer-camera.service; then
  legacy_already_active=1
fi

systemctl --user disable --now camera-hub.service >/dev/null 2>&1 || true
systemctl --user disable camera-hub.service >/dev/null 2>&1 || true
rm -f "$UNIT_DIR/camera-hub.service.d/10-stage-8081.conf"
rmdir "$UNIT_DIR/camera-hub.service.d" 2>/dev/null || true
systemctl --user daemon-reload

for _ in $(seq 1 15); do
  if ! systemctl --user is-active --quiet camera-hub.service; then
    break
  fi
  sleep 1
done
if systemctl --user is-active --quiet camera-hub.service; then
  echo "ERROR: camera-hub.service is still active after stop" >&2
  exit 1
fi
if systemctl --user is-enabled --quiet camera-hub.service 2>/dev/null; then
  echo "ERROR: camera-hub.service is still enabled after disable" >&2
  exit 1
fi

for _ in $(seq 1 10); do
  if ! pgrep -x camera-hub >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
if pgrep -x camera-hub >/dev/null 2>&1; then
  echo "ERROR: lingering camera-hub processes:" >&2
  pgrep -a -x camera-hub >&2 || true
  exit 1
fi

if [[ "$legacy_already_active" -eq 0 ]]; then
  child_gone=0
  for _ in $(seq 1 10); do
    if ! pgrep -x ustreamer >/dev/null 2>&1; then
      child_gone=1
      break
    fi
    sleep 1
  done
  if [[ "$child_gone" -ne 1 ]]; then
    echo "ERROR: lingering ustreamer processes before legacy restart:" >&2
    pgrep -a -x ustreamer >&2 || true
    exit 1
  fi
  port_free=0
  for _ in $(seq 1 15); do
    if ! ss -ltnH | awk '{print $4}' | grep -qE '[:.]8080$'; then
      port_free=1
      break
    fi
    sleep 1
  done
  if [[ "$port_free" -ne 1 ]]; then
    echo "ERROR: port 8080 is still in use; cannot restore legacy ustreamer-camera:" >&2
    ss -ltnp 2>/dev/null | grep -E '[:.]8080[[:space:]]' >&2 || true
    exit 1
  fi
else
  echo "legacy ustreamer-camera.service is already active; leaving it running"
fi

systemctl --user daemon-reload
systemctl --user enable ustreamer-camera.service ustreamer-motion.service ustreamer-system-stats.service >/dev/null
systemctl --user start ustreamer-camera.service ustreamer-motion.service ustreamer-system-stats.service
for u in "${OLD_UNITS[@]}"; do
  if ! systemctl --user is-active --quiet "$u"; then
    echo "ERROR: legacy unit $u failed to start" >&2
    systemctl --user status --no-pager --lines=0 "$u" >&2 || true
    exit 1
  fi
done

ui_ok=0
code=""
for _ in $(seq 1 20); do
  code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:8080/ 2>/dev/null || true)
  if [[ "$code" == "200" ]]; then
    ui_ok=1
    break
  fi
  sleep 1
done
if [[ "$ui_ok" -ne 1 ]]; then
  echo "ERROR: legacy UI http://127.0.0.1:8080/ did not return 200 after rollback (last HTTP ${code:-none})" >&2
  exit 1
fi

echo "rollback complete: legacy ustreamer stack active on :8080; camera-hub stopped/disabled; hub data and releases preserved under $BASE"
REMOTE
}

script_status() {
  local script
  script=$(cat <<'REMOTE'
set -uo pipefail
BASE=$HOME/.local/share/camera-hub
BACKUP_ROOT=$HOME/.local/share/camera-hub-backups
UNIT_DIR=$HOME/.config/systemd/user

echo "== release =="
if [[ -L "$BASE/current" ]]; then
  echo "current -> $(readlink "$BASE/current") ($(readlink -f "$BASE/current"))"
else
  echo "current: missing"
fi
if [[ -x "$BASE/current/camera-hub" ]]; then echo "binary: present"; else echo "binary: missing"; fi
if [[ -f "$UNIT_DIR/camera-hub.service.d/10-stage-8081.conf" ]]; then
  echo "stage bind override (:8081): present"
else
  echo "stage bind override (:8081): absent"
fi

echo "== tls =="
TLS_DIR=$BASE/tls
if [[ -d "$TLS_DIR" ]]; then
  ls -ld "$TLS_DIR" 2>/dev/null || true
  for f in ca.crt ca.key server.crt server.key; do
    if [[ -e "$TLS_DIR/$f" ]]; then
      ls -l "$TLS_DIR/$f" 2>/dev/null || true
    else
      echo "missing $TLS_DIR/$f"
    fi
  done
else
  echo "(no tls directory)"
fi

echo "== user units =="
for u in camera-hub.service ustreamer-camera.service ustreamer-motion.service ustreamer-system-stats.service; do
  active=$(systemctl --user is-active "$u" 2>/dev/null || true)
  enabled=$(systemctl --user is-enabled "$u" 2>/dev/null || true)
  printf '%-34s active=%-10s enabled=%s\n' "$u" "${active:-unknown}" "${enabled:-unknown}"
done

echo "== ports 8080/8081 =="
listeners=$(ss -ltnp 2>/dev/null | grep -E '[:.](8080|8081)[[:space:]]' || true)
if [[ -n "$listeners" ]]; then
  printf '%s\n' "$listeners"
else
  echo "(no listeners on 8080/8081)"
fi

echo "== health checks =="
for port in 8080 8081; do
  for scheme in https http; do
    code=$(health_code "$port" "$scheme")
    if [[ -z "$code" || "$code" == "000" ]]; then display="unreachable"; else display="$code"; fi
    printf '%s://127.0.0.1:%s/api/v1/health -> %s\n' "$scheme" "$port" "$display"
  done
done

echo "== state =="
ls -ld "$BASE" "$BASE/data" "$BASE/setup-token" 2>/dev/null || true
echo "== latest backups =="
if [[ -d "$BACKUP_ROOT" ]]; then
  find "$BACKUP_ROOT" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort | tail -n 5 || true
fi

echo "== recent camera-hub journal =="
journalctl --user -u camera-hub.service -n 20 --no-pager -o short-iso 2>/dev/null || true
echo "== recent legacy camera journal =="
journalctl --user -u ustreamer-camera.service -n 10 --no-pager -o short-iso 2>/dev/null || true
REMOTE
)
  script="$(remote_health_helpers)"$'\n'"$script"
  printf '%s\n' "$script"
}

cmd_stage() {
  local sha short target_binary stage archive prepare_script tls_script finalize_script
  local remote_home remote_base
  sha=$(git -C "$REPO_ROOT" rev-parse HEAD)
  short=${sha:0:12}
  prepare_script=$(script_stage_prepare)
  tls_script=$(script_tls_ensure)
  finalize_script=$(script_stage_finalize "$sha")

  if (( DRY_RUN )); then
    printf "[dry-run] build: (cd %s && flock %s -c 'CARGO_TARGET_DIR=%s CARGO_BUILD_JOBS=2 cargo build --release --locked')\n" \
      "$REPO_ROOT" "$BUILD_LOCK" "$CARGO_TARGET_DIR"
    printf '[dry-run] package release %s (camera-hub, web/, README.md, docs/FEATURE_MATRIX.md if present, SHA256SUMS)\n' "$short"
    run_remote_script "Preparing remote directories" "$prepare_script"
    run_remote_script "Ensuring local CA and TLS certificate" "$tls_script"
    printf '\n[dry-run] scp <tmp>/camera-hub-%s.tar.gz %s:<remote-home>/.local/share/camera-hub/.incoming/%s.tar.gz\n' "$short" "$REMOTE_HOST" "$sha"
    printf '[dry-run] scp %s/deploy/camera-hub.service %s:<remote-home>/.local/share/camera-hub/.incoming/camera-hub.service (template __HUB_HOME__ -> remote $HOME)\n' "$REPO_ROOT" "$REMOTE_HOST"
    run_remote_script "Installing release $short and starting staged hub over HTTPS on port 8081" "$finalize_script"
    return 0
  fi

  if [[ -n "$(git -C "$REPO_ROOT" status --porcelain)" ]]; then
    echo "ERROR: working tree in $REPO_ROOT is not clean; commit before staging so the release matches git SHA $short" >&2
    git -C "$REPO_ROOT" status --short >&2
    exit 1
  fi
  if [[ ! -d "$REPO_ROOT/web" || ! -f "$REPO_ROOT/web/index.html" ]]; then
    echo "ERROR: web/ SPA assets missing (web/index.html); cannot package a release" >&2
    exit 1
  fi

  echo "==> Building release $short (global build lock, 2 jobs)"
  ( cd "$REPO_ROOT" && flock "$BUILD_LOCK" -c "CARGO_TARGET_DIR=$CARGO_TARGET_DIR CARGO_BUILD_JOBS=2 cargo build --release --locked" )
  target_binary="$CARGO_TARGET_DIR/release/camera-hub"
  if [[ ! -x "$target_binary" ]]; then
    echo "ERROR: built binary missing: $target_binary" >&2
    exit 1
  fi

  WORKDIR=$(mktemp -d)
  stage="$WORKDIR/release"
  mkdir -p "$stage/docs"
  install -m 0755 "$target_binary" "$stage/camera-hub"
  cp -a "$REPO_ROOT/web" "$stage/web"
  if [[ -f "$REPO_ROOT/README.md" ]]; then cp "$REPO_ROOT/README.md" "$stage/README.md"; fi
  if [[ -f "$REPO_ROOT/docs/FEATURE_MATRIX.md" ]]; then cp "$REPO_ROOT/docs/FEATURE_MATRIX.md" "$stage/docs/FEATURE_MATRIX.md"; fi
  ( cd "$stage" && find . -type f ! -name SHA256SUMS -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > SHA256SUMS )
  archive="$WORKDIR/camera-hub-$short.tar.gz"
  tar -C "$stage" -czf "$archive" .

  remote_home=$(resolve_remote_home)
  remote_base="$remote_home/.local/share/camera-hub"
  run_remote_script "Preparing remote directories" "$prepare_script"
  run_remote_script "Ensuring local CA and TLS certificate" "$tls_script"
  echo "==> Uploading release $short to $REMOTE_HOST"
  scp -q "${SSH_OPTS[@]}" "$archive" "$REMOTE_HOST:$remote_base/.incoming/$sha.tar.gz"
  scp -q "${SSH_OPTS[@]}" "$REPO_ROOT/deploy/camera-hub.service" "$REMOTE_HOST:$remote_base/.incoming/camera-hub.service"
  run_remote_script "Installing release $short and starting staged hub over HTTPS on port 8081" "$finalize_script"

  echo "==> Staged release $short"
  echo "    Staged UI:  https://$PUBLIC_HOST:8081/  (health: /api/v1/health; TLS-only)"
  echo "    Legacy UI:  http://$PUBLIC_HOST:8080/   (old ustreamer units untouched, plain HTTP)"
  echo "    TLS CA:     ~/.local/share/camera-hub/tls/ca.crt on the deployment host"
  echo "                (copy to client devices and trust it; Browsers require HTTPS for microphone access.)"
  echo "    Note: local camera/snapshot via hub is expected to be unavailable in stage"
  echo "          because legacy ustreamer-camera.service still owns /dev/video0."
  echo "    Promote with: deploy/deploy.sh cutover --confirm"
}

cmd_cutover() {
  if (( CONFIRM != 1 && DRY_RUN != 1 )); then
    echo "ERROR: cutover stops the legacy ustreamer services; pass --confirm to proceed." >&2
    exit 2
  fi
  local script tls_script
  tls_script=$(script_tls_ensure)
  script=$(script_cutover)
  run_remote_script "Ensuring local CA and TLS certificate" "$tls_script"
  run_remote_script "Cutting over legacy ustreamer stack to camera-hub over HTTPS on port 8080" "$script"
  if (( ! DRY_RUN )); then
    echo "==> Cutover request finished; setup token file is ~/.local/share/camera-hub/setup-token on $REMOTE_HOST (never print it into shared logs)."
    echo "==> TLS: CA certificate is ~/.local/share/camera-hub/tls/ca.crt on $REMOTE_HOST; copy it to client devices and trust it before opening https://$PUBLIC_HOST:8080/."
  fi
}

cmd_rollback() {
  local script
  script=$(script_rollback)
  run_remote_script "Rolling back to legacy ustreamer stack on port 8080" "$script"
}

cmd_status() {
  local script
  script=$(script_status)
  run_remote_script "Deployment status on $REMOTE_HOST" "$script"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    stage|cutover|rollback|status)
      if [[ -n "$COMMAND" ]]; then
        echo "ERROR: multiple commands given ($COMMAND, $1)" >&2
        usage >&2
        exit 2
      fi
      COMMAND=$1
      shift
      ;;
    --dry-run|-n)
      DRY_RUN=1
      shift
      ;;
    --confirm|-y)
      CONFIRM=1
      shift
      ;;
    --regen-tls)
      REGEN_TLS=1
      shift
      ;;
    --host-ip)
      if [[ $# -lt 2 || -z "$2" ]]; then
        echo "ERROR: --host-ip requires an IP address argument" >&2
        usage >&2
        exit 2
      fi
      if [[ -n "$TLS_EXTRA_IPS" ]]; then
        TLS_EXTRA_IPS="$TLS_EXTRA_IPS,$2"
      else
        TLS_EXTRA_IPS=$2
      fi
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "ERROR: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "$COMMAND" ]]; then
  echo "ERROR: a subcommand is required (stage|cutover|rollback|status)." >&2
  usage >&2
  exit 2
fi

if [[ -z "$REMOTE_HOST" ]]; then
  echo "ERROR: CAMERA_HUB_DEPLOY_HOST is required (e.g. user@host)." >&2
  exit 2
fi
if [[ -z "$PUBLIC_HOST" ]]; then
  PUBLIC_HOST=${REMOTE_HOST#*@}
  if [[ -z "$PUBLIC_HOST" ]]; then
    echo "ERROR: CAMERA_HUB_PUBLIC_HOST is required when CAMERA_HUB_DEPLOY_HOST has no host part." >&2
    exit 2
  fi
fi

case "$COMMAND" in
  stage) cmd_stage ;;
  cutover) cmd_cutover ;;
  rollback) cmd_rollback ;;
  status) cmd_status ;;
esac
