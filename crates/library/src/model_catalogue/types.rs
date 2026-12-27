// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The things the catalogue joins: makers, families, licences, engines and
//! model records, and the words for kinds, jobs and abilities.

use isonomic_inference_core::Capability;
use serde::{Deserialize, Serialize};

use crate::describe::ModelFormat;

/// Who trained a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Maker {
    pub id: String,
    pub name: String,
    /// One or two letters drawn on the maker's monogram when it has no
    /// logo to show, set by hand so no two makers share them. The built-in
    /// catalogue requires it; a record sent by an engine from before marks
    /// reads as empty, and then shows its name's first letter.
    #[serde(default)]
    pub mark: String,
    /// The maker this one belongs to (Qwen belongs to Alibaba).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hugging_face: Option<String>,
    /// The maker's logo, with what we know of our right to show it. Left
    /// out when there is none; an app then draws the monogram.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
}

impl Maker {
    /// What an app shows for this maker: its logo where a public build may
    /// show it and this build has the file, and otherwise its monogram.
    pub fn mark(&self) -> Mark<'_> {
        match &self.logo {
            Some(logo) if logo.permission.may_show_publicly() && logo.is_here() => Mark::Logo(logo),
            _ if self.mark.is_empty() => {
                let first = self.name.char_indices().find(|(_, c)| c.is_alphanumeric());
                Mark::Monogram(first.map_or("?", |(at, c)| &self.name[at..at + c.len_utf8()]))
            }
            _ => Mark::Monogram(&self.mark),
        }
    }
}

/// What stands for a maker beside its models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark<'a> {
    Logo(&'a Logo),
    /// The maker's one or two letters, drawn by the UI Kit's `MakerMark`.
    Monogram(&'a str),
}

/// A maker's mark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Logo {
    /// The file's name in `catalogue/logos/`; read it with `logo_bytes`.
    pub file: String,
    pub permission: LogoPermission,
    /// Who gave or cleared the permission, and when, for `granted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_by: Option<String>,
    /// Where the drawing came from.
    #[serde(default)]
    pub source: String,
    /// What goes behind the logo on its square.
    #[serde(default)]
    pub tile: Tile,
    /// The maker's page that says how the mark may be used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<String>,
}

impl Logo {
    /// Whether this build has the file, in a format an app can draw.
    pub fn is_here(&self) -> bool {
        self.media_type().is_some() && super::logo_bytes(&self.file).is_some()
    }

    /// The file's media type, from its ending.
    pub fn media_type(&self) -> Option<&'static str> {
        let (_, ending) = self.file.rsplit_once('.')?;
        match ending {
            "svg" => Some("image/svg+xml"),
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            _ => None,
        }
    }
}

/// What goes behind a logo on its square.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tile {
    /// The kit's neutral square; a black logo turns light in dark mode.
    #[default]
    Auto,
    Light,
    Dark,
    /// The file fills the square, with no padding.
    Full,
}

/// What we know of our right to show a maker's mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogoPermission {
    /// We hold leave to show it: from the maker, or cleared by our legal
    /// department. `granted_by` says which, and when.
    Granted,
    /// The maker's published terms allow it.
    OpenTerms,
    NotAsked,
    Refused,
}

impl LogoPermission {
    /// Whether a public build may show the mark.
    pub fn may_show_publicly(self) -> bool {
        matches!(self, Self::Granted | Self::OpenTerms)
    }
}

/// A name shared by a maker's sizes and releases (Qwen3.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Family {
    pub id: String,
    pub name: String,
    pub maker: String,
}

/// What a licence lets anyone do with a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Licence {
    pub id: String,
    /// SPDX identifier where one exists. Equal to the manifest entry's
    /// `license.name`.
    pub name: String,
    /// Where the licence text can be read.
    pub url: String,
    pub commercial: Commercial,
    /// What one must do in return, in plain words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conditions: Option<String>,
    /// What the licence forbids or asks of the person, in one plain
    /// sentence, when it is not free for any use anywhere (`commercial` is
    /// not `yes`, or some regions are excluded). Apps show it before the
    /// download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    /// Where the licence grants no rights, as ISO 3166 country codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_regions: Vec<String>,
}

/// The one country whose people every listed model must be free to use.
const HOME_REGION: &str = "US";

impl Licence {
    /// Whether the licence is free for any use, anywhere.
    pub fn is_free(&self) -> bool {
        self.commercial == Commercial::Yes && self.excluded_regions.is_empty()
    }

    /// Why a model under this licence cannot be listed, if it cannot: a
    /// limit must be stated exactly when there is one, so none goes unsaid,
    /// and the licence must grant rights in the US.
    pub fn listing_problem(&self) -> Option<&'static str> {
        let stated = self.limit.as_deref().is_some_and(|l| !l.trim().is_empty());
        if self.is_free() && self.limit.is_some() {
            return Some("a licence free for any use states no limit");
        }
        if !self.is_free() && !stated {
            return Some("a licence with limits must state them in limit");
        }
        if self.excluded_regions.iter().any(|r| r == HOME_REGION) {
            return Some("grants no rights in the US");
        }
        None
    }
}

/// Whether a licence allows commercial use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Commercial {
    Yes,
    /// Allowed within limits the licence sets.
    Limits,
    No,
}

/// A program that runs packages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    /// Every job it can do.
    pub jobs: Vec<Capability>,
    /// The file formats it reads.
    pub formats: Vec<ModelFormat>,
    /// True once this repository runs the engine: its models can be used.
    /// Until then they are listed for planning only, and their kind is not
    /// shown ([`super::Catalogue::kinds`]). Left out, it is not.
    #[serde(default)]
    pub ready: bool,
}

/// What a model is known for besides its jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ability {
    Tools,
    /// Reads pictures. Left off every record until reading pictures works
    /// (it needs a second file, the projector).
    Vision,
    Reasoning,
    Code,
    /// Says when each word was spoken.
    WordTimes,
}

impl Ability {
    /// The word a manifest entry's `tags` use for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::Vision => "vision",
            Self::Reasoning => "reasoning",
            Self::Code => "code",
            Self::WordTimes => "word-times",
        }
    }
}

/// What a person looks for. Follows from a model's jobs. A kind is added
/// only once an engine here can run it, so a kind that nothing runs yet
/// (vision tools, 3D, biology) never reaches an app; and an app shows a
/// kind only once its engine is ready ([`super::Catalogue::kinds`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Search,
    Speech,
    Image,
    Video,
    Voice,
    Music,
}

impl Kind {
    /// Every kind, in the order an app lists them.
    pub const ALL: [Kind; 7] = [
        Kind::Text,
        Kind::Search,
        Kind::Speech,
        Kind::Image,
        Kind::Video,
        Kind::Voice,
        Kind::Music,
    ];
}

/// What goes into a model or comes out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Medium {
    Text,
    Image,
    Audio,
    Video,
    /// Embedding vectors.
    Vectors,
    /// A score for each passage.
    Scores,
    /// Where speech starts and stops.
    Segments,
}

/// Where a job belongs, what it takes and gives, and Hugging Face's name
/// for it: one table, so a new job is described in one place.
struct JobFacts {
    kind: Kind,
    accepts: Medium,
    makes: Medium,
    hugging_face: &'static str,
}

fn facts(job: Capability) -> JobFacts {
    use Medium::{Audio, Image, Scores, Segments, Text, Vectors, Video};
    let (kind, accepts, makes, hugging_face) = match job {
        Capability::Chat => (Kind::Text, Text, Text, "text-generation"),
        Capability::Embeddings => (Kind::Search, Text, Vectors, "feature-extraction"),
        Capability::Rerank => (Kind::Search, Text, Scores, "text-ranking"),
        Capability::Transcription => (Kind::Speech, Audio, Text, "automatic-speech-recognition"),
        Capability::SpeechDetection => (Kind::Speech, Audio, Segments, "voice-activity-detection"),
        Capability::TextToImage => (Kind::Image, Text, Image, "text-to-image"),
        Capability::ImageEdit => (Kind::Image, Image, Image, "image-to-image"),
        Capability::TextToVideo => (Kind::Video, Text, Video, "text-to-video"),
        Capability::ImageToVideo => (Kind::Video, Image, Video, "image-to-video"),
        Capability::TextToSpeech => (Kind::Voice, Text, Audio, "text-to-speech"),
        Capability::TextToMusic => (Kind::Music, Text, Audio, "text-to-audio"),
        Capability::SoundEffects => (Kind::Music, Text, Audio, "text-to-audio"),
    };
    JobFacts {
        kind,
        accepts,
        makes,
        hugging_face,
    }
}

/// The kind a job belongs to.
pub fn kind_of(job: Capability) -> Kind {
    facts(job).kind
}

/// What a job takes and what it gives.
pub fn job_media(job: Capability) -> (Medium, Medium) {
    let facts = facts(job);
    (facts.accepts, facts.makes)
}

/// Hugging Face's name for the task, for searching there.
pub fn hugging_face_task(job: Capability) -> &'static str {
    facts(job).hugging_face
}

/// Typed addresses about a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Links {
    /// The maker's own page for the weights.
    pub model_card: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    /// The maker's own paper, as the model card asks to cite it; never a
    /// method the model builds on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement: Option<String>,
}

impl Links {
    pub(super) fn all(&self) -> impl Iterator<Item = &str> {
        [
            Some(&self.model_card),
            self.website.as_ref(),
            self.github.as_ref(),
            self.paper.as_ref(),
            self.announcement.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
    }
}

/// One trained model. Every fact about it lives here, once; its packages
/// are the manifest entries whose `family` is this record's `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRecord {
    /// The manifest entries' `family` (`qwen3.5-4b`).
    pub id: String,
    pub name: String,
    pub family: String,
    pub maker: String,
    /// One line, ours, at most [`super::MAX_ABOUT_CHARS`].
    pub about: String,
    pub jobs: Vec<Capability>,
    pub engine: String,
    pub licence: String,
    pub links: Links,
    /// The day the maker published the weights, `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    /// How many weights it has, all experts counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<u64>,
    /// ISO 639-1 codes the model card names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub abilities: Vec<Ability>,
    /// The record this release follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

impl ModelRecord {
    /// What a person looks for this model under: the kind of its first job.
    pub fn kind(&self) -> Kind {
        kind_of(self.jobs[0])
    }

    /// What it takes, in the order of its jobs, each once.
    pub fn accepts(&self) -> Vec<Medium> {
        dedup(self.jobs.iter().map(|j| job_media(*j).0))
    }

    /// What it gives, in the order of its jobs, each once.
    pub fn makes(&self) -> Vec<Medium> {
        dedup(self.jobs.iter().map(|j| job_media(*j).1))
    }
}

fn dedup(media: impl Iterator<Item = Medium>) -> Vec<Medium> {
    let mut out = Vec::new();
    for m in media {
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}
