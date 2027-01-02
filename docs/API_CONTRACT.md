# Eule HTTP API Contract (v1)

This document is normative for `hub-api`, the `web/` SPA and all backend
workers. Rust request/response models for the shared payloads live in
[`crates/hub-core`](../crates/hub-core/src/lib.rs); when this document and the
code disagree, fix both in the same change. Public contract changes require
updating this file (see `AGENTS.md`).

## 1. Conventions

- **Base path**: all API endpoints are under `/api/v1`. Paths below are written
  with the `/api/v1` prefix.
- **Content types**: JSON is `application/json; charset=utf-8` with snake_case
  keys. Request handlers that read a JSON body require a
  `Content-Type: application/json` media type (parameters such as
  `; charset=utf-8` and case variations are accepted; missing or other media
  types return `415`). Binary endpoints document their own content type.
- **Timestamps**: `created_at`, `updated_at`, `started_at`, `ended_at`,
  `generated_at`, `last_motion_at`, `last_used_at` and `modified_at` are
  RFC 3339 UTC strings (e.g. `2026-12-30T12:00:00Z`) or `null` when nullable.
  `MediaItem.mtime` is Unix epoch seconds (`u64`); `MediaItem.date` is
  `YYYY-MM-DD` in the configured hub timezone.
- **IDs**: camera ids are positive `u64` JSON numbers; event ids are `u64`.
  API key ids are opaque strings. Camera IDs start at `1` and are never reused
  while the SQLite store is retained.
- **Unknown fields**: configuration and request bodies (`CameraConfig`, its
  nested groups, `Settings`, `AuthSettingsUpdate`, `ActionButton`, media delete
  bodies) use `#[serde(deny_unknown_fields)]` and are rejected with `400`.
  Response objects are forward-compatible and may gain fields.
- **Errors**: every non-2xx JSON response has the shape
  `{"error":"message"}` (one human-readable string, no extra keys required).
  Validation errors include the failing field path, e.g.
  `{"error":"invalid motion.threshold_percent: must be a finite number between 0 and 100 (got 101)"}`.
- **Success shapes**: endpoints that return a resource return the resource JSON.
  Pure actions return `{"ok": true}` unless a richer shape is documented.
- **Ordering**: camera lists are sorted by `id` ascending; media and event
  lists are newest first.
- **Limits**: request bodies are capped at 1 MiB JSON (backup restore: 8 MiB
  gzip). Pagination/line limits are clamped as documented per endpoint.
- **Rate/overflow safety**: all timeout inputs are bounded by validation
  (`system.zip_timeout_seconds` and `system.timelapse_timeout_seconds` are
  1..=3600); job timeouts use checked clock math.

### Status codes

| Code | Meaning |
|------|---------|
| 200 | Success (also returned by action endpoints) |
| 201 | Resource created (`POST /cameras`, `POST /apikeys`) |
| 206 | Partial content (media `Range` response) |
| 400 | Invalid JSON, unknown field, validation error, bad query/cursor/range params |
| 401 | Not authenticated, session expired, setup required, or invalid API key |
| 403 | Forbidden: wrong role, admin-only camera, API key restricted endpoint, missing/invalid CSRF token, cross-origin/fetch-metadata rejection, invalid setup token |
| 404 | Unknown camera/endpoint/media/log/timelapse token |
| 405 | Disallowed method on a static/non-API path |
| 409 | State conflict (setup already completed, setup required, auth disabled where a session action is required, PTZ unavailable/disabled on a control request) |
| 413 | Backup/restore or JSON body too large |
| 415 | JSON request body sent with a missing or non-`application/json` Content-Type |
| 416 | Unsatisfiable media byte range (includes `Content-Range: bytes */<size>`) |
| 429 | Login/setup failed-attempt rate limit exceeded: `{"error":"too many failed attempts; retry after <N> seconds"}` (no `Retry-After` header) |
| 502 | PTZ upstream control request failed (sanitized generic message) |
| 503 | Camera capture pipeline unavailable/offline, capture concurrency limit reached, or media job queue busy |
| 504 | Zip or timelapse job exceeded its configured timeout |

## 2. Authentication, sessions, CSRF and roles

### 2.1 Auth model

- Authentication is **enabled by default**. There are no default credentials.
- First-run setup uses a one-time token written to
  `~/.local/share/camera-hub/setup-token` with file mode `0600`.
  The server logs only the **path** of that file, never the token value.
  The file is deleted once setup succeeds.
- Sessions use an HttpOnly, SameSite=Lax, `Path=/` cookie named `hub_session`
  (set with `Secure` when served over HTTPS; `X-Forwarded-Proto`/`Forwarded`
  are only honored when the TCP peer is in `CAMERA_HUB_TRUSTED_PROXIES`). The
  cookie value is opaque and rotated on login/setup. Session expiry is
  server-side and sliding or fixed; clients treat any `401` as "not logged in".
- **CSRF**: cookie-authenticated mutations (`POST`, `PUT`, `PATCH`, `DELETE`)
  must send `X-CSRF-Token` equal to the `csrf_token` returned by
  `/api/v1/me` (and by `POST /setup` and `POST /auth/login`). Missing or wrong
  token returns `403 {"error":"invalid csrf token"}`. The voice WebSocket
  cannot set headers; its first frame carries the same `csrf_token` (see
  `GET /api/v1/cameras/{id}/voice/stream`).
  CSRF is **exempt** only for:
  - `POST /api/v1/setup` and `POST /api/v1/auth/login` (no session exists yet),
  - requests authenticated by API key (header auth, see 2.4).
- **Cross-origin request gate**: every unsafe method (`POST`, `PUT`, `PATCH`,
  `DELETE`) is rejected with `403 {"error":"cross-origin request blocked"}`
  when `Sec-Fetch-Site: cross-site` is present, or when an `Origin` header is
  present and its `http`/`https` host:port (normalizing default ports 80/443)
  does not match the request `Host` header; `Origin: null` and unparseable
  Origins are rejected. This gate applies regardless of auth mode, API-key or
  session state, including `POST /api/v1/setup` and `POST /api/v1/auth/login`.
  Requests without `Origin`/`Sec-Fetch-Site` (CLI/API clients) are allowed and
  remain subject to the CSRF token check for cookie sessions.
- **API keys**: sent as `Authorization: Bearer <key>` or `X-API-Key: <key>`.
  If both headers are present, `Authorization: Bearer` takes precedence.
  Keys have a `ch_` prefix, are shown once in the creation response, and are
  stored only as a hash. API-key requests are admin-level, need no CSRF token,
  and are **denied** for backup/restore, user/auth management, API-key
  management, settings dump and password changes (see 2.4).
- **Auth-off (explicit opt-in)**: an admin session may set
  `auth_enabled=false` via `PUT /api/v1/auth/settings`. While disabled, all
  requests are treated as a built-in anonymous admin (no cookie/CSRF needed):
  `/me` returns `authenticated:true`, `auth_enabled:false`,
  `setup_required:false`, `user` = `{"username":"anonymous","role":"admin",
  "capabilities":{...all true...}}`, `csrf_token:null`. This is a deliberate
  operational opt-in; the API never disables auth implicitly.
- **Failed-attempt rate limiting**: in-memory per hub process (`hub-auth`).
  `POST /api/v1/auth/login` tracks failures under a
  `username|client_ip` key (each truncated to 64 characters; `client_ip` is the
  TCP peer address, or—only when that peer is in the comma-separated IP/CIDR
  `CAMERA_HUB_TRUSTED_PROXIES` allowlist—the first `X-Forwarded-For` entry
  when non-empty, else `X-Real-IP`, falling back to the peer address; there is
  no shared `unknown` key).
  `POST /api/v1/setup` uses one shared key for invalid setup tokens. The first
  five failures return the normal `401`/`403` responses; the fifth failure arms
  a 30 s block, and each subsequent failure doubles it (30, 60, 120, 240, 480,
  then capped at 900 s). While blocked, requests return `429` with
  `{"error":"too many failed attempts; retry after <N> seconds"}` (`N` >= 1)
  and **no `Retry-After` header**. A failure counter resets after 1 hour without
  a failure, and a successful login or setup clears its key. The map is bounded
  to 1024 keys (expired entries are pruned, then the oldest failure is evicted)
  and is lost on restart.

### 2.2 Roles and capabilities

`Role` is `admin` or `guest`. `guest` is read-only. Capabilities are returned
inside `MeResponse.user.capabilities`:

| Capability | admin | guest |
|------------|-------|-------|
| `view_cameras` | true | true |
| `control_cameras` | true | false |
| `manage_cameras` | true | false |
| `manage_settings` | true | false |
| `manage_users` | true | false |
| `manage_api_keys` | true | false |
| `backup_restore` | true | false |
| `view_logs` | true | false |
| `view_system` | true | true |

- **Admin** may call every endpoint.
- **Guest** may call only read-only endpoints: `GET /me`,
  `GET /cameras`, `GET /cameras/{id}`, snapshot, stream, state, events,
  media list/zip, media file/thumbnail/timelapse-token download,
  `GET /system/stats`, `GET /system/info`, and `POST /auth/password` for its
  own account. Guest gets `403` on every mutation, `/settings*`, `/backup*`,
  `/apikeys*`, `/logs*`, `/discover/*`, `/auth/settings`, camera actions and
  `POST /cameras/{id}/ptz`.
- **Admin-only cameras** (`admin_only: true`): guests do not see them in
  `GET /cameras` and get `403` from every per-camera endpoint (including
  snapshot/stream/media file/thumbnail checks based on the path's camera id).
- **Voice output**: `POST /cameras/{id}/voice/detect` is admin-only (API keys
  allowed); `GET /cameras/{id}/voice/stream` (WebSocket) requires an admin
  **browser session** (API keys are rejected). Guests get `403` on both and
  guest camera views omit `voice` and `state.voice` (see 3.1).
- **Setup-required state** (no admin account yet): only
  `GET /health`, `GET /manifest`, `GET /openapi.json`, `GET /setup/status`,
  `POST /setup`, `GET /me` and the static SPA are usable. Other API endpoints
  return `401 {"error":"setup required"}`.

### 2.3 Setup flow

1. Server starts with no users → generates setup token, writes
   `~/.local/share/camera-hub/setup-token` (0600), logs only the path.
2. `GET /api/v1/setup/status` → `{"setup_required":true,"auth_enabled":true}`.
3. `POST /api/v1/setup` with `{"token":"<setup token>","username":"admin",
   "password":"<password>"}` (username `[A-Za-z0-9._-]{1,64}`,
   password 8..=128 characters).
   - Success: `200`, sets `hub_session` cookie, deletes setup-token file,
     returns the `MeResponse` shape (authenticated, csrf token, admin user).
   - Invalid token: `403 {"error":"invalid setup token"}`.
   - Already completed: `409 {"error":"setup already completed"}`.
   - Invalid username/password: `400`.
4. Frontend stores `csrf_token` in memory and sends it on mutations.

### 2.4 API-key restricted endpoints

Request authenticated by API key is rejected with
`403 {"error":"api key not allowed for this endpoint"}` for:

- `POST /api/v1/backup`, `POST /api/v1/backup/restore`
- `GET /api/v1/settings/dump`
- `GET /api/v1/auth/settings`, `PUT /api/v1/auth/settings`
- `POST /api/v1/auth/password`
- `GET /api/v1/apikeys`, `POST /api/v1/apikeys`, `DELETE /api/v1/apikeys/{id}`
- `POST /api/v1/auth/logout` (session-only endpoint; use session cookie)

API keys are otherwise admin-level (cameras, settings, actions, notifications
test, logs, discovery, system info/stats, media deletion/zip/timelapse).

## 3. Shared payload reference

The canonical Rust types are in `hub-core`:

- `Settings` = `{general, storage, system}`:
  - `general`: `server_name` (default `"Eule"`), `language` (`"de"`),
    `timezone` (`"Europe/Berlin"`).
  - `storage`: `media_root` (`"~/.local/share/camera-hub/data/media"`),
    `cleanup_interval_hours` (`12`, 1..=168),
    `disk_warning_percent` (`90`, 1..=100).
  - `system`: `enable_reboot` (`false`), `zip_timeout_seconds` (`300`,
    1..=3600), `timelapse_timeout_seconds` (`600`, 1..=3600).
  Validation: non-empty text, language lowercase code, IANA-style timezone,
  no `..` segments in `media_root`.
- `MeResponse`: `{authenticated, auth_enabled, setup_required, user?, csrf_token?}`;
  `user` is `{username, role, capabilities}` or `null`; `csrf_token` is a string
  or `null`.
- `UserSummary`: `{username, role, capabilities}`.
- `Capabilities`: the nine booleans from 2.2.
- `ApiKeySummary`: `{id, name, created_at, last_used_at}` (`last_used_at` may be
  `null`). `ApiKeyCreated`: `{id, name, key, created_at}`.
- `SetupStatus`: `{setup_required, auth_enabled}`.
- `AuthSettings`: `{auth_enabled, guest_enabled, guest_username,
  guest_password_set}`.
- `CameraState`: `{online, motion, paused, recording, last_motion_at,
  last_error, ptz, voice?}` (last two of the top-level fields nullable);
  `ptz` is a `PtzCapability`; `voice` is an admin-only `VoiceState` omitted
  for guests.
- `PtzCapability`: `{available, protocol, detected, reason, detected_at}`;
  `protocol` is `"onvif"` | `"v4l2"` | `null`, `reason` and `detected_at` are
  string or `null` (`detected_at` is RFC 3339 UTC). Undetected default:
  `{available:false, protocol:null, detected:false, reason:null, detected_at:null}`.
- `PtzSettings`: `{enabled, device_url, profile_token, username, password}`
  (full config; `password` is write-only). `PtzSettingsPublic`:
  `{enabled, device_url, profile_token, username, password_set}`.
- `VoiceOutput`: `"system"` | `"camera"` (default `"system"`).
  `VoiceProtocol`: `"system"` | `"onvif"`. `VoiceSettings` / `VoiceSettingsPublic`:
  `{output}`. `VoiceCapability`: `{available, protocol, detected, reason,
  detected_at}` (`protocol`/`reason`/`detected_at` nullable; `reason` is a
  bounded, credential-redacted message). `VoiceState`: `{active,
  active_output, system_speaker, camera_speaker}` (`active_output` is a
  `VoiceOutput` or `null`; the capability objects are both always present).
  Undetected default capability:
  `{available:false, protocol:null, detected:false, reason:null,
  detected_at:null}`.
- `CameraUrls`: `{snapshot_url, stream_url, state_url}` using `/api/v1` paths.
- `CameraPublic`: full public camera configuration (see 4.1) plus `urls` and
  `state`.
- `EventRecord`: `{id, camera_id, type, started_at, ended_at, details,
  picture_path, movie_path}`; `type` ∈ `motion|snapshot|movie|action`;
  `ended_at`, `picture_path`, `movie_path` may be `null`; paths are relative to
  `media_root`.
- `MediaItem`: `{path, name, kind, size_bytes, mtime, date, duration_seconds?,
  thumbnail_url, url}`; `kind` ∈ `pictures|movies`; `duration_seconds` is
  omitted for pictures; `url`/`thumbnail_url` are relative API URLs with a
  URL-encoded `path` query parameter.
- `MediaPage`: `{items, next_cursor}` (`next_cursor` is `null` on the last page).
- `SystemStats`: `{generated_at, cpu:{usage_percent, load_1m, temperature_c},
  memory:{used_bytes, total_bytes, usage_percent}, gpu?:{name, usage_percent,
  memory_used_bytes, memory_total_bytes, temperature_c}, disk:{mount,
  used_bytes, total_bytes, usage_percent}, uptime_seconds}`. `temperature_c` is
  a number or `null`; `gpu` is omitted when unavailable.
- `SystemInfo`: `{version, server_name, language, timezone, camera_count,
  uptime_seconds, hostname, os_id, os_name, os_version, kernel,
  rust_version, media_root, features}` (the host/feature fields are merged
  from `hub-integrations` host details).
- `DiscoverDevice`: `{id, name, formats}` where `id` is the device path
  (`/dev/video0`) and `formats` is `[{width, height, framerate}]`.
- `LogInfo`: `{name, size_bytes, modified_at}`.
- `AppManifest`: `{name, short_name, description, start_url, display,
  background_color, theme_color, icons:[{src, sizes, type}]}`. Defaults:
  `name`/`short_name` `"Eule"`, `description`
  `"Selbstgehostete Kameraüberwachung mit Weitblick: Live-Ansicht,
  Bewegungserkennung, Medienarchiv und Automationen."`, `start_url` `/`,
  `display` `standalone`, `background_color` `#081426`, `theme_color`
  `#0d1b33`; `/api/v1/manifest` supplies 192/512 PNG icons and `/favicon.svg`.

### 3.1 Camera configuration JSON

`CameraConfig` (request body for `POST/PUT /cameras`, request body for
`POST /cameras/test`, stored internally) has these exact snake_case fields and
defaults:

```json
{
  "id": 0,
  "name": "Camera",
  "enabled": true,
  "admin_only": false,
  "type": "local",
  "device": "/dev/video0",
  "resolution": "1280x720",
  "framerate": 15,
  "rotation": 0,
  "source_url": "",
  "source_username": "",
  "source_password": "",
  "source_extra": "",
  "extra_motion_options": "",
  "created_at": "",
  "updated_at": "",
  "streaming": {
    "enabled": true, "framerate": 15, "quality": 75,
    "resize_percent": 100, "motion_optimized": true
  },
  "overlay": {"left": "", "right": "%Y-%m-%d %H:%M:%S", "scale": 1},
  "pictures": {
    "enabled": true, "mode": "motion-triggered", "interval_seconds": 60,
    "quality": 85, "filename_template": "%Y-%m-%d/%H-%M-%S",
    "preserve_days": 0, "manual_snapshot": true,
    "pre_capture_frames": 0, "post_capture_frames": 0
  },
  "movies": {
    "enabled": false, "mode": "motion-triggered", "quality": 75,
    "codec": "libx264", "max_length_seconds": 60,
    "filename_template": "%Y-%m-%d/%H-%M-%S",
    "preserve_days": 0, "passthrough": false
  },
  "timelapse": {
    "enabled": false, "interval_seconds": 60, "fps": 15, "preserve_days": 0
  },
  "motion": {
    "enabled": true, "threshold_percent": 2.0, "pixel_diff_threshold": 25,
    "noise_level": 0, "light_switch_percent": 0, "despeckle": true,
    "threshold_tune": false, "noise_tune": false, "threshold_maximum": 100,
    "minimum_motion_frames": 1, "event_gap_seconds": 10,
    "min_interval_seconds": 5, "max_per_minute": 30,
    "mask_enabled": false, "mask_cols": 32, "mask_rows": 18,
    "mask_cells": [], "show_changes": false, "locate_motion": true,
    "create_debug_media": false
  },
  "schedule": {
    "enabled": false, "mode": "during",
    "days": {"mon": [], "tue": [], "wed": [], "thu": [], "fri": [],
             "sat": [], "sun": []}
  },
  "notifications": {
    "webhook": {
      "enabled": false, "url": "", "method": "POST", "body_type": "json",
      "body_template": "", "verify_tls": true
    },
    "shell": {
      "enabled": false, "event_start": "", "event_end": "",
      "picture_save": "", "movie_end": ""
    },
    "email": {
      "enabled": false, "smtp_host": "", "smtp_port": 587, "tls": "starttls",
      "username": "", "password": "", "verify_tls": true, "from": "", "to": "",
      "subject": "Motion detected: {camera}", "attach_picture": true
    },
    "telegram": {
      "enabled": false, "bot_token": "", "chat_id": "", "thread_id": "",
      "text_first": true, "send_movies": false
    }
  },
  "upload": {
    "enabled": false, "service": "ftp", "host": "", "port": 21, "url": "",
    "path": "/", "username": "", "password": "", "verify_tls": true,
    "delete_local": false
  },
  "actions": {"buttons": []},
  "ptz": {
    "enabled": true, "device_url": "", "profile_token": "",
    "username": "", "password": ""
  },
  "voice": {"output": "system"}
}
```

`voice.output` defaults to `"system"`; the default `VoiceSettings` is skipped
on serialization (`CameraConfig` JSON omits `"voice"` when it equals the
default), while `CameraPublic.voice` is always present for admins. In v1
`voice.output = "camera"` is rejected by validation (`400 invalid
voice.output: camera speaker output is not supported in v1`); camera-speaker
playback is detection-only in v1.

Enum values:

- `type`: `local` | `netcam` | `mjpeg`
- `pictures.mode`: `motion-triggered` | `motion-triggered-one` | `interval` |
  `all-frames` | `manual`
- `movies.mode`: `motion-triggered` | `continuous`
- `movies.codec`: `libx264` | `libx265` | `h264_vaapi` | `h264_v4l2m2m` | `copy`
- `schedule.mode`: `during` | `outside`; day keys `mon`..`sun`, each a list
  of `["HH:MM","HH:MM"]` ranges (max 16/day). `start <= end` is active
  same-day from start through end inclusive; `start > end` is an overnight
  range into the next day.
- `notifications.webhook.body_type`: `json` | `form` | `text`
- `notifications.webhook.method`: `GET` | `POST` | `PUT` | `PATCH`
  (uppercase; default `POST`)
- `notifications.email.tls`: `none` | `starttls` | `ssl`
- `upload.service`: `ftp` | `ftps` | `webdav`

Validation rules (`CameraConfig::validate`; all failures are `400`):

- `name`: 1..=100 characters, not blank, no control characters.
- `resolution`: `WIDTHxHEIGHT` decimal, each dimension 96..=4096.
- `framerate`: 1..=60 (base and `streaming.framerate`); `rotation` ∈
  `{0, 90, 180, 270}`.
- `local`: `device` 1..=128 chars. `netcam`: `source_url` required when
  `enabled` and scheme ∈ `rtsp|rtsps|http|https` when non-empty. `mjpeg`:
  scheme ∈ `http|https`. `source_username` ≤128, `source_password` ≤512,
  `source_extra` ≤1024, `extra_motion_options` ≤4096; no control characters.
- `streaming.quality` 1..=100, `resize_percent` 10..=100.
- `overlay.scale` 1..=10; `left`/`right` ≤200 chars.
- `pictures`: `interval_seconds` 1..=86400, `quality` 1..=100,
  `preserve_days` 0..=3650, `pre_capture_frames`/`post_capture_frames` 0..=300.
- `movies`: `quality` 1..=100, `max_length_seconds` 1..=3600,
  `preserve_days` 0..=3650.
- `timelapse`: `interval_seconds` 1..=86400, `fps` 1..=60,
  `preserve_days` 0..=3650.
- `filename_template` (pictures/movies): 1..=200 chars, relative, `/` subpaths
  allowed, no leading/trailing `/`, no `//`, no `.`/`..` segments; allowed
  characters are ASCII letters/digits, space, `_ - . ( ) /` and `%` followed by
  an ASCII letter, `%` or `$` (strftime-style codes such as `%Y-%m-%d/%H-%M-%S`).
- `motion`: `threshold_percent` finite 0.0..=100.0;
  `pixel_diff_threshold` and `noise_level` 0..=255; `light_switch_percent`,
  `threshold_maximum` 0..=100; `minimum_motion_frames` 1..=100;
  `event_gap_seconds` 0..=3600; `min_interval_seconds` 0..=86400;
  `max_per_minute` 1..=1000; `mask_cols`/`mask_rows` 1..=128;
  `mask_cells` unique row-major indices `< mask_cols * mask_rows`
  (list length ≤ cell count).
- `notifications`:
  - webhook: non-empty `url` with `http|https` when enabled; non-empty URL is
    always validated; `body_template` ≤8192; method in allowed set.
  - shell: each command ≤4096 chars.
  - email: `smtp_port` 1..=65535; when enabled `smtp_host` required,
    `from` required plain address, `to` required comma-separated plain
    addresses (`local@domain`, no whitespace); non-empty host/addresses are
    validated even when disabled; subject ≤200.
  - telegram: when enabled `bot_token` and `chat_id` required without
    whitespace; `thread_id` digits only or empty; token ≤256, chat id ≤64,
    thread id ≤20.
- `upload`: `port` 1..=65535; `path` absolute starting `/`, no `..`; when
  enabled `ftp`/`ftps` require non-empty host, `webdav` requires non-empty
  `http|https` URL; non-empty host/url are always validated.
- `actions.buttons`: ≤32 entries; `id` matches `[A-Za-z0-9_-]{1,64}`, unique,
  and must not be the reserved built-in ids `snapshot`, `pause`, `resume`;
  `name` 1..=100; `command` 1..=1024 and not blank; no control characters.
- `ptz`: optional text fields `device_url` ≤512, `profile_token` ≤256,
  `username` ≤128, `password` ≤512 (no control characters); a non-empty
  `device_url` must be an `http|https` URL with non-empty host.
- `voice`: only `output` (`system` | `camera`); unknown fields rejected;
  `camera` is rejected in v1 (see 3.1).

#### Secret handling (redaction and preservation)

- **Never returned (admin or guest)**: `CameraPublic` replaces
  `source_password` with `source_password_set` (bool),
  `notifications.email.password` with `notifications.email.password_set`,
  `notifications.telegram.bot_token` with
  `notifications.telegram.bot_token_set`, `upload.password` with
  `upload.password_set`, and `ptz.password` with `ptz.password_set`.
- **Guest redaction** (`GET /api/v1/cameras` and `GET /api/v1/cameras/{id}`
  for non-admin roles): secret-bearing configuration fields are cleared to
  `""` while keeping the `CameraPublic` JSON shape: `source_url`,
  `source_username`, `source_extra`, `extra_motion_options`,
  `notifications.webhook.url`, `notifications.webhook.body_template`, all
  `notifications.shell.*` commands, `notifications.email`
  `smtp_host`/`username`/`from`/`to`/`subject`, `upload.host`, `upload.url`,
  `upload.username` and each `actions.buttons[].command`. The `ptz` block is
  reset to `{enabled:false, device_url:"", profile_token:"", username:"",
  password_set:false}` because the ONVIF URL/username/token can carry
  credentials. URLs are not partially retained because secrets and tokens can
  appear in path segments. Non-secret operational flags, `chat_id`/`thread_id`,
  `*_set` booleans, `urls` and `state` (including `state.ptz`) are kept. Admin
  responses retain all editable configuration values (password fields still
  replaced by `*_set`).
- **Updates** (`PUT /cameras/{id}` and `POST /cameras/{id}/notifications/test`
  config): empty/omitted secret fields preserve the stored secret (including
  `ptz.password`); non-empty values replace it
  (`CameraConfig::preserve_secrets_from`). There is no clear-secret flag in
  v1; clearing requires recreating the camera or changing the value to a new
  non-empty secret.
- `id`, `created_at`, `updated_at` are server-managed: `POST /cameras` ignores
  incoming `id` (assigns next id) and sets both timestamps; `PUT` ignores
  incoming `id`/timestamps (id comes from the path, `created_at` is preserved,
  `updated_at` is set to now).
- `CameraPublic` adds `urls` (`CameraUrls`) and `state` (`CameraState`); clients
  must not send `*_set`, `urls` or `state` on `POST`/`PUT` (unknown fields).

## 4. Media path convention and normalization

Canonical layout:

```text
<media_root>/<camera_id>/<kind>/<rendered filename template>
```

- `<kind>` is `pictures` or `movies` (second path segment after camera id).
- The filename template is rendered by the backend with strftime-style codes
  and an extension appended (`.jpg` for pictures; movie container extension
  for movies). The default template `%Y-%m-%d/%H-%M-%S` produces a date
  directory under `kind`.
- Example: camera `1` at `2026-12-30T12:00:00` with default template and
  pictures → `<media_root>/1/pictures/2026-12-30/12-00-00.jpg`. Its API `path`
  is `1/pictures/2026-12-30/12-00-00.jpg`.
- Note the canonical order is `camera_id / kind / <rendered-template>` so
  `kind` precedes the date directory created by the default template. Do not
  use a `<date>/<kind>` ordering anywhere.
- API `path` values are always relative to `media_root`, using `/` separators.
- Normalization (`hub-core`: `normalize_media_rel_path`, `build_media_rel_path`,
  `parse_media_rel_path`): reject empty paths, leading `/`, backslashes,
  control characters, empty segments (`//`), `.` and `..` segments, or more
  than 1024 characters. A canonical path has at least three segments:
  positive decimal `camera_id` without leading zeros, then `pictures`/`movies`,
  then a non-empty rendered path. Query strings carry the path
  percent-encoded (e.g. `path=1%2Fpictures%2F2026-12-30%2F12-00-00.jpg`).
- `MediaItem.date` is the calendar day (`YYYY-MM-DD`) derived from the file's
  mtime in the configured hub timezone (not parsed from the template).
- File endpoints must resolve the normalized path under `media_root` and reject
  symlink escapes/traversal.

## 5. Setup and authentication endpoints

### `GET /api/v1/setup/status`

Public. Response `200`:

```json
{"setup_required": true, "auth_enabled": true}
```

### `POST /api/v1/setup`

Public (only while `setup_required`). Body:

```json
{"token": "<setup token>", "username": "admin", "password": "<8..128 chars>"}
```

Responses: `200` `MeResponse` + `Set-Cookie: hub_session=...; HttpOnly;
SameSite=Lax; Path=/`; `400` invalid username/password;
`403 {"error":"invalid setup token"}`; `409 {"error":"setup already completed"}`;
`429 {"error":"too many failed attempts; retry after <N> seconds"}` (shared
setup failed-attempt limiter, no `Retry-After` header).

### `POST /api/v1/auth/login`

Public. Body `{"username":"...","password":"..."}`. Response `200`
`MeResponse` + `Set-Cookie: hub_session`; `401 {"error":"invalid credentials"}`;
`409 {"error":"setup required"}` when setup is incomplete;
`429 {"error":"too many failed attempts; retry after <N> seconds"}` while the
per-username/client-IP failed-attempt block is active (no `Retry-After`
header).

### `POST /api/v1/auth/logout`

Session cookie + CSRF required (API key denied). `200 {"ok":true}`; clears
`hub_session` cookie and invalidates the session; `401` without a session.

### `GET /api/v1/me`

Public, always `200`:

```json
{
  "authenticated": true,
  "auth_enabled": true,
  "setup_required": false,
  "user": {
    "username": "admin",
    "role": "admin",
    "capabilities": {
      "view_cameras": true, "control_cameras": true, "manage_cameras": true,
      "manage_settings": true, "manage_users": true, "manage_api_keys": true,
      "backup_restore": true, "view_logs": true, "view_system": true
    }
  },
  "csrf_token": "opaque-token"
}
```

Anonymous callers get `authenticated:false`, `user:null`,
`csrf_token:null`. API-key callers get their admin user with
`csrf_token:null` (CSRF not used for API-key auth). With auth disabled see 2.1.

### `POST /api/v1/auth/password`

Session (admin or guest, own password; API key denied) + CSRF. Body:

```json
{"current_password": "...", "new_password": "<8..128 chars>"}
```

Responses: `200 {"ok":true}` (other sessions of that user invalidated, current
session kept); `400` validation; `403 {"error":"invalid current password"}`;
`409 {"error":"authentication is disabled"}`.

### `GET /api/v1/auth/settings`

Admin session only (API key denied). Response `200`:

```json
{
  "auth_enabled": true,
  "guest_enabled": false,
  "guest_username": "guest",
  "guest_password_set": false
}
```

### `PUT /api/v1/auth/settings`

Admin session only (API key denied) + CSRF. Body (`AuthSettingsUpdate`,
unknown fields rejected):

```json
{
  "auth_enabled": true,
  "guest_enabled": true,
  "guest_username": "guest",
  "guest_password": "optional-new-password",
  "current_password": "optional-current-admin-password"
}
```

`guest_password` omitted/empty preserves the stored guest password (validated
8..=128 if non-empty); `guest_username` matches `[A-Za-z0-9._-]{1,64}`.
`current_password` is required when changing `auth_enabled` from `true` to
`false` while authentication is enabled (`400` when missing, `403
{"error":"invalid current password"}` when wrong); enabling auth while it is
disabled does not require it. `auth_enabled:false` is the explicit opt-in
described in 2.1. Response `200` `AuthSettings`; `400` validation.

### `GET /api/v1/apikeys`

Admin session only (API key denied). Response `200`:

```json
{"api_keys": [{"id": "7f3...", "name": "home-assistant", "created_at": "2026-12-30T12:00:00Z", "last_used_at": null}]}
```

### `POST /api/v1/apikeys`

Admin session only (API key denied) + CSRF. Body `{"name":"home-assistant"}`
(name 1..=100, non-blank). Response `201`:

```json
{"id": "7f3...", "name": "home-assistant", "key": "ch_...", "created_at": "2026-12-30T12:00:00Z"}
```

`key` is shown exactly once; only a hash is stored. `400` validation.

### `DELETE /api/v1/apikeys/{id}`

Admin session only (API key denied) + CSRF. Response `200 {"ok":true}`; `404`
unknown key. Existing sessions are unaffected.

## 6. Settings and backup endpoints

### `GET /api/v1/settings`

Admin or admin API key. Response `200` `Settings` (section 3).

### `PUT /api/v1/settings`

Admin or admin API key; CSRF required for cookie sessions. Body `Settings`
(unknown fields rejected, full document). Response `200` validated `Settings`;
`400` validation. Changing `storage.media_root` takes effect for new media
operations; cleanup job uses `cleanup_interval_hours`.

### `GET /api/v1/settings/dump`

Admin session only (API key denied). Response `200`:

```json
{
  "generated_at": "2026-12-30T12:00:00Z",
  "settings": { "...": "Settings" },
  "cameras": [ { "...": "CameraPublic" } ],
  "users": [ { "username": "admin", "role": "admin", "capabilities": { "..." : true } } ],
  "api_keys": [ { "...": "ApiKeySummary" } ]
}
```

No secret values are included.

### `POST /api/v1/backup`

Admin session only (API key denied) + CSRF, no body. Response `200`
`Content-Type: application/gzip`, `Content-Disposition: attachment;
filename="camera-hub-backup-<YYYYMMDD-HHMMSS>.tar.gz"`. The tar.gz contains two
regular files at archive root: `settings.json` (a `Settings` document) and
`cameras.json` (a JSON array of full `CameraConfig` objects). It intentionally
**excludes** users, password hashes, sessions and API keys. The archive
contains camera/SMTP/upload/Telegram secrets — treat it as sensitive.

### `POST /api/v1/backup/restore`

Admin session only (API key denied) + CSRF. Body: raw tar.gz
(`Content-Type: application/gzip`), max 8 MiB (`413` above). Guard checks:

- archive must contain only regular files named `settings.json` and/or
  `cameras.json` at the root; reject absolute paths, `..` components,
  symlinks/hardlinks/directories and any other member (`400`);
- JSON must parse as `Settings` / `Vec<CameraConfig>` with no unknown fields
  and pass `validate()`; all validation happens before any change (`400`);
- restore is atomic for settings+cameras and preserves current users,
  passwords, sessions, `auth_enabled`/guest settings and API keys (they are
  never restored from the archive);
- after applying, capture pipelines are reloaded and the caller's session
  remains valid.

Response `200 {"ok":true}`.

## 7. Camera endpoints

All responses use `CameraPublic` (camera config with redacted secrets, plus
`urls` and `state`). `GET` endpoints are allowed for guests unless the camera
is `admin_only`; mutations require admin and CSRF when cookie-authenticated.
Guest responses are additionally guest-redacted as described in section 3.1;
admin responses retain the editable camera configuration.

### `GET /api/v1/cameras`

Response `200 {"cameras": [CameraPublic]}`. Guest listings omit admin-only
cameras and return guest-redacted cameras.

### `POST /api/v1/cameras`

Admin + CSRF. Body `CameraConfig` (unknown fields rejected; id/timestamps
server-managed). Response `201` `CameraPublic`; `400` validation/unknown field.
Starts capture when `enabled`.

### `GET /api/v1/cameras/{id}`

Response `200` `CameraPublic` (guest-redacted for guests); `403` admin-only
camera for guest; `404` unknown.

### `PUT /api/v1/cameras/{id}`

Admin + CSRF. Body `CameraConfig` (same shape as POST; full replacement
document). Empty/omitted secrets preserve stored secrets (see 3.1); id and
timestamps ignored/server-managed. Response `200` `CameraPublic`; `400`
validation; `404` unknown. Restarts capture/motion/media state as needed.

### `DELETE /api/v1/cameras/{id}`

Admin + CSRF. Stops the camera runtime and removes configuration; media files
under `<media_root>/<id>/` are retained on disk (not deleted). Retained media
of a deleted camera remains readable by admins only; guests get `403` from
`/api/v1/media/file`, `/api/v1/media/thumbnail` and
`/api/v1/media/timelapse/{token}`. Response `200 {"ok":true}`; `404`.

### `POST /api/v1/cameras/test`

Admin + CSRF. Body `CameraConfig`. Validates config and probes the source
without saving. If body `id` matches an existing camera and secrets are
empty/omitted, that camera's stored secrets are used for the probe. Response
`200 {"ok":true}`; `400 {"error":"..."}` on validation or probe failure.

### `POST /api/v1/cameras/{id}/test`

Admin + CSRF. Probes the saved camera using stored config/secrets (capture
source reachability/format check). Response `200 {"ok":true}`; `400` probe
failure; `404` unknown camera.

### `GET /api/v1/cameras/{id}/snapshot.jpg?width=&height=&t=`

Any authenticated role allowed to view the camera. Query `width`/`height`
optional integers 16..=4096 (each individually bounded; aspect ratio not
enforced); out-of-range/invalid → `400`; `t` is an ignored cache-buster.
Response `200` `Content-Type: image/jpeg`, `Cache-Control: no-store`.
Errors: `400`, `403` (admin-only camera for guest), `404`, `503` if capture
offline or the bounded snapshot slots are busy.

### `GET /api/v1/cameras/{id}/stream.mjpg`

Same auth/camera checks. Response `200`
`Content-Type: multipart/x-mixed-replace; boundary=frame`,
`Cache-Control: no-store`. Each part is `--frame\r\nContent-Type: image/jpeg
\r\nContent-Length: <n>\r\n\r\n<jpeg bytes>\r\n`. The stream stays open until
the client disconnects, the camera is disabled/deleted, or capture fails
(connection ends). `503` if capture cannot start or the bounded global/per-camera
stream slots are busy; errors before streaming start are JSON.

### `GET /api/v1/cameras/{id}/state`

Response `200` `CameraState` (includes the cached PTZ capability in `ptz` and,
for admins, the cached voice capability/talker state in `voice`); `403`/`404`
as above. `voice` is omitted for guests.

### `POST /api/v1/cameras/{id}/ptz`

Admin + CSRF (`401` unauthenticated, `403` guest or missing/invalid CSRF;
admin API keys are allowed). Body:

```json
{"action": "move", "pan": 0.0, "tilt": 0.0, "zoom": 0.0}
```

- `action` (required): `detect` | `move` | `stop`; anything else → `400`.
- `pan`/`tilt`/`zoom`: optional finite numbers in `[-1.0, 1.0]` (default
  `0.0`), validated for `move` only and ignored by `detect`/`stop`.
  Out-of-range, non-finite or non-numeric values → `400`. Unknown fields →
  `400`. `move` with all axes zero is treated as `stop`.

Behavior and detection lifecycle:

- `detect` runs/refreshes PTZ detection on demand (ONVIF PTZ service for
  `netcam`/`mjpeg`, `v4l2-ctl` `pan_absolute`/`tilt_absolute`/`zoom_absolute`
  controls for `local`); it is allowed even when `ptz.enabled=false` or the
  camera is disabled and returns `200` with `detected:true, available:false`
  and a non-secret `reason` (e.g. `"PTZ deaktiviert"`). Detection also runs in
  the background (non-blocking) on startup reconciliation and camera
  create/update; `CameraPublic.state.ptz` exposes the cached capability and
  `GET /cameras/{id}/state` serves it.
- `move` sends a continuous PTZ velocity vector (normalized `pan`
  right-positive, `tilt` up-positive, `zoom` in/out) using the detected
  protocol; `stop` halts movement. The hub-capture layer also auto-detects
  when a control arrives before the background probe finished. Both require
  PTZ to be available.

Response `200 {"ok":true,"ptz":PtzCapability}` (updated capability). Errors:
`400` invalid action/axis/JSON, `401` unauthenticated, `403` non-admin/CSRF,
`404` unknown camera, `409` PTZ unavailable or disabled
(`{"error":"ptz not available: <reason>"}` where `<reason>` is the bounded,
credential-redacted capability reason), `415` non-JSON content type,
`502 {"error":"ptz request failed"}` when the upstream ONVIF/V4L2 control
request fails (generic message; upstream URLs/userinfo/credentials are never
returned). Guest responses to camera list/get redact the `ptz` config block
(see 3.1) while `state.ptz` remains visible for read-only UI.

### `POST /api/v1/cameras/{id}/voice/detect`

Admin + CSRF (`401` unauthenticated, `403` guest or missing/invalid CSRF;
admin API keys are allowed). No request body is required (empty body without
`Content-Type` is accepted; any body is ignored). Runs/refreshes system-speaker
and camera-speaker detection for the camera and updates the cached
`state.voice`:

```json
{"ok": true, "voice": {"active": false, "active_output": null,
  "system_speaker": {"available": true, "protocol": "system", "detected": true,
    "reason": null, "detected_at": "2027-01-02T12:00:00Z"},
  "camera_speaker": {"available": false, "protocol": null, "detected": true,
    "reason": "Lokale Kamera: kein steuerbarer Lautsprecher", "detected_at": "2027-01-02T12:00:00Z"}}}
```

Response `200 {"ok":true,"voice":VoiceState}`; `401` unauthenticated; `403`
non-admin/CSRF; `404` unknown camera; `400` invalid camera id. System speaker
detection uses `pactl` (`CAMERA_HUB_PACTL_BIN`, default `/usr/bin/pactl`);
camera speaker detection probes ONVIF for network cameras (`camera_speaker`
is detection-only in v1 and never reports `available:true`). Detection reasons
are bounded, credential-redacted and never contain URLs or secrets.

### `GET /api/v1/cameras/{id}/voice/stream` (WebSocket)

Live push-to-talk audio to the host system speaker. This is a WebSocket
upgrade endpoint (`GET`, `Connection: Upgrade`, `Upgrade: websocket`), not a
regular HTTP resource.

**Pre-upgrade requirements** (each failure is a normal HTTP JSON error before
the upgrade):

- Admin **browser session** required: unauthenticated → `401`; guest → `403`;
  API-key auth (admin role) → `403 {"error":"voice requires browser session"}`.
  The auth-off anonymous admin is allowed.
- Camera must exist (and be readable): unknown id → `404` (invalid id `400`).
- **Strict Origin check**: an `Origin` header is required and must parse as
  `http://` or `https://`; `Origin: null`, missing or unparseable origins are
  rejected with `403 {"error":"invalid origin for voice websocket"}`. Its
  scheme must match the request TLS mode (`https` when the built-in TLS
  listener is enabled or a trusted proxy forwarded `X-Forwarded-Proto: https`;
  otherwise `http`), and its host:port must exactly match the `Host` header
  (default ports normalized 80/443). `Sec-Fetch-Site: cross-site` is rejected
  with `403`. (Normal GET endpoints do not require an Origin; this endpoint
  always does.)
- At most **4 concurrent voice WebSocket sessions** (including pending
  upgrades) are admitted; above that the upgrade is rejected with `503
  {"error":"voice session capacity reached"}`.

**Wire protocol** (all post-upgrade errors are in-band JSON text frames
followed by a WebSocket close frame; the browser cannot inspect an upgrade
rejection body otherwise):

1. Within **5 seconds** of the upgrade, the client sends one text frame:

```json
{"type": "start", "output": "system", "csrf_token": "<csrf_token from /me>"}
```

Strict JSON (unknown fields rejected; `output` must be `"system"` or
`"camera"`). When auth is enabled, `csrf_token` must equal the session's CSRF
token (constant-time comparison); missing/wrong token → error code `forbidden`
+ close `4403`. With auth disabled (anonymous admin) the token is skipped and
may be omitted. Invalid JSON, wrong `type`, unknown fields, invalid `output`,
a binary first frame or a missing/late start frame → error `bad_request`
(close `4400`) or `timeout` (close `4408`) for the 5 s start timeout.
2. The server starts system-speaker playback and sends:

```json
{"type":"ready","output":"system","max_seconds":60,"format":"pcm_s16le","sample_rate":16000,"channels":1}
```

Startup failures: `VoiceUnsupported` (including `output:"camera"`, which is
detection-only in v1) → error `unsupported` + close `4415`; no available
system speaker → error `unavailable` with the safe bounded reason + close
`4503`; another active talker (one talker globally) → error `busy`
(`Sprachausgabe ist gerade belegt.`) + close `4409`; other playback start
failures → error `player_error` + close `1011`.
3. After `ready`, the client sends **binary frames only** containing raw
16 kHz mono signed 16-bit little-endian PCM (`pcm_s16le`), and ends with the
text frame `{"type":"stop"}` (strict JSON, max 2 KiB).
   - Max **8 KiB** per binary message (larger → error `bad_request` + close
     `1009`); max **4 MiB** total audio per session (larger → error
     `bad_request` + close `1009`); max **60 s** duration (→ error `timeout` +
     close `4408`); **5 s idle timeout** with no binary frame (→ error
     `timeout` + close `4408`).
   - Unexpected text frames (anything other than `{"type":"stop"}`), invalid
     JSON or oversized text (>2 KiB) → error `bad_request` + close `4400`
     (oversized text closes `1009`).
   - A failed PCM write to the playback process → error `player_error` +
     close `1011`.
   - The session is revalidated every ~2 s against `hub-auth`: if the session
     was logged out, expired or is no longer an admin session (or auth was
     enabled after an auth-off connection), the server sends error
     `unauthorized` + closes `4401` and stops playback.
4. On a normal `stop`, the server finishes playback, sends
   `{"type":"stopped"}` and closes with code `1000`. A client WebSocket close
   or disconnect stops playback and ends the session without an error frame.

**Error frame shape**: `{"type":"error","code":"<code>","message":"<safe message>"}`.
Messages are generic/credential-free. Error codes and close codes:
`bad_request`/`4400` (also `1009` for oversized binary/text/total audio),
`unauthorized`/`4401`, `forbidden`/`4403`, `timeout`/`4408`,
`busy`/`4409`, `unsupported`/`4415`, `unavailable`/`4503`,
`player_error`/`1011`.

**Logging/persistence**: only metadata is logged on start/stop (`camera_id`,
`output`, `username`, `duration_ms`, `bytes_in`); cookies, CSRF tokens, audio
bytes, credentials and URLs are never logged, and audio is not persisted.
The endpoint is exempt from the 120 s API request timeout; the 60 s voice
limit applies instead.

### `POST /api/v1/cameras/{id}/actions/{action}`

Admin + CSRF. `{action}` is either a built-in action or an `actions.buttons[].id`:

- `snapshot`: capture a still now (requires `pictures.enabled` and
  `pictures.manual_snapshot=true`; otherwise `400 {"error":"manual snapshots are disabled"}`).
- `pause` / `detection_pause`: pause motion detection for this camera.
- `resume` / `detection_resume`: resume motion detection.
- `detection_toggle`: toggle motion detection pause state.
- `eventstart`: trigger a manual motion event (fails `503` when the camera
  snapshot source is offline).
- `eventend`: end an active manual event (no-op when none is active).
- configured button id: execute the configured shell command asynchronously
  (fixed/controlled environment, non-blocking).

Response `200 {"ok":true}`; `404` unknown camera or action; `400` disabled
built-in; `403` guest. Reserved ids `snapshot`/`pause`/`resume` cannot be
redefined in `actions.buttons`.

### `GET /api/v1/cameras/{id}/events?limit=&since=`

Response `200 {"events": [EventRecord]}` newest first (`started_at` desc,
`id` desc). `limit` default 50, clamped to 1..=200. `since` optional RFC 3339
timestamp; returns events with `started_at >= since`. Invalid `since` → `400`;
`404` unknown camera.

### `POST /api/v1/cameras/{id}/notifications/test`

Admin + CSRF. Body:

```json
{"service": "webhook", "config": { }}
```

`service` ∈ `webhook|shell|email|telegram|upload` (`upload` tests the camera's
`upload` settings). `config` is optional: when present
it is the service object of the same shape as in `CameraConfig`
(`notifications.<service>`, or `upload` for `service=upload`; secrets
empty/omitted preserve the camera's stored secret); when absent the saved
config for that service is used.
The hub validates the config and performs one test delivery with a synthetic
camera/event payload. Response `200 {"ok":true}`; `400` validation or delivery
failure; `404` unknown camera. Guests `403`.

### 7.1 Camera media endpoints

Media paths follow section 4. All require an authenticated role allowed to
view the camera (`403` admin-only for guest, `404` unknown camera).

#### `GET /api/v1/cameras/{id}/media?kind=pictures&limit=60&cursor=`

- `kind`: `pictures` (default) or `movies`; invalid `400`.
- `limit`: default 60, clamped 1..=200.
- `cursor`: opaque string from a previous `next_cursor`; invalid `400`.
- Response `200` `MediaPage`: items sorted newest first (mtime desc, path desc),
  each with `thumbnail_url` and `url` pointing to `/api/v1/media/thumbnail` and
  `/api/v1/media/file` with percent-encoded `path`. `next_cursor` is `null` on
  the last page.

#### `POST /api/v1/cameras/{id}/media/delete`

Admin + CSRF. Body is one of two modes (mutually exclusive; unknown fields
rejected):

```json
{"paths": ["1/pictures/2026-12-30/12-00-00.jpg"]}
```

or delete-all:

```json
{"all": true, "kind": "pictures", "date": "2026-12-30"}
```

- `paths`: non-empty array, ≤1000 entries; every path must parse as canonical
  media for this camera (`400` otherwise); missing files are ignored; existing
  files are deleted.
- `all: true`: `kind` required (`pictures|movies`); `date` optional
  (`YYYY-MM-DD`) filters by media date (computed like `MediaItem.date`).
- Response `200 {"ok":true,"deleted": <count>}`; `400` invalid body/paths.

#### `GET /api/v1/cameras/{id}/media/zip?kind=pictures&date=YYYY-MM-DD`

- `kind` default `pictures`; invalid `400`.
- `date` optional `YYYY-MM-DD`; invalid `400`.
- Response `200` `Content-Type: application/zip`, `Content-Disposition:
  attachment; filename="camera-<id>-<kind>-<date|all>.zip"`. Archives all
  matching media of that camera/kind (and date when given); an empty match
  yields an empty valid zip.
- Job timeout: `settings.system.zip_timeout_seconds` (1..=3600). On timeout:
  `504 {"error":"zip timed out"}`.
- Concurrent zip jobs share the bounded media job limiter (default 2 slots) and
  hold a slot until the download body completes or is dropped. When no slot is
  free: `503 {"error":"media job queue is busy"}`.

#### `POST /api/v1/cameras/{id}/media/timelapse`

Admin + CSRF. Body:

```json
{"date": "2026-12-30", "fps": 15}
```

`date` required `YYYY-MM-DD`; `fps` optional 1..=60 (defaults to the camera's
`timelapse.fps`). Builds an MP4/MKV timelapse from that date's pictures. Job
timeout: `settings.system.timelapse_timeout_seconds` (1..=3600).
Responses:

- `200`:

```json
{"ok": true, "name": "timelapse-2026-12-30.mp4", "url": "/api/v1/media/timelapse/<token>", "size_bytes": 12345}
```

- `400` invalid params or no pictures for that date; `404` unknown camera;
  `504 {"error":"timelapse timed out"}`.

#### `GET /api/v1/media/timelapse/{token}`

Downloads a timelapse created above. `token` is an opaque URL-safe identifier
mapped server-side to a generated file and its camera; no path is accepted.
Auth required; camera `admin_only` rules apply fail-closed: guests get `403`
when the owning camera is `admin_only` or no longer exists, while admins keep
access to retained timelapse tokens. `token` is valid for 1 hour after
creation; after expiry or server restart → `404`. Response `200` with the
movie content type (`video/mp4` or `video/x-matroska`) and
`Content-Disposition: attachment; filename="<name>"`.

#### `GET /api/v1/media/file?path=&download=1`

- `path`: required canonical relative media path (percent-encoded query).
  Normalized/parsed with `hub-core`; invalid → `400`.
- Auth: session/API key required; guests get `403` if the path's camera id is
  `admin_only` or the camera no longer exists (fail closed for retained
  media). Admins may read retained media of deleted cameras. Missing file →
  `404`.
- Response `200` with `Content-Type` by extension, `Accept-Ranges: bytes`,
  `Content-Length`. `download=1` adds `Content-Disposition: attachment;
  filename="<basename>"`; otherwise inline.
- **Range**: single byte range `Range: bytes=start-end`, `bytes=start-`, or
  `bytes=-suffix`. Valid range → `206 Partial Content` with
  `Content-Range: bytes <start>-<end>/<total>` and `Content-Length:
  <end-start+1>`. Unsatisfiable or multi-range request → `416` with
  `Content-Range: bytes */<total>` and JSON error.

#### `GET /api/v1/media/thumbnail?path=`

Same `path`/auth/admin-only and fail-closed guest handling as `/media/file`.
Returns a cached JPEG thumbnail generated from a picture or the first frame of
a movie:
`200 Content-Type: image/jpeg`. Missing file or unsupported media → `404`;
invalid path `400`. No Range support.

## 8. System endpoints

### `GET /api/v1/system/stats`

Admin or guest (session/API key). Response `200` `SystemStats` matching the
workstation system-stats widget fields (CPU, memory, optional GPU, disk,
uptime, RFC 3339 generated_at).

### `GET /api/v1/system/info`

Admin or guest. Response `200` `SystemInfo`, including merged host fields
(`hostname`, `os_id`, `os_name`, `os_version`, `kernel`, `rust_version`,
`media_root`, `features`). The `rustc --version` probe is cached for the
process lifetime.

### `GET /api/v1/logs`

Admin only (session or API key). Response `200 {"logs": [LogInfo]}` listing
regular `*.log` files in the hub log directory (safe single-segment names).

### `GET /api/v1/logs/{name}?lines=200`

Admin only. `{name}` must match `[A-Za-z0-9._-]+\.log` and be one of the
listed log files (invalid name `400`, unknown `404`). `lines` default 200,
clamped 1..=2000. Response `200` `Content-Type: text/plain; charset=utf-8`
containing the last N lines (no JSON wrapper).

### `GET /api/v1/discover/devices`

Admin only (session or API key). Enumerates local V4L2 capture devices:
`200 {"devices": [DiscoverDevice]}` (empty array when none). `500` with JSON
error if enumeration itself fails.

### `GET /api/v1/openapi.json`

Public (no auth). Response `200` OpenAPI 3.0.3 JSON document describing this
API (no server secret values).

### `GET /api/v1/manifest`

Public (no auth). Response `200` `AppManifest` JSON (PWA manifest).

### `GET /api/v1/health`

Public (no auth). Response `200 {"status":"ok","ok":true,"version":"<crate
version>","name":"Eule"}` while the process can serve requests (does not
require cameras to be online).

## 9. Static SPA serving and fallback

- Static assets are served from `web/` (no Node build toolchain). `GET /` serves
  `web/index.html`.
- For any `GET` path that does not start with `/api/`: if it resolves to an
  existing regular file under `web/` (safe normalized path, no traversal) it is
  served with the matching content type; otherwise, if the path looks like a
  SPA route (no file extension and not under `/assets/`), `web/index.html` is
  returned with `Content-Type: text/html; charset=utf-8`. A missing asset with
  a file extension (e.g. `/assets/missing.js`) or under `/assets/` returns
  `404` (JSON for `/api/*`, plain `404` for static assets).
- `GET /api/...` or `/api/v1/...` paths that do not match a route return
  `404 {"error":"not found"}`. Non-GET requests to non-API paths return
  `405 {"error":"method not allowed"}`.
- `index.html` should be served with `Cache-Control: no-cache`; content-hashed
  assets may be cached immutably. Static responses never require auth; the SPA
  discovers auth/setup state through `GET /api/v1/me` and
  `GET /api/v1/setup/status`.

## 10. Security and operational notes

- Serve over HTTPS in production. Either use the built-in rustls TLS
  listener (`CAMERA_HUB_TLS_CERT` + `CAMERA_HUB_TLS_KEY`; see below) or a
  reverse proxy with the proxy IP/CIDR in `CAMERA_HUB_TRUSTED_PROXIES` so
  forwarded proto/for headers are honored. When TLS is enabled (built-in or
  trusted-proxy HTTPS), `hub_session` is set with `Secure`, responses include
  `Strict-Transport-Security: max-age=31536000` (built-in TLS, no
  `includeSubDomains`), and the voice WebSocket requires an `https://` Origin.
  Keep `setup-token` at mode `0600`; never log its value.
- **Built-in TLS**: `CAMERA_HUB_TLS_CERT` and `CAMERA_HUB_TLS_KEY` are PEM file
  paths. Both set → HTTPS is served on `CAMERA_HUB_BIND`; plaintext HTTP on the
  same port receives a bounded `308` redirect to the matching `https://` URL
  (`Host` ignored, `local_addr` used; malformed/oversized `400`, garbage
  closed) without cookies or application data; both unset → plain HTTP as
  before; only one set or unreadable/invalid PEM fails startup fast without
  logging the key. ALPN advertises `http/1.1`; TLS handshakes have a 10 s
  timeout. Browser microphone capture (`getUserMedia`) requires a
  secure context (`https://` or `localhost`), so remote push-to-talk requires
  TLS either built-in or via a trusted reverse proxy.
- **Security headers**: `Permissions-Policy: camera=(),
  microphone=(self), geolocation=()` (microphone constrained to same origin);
  CSP keeps `script-src 'self'` and uses `connect-src 'self' ws: wss:` so
  same-origin WebSockets work in all browsers. HSTS is added only when the
  built-in TLS listener is active.
- Camera secrets and notification/upload credentials are stored server-side and
  never returned by any API response (including `/settings/dump`).
- All file-serving endpoints are rooted at `media_root`; path normalization,
  same-camera checks and admin-only camera checks happen before opening files.
- Backup/restore is admin-session-only, CSRF-protected, size-capped and
  path-allowlisted; restore preserves credentials/API keys to avoid lockout or
  key resurrection.
- Bounded jobs: zip/timelapse timeouts are validated 1..=3600; zip/timelapse
  concurrency is bounded by the hub-media semaphore (zip slots stay reserved
  until the download body completes or is dropped); invalid timeouts/time
  overflow must never panic.
- Log lines endpoint uses allowlisted log names and bounded `lines`; no
  arbitrary path read.
- **PTZ:** PTZ configuration and `POST /cameras/{id}/ptz` are admin-only. The
  admin-supplied `ptz.device_url` (like `source_url`) is an
  admin-authenticated SSRF surface restricted to `http|https`; ONVIF requests
  carry credentials only in request bodies. `ptz.password` is write-only and
  never returned (only `ptz.password_set`), guest camera views clear the
  `ptz` config block, detection reasons are bounded and credential-redacted,
  upstream PTZ failures return a generic `502` message without URLs/userinfo,
  and PTZ credentials are never logged.
