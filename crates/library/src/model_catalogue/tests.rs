// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use isonomic_inference_core::{Capability, ModelRef};
use serde_json::Value;

use super::*;

/// The built-in files, as JSON values a test may change.
struct Files {
    makers: Value,
    families: Value,
    licences: Value,
    engines: Value,
    models: Vec<Value>,
}

impl Files {
    fn builtin() -> Self {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        Self {
            makers: v(MAKERS),
            families: v(FAMILIES),
            licences: v(LICENCES),
            engines: v(ENGINES),
            models: MODELS.iter().map(|s| v(s)).collect(),
        }
    }

    /// The first model record whose id is `id`.
    fn model(&mut self, id: &str) -> &mut Value {
        self.models
            .iter_mut()
            .flat_map(|f| f["models"].as_array_mut().unwrap().iter_mut())
            .find(|m| m["id"] == id)
            .unwrap()
    }

    fn load(&self) -> Result<Catalogue, CatalogueError> {
        let models: Vec<String> = self.models.iter().map(Value::to_string).collect();
        let models: Vec<&str> = models.iter().map(String::as_str).collect();
        let (makers, families, licences, engines) = (
            self.makers.to_string(),
            self.families.to_string(),
            self.licences.to_string(),
            self.engines.to_string(),
        );
        let files = CatalogueFiles {
            makers: &makers,
            families: &families,
            licences: &licences,
            engines: &engines,
            models: &models,
        };
        Catalogue::from_files(files, Manifest::builtin())
    }
}

fn refused(files: &Files) -> CatalogueError {
    files.load().expect_err("the catalogue should be refused")
}

#[test]
fn the_builtin_catalogue_loads_and_gives_every_package_a_full_record() {
    let catalogue = Catalogue::builtin();
    let entries = catalogue.manifest().entries();
    assert_eq!(catalogue.packages().count(), entries.len());
    for package in catalogue.packages() {
        let record = package.record();
        assert_eq!(record.id, package.entry.meta.id.as_str());
        assert!(!record.about.is_empty() && !record.links.model_card.is_empty());
        assert!(!record.jobs.is_empty() && !record.accepts.is_empty());
        assert_eq!(record.download_bytes, package.entry.meta.size_bytes);
        assert_eq!(record.proven, !package.entry.draft);
    }
    // 27 for chat, 6 for search by meaning, 1 for sorting results: the 34
    // local models; and three speech packages of two models.
    let count = |kind| {
        catalogue
            .packages()
            .filter(|p| p.model.kind() == kind)
            .count()
    };
    assert_eq!(
        (count(Kind::Text), count(Kind::Search), count(Kind::Speech)),
        (27, 7, 3)
    );
    assert_eq!(catalogue.models().len(), 36);
}

#[test]
fn package_ids_and_the_defaults_are_unchanged() {
    let catalogue = Catalogue::builtin();
    let manifest = catalogue.manifest();
    for id in [
        "qwen3.5-4b-q4-k-m",
        "nomic-embed-text-v1.5-q4",
        "qwen3-reranker-0.6b-q8",
        "cohere-transcribe-2.0-nano-q8-0",
    ] {
        assert!(catalogue.package(&ModelRef::new(id)).is_some(), "{id}");
    }
    assert_eq!(
        manifest.default_chat().meta.id.as_str(),
        "qwen3.5-4b-q4-k-m"
    );
    assert!(catalogue
        .package(&ModelRef::new("no-such-package"))
        .is_none());
}

#[test]
fn the_speech_records_are_complete() {
    let catalogue = Catalogue::builtin();
    let nano = catalogue.model("cohere-transcribe-2.0-nano").unwrap();
    assert_eq!(nano.kind(), Kind::Speech);
    assert_eq!(nano.accepts(), [Medium::Audio]);
    assert_eq!(nano.makes(), [Medium::Text]);
    assert_eq!(nano.engine, "transcribe-cpp");
    assert_eq!(nano.languages.len(), 14);
    assert_eq!(catalogue.packages_of(&nano.id).count(), 2);
    let vad = catalogue.model("silero-vad-v6.2").unwrap();
    assert_eq!(vad.jobs, [Capability::SpeechDetection]);
    assert_eq!(vad.makes(), [Medium::Segments]);
    let package = catalogue
        .package(&ModelRef::new("silero-vad-v6.2-f32"))
        .unwrap();
    assert_eq!(package.published_by(), Some("handy-computer"));
    assert_eq!(package.maker.name, "Silero");
}

#[test]
fn who_published_a_copy_is_read_from_its_address() {
    let catalogue = Catalogue::builtin();
    let by = |id| {
        catalogue
            .package(&ModelRef::new(id))
            .unwrap()
            .published_by()
    };
    assert_eq!(by("qwen3.5-0.8b-q4-k-m"), Some("unsloth"));
    assert_eq!(by("qwen3.5-4b-q4-k-m"), Some("ggml-org"));
    assert_eq!(by("qwen3-embedding-0.6b-q8"), None);
    assert_eq!(by("gemma-4-e4b-it-qat-q4-0"), None);
}

#[test]
fn vision_stays_off_every_record_until_it_works() {
    for model in Catalogue::builtin().models() {
        assert!(!model.abilities.contains(&Ability::Vision), "{}", model.id);
        assert!(!model.accepts().contains(&Medium::Image), "{}", model.id);
    }
}

#[test]
fn every_maker_is_used_or_a_parent_and_no_logo_is_shown_without_leave() {
    let catalogue = Catalogue::builtin();
    for maker in catalogue.makers() {
        let used = catalogue.models().iter().any(|m| m.maker == maker.id)
            || catalogue
                .makers()
                .iter()
                .any(|m| m.parent.as_deref() == Some(&maker.id));
        assert!(used, "maker {} is not used", maker.id);
        assert!(
            maker.logo.is_none(),
            "{}: no maker has said yes yet",
            maker.id
        );
    }
    assert!(!LogoPermission::NotAsked.may_show_publicly());
    assert!(LogoPermission::OpenTerms.may_show_publicly());
}

#[test]
fn a_record_survives_the_wire() {
    let catalogue = Catalogue::builtin();
    let record = catalogue
        .package(&ModelRef::new("qwen3.5-4b-q4-k-m"))
        .unwrap()
        .record();
    let json = serde_json::to_value(&record).unwrap();
    assert_eq!(json["kind"], "text");
    assert_eq!(json["jobs"][0], "chat");
    assert_eq!(json["maker"]["id"], "qwen");
    assert_eq!(json["maker"]["parent"], "alibaba");
    assert_eq!(json["licence"]["commercial"], "yes");
    assert_eq!(json["abilities"], serde_json::json!(["tools", "reasoning"]));
    assert!(json.get("languages").is_none(), "unknown is left out");
    let back: CatalogueRecord = serde_json::from_value(json).unwrap();
    assert_eq!(back, record);
}

#[test]
fn an_unknown_maker_licence_engine_or_family_is_refused() {
    for (field, value) in [
        ("maker", "nobody"),
        ("licence", "no-licence"),
        ("engine", "no-engine"),
        ("family", "no-family"),
    ] {
        let mut files = Files::builtin();
        files.model("qwen3.5-4b")[field] = value.into();
        match refused(&files) {
            CatalogueError::Unknown {
                field: f, value: v, ..
            } => {
                assert_eq!((f, v.as_str()), (field, value));
            }
            other => panic!("{field}: {other}"),
        }
    }
    let mut files = Files::builtin();
    files.families["families"][0]["maker"] = "nobody".into();
    assert!(matches!(
        refused(&files),
        CatalogueError::Unknown {
            thing: "family",
            ..
        }
    ));
}

#[test]
fn a_package_without_a_record_or_a_record_without_a_package_is_refused() {
    let mut files = Files::builtin();
    files.model("qwen3.5-4b")["id"] = "qwen3.5-4b-renamed".into();
    // The renamed record has no package, or the package has no record;
    // whichever is found first.
    assert!(matches!(
        refused(&files),
        CatalogueError::Invalid { thing: "model", .. } | CatalogueError::Package { .. }
    ));
}

#[test]
fn records_that_disagree_with_their_packages_are_refused() {
    let cases: [(&str, Value); 4] = [
        ("jobs", serde_json::json!(["embeddings"])),
        ("licence", "mit".into()),
        ("maker", "google".into()),
        ("abilities", serde_json::json!(["word-times"])),
    ];
    for (field, value) in cases {
        let mut files = Files::builtin();
        let model = files.model("qwen3.5-4b");
        model[field] = value;
        if field == "maker" {
            model["family"] = "gemma-4".into();
        }
        let err = refused(&files);
        assert!(
            matches!(
                err,
                CatalogueError::Package { .. } | CatalogueError::Invalid { .. }
            ),
            "{field}: {err}"
        );
    }
}

#[test]
fn an_engine_must_do_every_job_of_its_models() {
    let mut files = Files::builtin();
    files.model("qwen3.5-4b")["engine"] = "transcribe-cpp".into();
    match refused(&files) {
        CatalogueError::Invalid { problem, .. } => assert!(problem.contains("cannot do chat")),
        other => panic!("{other}"),
    }
}

#[test]
fn bad_values_are_refused() {
    let edits: [(&str, Value); 4] = [
        ("about", "x".repeat(MAX_ABOUT_CHARS + 1).into()),
        ("about", " ".into()),
        ("released", "2026-13-01".into()),
        (
            "links",
            serde_json::json!({"model_card": "http://example.invalid/m"}),
        ),
    ];
    for (field, value) in edits {
        let mut files = Files::builtin();
        files.model("qwen3.5-4b")[field] = value;
        assert!(
            matches!(refused(&files), CatalogueError::Invalid { .. }),
            "{field}"
        );
    }
    let mut files = Files::builtin();
    files.licences["licences"][0]["commercial"] = "no".into();
    assert!(matches!(refused(&files), CatalogueError::Invalid { .. }));
    let mut files = Files::builtin();
    files.makers["makers"][0] = serde_json::json!({"id": "alibaba", "name": "Alibaba"});
    assert!(matches!(
        refused(&files),
        CatalogueError::Invalid { thing: "maker", .. }
    ));
    let mut files = Files::builtin();
    let first = files.makers["makers"][1].clone();
    files.makers["makers"].as_array_mut().unwrap().push(first);
    assert!(matches!(
        refused(&files),
        CatalogueError::Duplicate { thing: "maker", .. }
    ));
    let mut files = Files::builtin();
    files.models[0] = "not json".into();
    assert!(matches!(refused(&files), CatalogueError::Parse(_)));
}

#[test]
fn every_job_has_a_kind_media_and_a_hugging_face_task() {
    for job in [
        Capability::Chat,
        Capability::Embeddings,
        Capability::Rerank,
        Capability::Transcription,
        Capability::SpeechDetection,
    ] {
        let _ = (kind_of(job), job_media(job));
        assert!(!hugging_face_task(job).is_empty());
    }
    assert_eq!(
        hugging_face_task(Capability::Transcription),
        "automatic-speech-recognition"
    );
}

#[test]
fn days_are_checked() {
    assert!(is_day("2026-02-28"));
    for bad in [
        "2026-2-28",
        "2026-00-10",
        "2026-01-32",
        "20260101xx",
        "abcd-ef-gh",
    ] {
        assert!(!is_day(bad), "{bad}");
    }
}
