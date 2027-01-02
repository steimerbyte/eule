# Eule Feature Matrix (MotionEye parity vs v1 scope)

This matrix maps every MotionEye capability found in the source scan
(`motioneye/config.py`, `motioneye/handlers/`, `motioneye/uploadservices.py`,
`motioneye/controls/`, `motioneye/wsswitch.py`, `motioneye/settings.py`,
`motioneye/motionctl.py`, `motioneye/remote.py`, `motioneye/mediafiles.py`) to
the v1 Eule scope. The scanned MotionEye tree also contains tests and
`openapi.json` that were used to verify endpoints and option names.

**Status legend**

| Status | Meaning |
|--------|---------|
| **Implemented** | Capability is provided in v1 with MotionEye-compatible behavior. |
| **Adapted** | Capability exists in v1 with a different model, name or mechanism; the difference is stated in the row. |
| **Deferred** | Not in v1; revisit requires explicit owner sign-off (rationale given). |
| **Excluded** | Intentionally outside Eule's architecture/scope; not planned for v1. |

> **Detection engine note**: Eule's motion detector is a **simple
> frame-diff adaptation** (threshold percent, pixel diff threshold, noise level,
> tune flags, static grid mask, rate limits). The diff is normalized for global
> luminance gain/offset changes, and a continuous motion state re-baselines
> after two consecutive stable frames so persistent lighting or exposure
> changes do not keep motion active indefinitely. It is **not** the C `motion`
> daemon. Motion-daemon-specific tuning parity (daemon options, webcontrol,
> config files, relay events) is not claimed and is listed as excluded below.

> **Scope decision / owner sign-off**: the v1 scope (including every Deferred
> and Excluded row) was fixed by the planning committee on 2026-12-30 and is
> recorded here as the explicit scope decision; it is not reopened by this
> foundation slice. Expanding scope to add a Deferred or Excluded capability
> requires explicit owner sign-off before implementation.

## 1. Camera sources and camera management

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Local V4L2 camera (`/dev/videoN`, `videodevice`) | Implemented | `CameraConfig.type=local`, `device`; hub-managed loopback `ustreamer` child process per camera |
| Network camera (`netcam`: RTSP/RTSPS/HTTP/HTTPS URL, `netcam_userpass`) | Implemented | `type=netcam`, `source_url`, `source_username`, `source_password`, `source_extra` (ffmpeg/transport options) |
| RTSP transport selection (TCP/UDP, `netcam_use_tcp`), keepalive/tolerant-check flags | Adapted | Transport/options pass through `source_extra`; no separate boolean fields |
| RTMP netcam URLs | Deferred | Not required by v1 scope (RTSP/HTTP + MJPEG only); test/probe support only |
| Simple MJPEG camera (`@proto=mjpeg`, URL) | Implemented | `type=mjpeg`, `source_url` (`http`/`https`), optional credentials |
| Raspberry Pi MMAL camera (`mmalcam_name`, `mmalctl`) | Excluded | Deprecated Raspberry Pi MMAL stack, not present on x86_64 workstation; v1 targets V4L2 and network sources |
| Remote MotionEye camera / multi-instance federation (`remote.py`, `@proto=motioneye`, `remote_secret`, HMAC peer auth, `_relay_event`) | Deferred | Cross-instance federation and HMAC peer protocol are out of v1; single-hub deployment is the v1 product |
| Camera add via UI (`add_camera`, per-proto defaults, V4L2 resolution pick) | Implemented | `POST /api/v1/cameras`; defaults in `hub-core`; client picks resolution |
| Camera remove (`rem_camera`) | Implemented | `DELETE /api/v1/cameras/{id}` (media retained on disk) |
| Camera enable/disable (`@enabled`) | Implemented | `CameraConfig.enabled` |
| Admin-only cameras (`@admin_only`, `_NON_ADMIN_CAMERA_FIELDS`) | Implemented | `admin_only`; guest views omit/hide and get 403; public view exposes config to authorized users |
| Camera config test before/after save (`/config/{id}/test`, proto probes) | Implemented | `POST /cameras/test` and `POST /cameras/{id}/test` (V4L2/RTSP/HTTP/MJPEG source probe) |
| V4L2 device discovery (`v4l2ctl.list_devices`) | Implemented | `GET /api/v1/discover/devices` |
| V4L2 format/resolution enumeration (`list_resolutions`, `list_formats`) | Implemented | `DiscoverDevice.formats` (`Format {width,height,framerate}`) |
| V4L2 controls / `vid_control_params` / `auto_brightness` | Deferred | Hardware control tuning is not in the v1 config schema; device controls stay at driver defaults |
| Config file version/migration (`migration.py`, `@config_motioneye_version`) | Excluded | Eule stores state in SQLite, not `motion.conf`/`camera-*.conf`; no MotionEye config migration |
| Arbitrary `extra_options` passthrough to Motion | Adapted | `extra_motion_options` string stored/validated; hub-motion interprets supported options only |

## 2. Capture, streaming, overlay and privacy mask

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Capture resolution (`width`/`height`) and framerate | Implemented | `resolution` (`WIDTHxHEIGHT`, 96..=4096), `framerate` 1..=60 |
| Rotation 0/90/180/270 (`rotate`) | Implemented | `rotation` validated set |
| Video streaming toggle (`video_streaming`, `stream_localhost`) | Adapted | `streaming.enabled`; hub always binds ustreamer to loopback and proxies `/cameras/{id}/stream.mjpg` (no per-camera port/LAN exposure) |
| Streaming framerate (`stream_maxrate`) and quality (`stream_quality`) | Implemented | `streaming.framerate` (1..=60), `streaming.quality` (1..=100) |
| Streaming resolution percentage and server-side resize (`@webcam_resolution`, `@webcam_server_resize`) | Adapted | Single `streaming.resize_percent` (10..=100) applied server-side |
| Motion-optimized stream (`stream_motion`) | Implemented | `streaming.motion_optimized` |
| Per-camera stream port (`stream_port`) and streaming basic/digest auth (`stream_auth_method`, `stream_authentication`) | Adapted | Replaced by hub-managed loopback child + hub session/API-key auth on the proxied stream; no per-camera basic/digest credentials |
| Current picture/snapshot (`picture/current`, `/picture/frame`) | Implemented | `GET /cameras/{id}/snapshot.jpg` (optional `width`/`height`, cache-buster `t`) |
| Live MJPEG stream proxy | Implemented | `GET /cameras/{id}/stream.mjpg` (`multipart/x-mixed-replace`) |
| Text overlay left/right (`text_left`, `text_right`, `text_scale`, `text_double`) with camera-name/timestamp presets | Adapted | `overlay.left`, `overlay.right` (free-form strftime templates; defaults `""` and `%Y-%m-%d %H:%M:%S`), `overlay.scale` 1..=10; presets are a UI convenience |
| Privacy mask (editable polygon file `mask_privacy`, `build_editable_mask_file`) | Adapted | Replaced by the static 32×18 grid mask (`motion.mask_enabled`, `mask_cols`, `mask_rows`, `mask_cells`) shared as the camera mask; no free-form polygon editor/file format |
| WebControl interface (`webcontrol_*` HTTP control on Motion daemon) | Excluded | No Motion daemon; hub exposes its own action API (`POST /cameras/{id}/actions/{action}`) |

## 3. Still images and timelapse

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Still images enable (`still_images`, `picture_output`) | Implemented | `pictures.enabled` |
| Capture modes: motion-triggered, motion-triggered-one ("best"), interval snapshots, all frames, manual | Implemented | `pictures.mode`: `motion-triggered`, `motion-triggered-one`, `interval`, `all-frames`, `manual` |
| Snapshot interval (`snapshot_interval`) | Implemented | `pictures.interval_seconds` (1..=86400) |
| Image filename template (`image_file_name`, `picture_filename`) | Implemented | `pictures.filename_template` (motionEye-style subset, subpaths allowed) |
| Image quality (`image_quality`, `picture_quality`) | Implemented | `pictures.quality` (1..=100) |
| Manual snapshots (`@manual_snapshots`, `snapshot` action) | Implemented | `pictures.manual_snapshot` + built-in `snapshot` action |
| Pre-capture / post-capture frames (`pre_capture`, `post_capture`) | Implemented | `pictures.pre_capture_frames`, `pictures.post_capture_frames` (0..=300) |
| Preserve pictures days (`@preserve_pictures`) + janitor cleanup | Implemented | `pictures.preserve_days` (0 keeps forever, max 3650); cleanup interval via `settings.storage.cleanup_interval_hours` |
| Debug media on motion (`create_debug_media`, `picture_output_motion`, `movie_output_motion`) | Implemented | `motion.create_debug_media` |
| Timelapse settings (`timelapse`, `timelapse_timeout`) | Implemented | `timelapse.*` config and `POST /cameras/{id}/media/timelapse`; timeout `settings.system.timelapse_timeout_seconds` (1..=3600) |
| Timelapse job/download endpoint (`/picture/{id}/timelapse/{group}`) | Implemented | `POST .../media/timelapse` → token URL + `GET /api/v1/media/timelapse/{token}` (adapted token flow) |

## 4. Movies

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Movie recording enable (`movies`, `movie_output`) | Implemented | `movies.enabled` |
| Recording modes: motion-triggered vs continuous (`@recording_mode`, `emulate_motion`) | Implemented | `movies.mode`: `motion-triggered`, `continuous` |
| Movie codecs (`movie_codec`, ffmpeg codec list) | Implemented | `movies.codec`: `libx264`, `libx265`, `h264_vaapi`, `h264_v4l2m2m`, `copy` |
| Movie quality (`movie_quality`) | Implemented | `movies.quality` (1..=100) |
| Maximum movie length (`movie_max_time`, `max_movie_length`) | Implemented | `movies.max_length_seconds` (1..=3600) |
| Movie filename template (`movie_filename`) | Implemented | `movies.filename_template` |
| Movie passthrough (`movie_passthrough`) | Implemented | `movies.passthrough` |
| Preserve movies days (`@preserve_movies`) | Implemented | `movies.preserve_days` (0 keeps forever, max 3650) |
| Movie playback/preview/download with Range (`MoviePlaybackHandler`, `MovieDownloadHandler`) | Implemented | `GET /api/v1/media/file?path=&download=1` with single-byte `Range` → `206`; thumbnail endpoint for first frame |
| Movie list/delete/delete-all (`movie/list`, `movie/delete`, `movie/delete_all`) | Implemented | `GET /cameras/{id}/media?kind=movies`, `POST /cameras/{id}/media/delete` |

## 5. Motion detection

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Motion detection master switch (`@motion_detection`) and pause/resume (`detectionpause`, `detectionstart`) | Implemented | `motion.enabled` + built-in `pause`/`resume` actions; `CameraState.paused` |
| Frame-change threshold (`frame_change_threshold` → pixel count `threshold`, percent UI) | Adapted | `motion.threshold_percent` (percent of grid/changed pixels) and `motion.pixel_diff_threshold` (per-pixel residual luminance diff 0..=255 after global gain/offset normalization) |
| Threshold maximum (`threshold_maximum`, `max_frame_change_threshold`) | Implemented | `motion.threshold_maximum` (0..=100) |
| Auto threshold tuning (`threshold_tune`, `auto_threshold_tuning`) | Adapted | `motion.threshold_tune` flag in the adapted diff engine; tuned threshold stays between half the configured threshold and `threshold_maximum` |
| Noise level / auto noise detection (`noise_level`, `noise_tune`, `auto_noise_detect`) | Adapted | `motion.noise_level` (0..=255) and `motion.noise_tune` (adaptive noise floor capped at +64 above `noise_level` and decaying on quiet frames); adapted algorithm, not Motion's noise model |
| Light switch detection (`lightswitch_percent`, `light_switch_detect`) | Adapted | `motion.light_switch_percent` (0..=100); adapted simple-diff compensation |
| Despeckle filter (`despeckle_filter`, `EedDl`) | Adapted | `motion.despeckle` boolean (filter chain simplified) |
| Minimum motion frames (`minimum_motion_frames`) | Implemented | `motion.minimum_motion_frames` (1..=100) |
| Event gap (`event_gap`) | Implemented | `motion.event_gap_seconds` (0..=3600) |
| Event rate limiting (new hub guard; MotionEye relied on event handling timing) | Adapted | `motion.min_interval_seconds` (default 5, 0..=86400) and `motion.max_per_minute` (default 30, 1..=1000) |
| Motion mask editable polygon (`motion_mask_type=editable`, `mask_file`) | Adapted | Static `mask_cols`×`mask_rows` grid (`mask_cols=32`, `mask_rows=18` default) with `mask_cells` row-major indices instead of polygon PGM files |
| Smart adaptive mask (`motion_mask_type=smart`, `smart_mask_speed`, sluggishness) | Excluded | Replaced by static grid mask + `threshold_tune`/`noise_tune` flags (explicit v1 scope decision) |
| Show frame changes (`text_changes`, `show_frame_changes`) | Implemented | `motion.show_changes` |
| Locate motion (redbox style, `locate_motion_mode`, `locate_motion_style`) | Adapted | `motion.locate_motion` boolean; fixed box style, no style selector |
| Debug media (`create_debug_media` mapped to debug pictures/movies) | Implemented | `motion.create_debug_media` |
| Motion event / detection UI buttons (`@motion_event_button`, `@motion_detection_button`, eventstart/eventend) | Adapted | Built-in `snapshot`/`pause`/`resume` actions plus user-configurable `actions.buttons`; no per-camera toggle booleans |
| Motion daemon control interface and daemon-specific tuning (`motionctl`, `motion.conf`, webcontrol auth/params, `emulate_motion`, `stream_motion` internals) | Excluded | Eule uses its own simple-diff engine and ustreamer; Motion daemon-specific tuning parity is explicitly not claimed |
| Motion relay events / HMAC peer callbacks (`relayevent`, `_relay_event`) | Excluded | No Motion daemon and no peer federation in v1 |

## 6. Working schedule

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Weekly working schedule per weekday (`@working_schedule`) | Implemented | `schedule.days` map `mon..sun`, lists of `["HH:MM","HH:MM"]` (max 16/day) |
| Schedule mode during/outside (`@working_schedule_type`) | Implemented | `schedule.mode`: `during`, `outside` |
| Overnight schedule ranges (e.g. 22:00–06:00, `wsswitch._during_working_schedule`) | Implemented | `start > end` spans midnight into the next day; `start <= end` is same-day inclusive |

## 7. Events, notifications and hooks

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Webhook notification on event start (`web_hook_notifications_*`, methods GET/POST/POSTf/POSTj/POSTt/PUT…) | Adapted | `notifications.webhook`: single webhook with `url`, uppercase `method` (`GET`/`POST`/`PUT`/`PATCH`), `body_type` (`json`/`form`/`text`), `body_template` (placeholders `{camera}`, `{event}`, `{time}`, `{picture}`, `{movie}`), `verify_tls`; fires on motion event start |
| Separate webhook on event end (`web_hook_end_notifications_*`) and storage/save (`web_hook_storage_*`) | Adapted | Not duplicated as separate webhook configs; event lifecycle handled by `notifications.shell` (`event_end`, `picture_save`, `movie_end`) |
| Shell hooks on event start/end, picture save, movie end (`on_event_start`, `on_event_end`, `on_picture_save`, `on_movie_end`) | Implemented | `notifications.shell.{event_start,event_end,picture_save,movie_end}` |
| Email notifications (`sendmail.py`: SMTP host/port, TLS, username/password, verify, from/to, subject, attach picture) | Implemented | `notifications.email` (`tls`: `none`/`starttls`/`ssl`, `verify_tls`, `attach_picture`, subject template `Motion detected: {camera}`) |
| Telegram notifications (`sendtelegram.py`: bot token, chat id, thread/topic id, text first, send movies) | Implemented | `notifications.telegram` (`bot_token`, `chat_id`, `thread_id`, `text_first`, `send_movies`) |
| Notification test/validation (`/config/{id}/test` notification branches) | Implemented | `POST /api/v1/cameras/{id}/notifications/test` (`service` ∈ `webhook|shell|email|telegram|upload`, optional `config`) |
| Motion event/detection buttons for UI | Implemented | Built-in `snapshot`/`pause`/`resume` actions + custom buttons (see section 5) |
| Event history | Implemented | New `EventRecord` store and `GET /api/v1/cameras/{id}/events?limit=&since=` (MotionEye derived events from files/logs only) |
| MotionEye relay event hook | Excluded | No Motion daemon (see section 5) |

## 8. Upload services and storage

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| FTP upload (`uploadservices.FTP`) | Implemented | `upload.service=ftp` with host, port, path, username/password, verify_tls, delete_local |
| FTPS upload (explicit TLS, session reuse) | Implemented | `upload.service=ftps` (explicit TLS; `verify_tls` toggles certificate verification) |
| WebDAV upload (`uploadservices.Webdav`) | Implemented | `upload.service=webdav` with `url`, `path`, credentials, verify_tls, delete_local |
| SFTP upload (`uploadservices.SFTP`) | Deferred | Needs SSH library/host-key policy; explicitly excluded from v1 scope (rationale: added dependency and key-management surface; owner sign-off required) |
| Google Drive upload (`uploadservices.GoogleDrive`, OAuth2) | Deferred | OAuth2 browser flow + token storage not in v1; owner sign-off required |
| Google Photos upload (`uploadservices.GooglePhoto`, OAuth2) | Deferred | Same OAuth2 dependency/token surface; owner sign-off required |
| Dropbox upload (`uploadservices.Dropbox`, OAuth2) | Deferred | Same OAuth2 dependency/token surface; owner sign-off required |
| S3 upload (`uploadservices.S3`, access key/secret/bucket/endpoint/SSE-C) | Deferred | Extra SDK/credential surface and cloud-specific settings; owner sign-off required |
| Upload picture/movie toggles (`@upload_picture`, `@upload_movie`), subfolder option (`@upload_subfolders`), clean uploaded/cloud (`@clean_uploaded`, `@clean_cloud_enabled`) | Adapted | v1 uploads both pictures and movies to `upload.path`; `upload.delete_local` replaces uploaded-local cleanup; no cloud-clean logic |
| SMB/network-share storage mounts (`smbctl`, `@network_server`, `@network_share_name`, `@network_smb_ver`, `@storage_device=network-share`) | Deferred | Requires root/CIFS mount management; v1 uses local `settings.storage.media_root`; owner sign-off required |
| Local disk/partition selection, mount points, disk listing (`diskctl`, `available_disks`, `storage_device=local-disk*`) | Deferred | OS-level block-device management is outside v1; storage is a single `media_root` path |
| Camera target directory (`target_dir`, root directory UI, disk used/total) | Adapted | Media root is global (`settings.storage.media_root`) with canonical `<camera_id>/<kind>/...` layout; disk totals available via `GET /system/stats` |

## 9. Custom actions

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Fixed PTZ/camera action scripts (`_ACTIONS`: lock/unlock, light_on/off, alarm_on/off, up/down/left/right, zoom, presets 1-9) | Implemented (PTZ) / Adapted (other scripts) | Native PTZ auto-detection and control: ONVIF PTZ for network cameras and V4L2 `pan_absolute`/`tilt_absolute`/`zoom_absolute` for local cameras via `POST /api/v1/cameras/{id}/ptz` (`action: detect|move|stop`, normalized pan/tilt/zoom -1..1) with per-camera `ptz` settings (optional ONVIF device_url/profile_token/username/password falling back to source credentials), background detection on startup/config change and cached `state.ptz = {available, protocol, detected, reason, detected_at}`. Clean/zen live view ships an on-screen joystick panel (analog pad + +/− zoom buttons): virtual X/Y pan via joystick and +/− zoom buttons for guests or unavailable cameras, PTZ pan/tilt via joystick and PTZ zoom via +/− buttons for admins with automatic detection polling, throttled continuous move + stop cleanup and virtual fallback on failure. Remaining fixed scripts (lock/light/alarm/presets) map to arbitrary per-camera `actions.buttons[{id,name,command}]` (≤32, unique URL-safe ids) executed via `POST /cameras/{id}/actions/{action}`; unused PTZ names can still be configured as custom buttons |
| Built-in actions (`snapshot`, event start/end, detection pause/start) | Adapted | Built-in `snapshot`, `pause`, `resume` action ids (reserved); custom ids cannot collide |
| Action execution endpoint (`/action/{camera}/{action}`) | Implemented | `POST /api/v1/cameras/{id}/actions/{action}` (admin only) |

## 10. Media browser

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Picture listing by camera/group/date (`/picture/{id}/list`) | Implemented | `GET /api/v1/cameras/{id}/media?kind=pictures&limit=&cursor=` (cursor pagination) |
| Movie listing (`/movie/{id}/list`) | Implemented | `GET /api/v1/cameras/{id}/media?kind=movies&limit=&cursor=` |
| Picture/movie download (`download`, `MovieDownloadHandler`) | Implemented | `GET /api/v1/media/file?path=&download=1` |
| Picture/movie preview thumbnails (`preview`) | Implemented | `GET /api/v1/media/thumbnail?path=` (JPEG; movie first frame) |
| Movie playback with seeking/Range (`MoviePlaybackHandler`) | Implemented | `GET /api/v1/media/file` with `Range` → `206` |
| Picture slideshow in media viewer | Implemented | Client-side viewer (`web/js/islands/media-viewer.js`): 2/3/5/10 s interval auto-advance (default 3 s), play/pause toggle, prev/next, keyboard `Space` toggles and arrows navigate; stops on dialog close, video item or empty list; hidden for single-item lists and videos |
| Delete single / delete all pictures and movies (`delete`, `delete_all`) | Implemented | `POST /api/v1/cameras/{id}/media/delete` (`paths` or `all:true, kind, date?`) |
| Zip archive by group/date (`zipped`) | Implemented | `GET /api/v1/cameras/{id}/media/zip?kind=&date=` (`settings.system.zip_timeout_seconds`, 504 on timeout) |
| Timelapse generation from pictures (`timelapse`) | Implemented | `POST /api/v1/cameras/{id}/media/timelapse` → `{ok,name,url,size_bytes}` + GET token |
| Picture HEAD/ETag support (`PictureHandler.compute_etag`, `head`) | Deferred | Not part of the v1 contract; media URLs are immutable-by-path and Range is supported for movies; ETag/HEAD can be added later without contract break |
| Media list concurrent job limits/timeouts (`LIST_MEDIA_TIMEOUT`, `LIST_MEDIA_MAX_PARALLEL`) | Adapted | Hub-media uses a bounded ffmpeg/job semaphore; only zip/timelapse timeouts are user-configurable |

## 11. Authentication, users and security

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Admin and normal (surveillance) users (`@admin_username`, `@admin_password`, `@normal_username`, `@normal_password`) | Adapted | `admin` and `guest` roles; guest is read-only; admin + guest credentials configured through setup and `/auth/settings`; no separate normal-user username/password in `motion.conf` |
| Login/logout (`/login`, `/logout`, session cookie) | Implemented | `POST /auth/login`, `POST /auth/logout`, `hub_session` HttpOnly SameSite=Lax cookie |
| Password hashing/storage (PasswordHasher) | Implemented | Server stores password hashes only (hub-auth); plaintext never logged/returned |
| Password change/password hook (`PASSWORD_HOOK`) | Adapted | `POST /auth/password` changes own password; `PASSWORD_HOOK` external program hook is Excluded/not in v1 |
| First-run onboarding | Adapted | Replaced MotionEye default/main-config credentials with one-time setup token file `~/.local/share/camera-hub/setup-token` (0600), logged path only, `/setup` flow |
| CSRF protection | Implemented | New: session-bound `csrf_token` from `/me`, `X-CSRF-Token` required for cookie mutations; exempt setup/login/API-key auth |
| Auth-off mode | Implemented | Explicit opt-in via `PUT /auth/settings {"auth_enabled":false,"current_password":"..."}` (anonymous admin); never implicit |
| API keys (`apikeys.py`, list/add/rem, admin-only) | Adapted | `Authorization: Bearer` / `X-API-Key` with `ch_` keys; hashed at rest, shown once; denied for backup/restore, user/auth management, API-key management, settings dump; no CSRF required |
| Login rate limiting and trusted proxy handling (`login.py`, `TRUSTED_PROXIES`) | Implemented (rate limiting) / Deferred (`TRUSTED_PROXIES`) | hub-auth bounds in-memory failed attempts per username and client IP (and a shared key for setup attempts): 5 failures arm 30 s backoff doubling to 900 s cap, 1024-key map, 1 h failure window, HTTP `429`; successful login/setup clears state. Reverse-proxy exposure and a `TRUSTED_PROXIES` allowlist remain deployment-side in v1 |
| Session expiry configuration (`NORMAL_SESSION_EXPIRY_HOURS`) | Deferred | Fixed server session policy in v1; configuration can be added later without API break |
| Config backup/restore (`backup`, `restore`, tar.gz of configs/masks/api_keys) | Adapted | `POST /backup` + `POST /backup/restore`: tar.gz with `settings.json` + `cameras.json` only; intentionally excludes events, users, password hashes, sessions and API keys. Restore atomically replaces settings and camera configs (preserving current users/keys to avoid lockout) and deletes/reinserts cameras, so event history is cleared via `ON DELETE CASCADE`; admin session + CSRF, 8 MiB cap, member allowlist |
| API keys preserved on restore (MotionEye behavior) | Adapted | API keys are never part of backup/restore; current keys stay in force |
| Auth settings API (admin/normal usernames in main config) | Adapted | `GET/PUT /auth/settings` manages `auth_enabled`, guest enable/username/password |

## 12. System, ops and web UI

| Capability (MotionEye scan) | Status | v1 mapping / rationale |
|---|---|---|
| Main settings UI/API (language `@lang`, admin/normal usernames; `motioneye.conf` options via `/settings`) | Adapted | `GET/PUT /settings` exposes `general` (server_name, language default `de`, timezone default `Europe/Berlin`), `storage`, `system`; advanced daemon/settings-file options are not exposed |
| Language/localization (35 MotionEye locales) | Deferred | `language` setting exists and defaults to `de`; full translation catalog/UI i18n is deferred beyond the foundation/v1 API contract |
| Server name | Implemented | `settings.general.server_name` (default `camera-hub`); hostname/timezone also in general settings |
| Timezone | Implemented | `settings.general.timezone` (default `Europe/Berlin`) drives schedule/media-date evaluation |
| System statistics/dashboard | Implemented | New `GET /system/stats` matching the workstation widget fields (CPU, load, temp, memory, optional GPU, disk, uptime) and `GET /system/info` |
| Logs listing/viewer (`/log/{name}`, motionEye log + Motion log) | Adapted | `GET /logs`, `GET /logs/{name}?lines=200` tail hub log files; no Motion daemon log |
| OpenAPI document (`/openapi.json`, `OpenApiHandler`) | Implemented | `GET /api/v1/openapi.json` (OpenAPI 3.0.3) |
| Web app manifest (`/manifest.json`, `ManifestHandler`) | Adapted | `GET /api/v1/manifest` (`AppManifest`); SPA root serves static assets |
| Web UI SPA (desktop/mobile dashboard, camera/settings/media views) | Implemented | Delivered static German ES-module SPA in `web/` (no npm build/CDN) served by hub-api with SPA fallback: login/setup, live grid/single view, 11-tab camera settings (incl. 32×18 mask editor and schedule editor), media viewer with slideshow, automations and system dashboard/widget; clean/zen live button (`UI ausblenden`) hides the full UI with wheel/pinch/drag/keyboard zoom and `Beenden`/`Esc`/`F` exit; SVG prerenders in `docs/ui/prerenders/` and judgment notes in `docs/ui/JUDGMENT.md` (see `docs/UI.md`) |
| Add/remove cameras UI flag (`ADD_REMOVE_CAMERAS`) | Adapted | Camera mutations are always admin-only in v1; no global toggle |
| Reboot/shutdown buttons (`ENABLE_REBOOT`, `PowerHandler`, `powerctl.py`) | Excluded | Host power control is motionEyeOS-class and unsafe for a normal service; `system.enable_reboot` exists (default false) but v1 has no power endpoint |
| motionEyeOS system settings: WiFi/network config, OTA updates, GPIO (`extra/`, `meyectl`, `motioneye_init`) | Excluded | Platform-specific distribution management; camera-hub deploys as a release-based user service on the workstation |
| Motion daemon process supervision (`motionctl.py`, start/stop/check, restart_on_errors, motion_control_* settings) | Excluded | camera-hub manages `ustreamer` children per local camera and its own in-process motion engine |
| Advanced timers/tuning in `motioneye.conf` (SMTP timeout, MJPG client timeouts, mount check interval, etc.) | Excluded | Internal bounded defaults in hub crates; only zip/timelapse timeouts are user settings |
| Setup token file hardening (`0600`, single-use) | Implemented | New first-run mechanism (see section 11) |

## 12.1 Audio / Voice output

**Owner sign-off (2027-01-02 committee decision):** v1 delivers push-to-talk to
the host system speaker plus camera-speaker detection only; camera-speaker
playback and the remaining audio items are explicitly deferred to v2 and
require owner sign-off to re-open.

| Capability | Status | v1 mapping / rationale |
|---|---|---|
| Push-to-talk to host default system speaker (browser mic → WebSocket → PCM → `pactl` default sink via ffmpeg) | Implemented | `GET /api/v1/cameras/{id}/voice/stream` WebSocket: admin browser session, strict Origin/Host, CSRF in first `start` frame, `ready`/binary `pcm_s16le` 16 kHz mono/`stop`/`stopped`, 8 KiB frames, 4 MiB total, 60 s max, 5 s idle, 4 concurrent sessions; playback uses the PulseAudio/PipeWire default sink discovered via `pactl` (`CAMERA_HUB_PACTL_BIN`, default `/usr/bin/pactl`) |
| Per-camera voice output selection config | Implemented | `CameraConfig.voice.output` (`system` default, `camera` rejected in v1 validation); admin `CameraPublic.voice`/`CameraState.voice`, guest redaction (omitted) |
| ONVIF camera-speaker detection | Implemented | System speaker (`pactl`) and camera speaker (ONVIF audio output/backchannel probe for `netcam`/`mjpeg`) capabilities in `state.voice`; admin-only `POST /api/v1/cameras/{id}/voice/detect` refreshes detection; bounded, credential-redacted reasons |
| Camera-speaker backchannel playback / ONVIF RTSP backchannel | Deferred (v2) | Detection-only in v1 (`output:"camera"` rejected with `unsupported`/`4415`); ONVIF RTSP backchannel playback needs a media-backchannel pipeline and is deferred to v2 (owner sign-off required) |
| Proprietary two-way audio protocols | Deferred (v2) | Not part of v1; no vendor-specific audio SDKs (owner sign-off required) |
| Return/continuous audio (camera microphone monitoring) | Deferred (v2) | v1 is push-to-talk output only; continuous/return audio not implemented (owner sign-off required) |
| Voice/audio recording and text-to-speech (TTS) | Deferred (v2) | Audio is never persisted in v1; recording and TTS are deferred to v2 (owner sign-off required) |

## 13. Capabilities new in camera-hub (not MotionEye parity items)

- Versioned `/api/v1` JSON contract with typed `hub-core` models, validation and
  `{"error":"message"}` errors; OpenAPI document at `/api/v1/openapi.json`.
- `GET /api/v1/health`, `GET /api/v1/setup/status`, `GET /api/v1/me` and
  `/api/v1/manifest`.
- Session cookie + CSRF token flow; API keys with restricted-endpoint policy.
- Cursor-paginated media API and event API (`EventRecord`, `GET .../events`).
- Canonical media layout `<media_root>/<camera_id>/<kind>/<date>/<file>` and
  shared normalization helpers in `hub-core`.
- Bounded job timeouts (zip/timelapse 1..=3600 s) and explicit motion rate
  limits (`min_interval_seconds` default 5, `max_per_minute` default 30).
- System stats endpoint with the same fields as the existing workstation
  system-stats widget.
- Live voice output (browser push-to-talk to host system speaker over
  WebSocket PCM) with per-camera voice settings, system/camera speaker
  detection and built-in rustls TLS (see 12.1).

## 14. Deferred / Excluded register (explicit, with rationale and sign-off)

The following items are intentionally **not** implemented in v1. Each row is
an explicit scope decision; re-opening any of them requires explicit owner
sign-off before implementation.

| Item | Status | Rationale | Sign-off |
|---|---|---|---|
| Remote MotionEye peer / HMAC federation (`remote.py`, `_relay_event`) | Deferred | Multi-instance federation, relay secrets and peer HMAC protocol are a large security surface not needed for a single-hub v1 | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| Google Drive / Google Photos upload (OAuth2) | Deferred | Browser OAuth flow, token refresh and credential storage surface; not required for local FTP/FTPS/WebDAV v1 | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| Dropbox upload (OAuth2) | Deferred | Same OAuth2/token-storage surface; v1 keeps upload integrations local/credential-based | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| S3 upload | Deferred | Adds cloud SDK/credential/SSE-C configuration surface; not in v1 upload scope | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| SMB/network-share storage mounts | Deferred | Requires privileged mount management (`cifs-utils`, root); v1 uses local `media_root` | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| SFTP upload | Deferred | Requires SSH client library and host-key verification policy; v1 covers FTP/FTPS/WebDAV | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| Raspberry Pi MMAL camera | Excluded | Deprecated Pi-only stack; target hosts use V4L2/USB and network cameras | v1 scope decision recorded 2026-12-30; owner sign-off required to change |
| motionEyeOS-only system settings (WiFi/network config, reboot/shutdown/OTA/GPIO) | Excluded | Distribution/platform management; camera-hub is a release-based user service, not an OS image | v1 scope decision recorded 2026-12-30; owner sign-off required to change |
| Motion daemon-specific tuning parity | Excluded | camera-hub uses an adapted simple frame-diff engine (not the Motion C daemon); daemon options/webcontrol/relay are not reproduced | v1 scope decision recorded 2026-12-30; owner sign-off required to change |
| Smart adaptive mask (`smart_mask_speed`) | Excluded | Replaced by a static 32×18 grid mask plus `threshold_tune`/`noise_tune` flags; simpler, deterministic and auditable | v1 scope decision recorded 2026-12-30; owner sign-off required to change |
| V4L2 video controls (`vid_control_params`, `auto_brightness`) | Deferred | Hardware control tuning not in the v1 camera schema; can be added as a separate settings group later | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| RTMP netcam support | Deferred | v1 netcam scope is RTSP/RTSPS/HTTP/HTTPS + MJPEG; RTMP can be added by extending allowed schemes/probing | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| Full UI localization (MotionEye locale catalog) | Deferred | `language` setting is stored (default `de`); full translation catalog is out of the foundation slice/v1 API contract | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| `TRUSTED_PROXIES` allowlist | Deferred | Login and setup rate limiting are implemented in hub-auth; reverse-proxy exposure and an explicit trusted-proxy allowlist remain deployment-side in v1 | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| Session expiry configuration (`NORMAL_SESSION_EXPIRY_HOURS`) | Deferred | Fixed server session policy in v1; configurable expiry can be added without breaking the API | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
| `PASSWORD_HOOK` external program | Excluded | MotionEye-specific hook process; introduces arbitrary external execution on password change not needed in v1 | v1 scope decision recorded 2026-12-30; owner sign-off required to change |
| Picture/movie HEAD/ETag caching | Deferred | Not part of the v1 media contract; Range playback is supported for movies | v1 scope decision recorded 2026-12-30; owner sign-off required to add |
