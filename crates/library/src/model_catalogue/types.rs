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
    /// The maker this one belongs to (Qwen belongs to Alibaba).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hugging_face: Option<String>,
    /// The maker's mark, with what we know of our right to show it. Left
    /// out until a file is chosen; an app then draws the name's first letter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
}

impl Maker {
    /// What an app shows for this maker: its logo where a public build may
    /// show it, and otherwise the first letter of its name.
    pub fn mark(&self) -> Mark<'_> {
        match &self.logo {
            Some(logo) if logo.permission.may_show_publicly() => Mark::Logo(logo),
            _ => Mark::Letter(
                self.name
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map_or('?', |c| c.to_uppercase().next().unwrap_or(c)),
            ),
        }
    }
}

/// What stands for a maker beside its models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark<'a> {
    Logo(&'a Logo),
    /// Drawn on a chip until the maker agrees to its logo being shown.
    Letter(char),
}

/// A maker's mark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Logo {
    pub file: String,
    pub permission: LogoPermission,
    /// The maker's page that says how the mark may be used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<String>,
}

/// What a maker has said about showing its mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogoPermission {
    /// The maker said yes, to us.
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
    /// Where the licence grants no rights, as ISO 3166 country codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_regions: Vec<String>,
}

impl Licence {
    /// Whether our picked list may carry a model under this licence: only
    /// when commercial use is allowed without limits. A model whose licence
    /// sets limits is left to a Hugging Face search, which shows the limit
    /// before the download.
    pub fn allows_picking(&self) -> bool {
        self.commercial == Commercial::Yes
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
/// (vision tools, 3D, biology) never reaches an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Search,
    Speech,
}

impl Kind {
    /// Every kind, in the order an app lists them.
    pub const ALL: [Kind; 3] = [Kind::Text, Kind::Search, Kind::Speech];
}

/// What goes into a model or comes out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Medium {
    Text,
    Image,
    Audio,
    /// Embedding vectors.
    Vectors,
    /// A score for each passage.
    Scores,
    /// Where speech starts and stops.
    Segments,
}

/// The kind a job belongs to.
pub fn kind_of(job: Capability) -> Kind {
    match job {
        Capability::Chat => Kind::Text,
        Capability::Embeddings | Capability::Rerank => Kind::Search,
        Capability::Transcription | Capability::SpeechDetection => Kind::Speech,
    }
}

/// What a job takes and what it gives.
pub fn job_media(job: Capability) -> (Medium, Medium) {
    match job {
        Capability::Chat => (Medium::Text, Medium::Text),
        Capability::Embeddings => (Medium::Text, Medium::Vectors),
        Capability::Rerank => (Medium::Text, Medium::Scores),
        Capability::Transcription => (Medium::Audio, Medium::Text),
        Capability::SpeechDetection => (Medium::Audio, Medium::Segments),
    }
}

/// Hugging Face's name for the task, for searching there.
pub fn hugging_face_task(job: Capability) -> &'static str {
    match job {
        Capability::Chat => "text-generation",
        Capability::Embeddings => "feature-extraction",
        Capability::Rerank => "text-ranking",
        Capability::Transcription => "automatic-speech-recognition",
        Capability::SpeechDetection => "voice-activity-detection",
    }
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
