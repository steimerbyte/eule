# UI Design Judgment & SVG Prerender Pass

Stand: 2026-12-30 · Eule rebrand

## Method

- Static, self-contained SVG prerenders in `docs/ui/prerenders/` use the literal token palette from `web/css/tokens.css` (bg `#080b10`, surfaces `#10161f/#161e2a/#1d2837`, accent `#9cc8ff`/`#5b9cf0`, motion `#ffb454`, success `#7dd3a8`, danger `#ff7b7b`, text `#eef1f5`, muted `#8b93a1`), 8-px spacing, 10–14 px radii and the same `web/js/icons.js` path data as the app. The app-shell boards use the **Eule** owl mark from `web/assets/eule-logo.svg` (dark-blue tile `#081426`/`#0d1b33`, plumage `#172c4a`/`#123b66`, accents `#2b6cb0`, outline `#9cc8ff`) and the sidebar wordmark `Eule` / `Weitblick`. No scripts, animation, external fonts or network references (only the SVG namespace URI).
- Rendered every board with `rsvg-convert` 2.63.5 and visually inspected the PNGs. Font in SVGs is `Noto Sans` (system fallback of the literal `system-ui` stack in the browser).
- Real-browser pass: Firefox headless via Selenium against the contract-aligned local mock (`/tmp/camera-hub-mock`, not committed); the current high-resolution gallery lives in `docs/screenshots/large/` (see its `README.md`): desktop 1440×900 CSS viewport at DPR 2 → 2880×1800 px (long pages as full-page captures), mobile 390×844 CSS at DPR 3 → 1170×2532 px inside the mock's `/__test/mobile` iframe harness (Firefox enforces a minimum outer window width, so 390 px outer-window checks would be false positives). Captures run in German locale (`LANG=de_DE.UTF-8`, `LC_ALL=de_DE.UTF-8`, Firefox `intl.locale.requested=de`, `intl.accept_languages=de-DE, de`).
- The local mock is a test fixture, not production data: camera images are colour-bar test patterns, system stats are host-realistic mock values (AMD Radeon RX 580 Series 8 GB, 31.2 GiB RAM, 252 GB disk / 174 GB free) and hostnames/IPs/e-mails are generic placeholders (`example.local`, RFC 5737 `192.0.2.x`, `<benutzer>@<server>`); screenshots and docs label them as mock.

## Prerender inventory (SVG + PNG)

| File | ViewBox | Purpose |
| --- | --- | --- |
| `01-live-dashboard.svg` | 1440×900 | App shell, live header with vitals pill, grid/Bild controls, `UI ausblenden`, 4 camera tiles incl. live, admin-only, offline (retry + settings only), disabled (settings only) |
| `02-camera-settings-motion.svg` | 1440×900 | Camera settings top row, wrapped 11-tab pills (Bewegung active), Bewegungserkennung form, sticky clean footer (disabled primary neutral) |
| `03-mask-editor-board.svg` | 1180×760 | Privatsphäre-Maske 32×18 grid with masked cells, hover cell, keyboard cursor, invert/clear, preview overlay, legend |
| `04-camera-settings-schedule.svg` | 1440×900 | Zeitplan tab: enabled/mode, presets, day rows, dirty sticky footer (scroll-top viewport) |
| `05-schedule-editor-states.svg` | 1180×744 | Day-row states: single range, overnight note, multiple ranges, empty day, input focus ring, clean vs dirty footer (disabled primary neutral) |
| `06-media-gallery.svg` | 1440×900 | Medien page: filters, date group with ZIP/Tag löschen, thumbnail grid with checkboxes, 16:10 previews |
| `07-media-timelapse-dialog.svg` | 1440×900 | Timelapse modal over dimmed Medien page: info alert, Datum/FPS validation hints, created-result video player + actions |
| `15-clean-view-desktop.svg` | 1440×900 | Clean/zen stage: black full viewport, zoomed camera frame, auto-fade HUD with X + `Beenden`, desktop gesture tip (`Esc/F beendet`) |
| `16-clean-view-mobile.svg` | 390×844 | Clean/zen stage mobile: letterboxed 16:9 image, 282 px HUD within 390 px (`Beenden`), wrapped mobile tip (`Tippen → UI einblenden`) |
| `17-clean-hud-board.svg` | 1160×744 | Clean HUD visible vs auto-faded with `Beenden`, unavailable placeholder, zoom levels 100/150/250/800 %, gesture & key legend incl. touch restore |
| `18-component-board.svg` | 1440×1320 | Palette, typography scale, buttons (hover/focus/neutral disabled/loading/danger), inputs (focus/error/disabled), switches, checkboxes, segmented, badges/status dots, toasts, skeleton, empty/error states, alerts, confirmation checkbox |
| `19-media-viewer-slideshow.svg` | 1440×900 | Media viewer modal over dimmed Medien page: picture frame, Diashow bar playing state (`Pausieren`, Intervall `2 s`), prev/next + metadata, download/delete/close footer |

Additional real-browser evidence for pages without a dedicated SVG board (Automationen, Login, Setup, Zeitplan-Kamera, System, mobile page set) is documented in the large gallery under `docs/screenshots/large/` (see `docs/screenshots/large/README.md`).

## What was inspected and improved

### Real-browser iteration (applied to `web/`)

- **Icon sizing**: inline 24×24 icons in badges, chips, cards, metadata and date headers rendered at intrinsic widths; added a scoped fallback for `.icon`/`svg[viewBox="0 0 24 24"]` and explicit 12–20 px sizes where icons sit in compact chrome.
- **Live tiles**: title/badge overlays were painted under the offline placeholder; fixed stacking (`tile-top`/`tile-bottom` z-index 2, placeholder 1). Offline/disabled tiles now hide inapplicable snapshot/pause/custom/clean/fullscreen actions; offline keeps retry + settings, disabled keeps settings only, and retry refreshes the tile back to full actions.
- **Mobile system widget**: starts collapsed on mobile/live; expanded panel was shifted/off-viewport and overlaid the stream. At ≤720 px the widget is full-width and the panel is a static in-flow accordion (verified: `position: static`, rect x 12–378, panel bottom 647 px above grid/tile top 855 px, document width 390 px). Segmented controls enforce 44 px minimum height on mobile.
- **Camera settings tabs**: mobile horizontal pill strip overflowed visually; desktop pills wrap in two rows, mobile keeps a single non-wrapping scrollable pill row. All 11 tabs fit 1440 px without clipping.
- **Disabled primary buttons**: neutral surface-2 fill, strong border, muted text, no accent gradient/glow, column opacity 0.65 (verified computed style `backgroundImage: none`, `rgb(22, 30, 42)`, `rgb(139, 147, 161)`).
- **Setup step 1**: commands overflowed the card; `.setup-code-scroll` is now a horizontal scroller with sticky gradient plus visible `›` chevron cue and title hint, SSH example uses the generic placeholder `ssh <benutzer>@<server> "cat ~/.local/share/camera-hub/setup-token"`, and its Kopieren button copies only `cat ~/.local/share/camera-hub/setup-token` (clipboard payload verified).
- **Opaque sticky mobile chrome**: the topbar, bottom nav, settings footer and media bulk bar previously used translucent/alpha backgrounds, letting scrolled labels/help text ghost through the settings footer, the media date header show through the bulk bar/bottom nav, and header copy show through the topbar. They now use opaque token backgrounds — topbar `var(--bg)`, bottom nav `var(--bg-elevated)`, settings footer `var(--surface-1)`, media selection bar `var(--surface-2)` — with backdrop blur removed from sticky bars. Covered by the large gallery mobile captures (`mobile/04-live-system-widget.png`, `mobile/08-camera-settings-general.png`, `mobile/07-media-selection.png`).
- **Dialog/form runtime bugs** found during browser verification: duplicate `footer` binding in `dialog.js`, form root detection in `cameras.js`/`timelapse-builder.js`, `verify_tls` default, multi-recipient email input, guest media selection checkboxes, uptime labels and setup-token flow.
- **Camera settings data integrity & recovery**: all numeric `CameraConfig` fields are coerced to JSON numbers per schema before PUT (including the numeric rotation select, mask cells, email SMTP port and upload port) — verified round-trip through a strict schema-validating mock with no string numerics; backup downloads decode as real gzip/tar.gz via Blob object URLs; HTML `pattern` attributes are v-flag-safe (`\x2d`) with valid guest username checks; snapshot previews/tiles use bounded retry/backoff for transient 503 after ustreamer restarts, post-save camera state is refreshed with bounded polling without an error toast, and true offline/disabled live tiles keep immediate placeholders/action sets; `/cameras/:id/advanced` canonical redirects to `/actions`.
- **Clean/zen mode** (`web/js/islands/clean-stage.js`): full-viewport black stage appended to `body`, `#app` inert + `aria-hidden`, overflow locked, body-level toast/dialog portals inert + `aria-hidden` + `display:none` and restored on exit; works for MJPEG with 2 s snapshot fallback using the camera's resolution/aspect when known (`width=1280&height=720` for the mock fixture, dimensions omitted otherwise) and unavailable placeholder; wheel zoom (preventDefault), pointer drag pan, touch pinch, mouse double-click / touch double-tap 100 %↔250 %, keyboard `+/-`, `0`, arrows, `Esc`/`F` (desktop); scale clamped 1×–8× with pan clamped to fitted content; HUD/tip auto-fade after 2,800 ms and reappear on mouse move/tap/focus; HUD exit is X + `Beenden`; touch tip reads `… · Tippen → UI einblenden` without `Esc/F` while desktop tip keeps `Esc/F beendet`; focus and attributes restored on exit.
- **Media viewer slideshow**: picture viewer bar with interval select 2/3/5/10 s, play/pause, prev/next, metadata counter; `Space` toggles when focus is not in a form control, arrows navigate; timer restarts on manual navigation/interval change, pauses and stops on close, empties lists or video items; controls hidden for videos. Timelapse client timeout removed (no short abort; server `system.timelapse_timeout_seconds` governs).
- **System fixture realism**: mock system stats show `AMD Radeon RX 580 Series` (8 GB VRAM), 31.2 GiB RAM, disk 78 GB / 252 GB with 174 GB free; system dashboard/widget display free space computed from total − used. Mock values are labeled mock.
- **Screenshot locale**: the large gallery schedule captures (`desktop/25-camera-settings-schedule.png`, `desktop/26-camera-settings-schedule-full.png`, `mobile/10-camera-settings-schedule.png`) are taken in German locale; all 11 tabs are fully visible (two wrapped rows) and time inputs show 24-hour `08:00`/`18:00` without AM/PM.

### Prerender iteration

- `01`: removed mock timestamp from small tiles so it no longer collides with tile names; disabled placeholder uses the real `video` icon and wrapped copy at ~34ch; offline tile shows only retry + settings, disabled only settings; action docks right-aligned in two rows for 6+ actions.
- `02`: fixed order of `Verbindung testen` / `Live-Ansicht` (overlap found in first render); footer made opaque in SVG; disabled primary footer action neutral.
- `03`: tuned column ratio (1.35:1), count `71 / 576`, preview overlay alpha, hover/cursor cell and legend spacing.
- `04`/`05`: dirty footer now covers scrolled content cleanly without ghost text showing through; board height extended so second footer state is not clipped; fixed missing gap in overnight annotation. Schedule page intentionally shows the scroll-top viewport (2 whole days + third partially behind sticky footer) matching the real 900 px viewport.
- `06`: shortened mock filenames so ellipsis truncation in the real `.media-name` is respected; ensured 6-column grid at 1440 px with 12 px gaps.
- `07`: trimmed dialog height to content (removed 48 px empty bottom band); result video, controls and expiry hint fit the 716 px modal without internal scroll.
- `15`/`16`/`17`: HUD exit changed to X + `Beenden` (desktop HUD 246 px, mobile 282 px at x=98..380 on 390 px); mobile tip updated to `Tippen → UI einblenden` and wrapped; legend documents desktop `Esc/F` vs touch `Tippen → UI einblenden`; board kept at 744 px so all gesture rows fit.
- `18`: disabled primary state uses neutral surface-2/muted colors consistent with CSS; re-laid out buttons/badges/alerts to remove earlier clipping/overlap; board stays 1320 px.
- `19`: new slider-free media-viewer mock matching the real dialog: playing-state Diashow bar (`Pausieren`, interval `2 s`), image stage, prev/next + metadata row, footer actions; first pass fixed filename/date overlap and trimmed empty vertical space before the footer.
- **Eule rebrand (2026-12-30)**: regenerated all 12 SVG+PNG boards with the owl mark from `web/assets/eule-logo.svg` and the sidebar wordmark `Eule` / `Weitblick`; verified SVG XML validity, no scripts/external references and no old-brand text, rendered with `rsvg-convert` and visually inspected the updated app-shell boards (`01`, `19`).

## Judgment notes

- **Hierarchy**: page title 28/700 → section/card title 15–17/650 → body 15/400 → labels/captions 12–13 muted; accent reserved for active nav/tab, links, primary actions and live data; motion/success/danger are semantic only.
- **Density**: 44 px minimum interactive targets (buttons, icon buttons, tabs, segmented options incl. mobile 44 px, switches, time inputs, HUD buttons). Compact metadata (11–12 px) is non-interactive.
- **Contrast**: primary/secondary text on surfaces uses `#eef1f5`/`#c6ced9`; muted `#8b93a1` is reserved for secondary metadata on surface-1/2; focus-visible uses 2 px `#9cc8ff` ring with 2–3 px offset and is shown in `18` and `05`. Disabled primary stays readable but clearly inactive (neutral surface + muted text).
- **States**: hover/focus/disabled/loading for buttons, input focus/error/disabled, switch focus/disabled, toast success/error/warning/info, skeleton loading, empty/error/retry, dirty/clean footer, HUD visible/faded/unavailable, offline/disabled tile action reduction and retry recovery, slideshow paused/playing, mobile widget collapsed/expanded are all represented.
- **Motion**: all transitions in CSS are short fades/translates and disabled via `prefers-reduced-motion`; SVG boards are static.

## Deviations between SVG prerenders and implementation

- SVGs set `font-family="Noto Sans, DejaVu Sans, Liberation Sans, Arial, sans-serif"` instead of the browser's `system-ui` so `rsvg-convert` output is deterministic; metrics differ by a few pixels from Firefox.
- SVG boards paint mock camera frames (colour-bar test patterns / SMPTE-like pattern / media gradients) to mirror the mock server fixtures; real cameras supply MJPEG/snapshots with `object-fit: contain` in normal view and clean stage.
- Sticky footers and mobile chrome use solid token backgrounds in both the app and SVG (settings footer `#10161f`, topbar `#080b10`, bottom nav `#0c1119`, media bulk bar `#161e2a`); SVG drop shadows approximate CSS box-shadow.
- Native `<input type="date">`/`<input type="time">` render locale-dependent; SVG and real-browser screenshots use German `TT.MM.JJJJ`/24-hour time (desktop screenshots recaptured with `de_DE.UTF-8` + `intl.locale.requested=de`).
- Setup commands in the app horizontally scroll with fade/chevron cue (full text in DOM and copy payload); SVG component board only shows the token path, not the setup command rows (covered by `desktop/02-setup-step1-token.png` / `mobile/02-setup-token.png` in the large gallery; setup step 1 shows the generic SSH placeholder `<benutzer>@<server>`).
- Clean snapshot fallback uses camera resolution/aspect when known; the SVG clean boards paint a representative 16:9 mock frame regardless of source.
- SVGs show representative mock data (camera names, counts, uptime, 75 media items, 13 events, host-realistic system stats) matching the contract fixtures; live values come from the API. Mock fixture values are not production host data.
- Scope note: this pass ships 12 SVG+PNG boards covering live, camera settings/motion, mask editor, schedule, media/timelapse, media viewer slideshow, clean view (desktop/mobile/HUD board) and the component board; Automations, System, Login/Setup, camera schedule real capture and the mobile page set are evidenced by real-browser screenshots in `docs/screenshots/large/` rather than separate SVG boards.
