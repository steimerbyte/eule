# Große Screenshot-Galerie (High-Resolution)

Stand: 2026-12-30 · **Eule** (Eulen-Logo, dunkelblaues Icon-Theme) · erzeugt gegen den lokalen Contract-Mock (`/tmp/camera-hub-mock`, nicht committed) mit Firefox headless (Selenium) in deutscher Locale (`de_DE.UTF-8`, `intl.locale.requested=de`).

> **Mock-/Demo-Daten:** Alle Screenshots zeigen ausschließlich Mock-/Demo-Daten und Platzhalter-Kamerabilder (Farbbalken-Testmuster). Es sind keine echten Kameraaufnahmen, persönlichen Daten (generische Hostnamen/Benutzer/IPs, RFC-5737-Dokumentations-IPs), produktiven Tokens, Cookies oder Secrets enthalten. Die produktive Inbetriebnahme wird separat verifiziert; diese Galerie ist reine UI-Evidenz.

## Auflösung & Aufnahme

- **Desktop:** 1440×900 CSS-Viewport bei DPR 2 → **2880×1800 px**; lange Seiten zusätzlich als Ganzseiten-Aufnahme (1440×H CSS → 2880×H px, Sticky-Footer am Seitenende).
- **Mobile:** 390×844 CSS-Viewport (Mock-iframe-Harness `/__test/mobile`, da Firefox eine Mindest-Fensterbreite erzwingt) bei DPR 3 → **1170×2532 px**.
- **Zustände/Dialoge:** Bestätigungsdialog, Toast Erfolg+Fehler, Component-/State-Board (statisches Prerender `docs/ui/prerenders/18-component-board.svg`, 2× gerendert).
- **PNG-Optimierung:** verlustfreie RGB-Konvertierung (opaque RGBA → RGB) mit Pillow `optimize=True`; Pixelmaße bleiben unverändert.

## Übersicht

| Kategorie | Screenshots | Gesamtgröße |
| --- | ---: | ---: |
| Desktop (2880×1800+ px) | 55 | 18.8 MB |
| Mobile (1170×2532 px) | 16 | 3.9 MB |
| Dialoge & Zustände | 3 | 1.4 MB |
| **Gesamt** | **74** | **24.1 MB** |

## Desktop

| Datei | UI / Zustand | Auflösung | Beschreibung |
| --- | --- | --- | --- |
| [`desktop/01-login.png`](desktop/01-login.png) | Anmeldung | 2880×1800 px (DPR 2) | Anmeldeseite mit Benutzername/Passwort (Admin/guest) |
| [`desktop/02-setup-step1-token.png`](desktop/02-setup-step1-token.png) | Ersteinrichtung | 2880×1800 px (DPR 2) | Ersteinrichtung Schritt 1: Setup-Token-Anleitung mit generischem SSH-Beispiel und Kopierbefehlen |
| [`desktop/03-setup-step2-account.png`](desktop/03-setup-step2-account.png) | Ersteinrichtung | 2880×1800 px (DPR 2) | Ersteinrichtung Schritt 2: Token + Admin-Konto-Formular |
| [`desktop/04-setup-step3-done.png`](desktop/04-setup-step3-done.png) | Ersteinrichtung | 2880×1800 px (DPR 2) | Ersteinrichtung Schritt 3: Abschlussbestätigung mit Anmeldung |
| [`desktop/05-live-dashboard.png`](desktop/05-live-dashboard.png) | Live | 2880×1800 px (DPR 2) | Live-Grid mit 4 Kameras (online, Bewegung, offline, deaktiviert) und Vitals-Pille |
| [`desktop/06-live-system-widget.png`](desktop/06-live-system-widget.png) | Live | 2880×1800 px (DPR 2) | Live-Ansicht mit aufgeklapptem System-Widget (CPU/RAM/GPU/Disk-Sparklines) |
| [`desktop/07-live-single-camera.png`](desktop/07-live-single-camera.png) | Live | 2880×1800 px (DPR 2) | Einzelkamera-Ansicht Wohnzimmer mit Steuerdock und Ereignisliste |
| [`desktop/08-live-offline-camera.png`](desktop/08-live-offline-camera.png) | Live | 2880×1800 px (DPR 2) | Einzelkamera Ansicht Garten offline: Platzhalter mit Fehlergrund, Retry + Einstellungen |
| [`desktop/09-live-clean-view-hud.png`](desktop/09-live-clean-view-hud.png) | Live / Clean-View | 2880×1800 px (DPR 2) | Clean/Zen-Ansicht Desktop: Vollbild-Kamera mit HUD (Zoom, Beenden) und Gestenhinweis |
| [`desktop/10-live-clean-view-zoomed.png`](desktop/10-live-clean-view-zoomed.png) | Live / Clean-View | 2880×1800 px (DPR 2) | Clean/Zen-Ansicht Desktop: hineingezoomt (Mausrad) mit HUD-Zoom-Anzeige |
| [`desktop/11-cameras-list.png`](desktop/11-cameras-list.png) | Kameras | 2880×1800 px (DPR 2) | Kameraliste mit 4 Kamera-Karten (Vorschau, Status, Test/Pausieren/Löschen) |
| [`desktop/12-cameras-add-dialog.png`](desktop/12-cameras-add-dialog.png) | Kameras | 2880×1800 px (DPR 2) | Dialog „Kamera hinzufügen“ mit Geräteerkennung, Formatwahl und Formular |
| [`desktop/13-cameras-test-success.png`](desktop/13-cameras-test-success.png) | Kameras / Teststatus | 2880×1800 px (DPR 2) | Kamera-Dialog: Verbindungstest erfolgreich (grüne Alert-Meldung) |
| [`desktop/14-cameras-test-error.png`](desktop/14-cameras-test-error.png) | Kameras / Teststatus | 2880×1800 px (DPR 2) | Kamera-Dialog: Verbindungstest fehlgeschlagen (rote Fehlermeldung) |
| [`desktop/15-camera-settings-general.png`](desktop/15-camera-settings-general.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Kameraeinstellungen Tab Allgemein (Name, Typ, Auflösung, Quelle, Rotation) |
| [`desktop/16-camera-settings-general-full.png`](desktop/16-camera-settings-general-full.png) | Kamera-Einstellungen | 2880×2008 px (DPR 2) | Tab Allgemein als Ganzseiten-Aufnahme inkl. Sticky-Footer (Speichern deaktiviert) |
| [`desktop/17-camera-settings-streaming.png`](desktop/17-camera-settings-streaming.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Streaming (Framerate, Qualität, Skalierung, Motion-Optimierung) |
| [`desktop/18-camera-settings-overlay.png`](desktop/18-camera-settings-overlay.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Overlay (Text links/rechts, Skalierung, Zeitstempel-Vorschau) |
| [`desktop/19-camera-settings-motion.png`](desktop/19-camera-settings-motion.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Bewegung: Schwellwerte und Rauschfilter (Standardansicht) |
| [`desktop/20-camera-settings-motion-full.png`](desktop/20-camera-settings-motion-full.png) | Kamera-Einstellungen | 2880×3694 px (DPR 2) | Tab Bewegung als Ganzseiten-Aufnahme inkl. Maskeneditor und Vorschau |
| [`desktop/21-camera-motion-mask-editor.png`](desktop/21-camera-motion-mask-editor.png) | Kamera-Einstellungen / Bewegung | 2880×1800 px (DPR 2) | Bewegungstab: 32×18-Privatsphäre-Maske mit maskierten Zellen, Vorschau und Legende |
| [`desktop/22-camera-settings-pictures.png`](desktop/22-camera-settings-pictures.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Standbilder (Modus, Intervall, Qualität, Aufbewahrung, Vor-/Nachlauf) |
| [`desktop/23-camera-settings-movies.png`](desktop/23-camera-settings-movies.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Videos (Modus, Qualität, Codec, Maximallänge, Aufbewahrung) |
| [`desktop/24-camera-settings-timelapse.png`](desktop/24-camera-settings-timelapse.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Timelapse (Intervall, FPS, Aufbewahrung) |
| [`desktop/25-camera-settings-schedule.png`](desktop/25-camera-settings-schedule.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Zeitplan: Wochenraster mit Regeln (Mo–Fr 08–18 Uhr), Presets und Modus |
| [`desktop/26-camera-settings-schedule-full.png`](desktop/26-camera-settings-schedule-full.png) | Kamera-Einstellungen | 2880×3234 px (DPR 2) | Tab Zeitplan als Ganzseiten-Aufnahme mit allen 7 Tagen und Sticky-Footer |
| [`desktop/27-camera-settings-notifications.png`](desktop/27-camera-settings-notifications.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Benachrichtigungen (Standardansicht: Webhook/Shell/E-Mail/Telegram-Karten) |
| [`desktop/28-camera-settings-notifications-full.png`](desktop/28-camera-settings-notifications-full.png) | Kamera-Einstellungen | 2880×5252 px (DPR 2) | Tab Benachrichtigungen als Ganzseiten-Aufnahme mit allen 4 Dienst-Karten |
| [`desktop/29-camera-notifications-test-success.png`](desktop/29-camera-notifications-test-success.png) | Kamera-Einstellungen / Benachrichtigungen | 2880×1800 px (DPR 2) | Benachrichtigungen: Webhook-Test erfolgreich (Inline-Erfolgsmeldung) |
| [`desktop/30-camera-notifications-test-error.png`](desktop/30-camera-notifications-test-error.png) | Kamera-Einstellungen / Benachrichtigungen | 2880×1800 px (DPR 2) | Benachrichtigungen: Webhook-Test fehlgeschlagen (Inline-Fehlermeldung) |
| [`desktop/31-camera-settings-upload.png`](desktop/31-camera-settings-upload.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Speicher & Upload (FTPS/S3-Ziel, Zugangsdaten, TLS) |
| [`desktop/32-camera-settings-actions.png`](desktop/32-camera-settings-actions.png) | Kamera-Einstellungen | 2880×1800 px (DPR 2) | Tab Aktionen & Erweitert: benutzerdefinierte Aktionen und erweiterte Optionen |
| [`desktop/33-camera-settings-actions-full.png`](desktop/33-camera-settings-actions-full.png) | Kamera-Einstellungen | 2880×2532 px (DPR 2) | Tab Aktionen & Erweitert als Ganzseiten-Aufnahme inkl. Sticky-Footer |
| [`desktop/34-media-gallery.png`](desktop/34-media-gallery.png) | Medien | 2880×1800 px (DPR 2) | Medien-Galerie: Filter, Datumsgruppe mit ZIP/Löschen und 6-spaltiges Thumbnail-Raster |
| [`desktop/35-media-movies.png`](desktop/35-media-movies.png) | Medien | 2880×1800 px (DPR 2) | Medien-Ansicht Videos: 8 Filmkarten mit Dauer-Badges |
| [`desktop/36-media-video-viewer.png`](desktop/36-media-video-viewer.png) | Medien / Viewer | 2880×1800 px (DPR 2) | Video-Viewer-Dialog mit eingebettetem Player und Metadaten |
| [`desktop/37-media-search-filter.png`](desktop/37-media-search-filter.png) | Medien / Filter | 2880×1800 px (DPR 2) | Medien-Suche/Filter aktiv (Dateiname „item-0“) mit Filter-zurücksetzen-Button |
| [`desktop/38-media-empty-filter.png`](desktop/38-media-empty-filter.png) | Medien / Leerzustand | 2880×1800 px (DPR 2) | Medien: Leerer Zustand bei Suchfilter ohne Treffer mit „Filter zurücksetzen“ |
| [`desktop/39-media-bulk-selection.png`](desktop/39-media-bulk-selection.png) | Medien / Mehrfachauswahl | 2880×1800 px (DPR 2) | Medien: Mehrfachauswahl von 3 Bildern mit Bulk-Leiste (Auswählen, Herunterladen, Löschen) |
| [`desktop/40-media-viewer-picture.png`](desktop/40-media-viewer-picture.png) | Medien / Viewer | 2880×1800 px (DPR 2) | Bild-Viewer-Dialog: Bildvorschau, Diashow-Leiste, Navigation und Download/Löschen |
| [`desktop/41-media-viewer-slideshow.png`](desktop/41-media-viewer-slideshow.png) | Medien / Viewer | 2880×1800 px (DPR 2) | Bild-Viewer mit aktiver Diashow (Intervall 2 s, Button „Pausieren“) |
| [`desktop/42-media-timelapse-dialog.png`](desktop/42-media-timelapse-dialog.png) | Medien / Timelapse | 2880×1800 px (DPR 2) | Timelapse-Dialog: Datum, FPS, Validierungshinweise und Erstellen-Button |
| [`desktop/43-media-timelapse-result.png`](desktop/43-media-timelapse-result.png) | Medien / Timelapse | 2880×1800 px (DPR 2) | Timelapse-Dialog mit erzeugtem Ergebnis (Video-Vorschau + Download) |
| [`desktop/44-automations-events.png`](desktop/44-automations-events.png) | Automationen | 2880×1800 px (DPR 2) | Automationen: Summenkarten, Kamerafilter und Ereignis-Timeline mit Medienlinks |
| [`desktop/45-automations-filtered.png`](desktop/45-automations-filtered.png) | Automationen / Filter | 2880×1800 px (DPR 2) | Automationen mit aktivem Filter (Kamera Wohnzimmer + Typ Schnappschuss) |
| [`desktop/46-automations-empty.png`](desktop/46-automations-empty.png) | Automationen / Leerzustand | 2880×1800 px (DPR 2) | Automationen: Leerer Zustand bei Datumsfilter ohne Ereignisse |
| [`desktop/47-system-dashboard.png`](desktop/47-system-dashboard.png) | System | 2880×1800 px (DPR 2) | System-Dashboard: Live-Systemwerte (CPU, RAM, GPU, Speicher) mit Sparklines und Host-Metadaten |
| [`desktop/48-system-logs.png`](desktop/48-system-logs.png) | System / Protokolle | 2880×1800 px (DPR 2) | System: Protokoll-Viewer mit Logdatei-Auswahl, Zeilenlimit und Live-Aktualisierung |
| [`desktop/49-system-apikeys-new-key.png`](desktop/49-system-apikeys-new-key.png) | System / API-Schlüssel | 2880×1800 px (DPR 2) | System: API-Schlüssel-Karte mit einmaligem Schlüsselwert (maskiert: `ch_***…`) und Kopierfeld |
| [`desktop/50-system-restore-confirm-dialog.png`](desktop/50-system-restore-confirm-dialog.png) | System / Backup & Wiederherstellung | 2880×1800 px (DPR 2) | Backup wiederherstellen: Bestätigungsdialog mit Warnung und Pflicht-Checkbox |
| [`desktop/51-system-auth-settings.png`](desktop/51-system-auth-settings.png) | System / Authentifizierung | 2880×1800 px (DPR 2) | System: Authentifizierung & Konten inkl. Gastzugang (Nur-Lesen) und Passwortänderung |
| [`desktop/52-system-full.png`](desktop/52-system-full.png) | System | 2880×6722 px (DPR 2) | System als Ganzseiten-Aufnahme: Dashboard, Einstellungen, Logs, Backup, API-Schlüssel (Schlüsselwert maskiert), Auth, Passwort, Manifest |
| [`desktop/53-system-auth-off-warning.png`](desktop/53-system-auth-off-warning.png) | System / Auth aus | 2880×1800 px (DPR 2) | System bei deaktivierter Authentifizierung: Warnbanner und Sicherheitswarnung |
| [`desktop/54-live-guest.png`](desktop/54-live-guest.png) | Gastzugang | 2880×1800 px (DPR 2) | Live-Ansicht als Gast (nur Lesen): eingeschränkte Kacheln ohne Admin-Aktionen |
| [`desktop/55-live-auth-off-banner.png`](desktop/55-live-auth-off-banner.png) | Auth aus | 2880×1800 px (DPR 2) | Live-Ansicht im Auth-off-Modus (offener Admin) mit Warnbanner „Authentifizierung aus“ |

## Mobile

| Datei | UI / Zustand | Auflösung | Beschreibung |
| --- | --- | --- | --- |
| [`mobile/01-login.png`](mobile/01-login.png) | Anmeldung | 1170×2532 px (DPR 3) | Mobile Anmeldeseite (390×844 CSS @ 3× DPR) |
| [`mobile/02-setup-token.png`](mobile/02-setup-token.png) | Ersteinrichtung | 1170×2532 px (DPR 3) | Mobile Ersteinrichtung Schritt 1: Setup-Token-Anleitung mit generischem SSH-Beispiel |
| [`mobile/03-live-default.png`](mobile/03-live-default.png) | Live | 1170×2532 px (DPR 3) | Mobile Live-Ansicht: Topbar, Vitals-Pille (eingeklappt), Kacheln und Bottom-Nav |
| [`mobile/04-live-system-widget.png`](mobile/04-live-system-widget.png) | Live / System-Widget | 1170×2532 px (DPR 3) | Mobile Live-Ansicht mit ausgeklapptem System-Widget als In-Flow-Akkordeon (verdeckt Stream nicht) |
| [`mobile/05-live-clean-view.png`](mobile/05-live-clean-view.png) | Live / Clean-View | 1170×2532 px (DPR 3) | Mobile Clean/Zen-Ansicht: Vollbild-Kamera mit HUD (X + Beenden) und Touch-Hinweis |
| [`mobile/06-media-gallery.png`](mobile/06-media-gallery.png) | Medien | 1170×2532 px (DPR 3) | Mobile Medien-Galerie mit Filterleiste und Thumbnail-Raster |
| [`mobile/07-media-selection.png`](mobile/07-media-selection.png) | Medien / Mehrfachauswahl | 1170×2532 px (DPR 3) | Mobile Medien mit Mehrfachauswahl (2 Bilder) und Bulk-Aktionsleiste |
| [`mobile/08-camera-settings-general.png`](mobile/08-camera-settings-general.png) | Kamera-Einstellungen | 1170×2532 px (DPR 3) | Mobile Kameraeinstellungen: Tab-Pill-Leiste, Allgemein-Formular und Sticky-Footer |
| [`mobile/09-camera-settings-motion.png`](mobile/09-camera-settings-motion.png) | Kamera-Einstellungen / Bewegung | 1170×2532 px (DPR 3) | Mobile Kameraeinstellungen Bewegung: Maskeneditor und Vorschau |
| [`mobile/10-camera-settings-schedule.png`](mobile/10-camera-settings-schedule.png) | Kamera-Einstellungen | 1170×2532 px (DPR 3) | Mobile Kameraeinstellungen Zeitplan mit Tagesregeln und Presets |
| [`mobile/11-camera-settings-notifications.png`](mobile/11-camera-settings-notifications.png) | Kamera-Einstellungen | 1170×2532 px (DPR 3) | Mobile Kameraeinstellungen Benachrichtigungen (Karten für Webhook/Shell/E-Mail/Telegram) |
| [`mobile/12-automations.png`](mobile/12-automations.png) | Automationen | 1170×2532 px (DPR 3) | Mobile Automationen: Summenkarten, Filter und Ereignis-Timeline |
| [`mobile/13-system-dashboard.png`](mobile/13-system-dashboard.png) | System | 1170×2532 px (DPR 3) | Mobile System-Dashboard mit Live-Systemwerten |
| [`mobile/14-system-auth.png`](mobile/14-system-auth.png) | System / Authentifizierung | 1170×2532 px (DPR 3) | Mobile System: Authentifizierung & Konten inkl. Gastzugang |
| [`mobile/15-guest-live.png`](mobile/15-guest-live.png) | Gastzugang | 1170×2532 px (DPR 3) | Mobile Live-Ansicht als Gast (nur Lesen, ohne Admin-Aktionen) |
| [`mobile/16-live-auth-off-banner.png`](mobile/16-live-auth-off-banner.png) | Auth aus | 1170×2532 px (DPR 3) | Mobile Live-Ansicht bei deaktivierter Authentifizierung mit Warnbanner |

## Dialoge & Zustände

| Datei | UI / Zustand | Auflösung | Beschreibung |
| --- | --- | --- | --- |
| [`states/01-confirm-dialog.png`](states/01-confirm-dialog.png) | Dialoge / Bestätigung | 2880×1800 px (DPR 2) | Bestätigungsdialog (Kamera löschen) mit Abbrechen und destruktiver Aktion |
| [`states/02-toast-success-error.png`](states/02-toast-success-error.png) | Toasts | 2880×1800 px (DPR 2) | Toast-Benachrichtigungen: Fehler (Passwort falsch) und Erfolg (Einstellungen gespeichert) gleichzeitig |
| [`states/03-component-board.png`](states/03-component-board.png) | Komponenten- & Zustandsboard | 2880×2640 px (DPR 2) | Statisches Prerender-Board (2×): Palette, Typografie, Buttons, Inputs, Badges, Toasts, Skeleton, Leer-/Fehlerzustände, Alerts |

## Abgedeckte UIs

- **Auth:** Login und Ersteinrichtung mit Eulen-Logo, „Eule“-Wortmarke und Tagline (Token → Konto → Abschluss, generisches SSH-Beispiel `<benutzer>@<server>`), Gast-Live (nur Lesen), Auth-off-Warnbanner.
- **Live:** Grid-Dashboard (online/Bewegung/offline/deaktiviert), System-Widget, Einzelkamera, Offline-Platzhalter, Clean/Zen-Ansicht (HUD + gezoomt) Desktop & Mobile, Mobile-Widget als In-Flow-Akkordeon.
- **Kameras:** Kamerakarte-Liste, „Kamera hinzufügen“-Dialog, Verbindungstest erfolgreich/fehlgeschlagen, alle 11 Kameraeinstellungs-Tabs (Allgemein, Streaming, Overlay, Bewegung inkl. 32×18-Maske, Standbilder, Videos, Timelapse, Zeitplan, Benachrichtigungen inkl. Webhook-Test Erfolg/Fehler, Speicher & Upload, Aktionen & Erweitert) plus Ganzseiten-Aufnahmen langer Tabs.
- **Medien:** Galerie, Videos, Suche/Filter, Leerzustand, Mehrfachauswahl, Bild-Viewer, Diashow aktiv, Video-Viewer, Timelapse-Dialog und -Ergebnis, Mobile Galerie/Auswahl.
- **Automationen:** Ereignis-Timeline, Filter, Leerzustand, Mobile.
- **System:** Live-Systemwerte, Protokoll-Viewer, API-Schlüssel inkl. einmaliger Schlüssel-Karte (Schlüsselwert maskiert), Backup/Restore-Bestätigungsdialog, Authentifizierung/Gastzugang, Auth-off-Sicherheitswarnung, Ganzseiten-Aufnahme, Mobile Dashboard/Auth.

## Hinweise

- Der neu erzeugte Mock-API-Schlüssel in `desktop/49-system-apikeys-new-key.png` und `desktop/52-system-full.png` ist sicherheitshalber als `ch_********************************` maskiert; es ist kein gültiger oder produktiver Schlüssel und kein Secret im Repository enthalten.
- Lade-/Skeleton-Zustände sind im Component-/State-Board (`states/03-component-board.png`) dokumentiert und nicht als Live-Screenshot der laufenden SPA erfasst (die lokalen Mock-Antworten sind zu schnell für einen stabilen Skeleton-Snapshot).
- Die mobile Aufnahme nutzt den Mock-iframe-Harness (`/__test/mobile?path=…`) mit exakt 390×844 CSS-Pixeln; Firefox erzwingt sonst eine größere Mindest-Fensterbreite.
- Die Galerie enthält bewusst keine produktiven Kamera-/Host-Daten; Systemwerte (AMD RX 580, 31,2 GiB RAM, 252 GB Disk), Kameranamen, Quell-URLs (`192.0.2.x`, Dokumentationsbereich) und Beispiel-E-Mail-Adressen (`example.local`) sind Mock-Fixtures.
