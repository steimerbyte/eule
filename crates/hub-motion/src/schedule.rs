//! Working schedule evaluation in the configured IANA timezone.

use chrono::{DateTime, Datelike, Timelike, Utc, Weekday};
use chrono_tz::Tz;
use hub_core::{ScheduleMode, ScheduleSettings, TimeRange};

/// Parses an IANA timezone name, falling back to UTC for unknown names.
pub(crate) fn resolve_timezone(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// Evaluates whether detection is allowed by `schedule` at `now_utc`.
///
/// Ranges with `start <= end` are inclusive on the same day. Ranges with
/// `start > end` span midnight: they run from `start` through 23:59 on their
/// day and from 00:00 through `end` (inclusive) on the following day.
pub(crate) fn schedule_active(
    schedule: &ScheduleSettings,
    now_utc: DateTime<Utc>,
    timezone: Tz,
) -> bool {
    if !schedule.enabled {
        return true;
    }
    let local = now_utc.with_timezone(&timezone);
    let minute_of_day = local.hour() * 60 + local.minute();
    let days = [
        &schedule.days.mon,
        &schedule.days.tue,
        &schedule.days.wed,
        &schedule.days.thu,
        &schedule.days.fri,
        &schedule.days.sat,
        &schedule.days.sun,
    ];
    let today = weekday_index(local.weekday());
    let yesterday = (today + 6) % 7;
    let in_today = days[today]
        .iter()
        .any(|range| range_contains_today(range, minute_of_day));
    let in_overflow = days[yesterday]
        .iter()
        .any(|range| range_spills_into_today(range, minute_of_day));
    let inside = in_today || in_overflow;
    match schedule.mode {
        ScheduleMode::During => inside,
        ScheduleMode::Outside => !inside,
    }
}

fn weekday_index(weekday: Weekday) -> usize {
    match weekday {
        Weekday::Mon => 0,
        Weekday::Tue => 1,
        Weekday::Wed => 2,
        Weekday::Thu => 3,
        Weekday::Fri => 4,
        Weekday::Sat => 5,
        Weekday::Sun => 6,
    }
}

fn parse_hh_mm(value: &str) -> Option<u32> {
    let (hour_text, minute_text) = value.split_once(':')?;
    let hour = hour_text.parse::<u32>().ok()?;
    let minute = minute_text.parse::<u32>().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

fn range_bounds(range: &TimeRange) -> Option<(u32, u32)> {
    Some((parse_hh_mm(&range[0])?, parse_hh_mm(&range[1])?))
}

fn range_contains_today(range: &TimeRange, minute_of_day: u32) -> bool {
    let Some((start, end)) = range_bounds(range) else {
        return false;
    };
    if start <= end {
        minute_of_day >= start && minute_of_day <= end
    } else {
        minute_of_day >= start
    }
}

fn range_spills_into_today(range: &TimeRange, minute_of_day: u32) -> bool {
    let Some((start, end)) = range_bounds(range) else {
        return false;
    };
    start > end && minute_of_day <= end
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::ScheduleDays;

    fn range(start: &str, end: &str) -> TimeRange {
        [start.to_owned(), end.to_owned()]
    }

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn schedule(
        enabled: bool,
        mode: ScheduleMode,
        weekday: usize,
        range_value: TimeRange,
    ) -> ScheduleSettings {
        let mut days = ScheduleDays::default();
        match weekday {
            0 => days.mon.push(range_value),
            1 => days.tue.push(range_value),
            2 => days.wed.push(range_value),
            3 => days.thu.push(range_value),
            4 => days.fri.push(range_value),
            5 => days.sat.push(range_value),
            _ => days.sun.push(range_value),
        }
        ScheduleSettings {
            enabled,
            mode,
            days,
        }
    }

    #[test]
    fn disabled_schedule_always_allows() {
        let schedule = ScheduleSettings::default();
        assert!(schedule_active(
            &schedule,
            utc("2026-12-30T12:00:00Z"),
            Tz::UTC
        ));
    }

    #[test]
    fn same_day_during_includes_both_ends() {
        let schedule = schedule(
            true,
            ScheduleMode::During,
            2, // Wednesday 2026-12-30
            range("09:00", "17:00"),
        );
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-30T08:59:59Z"),
            Tz::UTC
        ));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-30T09:00:00Z"),
            Tz::UTC
        ));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-30T17:00:59Z"),
            Tz::UTC
        ));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-30T17:01:00Z"),
            Tz::UTC
        ));
    }

    #[test]
    fn outside_mode_inverts_inside_window() {
        let schedule = schedule(true, ScheduleMode::Outside, 2, range("09:00", "17:00"));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-30T08:00:00Z"),
            Tz::UTC
        ));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-30T12:00:00Z"),
            Tz::UTC
        ));
    }

    #[test]
    fn overnight_range_spans_midnight_and_next_day() {
        // Monday 22:00 - 06:00.
        let schedule = schedule(true, ScheduleMode::During, 0, range("22:00", "06:00"));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-28T21:59:00Z"),
            Tz::UTC
        ));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-28T22:00:00Z"),
            Tz::UTC
        ));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-29T00:00:00Z"),
            Tz::UTC
        ));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-29T06:00:59Z"),
            Tz::UTC
        ));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-29T06:01:00Z"),
            Tz::UTC
        ));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-29T22:00:00Z"),
            Tz::UTC
        ));
    }

    #[test]
    fn sunday_overnight_spills_into_monday() {
        let schedule = schedule(true, ScheduleMode::During, 6, range("23:00", "02:00"));
        assert!(schedule_active(
            &schedule,
            utc("2026-12-28T01:30:00Z"),
            Tz::UTC
        ));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-28T02:30:00Z"),
            Tz::UTC
        ));
    }

    #[test]
    fn timezone_shifts_local_day_and_time() {
        // 2026-12-30T23:30Z is 2026-12-31 00:30 in Europe/Berlin (Thursday).
        let schedule = schedule(true, ScheduleMode::During, 3, range("00:00", "01:00"));
        let tz = resolve_timezone("Europe/Berlin");
        assert!(schedule_active(&schedule, utc("2026-12-30T23:30:00Z"), tz));
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-30T23:30:00Z"),
            Tz::UTC
        ));
    }

    #[test]
    fn empty_during_schedule_is_inactive() {
        let schedule = ScheduleSettings {
            enabled: true,
            mode: ScheduleMode::During,
            days: ScheduleDays::default(),
        };
        assert!(!schedule_active(
            &schedule,
            utc("2026-12-30T12:00:00Z"),
            Tz::UTC
        ));
    }
}
