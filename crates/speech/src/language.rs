// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Matching the language a caller asks for to one the model knows.

use crate::error::SpeechError;

/// The model's own code for `asked`: `en` for `en`, `EN`, `en-US` or
/// `en_GB`. A model that lists no languages is given the plain code.
pub(crate) fn resolve(asked: &str, known: &[String]) -> Result<String, SpeechError> {
    let refused = || SpeechError::Language(asked.to_string());
    let whole = asked.trim().replace('_', "-").to_ascii_lowercase();
    let plain = whole.split('-').next().unwrap_or_default();
    let letters = plain.bytes().all(|b| b.is_ascii_lowercase());
    if !letters || !(2..=3).contains(&plain.len()) {
        return Err(refused());
    }
    if known.is_empty() {
        return Ok(plain.to_string());
    }
    // A model may list a region of its own (`zh-tw`): the whole tag first.
    let find = |code: &str| known.iter().find(|k| k.eq_ignore_ascii_case(code));
    find(&whole)
        .or_else(|| find(plain))
        .cloned()
        .ok_or_else(refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_found_by_its_plain_code() {
        let known = ["en", "ar", "zh", "zh-TW"].map(String::from);
        for (asked, want) in [
            ("en", Some("en")),
            ("EN", Some("en")),
            ("en-US", Some("en")),
            ("en_GB", Some("en")),
            (" ar ", Some("ar")),
            ("zh-tw", Some("zh-TW")),
            ("zh-CN", Some("zh")),
            ("sv", None),
            ("english", None),
            ("e", None),
            ("", None),
            ("e\0n", None),
        ] {
            let got = resolve(asked, &known);
            match want {
                Some(code) => assert_eq!(got.as_deref(), Ok(code), "{asked:?}"),
                None => assert_eq!(got, Err(SpeechError::Language(asked.into()))),
            }
        }
    }

    #[test]
    fn a_model_without_a_list_is_given_the_plain_code() {
        assert_eq!(resolve("sv-SE", &[]).as_deref(), Ok("sv"));
        assert!(resolve("../x", &[]).is_err());
    }
}
