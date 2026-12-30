//! Weekly working schedule settings.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// A schedule range as `["HH:MM", "HH:MM"]`.
///
/// When `start <= end` the range is active from `start` through `end` on the
/// same day; when `start > end` it spans midnight into the next day.
pub type TimeRange = [String; 2];

/// Whether motion runs during or outside the configured schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleMode {
    /// Active only during the configured ranges.
    During,
    /// Active only outside the configured ranges.
    Outside,
}

/// Per-weekday schedule ranges (`mon`..`sun`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleDays {
    /// Monday ranges.
    pub mon: Vec<TimeRange>,
    /// Tuesday ranges.
    pub tue: Vec<TimeRange>,
    /// Wednesday ranges.
    pub wed: Vec<TimeRange>,
    /// Thursday ranges.
    pub thu: Vec<TimeRange>,
    /// Friday ranges.
    pub fri: Vec<TimeRange>,
    /// Saturday ranges.
    pub sat: Vec<TimeRange>,
    /// Sunday ranges.
    pub sun: Vec<TimeRange>,
}

/// Working schedule settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleSettings {
    /// Whether the schedule is enforced.
    pub enabled: bool,
    /// Schedule evaluation mode.
    pub mode: ScheduleMode,
    /// The seven weekday range lists.
    pub days: ScheduleDays,
}

impl Default for ScheduleSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: ScheduleMode::During,
            days: ScheduleDays::default(),
        }
    }
}

impl ScheduleSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        let days = &self.days;
        validate_day("schedule.days.mon", &days.mon)?;
        validate_day("schedule.days.tue", &days.tue)?;
        validate_day("schedule.days.wed", &days.wed)?;
        validate_day("schedule.days.thu", &days.thu)?;
        validate_day("schedule.days.fri", &days.fri)?;
        validate_day("schedule.days.sat", &days.sat)?;
        validate_day("schedule.days.sun", &days.sun)?;
        Ok(())
    }
}

fn validate_day(day_field: &str, ranges: &[TimeRange]) -> Result<(), CoreError> {
    if ranges.len() > 16 {
        return Err(CoreError::validation(
            day_field,
            "at most 16 ranges per day are allowed",
        ));
    }
    for (index, range) in ranges.iter().enumerate() {
        let [start, end] = range;
        validate::validate_hh_mm(&format!("{day_field}[{index}][0]"), start)?;
        validate::validate_hh_mm(&format!("{day_field}[{index}][1]"), end)?;
    }
    Ok(())
}
