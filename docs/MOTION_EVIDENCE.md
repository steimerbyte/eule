# Motion Detection False-Positive Evidence (2027-01-02)

Offline analysis of the production motion archive and a raw live frame sample.

## Production archive evidence

Production camera 1 ran with the default motion configuration:
`threshold_percent=2.0`, `pixel_diff_threshold=25`, `noise_level=0`,
`light_switch_percent=0`, `despeckle=true`, `threshold_tune=false`,
`noise_tune=false`, `threshold_maximum=100`, `minimum_motion_frames=1`,
`event_gap_seconds=10`.

- The archive contained 26,494 stored pictures: 26,492 motion-triggered
  snapshots and 2 manual snapshots.
- Seven motion events were recorded. Five closed after 11-19 seconds; events 9
  and 10 remained open with no end timestamp.
- Event 9 produced 18,498 motion snapshots over 28 h 46 m at a ~5-6 s cadence;
  event 10 produced 7,988 snapshots over 12 h 15 m, for ~41 h of continuous
  motion-triggered captures until the camera went offline. Contact sheets show
  the cat in events 4, 5, 6 and 10, while events 7, 8 and 9 cover sunlit
  wall/floor/tree regions without a moving subject.
- After event 9 triggered, consecutive snapshots show the same static room
  every ~6 s, but the detector baseline was never replaced while `motion` stayed
  true. Mean luma across the 18,498 event-9 snapshots moved from 132.96 at the
  start through ~84.5 in the afternoon to ~64 at night and ~104-108 the next
  day (overall range 61.43-145.27). Spot checks on stored snapshots (which
  include burned-in box/timestamp overlays) gave 0.00-0.65 % changed pixels
  between consecutive 5 s captures, versus 26.65 % (13:00), 27.99 % (14:00),
  65.80 % (15:00), 92.88 % (16:00) and ~91 % at night against the pre-trigger
  reference frame. With a 2.0 % motion threshold every frame stayed classified
  as motion. These checks are diagnostic snapshot comparisons, not a raw 1 fps
  historical replay.
- Event 10 stayed near-constant in brightness (mean luma first 64.19, range
  63.62-67.45) while still flagged as motion for 12 h after a cat crossed the
  frame; the same stale-baseline mechanism applies to persistent static scene
  or object changes, not only illumination drift.

## Why ~6 s captures appear with only 7 event rows

Camera 1 had `pictures.mode=motion-triggered` and
`motion.min_interval_seconds=5` while the motion loop ticks once per second.
During an active event, every motion frame requests a motion-triggered snapshot
through the 5 s rate limiter, producing the observed ~5-6 s cadence (median
6.0 s, minimum 5.0 s).

Snapshot persistence does not create event rows: only motion event start
(`StoreEventAdapter::start_event`) inserts a motion event. Subsequent active
event snapshots reuse the active event id and update the event picture path via
`COALESCE`, leaving additional pictures unlinked. An event ends only after
`event_gap_seconds=10` without motion; the stale-baseline bug kept `motion=true`
continuously, so events 9 and 10 stayed active (interrupted by a service
restart) and the active event snapshot rate limiter kept writing captures every
~6 s. This accounts for 26,485 motion pictures without their own DB event row.

## Live raw frame sample

75 raw JPEG snapshots were pulled read-only from the live camera at ~1 fps and
decoded with the production JPEG decoder/downscaler. The original detector
scoring and the updated detector scoring were compared on the same frames.
Synthetic exposure transforms were applied to the decoded 64x36 analysis
frames to model lighting changes (not a replay of camera exposure control).

| Scenario (75 frames) | Old motion frames | Old max changed % | New motion frames | New max changed % |
|---|---:|---:|---:|---:|
| Raw static live sequence (mean luma 97.83-101.48) | 0 | 0.00 | 0 | 0.00 |
| Synthetic additive +30 luma/frame ramp | 74 | 99.74 | 0 | 0.87 |
| Synthetic gain flicker (x1.25 / x0.8 alternating) | 37 | 77.21 | 0 | 0.26 |
| Synthetic persistent +40 wall patch from frame 2 | 74 | 8.33 | 2 | 8.33 |

## Interpretation and deployment notes

- Root cause 1: the baseline was only replaced on non-motion frames, so a
  persistent lighting/exposure/scene change could keep `motion=true`
  indefinitely and flood snapshots/event duration.
- Root cause 2: the raw per-pixel diff treated global gain/offset changes and
  localized sunlight changes as motion; the default configuration has
  `light_switch_percent=0` and `threshold_maximum=100`.
- Fix: global gain/offset normalization of the diff, baseline re-baselining
  after two consecutive stable frames during motion, and bounded threshold/noise
  auto-tuning.
- No configuration schema or default changes are required for the production
  camera. Keep `minimum_motion_frames=1` to preserve short animal events;
  optionally raising it adds latency. `light_switch_percent` remains an optional
  explicit reset for large mean-luma jumps.
- The already-open event rows 9 and 10 in the deployed database are not
  automatically closed by this code change.
