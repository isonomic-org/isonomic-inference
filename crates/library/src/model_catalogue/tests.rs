// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use isonomic_inference_core::{Capability, ModelRef};
use serde_json::Value;

use super::*;
use crate::manifest::ManifestError;

/// The built-in files, as JSON values a test may change.
struct Files {
    makers: Value,
    families: Value,
    licences: Value,
    engines: Value,
    models: Vec<Value>,
    manifest: Value,
    packages: Vec<Value>,
}

impl Files {
    fn builtin() -> Self {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let files = CatalogueFiles::builtin();
        Self {
            makers: v(files.makers),
            families: v(files.families),
            licences: v(files.licences),
            engines: v(files.engines),
            models: files.models.iter().map(|s| v(s)).collect(),
            manifest: v(files.manifest),
            packages: files.packages.iter().map(|s| v(s)).collect(),
        }
    }

    /// The first package whose id is `id`.
    fn package(&mut self, id: &str) -> &mut Value {
        std::iter::once(&mut self.manifest)
            .chain(self.packages.iter_mut())
            .flat_map(|f| f["models"].as_array_mut().unwrap().iter_mut())
            .find(|p| p["id"] == id)
            .unwrap()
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
        let texts = |values: &[Value]| values.iter().map(Value::to_string).collect::<Vec<_>>();
        let (models, packages) = (texts(&self.models), texts(&self.packages));
        let models: Vec<&str> = models.iter().map(String::as_str).collect();
        let packages: Vec<&str> = packages.iter().map(String::as_str).collect();
        let (makers, families, licences, engines, manifest) = (
            self.makers.to_string(),
            self.families.to_string(),
            self.licences.to_string(),
            self.engines.to_string(),
            self.manifest.to_string(),
        );
        let files = CatalogueFiles {
            makers: &makers,
            families: &families,
            licences: &licences,
            engines: &engines,
            models: &models,
            manifest: &manifest,
            packages: &packages,
        };
        Catalogue::from_files(files)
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
    // local models; three speech packages of two models; the first
    // default for each of pictures, video, voice and music; and from the
    // full list, 15 more for chat, 3 for search by meaning and 1 for
    // sorting results; and 9 more for chat whose licences have limits.
    let count = |kind| {
        catalogue
            .packages()
            .filter(|p| p.model.kind() == kind)
            .count()
    };
    let counts: Vec<usize> = Kind::ALL.into_iter().map(count).collect();
    assert_eq!(counts, [51, 11, 3, 2, 1, 1, 1]);
    assert_eq!(catalogue.models().len(), 69);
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
    let catalogue = Catalogue::builtin();
    let text = catalogue.models().iter().filter(|m| m.kind() == Kind::Text);
    for model in text {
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
    files.package("qwen3.5-4b-q4-k-m")["family"] = "no-such-model".into();
    match refused(&files) {
        CatalogueError::Manifest(ManifestError::Invalid { id, problem }) => {
            assert_eq!(id, "qwen3.5-4b-q4-k-m");
            assert!(problem.contains("no model record"), "{problem}");
        }
        other => panic!("{other}"),
    }
    let mut files = Files::builtin();
    files
        .package("qwen3.5-4b-q4-k-m")
        .as_object_mut()
        .unwrap()
        .remove("family");
    assert!(matches!(
        refused(&files),
        CatalogueError::Manifest(ManifestError::Invalid { .. })
    ));
    let mut files = Files::builtin();
    files.models[0]["models"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "unused", "name": "Unused", "family": "qwen3.5", "maker": "qwen",
            "about": "Nobody packages it.", "jobs": ["chat"], "engine": "llama-server",
            "licence": "apache-2.0", "links": {"model_card": "https://huggingface.co/x/y"}
        }));
    assert!(matches!(
        refused(&files),
        CatalogueError::Invalid { thing: "model", .. }
    ));
}

#[test]
fn a_package_that_spells_out_a_fact_of_its_record_is_refused() {
    for field in FILLED_FROM_RECORD.into_iter().chain(RECORD_NAMES) {
        let mut files = Files::builtin();
        files.package("qwen3.5-4b-q4-k-m")[field] = "repeated".into();
        match refused(&files) {
            CatalogueError::Manifest(ManifestError::Invalid { problem, .. }) => {
                assert!(problem.contains(field), "{field}: {problem}");
            }
            other => panic!("{field}: {other}"),
        }
    }
}

#[test]
fn a_package_takes_every_filled_fact_from_its_record() {
    let mut files = Files::builtin();
    let model = files.model("qwen3.5-2b");
    model["about"] = "Changed in one place.".into();
    model["abilities"] = serde_json::json!(["code"]);
    model["jobs"] = serde_json::json!(["embeddings"]);
    let apache = &mut files.licences["licences"][0];
    apache["url"] = "https://example.invalid/licence".into();
    let catalogue = files.load().unwrap();
    let package = catalogue
        .package(&ModelRef::new("qwen3.5-2b-q4-k-m"))
        .unwrap();
    let entry = package.entry;
    assert_eq!(entry.about.as_deref(), Some("Changed in one place."));
    assert_eq!(entry.tags, ["code"]);
    assert_eq!(entry.meta.capabilities, [Capability::Embeddings]);
    assert_eq!(entry.publisher.as_deref(), Some("Qwen"));
    assert_eq!(entry.meta.license.name, "Apache-2.0");
    assert_eq!(entry.meta.license.url, "https://example.invalid/licence");
    assert!(entry.meta.license.commercial_use);
}

#[test]
fn apps_are_sent_records_of_offered_packages_of_shown_kinds() {
    let catalogue = Catalogue::builtin();
    let records = catalogue.records();
    let ids: Vec<&str> = records.iter().map(|r| r.id.as_str()).collect();
    let manifest = Manifest::builtin();
    let listed: Vec<&str> = manifest
        .entries()
        .iter()
        .map(|e| e.meta.id.as_str())
        .collect();
    // What apps are told of is what they can download.
    assert_eq!(ids, listed);
    // Drafts of ready engines are sent, marked.
    assert!(records.iter().any(|r| !r.proven));
    let kinds = catalogue.kinds();
    assert!(records.iter().all(|r| kinds.contains(&r.kind)));
}

#[test]
fn the_builtin_manifest_is_the_runnable_catalogue_and_shows_no_vision_tag() {
    let manifest = Manifest::builtin();
    let catalogue = Catalogue::builtin();
    assert_eq!(manifest, catalogue.runnable_manifest());
    // Every package of a ready engine, and none of the others.
    let ready = catalogue.packages().filter(|p| p.engine.ready);
    let ids: Vec<_> = ready.map(|p| p.entry.meta.id.clone()).collect();
    let listed: Vec<_> = manifest
        .entries()
        .iter()
        .map(|e| e.meta.id.clone())
        .collect();
    assert_eq!(listed, ids);
    for entry in manifest.entries() {
        assert!(
            !entry.tags.iter().any(|t| t == "vision"),
            "{}",
            entry.meta.id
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
    for limited in ["limits", "no"] {
        let mut files = Files::builtin();
        files.licences["licences"][0]["commercial"] = limited.into();
        assert!(
            matches!(
                refused(&files),
                CatalogueError::Invalid {
                    thing: "licence",
                    ..
                }
            ),
            "{limited}: a limit must be stated"
        );
    }
    let mut files = Files::builtin();
    let alibaba = files.makers["makers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["id"] == "alibaba")
        .unwrap();
    *alibaba = serde_json::json!({"id": "alibaba", "name": "Alibaba"});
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

#[test]
fn a_maker_shows_its_first_letter_until_its_logo_may_be_shown() {
    let catalogue = Catalogue::builtin();
    for maker in catalogue.makers() {
        let first = maker.name.chars().next().unwrap().to_ascii_uppercase();
        assert_eq!(maker.mark(), Mark::Letter(first), "{}", maker.id);
    }
    let mut maker = catalogue.maker("mistral").unwrap().clone();
    for (permission, shown) in [
        (LogoPermission::Granted, true),
        (LogoPermission::OpenTerms, true),
        (LogoPermission::NotAsked, false),
        (LogoPermission::Refused, false),
    ] {
        let logo = Logo {
            file: "mistral.svg".into(),
            permission,
            terms: None,
        };
        maker.logo = Some(logo.clone());
        let expected = if shown {
            Mark::Logo(&logo)
        } else {
            Mark::Letter('M')
        };
        assert_eq!(maker.mark(), expected, "{permission:?}");
    }
}

#[test]
fn only_kinds_that_can_be_used_here_are_listed() {
    // Pictures, video, voice and music wait for their engines.
    let shown = [Kind::Text, Kind::Search, Kind::Speech];
    assert_eq!(Catalogue::builtin().kinds(), shown);
    let mut files = Files::builtin();
    let engines = files.engines["engines"].as_array_mut().unwrap();
    let audio = engines.iter_mut().find(|e| e["id"] == "audio-cpp").unwrap();
    audio["ready"] = true.into();
    let with_audio = [
        Kind::Text,
        Kind::Search,
        Kind::Speech,
        Kind::Voice,
        Kind::Music,
    ];
    assert_eq!(files.load().unwrap().kinds(), with_audio);
    let mut files = Files::builtin();
    files.models[2]["models"] = serde_json::json!([]);
    files.packages[4]["models"] = serde_json::json!([]);
    assert_eq!(files.load().unwrap().kinds(), [Kind::Text, Kind::Search]);
}

#[test]
fn a_limited_licence_is_listed_with_its_limit_and_never_on_a_default() {
    let set = |files: &mut Files, key: &str, value: Value| {
        let licences = files.licences["licences"].as_array_mut().unwrap();
        let licence = licences.iter_mut().find(|l| l["id"] == "openmdw-1.1");
        licence.unwrap()[key] = value;
    };
    let mut files = Files::builtin();
    set(&mut files, "commercial", "no".into());
    set(&mut files, "limit", "Not for commercial use.".into());
    let catalogue = files.load().unwrap();
    let limited: Vec<_> = catalogue
        .packages()
        .filter(|p| p.model.licence == "openmdw-1.1")
        .collect();
    assert!(!limited.is_empty());
    for package in limited {
        let license = &package.entry.meta.license;
        assert!(!license.commercial_use && !license.is_free());
        assert_eq!(license.limit.as_deref(), Some("Not for commercial use."));
    }

    // A free licence states no limit, and a licence must grant rights in the US.
    let mut files = Files::builtin();
    set(&mut files, "limit", "Something.".into());
    assert!(matches!(
        refused(&files),
        CatalogueError::Invalid {
            thing: "licence",
            ..
        }
    ));
    let mut files = Files::builtin();
    set(&mut files, "excluded_regions", serde_json::json!(["US"]));
    set(&mut files, "limit", "Not for use in the US.".into());
    assert!(matches!(
        refused(&files),
        CatalogueError::Invalid {
            thing: "licence",
            ..
        }
    ));

    // A region left out is a limit too, stated and passed on to apps.
    let mut files = Files::builtin();
    set(&mut files, "excluded_regions", serde_json::json!(["KR"]));
    let unstated = refused(&files);
    assert!(matches!(
        unstated,
        CatalogueError::Invalid {
            thing: "licence",
            ..
        }
    ));
    set(&mut files, "limit", "Not for use in Korea.".into());
    let catalogue = files.load().unwrap();
    let package = catalogue
        .packages()
        .find(|p| p.model.licence == "openmdw-1.1")
        .unwrap();
    let license = &package.entry.meta.license;
    assert!(license.commercial_use && !license.is_free());
    assert_eq!(license.excluded_regions, ["KR"]);

    // A default's licence is free: the person must choose a limited model.
    let mut files = Files::builtin();
    files.licences["licences"][0]["commercial"] = "limits".into();
    files.licences["licences"][0]["limit"] = "Free under $1M a year.".into();
    assert!(matches!(
        refused(&files),
        CatalogueError::Manifest(ManifestError::DefaultHasLimit(_))
    ));
}
