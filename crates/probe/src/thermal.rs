// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! How hot the machine is, as one of four levels. Pure; `system.rs` does
//! the reading.

use crate::record::ThermalState;

/// The notification key macOS keeps its thermal pressure level under.
pub(crate) const MAC_THERMAL_KEY: &str = "com.apple.system.thermalpressurelevel";

/// One temperature a thermal zone reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trip {
    /// `active`, `passive`, `hot` or `critical`.
    pub(crate) kind: String,
    pub(crate) millidegrees: i64,
}

/// One thermal zone of Linux: its temperature and its trip points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Zone {
    pub(crate) millidegrees: i64,
    pub(crate) trips: Vec<Trip>,
}

/// Whether a zone of this `type` has trip points that programs set to be
/// told about a temperature, on which the system does nothing.
pub(crate) fn only_notifies(kind: &str) -> bool {
    kind.trim() == "x86_pkg_temp"
}

/// The state of the hottest zone, by the trip points the system itself acts
/// on: past an active one a fan runs (fair), past the highest passive one
/// the processor is slowed (serious; a lower one only starts the control
/// that keeps it below the higher), past a hot or critical one the system is
/// about to shut down (critical). A trip point at or below zero is a
/// placeholder. A zone with no usable trip point says nothing, and when no
/// zone says anything the state is not known.
pub(crate) fn from_zones(zones: &[Zone]) -> Option<ThermalState> {
    zones.iter().filter_map(zone_state).max()
}

fn zone_state(zone: &Zone) -> Option<ThermalState> {
    let is_passive = |t: &&Trip| t.kind.trim() == "passive";
    let slowed_from = zone.trips.iter().filter(is_passive);
    let slowed_from = slowed_from.map(|t| t.millidegrees).max();
    zone.trips
        .iter()
        .filter(|t| t.millidegrees > 0)
        .filter_map(|trip| {
            let past = match trip.kind.trim() {
                "active" => ThermalState::Fair,
                "passive" if Some(trip.millidegrees) == slowed_from => ThermalState::Serious,
                "passive" => ThermalState::Fair,
                "hot" | "critical" => ThermalState::Critical,
                _ => return None,
            };
            Some(if zone.millidegrees >= trip.millidegrees {
                past
            } else {
                ThermalState::Nominal
            })
        })
        .max()
}

/// The state from `notifyutil -g` for [`MAC_THERMAL_KEY`], which prints the
/// key and its level: 0 nominal, 1 moderate, 2 heavy, 3 trapping, 4
/// sleeping.
pub(crate) fn from_notifyutil(text: &str) -> Option<ThermalState> {
    let mut words = text.split_whitespace();
    if words.next()? != MAC_THERMAL_KEY {
        return None;
    }
    match words.next()? {
        "0" => Some(ThermalState::Nominal),
        "1" => Some(ThermalState::Fair),
        "2" => Some(ThermalState::Serious),
        "3" | "4" => Some(ThermalState::Critical),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(degrees: i64, trips: &[(&str, i64)]) -> Zone {
        Zone {
            millidegrees: degrees * 1000,
            trips: trips
                .iter()
                .map(|(kind, at)| Trip {
                    kind: format!("{kind}\n"),
                    millidegrees: at * 1000,
                })
                .collect(),
        }
    }

    #[test]
    fn the_hottest_zone_decides_by_its_own_trip_points() {
        let trips = [
            ("active", 60),
            ("passive", 80),
            ("hot", 95),
            ("critical", 100),
        ];
        for (degrees, state) in [
            (40, ThermalState::Nominal),
            (60, ThermalState::Fair),
            (85, ThermalState::Serious),
            (95, ThermalState::Critical),
        ] {
            let zones = [zone(20, &trips), zone(degrees, &trips)];
            assert_eq!(from_zones(&zones), Some(state), "{degrees}");
        }
    }

    #[test]
    fn a_lower_passive_trip_point_is_not_yet_slowing_down() {
        let trips = [("passive", 60), ("passive", 85)];
        assert_eq!(from_zones(&[zone(65, &trips)]), Some(ThermalState::Fair));
        assert_eq!(from_zones(&[zone(86, &trips)]), Some(ThermalState::Serious));
        assert!(only_notifies("x86_pkg_temp\n"));
        assert!(!only_notifies("acpitz\n"));
    }

    #[test]
    fn zones_without_usable_trip_points_say_nothing() {
        assert_eq!(from_zones(&[]), None);
        assert_eq!(from_zones(&[zone(90, &[])]), None);
        assert_eq!(
            from_zones(&[zone(90, &[("passive", 0), ("odd", 50)])]),
            None
        );
    }

    #[test]
    fn macos_reports_a_pressure_level() {
        let line = |level: &str| format!("{MAC_THERMAL_KEY} {level}\n");
        assert_eq!(from_notifyutil(&line("0")), Some(ThermalState::Nominal));
        assert_eq!(from_notifyutil(&line("1")), Some(ThermalState::Fair));
        assert_eq!(from_notifyutil(&line("2")), Some(ThermalState::Serious));
        assert_eq!(from_notifyutil(&line("4")), Some(ThermalState::Critical));
        assert_eq!(from_notifyutil(&line("9")), None);
        assert_eq!(from_notifyutil("other 0"), None);
        assert_eq!(from_notifyutil(""), None);
    }
}
