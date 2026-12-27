// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests of makers: their monograms, logos and leave to show them.

use serde_json::Value;

use super::tests::{refused, Files};
use super::*;

#[test]
fn every_maker_is_used_or_a_parent_and_every_logo_is_shown_with_leave() {
    let catalogue = Catalogue::builtin();
    for maker in catalogue.makers() {
        let used = catalogue.models().iter().any(|m| m.maker == maker.id)
            || catalogue
                .makers()
                .iter()
                .any(|m| m.parent.as_deref() == Some(&maker.id));
        assert!(used, "maker {} is not used", maker.id);
        // Every logo we carry names who granted it.
        if let Some(logo) = &maker.logo {
            assert_eq!(logo.permission, LogoPermission::Granted, "{}", maker.id);
            assert!(logo.granted_by.is_some(), "{}", maker.id);
        }
    }
    assert!(!LogoPermission::NotAsked.may_show_publicly());
    assert!(LogoPermission::OpenTerms.may_show_publicly());
}

#[test]
fn a_maker_shows_its_logo_where_allowed_and_its_monogram_otherwise() {
    let catalogue = Catalogue::builtin();
    for maker in catalogue.makers() {
        match maker.mark() {
            Mark::Logo(logo) => {
                let bytes = logo_bytes(&logo.file).unwrap();
                assert!(!bytes.is_empty() && logo.media_type().is_some());
            }
            Mark::Monogram(letters) => assert_eq!(letters, maker.mark, "{}", maker.id),
        }
    }
    // Every logo file belongs to a maker.
    for name in logos::names() {
        let used = catalogue
            .makers()
            .iter()
            .any(|m| m.logo.as_ref().is_some_and(|l| l.file == name));
        assert!(used, "{name} belongs to no maker");
    }
    let mut maker = catalogue.maker("mistral").unwrap().clone();
    let mut logo = maker.logo.clone().unwrap();
    for (permission, shown) in [
        (LogoPermission::Granted, true),
        (LogoPermission::OpenTerms, true),
        (LogoPermission::NotAsked, false),
        (LogoPermission::Refused, false),
    ] {
        logo.permission = permission;
        maker.logo = Some(logo.clone());
        let expected = if shown {
            Mark::Logo(&logo)
        } else {
            Mark::Monogram("MA")
        };
        assert_eq!(maker.mark(), expected, "{permission:?}");
    }
}

#[test]
fn a_mark_is_one_or_two_letters_and_a_logo_file_must_exist() {
    fn maker<'a>(files: &'a mut Files, id: &str) -> &'a mut Value {
        let makers = files.makers["makers"].as_array_mut().unwrap();
        makers.iter_mut().find(|m| m["id"] == id).unwrap()
    }
    for (field, value) in [
        ("mark", Value::from("ABC")),
        ("mark", Value::from("")),
        ("mark", Value::from("Q-")),
        ("mark", Value::from("qw")),
    ] {
        let mut files = Files::builtin();
        maker(&mut files, "mistral")[field] = value.clone();
        assert!(
            matches!(
                refused(&files),
                CatalogueError::Invalid { thing: "maker", .. }
            ),
            "{value}"
        );
    }
    for (field, value) in [("granted_by", Value::Null), ("source", Value::from(""))] {
        let mut files = Files::builtin();
        maker(&mut files, "mistral")["logo"][field] = value;
        assert!(
            matches!(
                refused(&files),
                CatalogueError::Invalid { thing: "maker", .. }
            ),
            "{field}"
        );
    }
    // A record sent by an engine from before marks still reads, and shows
    // the first letter; the built-in catalogue itself requires a mark.
    let bare: Maker = serde_json::from_str(r#"{"id":"x","name":"Xeno"}"#).unwrap();
    assert_eq!(bare.mark(), Mark::Monogram("X"));
    let odd: Maker = serde_json::from_str(r#"{"id":"y","name":"(beta) Foo"}"#).unwrap();
    assert_eq!(odd.mark(), Mark::Monogram("b"));
    // A logo this build lacks shows the monogram instead.
    let mut newer = Catalogue::builtin().maker("silero").unwrap().clone();
    newer.logo = Some(Logo {
        file: "silero.svg".into(),
        permission: LogoPermission::Granted,
        granted_by: Some("someone".into()),
        source: "somewhere".into(),
        tile: Tile::Auto,
        terms: None,
    });
    assert_eq!(newer.mark(), Mark::Monogram("Si"));
    let blank: Maker = serde_json::from_str(r#"{"id":"z","name":""}"#).unwrap();
    assert_eq!(blank.mark(), Mark::Monogram("?"));
    let mut files = Files::builtin();
    maker(&mut files, "mistral")["logo"]["file"] = "missing.svg".into();
    assert!(matches!(
        refused(&files),
        CatalogueError::Invalid { thing: "maker", .. }
    ));
}
