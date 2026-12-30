# Eule UI (German SPA)

Static, dependency-free ES-module frontend served from `web/` (no npm build, no CDN, no external fonts/assets). Contract source: `docs/API_CONTRACT.md`.

## Layout

```
web/
  index.html, favicon.svg (dark-blue owl mark)
  assets/ eule-logo.svg · eule-192.png · eule-512.png
  css/   tokens.css · base.css · layout.css · components.css · pages.css
  js/    main.js · router.js · api.js · store.js · dom.js · dialog.js · toast.js · format.js · icons.js · session.js
  js/pages/    login · setup · live · media · cameras · camera-settings · automations · system
  js/islands/  clean-stage · system-widget · mask-editor · schedule-editor · media-viewer · timelapse-builder · notifications-form · apikeys
```

## Branding

Product name: **Eule** — tagline *Selbstgehostete Kameraüberwachung mit Weitblick*. The self-contained owl mark in `web/assets/eule-logo.svg` (also `web/favicon.svg`, rasterized to 192/512 px PNG) uses a dark-blue tile (`#081426`/`#0d1b33` base, `#123b66`/`#172c4a` surface, `#2b6cb0` accent, `#9cc8ff` eyes/outline). Login and setup show the large owl logo with product name and tagline, the sidebar and mobile header use the owl mark + name, and `index.html` carries the title, boot text, no-JS fallback and `theme-color` `#0d1b33`. The PWA manifest and `/api/v1/health` / OpenAPI metadata report `Eule`; historical `camera-hub`/`hub-*` technical identifiers and paths stay unchanged.

## Large high-resolution screenshot gallery

- Index: [`docs/screenshots/large/README.md`](screenshots/large/README.md) — mock/demo data and colour-bar placeholder camera imagery only, no personal data or production tokens; all screenshots use the **Eule** brand (owl logo, dark-blue icon theme) and are labelled as mock.
- Coverage (74 PNGs): 55 desktop captures (1440×900 CSS @ DPR 2 → 2880×1800 px; long pages as full-page captures up to 2880×6722 px), 16 mobile captures (390×844 CSS @ DPR 3 → 1170×2532 px via the mock's `/__test/mobile` iframe harness) and 3 states/dialogs (confirm dialog, simultaneous success+error toasts, 2× component/state board): auth (login/setup steps 1–3 with generic `<benutzer>@<server>` SSH example, guest, auth-off), live (grid, system widget, single camera, offline placeholder, clean/zen HUD + zoomed), cameras (list, add dialog, connection test success/error), all 11 camera-settings tabs (motion mask editor, schedule, notifications tests success/error, full-page captures), media (gallery, movies, search/filter, empty state, bulk selection, picture/video viewer, slideshow, timelapse dialog/result), automations (events, filter, empty), system (stats dashboard, logs, API key shown once, restore confirm dialog, auth/guest settings, auth-off warning, full page) and key mobile views.
- The former 24 small pre-rebrand screenshots in `docs/screenshots/*.png` were removed (old brand and personal setup example); this large gallery supersedes them.


## Pages & routes

- `/login`, `/setup` — standalone auth shell (3-step wizard; `/setup` authenticates directly and enters `/live`). Setup step 1 shows the generic SSH example `ssh <benutzer>@<server> "cat ~/.local/share/camera-hub/setup-token"`; the SSH copy button copies only the `cat` command. Command boxes scroll horizontally with a sticky fade/chevron cue instead of clipped-looking text.
- `/live`, `/live/:id` — grid/single camera view, 1–4 columns, Einpassen/Füllen, vitals pill + system panel, per-tile snapshot/pause/resume/custom actions, fullscreen, settings, `UI ausblenden`. Offline tiles keep only retry + settings; disabled tiles keep only settings. The vitals widget starts collapsed; at ≤720 px the expanded panel is an in-flow accordion above the toolbar/grid (never covers the stream). Segmented controls have a 44 px minimum height on mobile.
- `/cameras` and `/cameras/:id/:tab` — camera CRUD/test/discovery and 11 settings tabs: Allgemein, Streaming, Overlay, Bewegung (32×18 privacy mask + preview), Standbilder, Videos, Timelapse, Zeitplan (7-day ranges, presets, overnight), Benachrichtigungen (webhook/shell/email/telegram + tests), Speicher & Upload, Aktionen & Erweitert; sticky dirty/discard/save footer. `/cameras/:id/advanced` is a canonical alias/redirect to `/actions` (Aktionen & Erweitert). Disabled primary buttons use neutral surface-2 / muted outline styling instead of the accent fill.
- `/media` — camera/kind/date/search filters, date-grouped thumbnail grid, cursor load-more, viewer with picture slideshow, multi-select bulk download/delete (admin), per-day ZIP/delete, timelapse dialog (date + fps → inline result/download). The viewer creates the timelapse request without a short client abort (`timeout: 0`); the server enforces `system.timelapse_timeout_seconds` (contract default 600 s, max 3600 s) while the button shows busy feedback.
- `/automations` — summary stat cards, per-camera automation links, auto-refreshing event timeline with camera/type/date filters and media links.
- `/system` — live stats dashboard (CPU/RAM/GPU/disk meters + sparklines), host/hub metadata, logs viewer, backup/restore, settings, API keys, auth toggle (requires the current admin password to disable authentication), password change, manifest/feature matrix; admin sections hidden for guests. Disk detail shows used / total plus computed free space (`total_bytes - used_bytes`).

Form serialization, downloads and snapshot resilience:

- Camera settings coerce every numeric `CameraConfig` field to a JSON number according to the Rust schema before PUT (including the numeric `rotation` select, motion mask cells, streaming/picture/movie/timelapse/motion ranges, email SMTP port and upload port). Numeric selects carry `data-numeric="1"`; the schema list is also applied to `normalizeCamera()` and after island values are merged.
- `triggerDownload()` handles Blob payloads via `URL.createObjectURL(blob)` and revokes the object URL after the click, so `/system` backup downloads the actual `.tar.gz` bytes (gzip magic `1f 8b`) rather than `/[object%20Blob]` HTML. Media/ZIP/timelapse downloads remain direct GET URLs.
- All HTML `pattern` attributes use v-flag-safe escapes (`\x2d` instead of raw `-`): language `[a-z\x2d]{2,16}` and guest username `[A-Za-z0-9._\x2d]{1,64}`, preventing Firefox v-regexp console errors.
- Snapshot previews (motion mask preview, camera cards, live tile fallback, clean view) load through bounded retry/backoff (4 attempts, 400/800/1600 ms, cache-busted) and never toast on transient 503; disabled cameras use a single attempt. After saving camera settings the page refreshes camera state with bounded polling (up to 5 GETs, 400–2000 ms backoff) before updating the Online badge and remounting the tab. Live tiles and clean view keep immediate offline/disabled placeholders and action sets.

Guest role is read-only (no add/test/control/delete/selection; live still offers fullscreen and clean view; blocked tiles show no admin settings/retry). Auth-off mode exposes anonymous admin while showing the warning banner. Mobile sticky chrome (topbar, bottom nav, settings footer, media selection bar) uses opaque token backgrounds with no alpha so scrolled content cannot ghost through.

## Clean/zen Live view

Implemented in `web/js/islands/clean-stage.js` and wired from the live grid toolbar, every tile action dock (enabled/online tiles), and single-camera dock.

- Full-viewport black overlay (`html.clean-mode` locks scroll); `#app` set `inert` + `aria-hidden="true"`; body-level toast/dialog portals outside `#app` are saved, set `inert` + `aria-hidden` + `display:none`, and restored on exit (plus a CSS fallback while `html.clean-mode` is active).
- Source: MJPEG `<img>` (`object-fit: contain`, no transition during drag/pinch) → on stream error switches to snapshot fallback refreshed every 2 s, with `width`/`height` taken from the camera resolution/aspect when known (`camera.resolution`, e.g. `1280x720`; omitted when unknown) → unavailable placeholder with reason.
- Zoom/pan: wheel zoom around pointer (`preventDefault`), 1/2-finger pointer gestures incl. pinch, drag pan only when zoomed, mouse double-click and touch double-tap toggle 100 % ↔ 250 %, `+`/`=`/`-`/`_`, `0`, arrow keys, `f`/`F` and `Esc` exit; HUD buttons for −/readout/+ and X + `Beenden`; scale clamped 1×–8×, pan clamped to fitted content; transform via `translate3d(...) scale(...)`.
- HUD/tip auto-fade after 2.8 s idle and reveal on mouse move/tap/focus; state mirrored to `data-scale`/`data-tx`/`data-ty`/`data-clean-source`. Desktop tip mentions `Esc/F`; touch/mobile tip reads `… · Tippen → UI einblenden` (no `Esc/F`); the HUD exit control is an X icon with `Beenden`.

## Media viewer slideshow

Implemented in `web/js/islands/media-viewer.js`:

- Picture viewer shows a `Diashow` bar with interval select (2 s / 3 s / 5 s / 10 s, default 3 s), play/pause toggle (`aria-pressed`), plus the existing prev/next buttons; slideshow controls are hidden for videos and single-item lists.
- Keyboard: `ArrowLeft`/`ArrowRight` navigate, `Space` toggles play/pause when focus is not on a form control/button/link. Manual navigation resets the timer; pausing stops it; auto-advance loops through the loaded list and stops if the dialog closes, the current item becomes a video, or the list empties.

## Verification evidence

Run against the local contract mock (`/tmp/camera-hub-mock`, not committed; Firefox 162 headless + Selenium; screenshots in German locale):

- `node --check` on all 26 `web/js/**/*.js` files: pass.
- Full UI suite (`test_ui.py`): **ALL SECTIONS PASSED** — Login, Live, Cameras, Camera Settings (all tabs incl. motion mask save, schedule save, webhook test/fail, email/telegram, actions), Fixes, Media (filters, bulk delete, ZIP, viewer, timelapse, delete), Automations, System (stats, logs, API keys, backup/restore error, auth toggle/password), Guest, Setup, Responsive; every section asserts `window.__errors` empty.
- Fixes suite (`test_ui.py` `Fixes`): numeric round-trip for Name + base framerate/rotation + every numeric field across streaming/overlay/motion/pictures/movies/timelapse/upload/notifications against a strict schema-validating mock (every `CameraConfig` numeric path asserted JSON number, PUT rejects strings with `400`); backup download parsed as gzip (`magic 1f 8b`) with `settings.json`/`cameras.json` tar members and real `.tar.gz` filename; language and guest-username `pattern` attributes compile in Firefox v-regexp mode and accept/reject expected usernames; mask preview + live snapshot fallback + camera card preview recover after simulated restart (`2×503`, `2×offline` GET polls) with no error toast, status badge refreshed Online; true offline tile keeps retry-only + settings actions; `/cameras/1/advanced` redirects to `/cameras/1/actions` with the Aktionen & Erweitert tab/content selected.
- Clean-view suite (`test_clean.py`): **ALL CLEAN TESTS PASSED** — desktop (chrome/portal inert & hidden, HUD `Beenden` + desktop `Esc/F` tip, HUD fade/reveal, wheel zoom + preventDefault, real mouse drag pan, double-click zoom, keys, HUD buttons, F/Esc exit restore, single-view entry, snapshot fallback on stream failure with resolution dimensions `width=1280&height=720`, unavailable placeholder via single view) and true 390×844 iframe mobile (stage `[0,0,390,844]`, HUD `[~98,10,380,64]` = 282 px wide, mobile tip `Tippen → UI einblenden` without `Esc/F`, double-tap/pinch/pan, exit restore), plus 390 px overflow/no-JS-error audit for `/live`, `/live/1`, `/media`, `/cameras`, `/cameras/1/{general,motion,schedule,notifications}`, `/automations`, `/system`.
- Committee suite (`test_committee.py`): **ALL COMMITTEE TESTS PASSED** — offline tile actions `retry + settings`, disabled tile actions `settings` only, retry restores regular actions; disabled primary computed style neutral (`backgroundImage: none`, surface-2 `rgb(22,30,42)`, muted text); media slideshow auto-advance, pause via Space, ArrowRight/prev navigation, timer stop on close, hidden for videos; mobile widget collapsed default, expanded panel `position: static` with panel bottom 647 px above grid top 855 px and no horizontal overflow, segmented buttons 44 px; mobile setup SSH command/copy-only-cat/scroll container/fade cue/clipboard payload verified.
- Large high-resolution screenshot gallery: [`docs/screenshots/large/README.md`](screenshots/large/README.md) — 74 PNGs captured headless (Firefox + Selenium) in German locale (`LANG=de_DE.UTF-8` / `intl.locale.requested=de`) against the local contract mock, all asserting `window.__errors` empty: desktop 1440×900 CSS at DPR 2 (2880×1800 px; long camera-settings/system pages as full-page captures), mobile 390×844 CSS at DPR 3 (1170×2532 px via `/__test/mobile` iframe harness), plus dialog/toast/component-board states. Mock system fixtures (AMD RX 580 Series 8 GB VRAM, 31.2 GiB RAM, 252 GB disk / 174 GB free), camera imagery (colour bars), generic hostnames/IPs (`192.0.2.x`, `example.local`) and mock camera names are labelled as mock; schedule/tab captures show German 24-hour time inputs.
- Static design prerenders + judgment: `docs/ui/prerenders/` (12 SVG+PNG boards incl. `19-media-viewer-slideshow`, all refreshed for the Eule brand with owl mark + `Eule` / `Weitblick` wordmark), `docs/ui/JUDGMENT.md`.
- Branding pass (2026-12-30): headless Firefox + Selenium against the local contract mock verified the 96 px owl logo, `Eule` wordmark, tagline and no old-brand text on `/login` and `/setup`, the sidebar brand (`Eule` / `Weitblick`) and mobile header brand on `/live`, document titles, dark-blue `theme-color`, favicon/PNG asset responses (`200`) and empty `window.__errors`; all 26 `web/js/**/*.js` modules loaded. The large gallery was recaptured afterwards with the new brand; the 12 SVG+PNG prerender boards were regenerated with the owl mark and updated wordmark, and no old-brand or personal-data text remains in tracked UI docs, prerenders or screenshots.

## API assumptions / deviations from brief

- Aligned to `docs/API_CONTRACT.md`: camera `urls.{snapshot_url,stream_url,state_url}`, `GET /cameras/{id}` unwrapped, built-in actions `snapshot|pause|resume` + custom ids, event types `motion|snapshot|movie|action`, media delete `{ok,deleted}`, media paths `camera_id/kind/...`, timelapse POST `{date,fps}` with required date, API keys `{name}`/`{api_keys}`/`{id,name,key,created_at}`, logs list `{logs:[{name,size_bytes,modified_at}]}` and `text/plain` content, auth settings `{auth_enabled,guest_enabled,guest_username,guest_password?,guest_password_set}`, `/me` capabilities, auth-off anonymous admin, `POST /setup` returns `MeResponse` + session cookie (no separate login redirect), CSRF from `/me` as `X-CSRF-Token`, setup-token path `~/.local/share/camera-hub/setup-token`.
- Disabling authentication requires the current admin password: the auth form shows a `current_password` field when toggling auth off and sends it in `PUT /auth/settings` (documented contract extension). Auth-off mode re-enabling does not require it.
- Backup archive excludes users/API keys per contract; restore failure surfaces server error text.
- Clean-view snapshot fallback relies on the camera's `resolution`/`streaming.resolution` (or `width`/`height` if supplied); if none is present the request omits dimensions and lets the server choose.
- Mock fixtures (colour-bar camera images, test data, host-realistic system stats) are verification aids only and live outside the repo; the mock is not production code.
