# Security & Privacy Policy

Eule is intended for public source publication. The repository must
never contain credentials, secrets, or personal data—neither in the working
tree nor in published git history.

## Never commit

- Passwords, passphrases, tokens, session cookies, API keys (for example
  `ch_...` keys), setup tokens, private keys, certificates, or credential
  helper files.
- Runtime state or user data: `.env` / `.env.*`, `setup-token`,
  `config/secrets/`, SQLite databases, logs, media, backups, and release
  archives. These paths are git-ignored and must stay outside version control.
- Personal data: real names, usernames, email addresses, hostnames, LAN or
  public IP addresses, SSH targets, and absolute home-directory paths.
- Real camera images or screenshots containing real host/account data.

## Use generic placeholders and configuration

- Documentation and UI examples use placeholders such as `<user>@<host>`,
  `~/.local/...`, and RFC 5737 documentation IPs (for example `192.0.2.10`).
- Deployment settings come from environment variables
  (`CAMERA_HUB_DEPLOY_HOST`, `CAMERA_HUB_PUBLIC_HOST`, `CAMERA_HUB_BUILD_LOCK`,
  `CARGO_TARGET_DIR`); there are no personal defaults in `deploy/deploy.sh`.
- `deploy/camera-hub.service` is a template: `__HUB_HOME__` is replaced with
  the remote user's `$HOME` by `deploy/deploy.sh stage`. The binary's default
  paths derive from `$HOME` at runtime.
- UI screenshots and design prerenders must use mock fixtures, generic
  placeholder host/user strings, and the current Eule brand. Test
  image fixtures must stay synthetic (colour bars / generated frames).

## Runtime hardening and residual risks

- **Network camera credentials:** HTTP(S) MJPEG snapshots and streams use the
  in-process `reqwest` client, so credentials stay in memory and never appear
  in process arguments. RTSP/Netcam sources and the ffmpeg fallback pass the
  source URL (with embedded userinfo) to `-i`. ffmpeg 9.1's `http`, `https`,
  `libcurl` and `rtsp` options provide no `.netrc`/credential-file mechanism
  (`-auth_type` and `-headers` still take the credentials on the command line),
  so the URL userinfo remains in argv. The systemd unit sets
  `ProtectProc=invisible` and `ProcSubset=pid` to hide other users' `/proc`
  entries. Residual risk: processes running as the same user can read argv,
  and per-user systemd managers (as of systemd 263) ignore `ProtectProc`/
  `ProcSubset` (they apply only to system services). Install the unit as a
  system service with `User=<deploy-user>` where that visibility matters.
- **Runtime file permissions:** SQLite database, `-wal`/`-shm` sidecars and
  `hub.log` (including rotated `hub.log.1`) are kept owner-only (`0600`)
  independent of the process umask; the unit also sets `UMask=0077`.
- **PTZ control and ONVIF surface:** PTZ configuration and
  `POST /api/v1/cameras/{id}/ptz` are admin-only. The admin-supplied
  `ptz.device_url` (like `source_url`) causes HTTP requests from the hub and is
  restricted to `http|https`; ONVIF WS-Security credentials travel only in
  request bodies. `ptz.password` is write-only (`password_set` only), guest
  camera views clear the `ptz` config block, detection reasons are bounded and
  credential-redacted, upstream PTZ failures return a generic `502` message
  without URLs/userinfo, and PTZ credentials are never logged. Residual risk:
  an admin can point `ptz.device_url` at internal hosts (admin-authenticated
  SSRF equivalent to source URL configuration).
- **Built-in TLS and secure context:** browser microphone capture
  (`getUserMedia`) requires a secure context (`https://` or `localhost`), so
  remote voice push-to-talk requires HTTPS. The hub can terminate TLS itself
  via `CAMERA_HUB_TLS_CERT` and `CAMERA_HUB_TLS_KEY` (PEM file paths; both set
  or both unset—one set, unreadable, or invalid PEM fails startup fast; the
  private key is never logged). The listener uses rustls (ring provider,
  TLS 1.2/1.3), ALPN `http/1.1`, and a 10 s handshake timeout; existing
  `ConnectInfo<SocketAddr>` peer extraction (login rate limiting) works for
  plain and TLS connections. On the TLS listener, the accept path sniff-peeks
  the first byte with a 5 s timeout: only a TLS ClientHello byte (`0x16`) goes
  to rustls; plaintext HTTP is handled directly on the raw TCP stream, and
  non-HTTP garbage is closed without emitting a TLS alert. Plaintext HTTP
  handlers are bounded: at most 8 KiB / 2 s for the request head until
  `\r\n\r\n`, strict request-line validation (`METHOD SP origin-form-target SP
  HTTP/1.x`, target starts with `/`, visible ASCII only, at most 2 KiB,
  CR/LF/control/whitespace rejected), minimal `400 Bad Request` on malformed or
  oversized input, and at most 16 concurrent plaintext tasks (excess dropped;
  2 s response write timeout). Valid requests get `308 Permanent Redirect` to
  `https://<local-addr><target>` derived from `stream.local_addr()` (IPv4 or
  bracketed IPv6, path and query preserved); the `Host` header is ignored, so
  the redirect cannot become an open redirect or header injection. Plaintext
  responses contain only redirect/error headers and `Content-Length: 0` — no
  cookies, application data, request bodies or targets are logged or served.
  Port 80 is not served. When built-in TLS is enabled, session cookies
  always carry `Secure`, responses include
  `Strict-Transport-Security: max-age=31536000` (no `includeSubDomains`), and
  the voice WebSocket requires an `https://` Origin. Behind a trusted reverse
  proxy, the proxy IP/CIDR must be in `CAMERA_HUB_TRUSTED_PROXIES` and
  forwarded proto headers are honored (direct TLS always counts as HTTPS).
- **Voice output WebSocket security:** `/api/v1/cameras/{id}/voice/stream` is
  restricted to an admin browser session (API keys rejected with `403`),
  requires a present strict `Origin` whose scheme matches the request TLS mode
  and whose host:port matches `Host`, rejects `Sec-Fetch-Site: cross-site`,
  and verifies the session CSRF token (constant-time) in the first `start`
  frame within 5 s (skipped only in explicit auth-off mode). Limits: 4
  concurrent sessions (including pending upgrades), 8 KiB per binary frame,
  4 MiB total audio, 60 s max duration, 5 s idle timeout. The session is
  revalidated against `hub-auth` every ~2 s; logout/expiry/demotion closes
  with `unauthorized`/`4401` and stops playback. Audio is streamed to the
  fixed ffmpeg pulse-sink argv built from `pactl` output (sink name restricted
  to non-whitespace/control characters; camera label sanitized and truncated)
  and is never persisted or logged; INFO logs contain only `camera_id`,
  `output`, `username`, `duration_ms` and `bytes_in`—never cookies, CSRF
  tokens, audio bytes, credentials or URLs. Residual risk: like PTZ,
  admin-only `POST /voice/detect` probes camera-supplied ONVIF URLs and is an
  admin-authenticated SSRF equivalent; detection reasons are bounded and
  credential/URL-redacted, and camera-speaker playback is not implemented in
  v1.
- **Security headers:** `Permissions-Policy` is
  `camera=(), microphone=(self), geolocation=()` (microphone limited to the
  same origin). CSP keeps `script-src 'self'` strict and sets
  `connect-src 'self' ws: wss:` so the same-origin voice WebSocket works in
  all browsers (the origin gate, admin session and CSRF frame check enforce
  same-origin use). HSTS is emitted only when the built-in TLS listener is
  active.
- **Memory hardening:** the systemd unit sets `MemoryHigh=640M` to bound hub
  memory; voice/WebSocket buffers are bounded (4 sessions × 8 KiB frames,
  4 MiB total audio cap per session).

## Pre-publication checklist

Run these checks before pushing to a public remote:

1. Search tracked files for secrets and personal data:
   - forbidden file paths (`.env*`, `setup-token`, `config/secrets/**`,
     `*.sqlite*`, `*.db`, `*.pem`, `*.key`, `*.p12`);
   - private-key blocks, token prefixes (`ch_`, `ghp_`, `sk-`, `AKIA`), JWTs;
   - personal identifiers: real usernames, hostnames, email addresses, home
     paths, LAN/public IPs, and SSH targets.
2. Inspect every image under `docs/screenshots/` and
   `docs/ui/prerenders/` for personal data, old brand, and real camera
   footage.
3. Verify `deploy/camera-hub.service` contains only `__HUB_HOME__` paths and
   `deploy/deploy.sh` / `deploy/rollback.sh` contain no personal defaults.
4. Check git history, not just the working tree: `git log --all`,
   `git grep` over every revision, author/committer identities, tags, notes,
   and remote/branch names. Rewrite or replace history before publishing.
5. Push only the sanitized tree/history to public remotes; never push old
   branches, tags, internal remotes, or pre-sanitization commits.

For the initial public release, the safest history clean is a fresh orphan
commit (or a new repository initialized from the sanitized working tree) so no
pre-sanitization commits, blobs, author identities, or local remote config are
carried over. If commit history must be preserved, rewrite it with a history
filter (for example `git filter-repo`) and replace personal author/committer
identities and contaminated image blobs, then verify every object before
publishing.
