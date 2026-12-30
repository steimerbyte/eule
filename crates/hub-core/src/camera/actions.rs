//! Custom action buttons.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Maximum number of custom action buttons per camera.
const MAX_BUTTONS: usize = 32;
/// Action ids reserved for built-in camera actions.
const RESERVED_ACTION_IDS: [&str; 3] = ["snapshot", "pause", "resume"];

/// A user-defined action button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionButton {
    /// URL-safe action identifier (`[A-Za-z0-9_-]`, 1..=64 chars, unique).
    pub id: String,
    /// Display label (1..=100 chars).
    pub name: String,
    /// Shell command executed when the button is pressed (1..=1024 chars).
    pub command: String,
}

/// Per-camera custom action buttons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ActionsSettings {
    /// Configured buttons.
    pub buttons: Vec<ActionButton>,
}

impl ActionsSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        if self.buttons.len() > MAX_BUTTONS {
            return Err(CoreError::validation(
                "actions.buttons",
                format!("at most {MAX_BUTTONS} action buttons are allowed"),
            ));
        }
        let mut seen = HashSet::with_capacity(self.buttons.len());
        for (index, button) in self.buttons.iter().enumerate() {
            validate_button(index, button, &mut seen)?;
        }
        Ok(())
    }
}

fn validate_button<'a>(
    index: usize,
    button: &'a ActionButton,
    seen: &mut HashSet<&'a str>,
) -> Result<(), CoreError> {
    let id_field = format!("actions.buttons[{index}].id");
    validate::validate_text(&id_field, &button.id, 1, 64)?;
    let valid_id = button
        .id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'));
    if !valid_id {
        return Err(CoreError::validation(
            id_field,
            "may only contain letters, digits, '_' and '-'",
        ));
    }
    if RESERVED_ACTION_IDS.contains(&button.id.as_str()) {
        return Err(CoreError::validation(
            id_field,
            "is reserved for a built-in camera action",
        ));
    }
    if !seen.insert(button.id.as_str()) {
        return Err(CoreError::validation(
            id_field,
            format!("duplicate action id '{}'", button.id),
        ));
    }
    validate::validate_text(
        &format!("actions.buttons[{index}].name"),
        &button.name,
        1,
        100,
    )?;
    validate::validate_text(
        &format!("actions.buttons[{index}].command"),
        &button.command,
        1,
        1024,
    )
}
