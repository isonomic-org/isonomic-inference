// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What kind of computer this is and what its maker calls it. Pure
//! parsers; `system.rs` does the reading.

use crate::record::DeviceForm;

/// The form from the firmware's chassis type (`/sys/class/dmi/id/chassis_type`,
/// a number of the SMBIOS table). A type that says nothing about the form
/// ("other", "unknown", an expansion chassis) gives none.
pub(crate) fn form_from_chassis(text: &str) -> Option<DeviceForm> {
    match text.trim().parse::<u8>().ok()? {
        // Portable, laptop, notebook, hand held, sub notebook, tablet,
        // convertible, detachable.
        8..=11 | 14 | 30..=32 => Some(DeviceForm::Laptop),
        // Desktop, low profile, pizza box, mini tower, tower, all in one,
        // space-saving, lunch box, sealed case, mini PC, stick PC.
        3..=7 | 13 | 15 | 16 | 24 | 35 | 36 => Some(DeviceForm::Desktop),
        // Main server chassis, rack mount, blade, blade enclosure.
        17 | 23 | 28 | 29 => Some(DeviceForm::Server),
        _ => None,
    }
}

/// Whether a Mac is a laptop, from `pmset -g batt`: one with an internal
/// battery is. Output of another kind says nothing.
pub(crate) fn form_from_pmset(text: &str) -> Option<DeviceForm> {
    if text.contains("InternalBattery") {
        Some(DeviceForm::Laptop)
    } else if text.starts_with("Now drawing from") {
        Some(DeviceForm::Desktop)
    } else {
        None
    }
}

/// What firmware is shipped with when nobody filled the name in.
const PLACEHOLDERS: &[&str] = &[
    "default string",
    "not applicable",
    "not specified",
    "none",
    "o.e.m.",
    "product name",
    "system product name",
    "to be filled by o.e.m.",
    "unknown",
];

/// The maker's name for the model, if `text` holds one: trimmed (device
/// tree strings end in a NUL), and none of the firmware's placeholders.
pub(crate) fn hardware_model(text: &str) -> Option<String> {
    let name = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let placeholder = PLACEHOLDERS.iter().any(|p| name.eq_ignore_ascii_case(p));
    (!name.is_empty() && !placeholder).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chassis_types_give_the_form_or_nothing() {
        for (text, form) in [
            ("10\n", Some(DeviceForm::Laptop)),
            ("31", Some(DeviceForm::Laptop)),
            ("3", Some(DeviceForm::Desktop)),
            ("35", Some(DeviceForm::Desktop)),
            ("23", Some(DeviceForm::Server)),
            ("1", None),
            ("2", None),
            ("", None),
            ("999", None),
        ] {
            assert_eq!(form_from_chassis(text), form, "{text:?}");
        }
    }

    #[test]
    fn a_mac_with_an_internal_battery_is_a_laptop() {
        let laptop = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged;\n";
        assert_eq!(form_from_pmset(laptop), Some(DeviceForm::Laptop));
        let desktop = "Now drawing from 'AC Power'\n";
        assert_eq!(form_from_pmset(desktop), Some(DeviceForm::Desktop));
        assert_eq!(form_from_pmset(""), None);
    }

    #[test]
    fn placeholder_names_are_no_names() {
        assert_eq!(
            hardware_model("Test Book 14\n").as_deref(),
            Some("Test Book 14")
        );
        assert_eq!(
            hardware_model("Test Board Model B\0").as_deref(),
            Some("Test Board Model B")
        );
        for text in ["", "\n", "To Be Filled By O.E.M.\n", "Default string"] {
            assert_eq!(hardware_model(text), None, "{text:?}");
        }
    }
}
