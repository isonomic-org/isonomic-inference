// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Model references and metadata.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::chat::ModelInfo;

/// Stable identifier of a model, for example `phi-3-mini-4k-instruct-q4`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelRef(String);

impl ModelRef {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a model can be asked to do. One running model server serves exactly
/// one of chat, embeddings and rerank (see docs/spec.md, "One server, one
/// job"); the speech worker serves the speech ones; the picture engine the
/// picture and video ones; the audio engine voice, music and sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Chat,
    Embeddings,
    /// Scores passages against a query, for re-ordering search results.
    Rerank,
    /// Turns speech into text. Run by the speech worker, not the model
    /// server.
    Transcription,
    /// Tells speech from silence, for the speech worker.
    SpeechDetection,
    /// Draws a picture from a prompt.
    TextToImage,
    /// Changes a picture as a prompt says.
    ImageEdit,
    /// Makes a short clip from a prompt.
    TextToVideo,
    /// Makes a short clip that starts from a picture.
    ImageToVideo,
    /// Reads text aloud.
    TextToSpeech,
    /// Makes a song from a description and, if given, lyrics.
    TextToMusic,
    /// Makes a sound from a description.
    SoundEffects,
}

impl Capability {
    /// Every capability, in the order they are listed.
    pub const ALL: [Capability; 12] = [
        Capability::Chat,
        Capability::Embeddings,
        Capability::Rerank,
        Capability::Transcription,
        Capability::SpeechDetection,
        Capability::TextToImage,
        Capability::ImageEdit,
        Capability::TextToVideo,
        Capability::ImageToVideo,
        Capability::TextToSpeech,
        Capability::TextToMusic,
        Capability::SoundEffects,
    ];

    /// Stable string form, as used in [`ModelInfo::capabilities`].
    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::Chat => "chat",
            Capability::Embeddings => "embeddings",
            Capability::Rerank => "rerank",
            Capability::Transcription => "transcription",
            Capability::SpeechDetection => "speech_detection",
            Capability::TextToImage => "text_to_image",
            Capability::ImageEdit => "image_edit",
            Capability::TextToVideo => "text_to_video",
            Capability::ImageToVideo => "image_to_video",
            Capability::TextToSpeech => "text_to_speech",
            Capability::TextToMusic => "text_to_music",
            Capability::SoundEffects => "sound_effects",
        }
    }
}

/// The kind of text an embedding model is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmbedKind {
    /// A search: what a person asks.
    Query,
    /// What is searched: a note, a file, a passage.
    Document,
}

/// Text an embedding model expects before each kind of input. A model
/// trained with such prefixes finds less without them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EmbedPrefixes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

impl EmbedPrefixes {
    pub fn is_empty(&self) -> bool {
        self.query.is_none() && self.document.is_none()
    }

    /// The prefix for `kind`; empty when the model needs none.
    pub fn for_kind(&self, kind: EmbedKind) -> &str {
        match kind {
            EmbedKind::Query => self.query.as_deref(),
            EmbedKind::Document => self.document.as_deref(),
        }
        .unwrap_or("")
    }
}

/// The license a model is distributed under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct License {
    /// SPDX identifier where one exists, otherwise the license's own name.
    pub name: String,
    /// Whether the license allows commercial use at all, perhaps within
    /// the limit below.
    pub commercial_use: bool,
    /// Where the license text can be read.
    pub url: String,
    /// What the license forbids or asks of the person, in one plain
    /// sentence ("Not for commercial use"), when it is not free for any
    /// use. Show it before the download starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    /// Where the license grants no rights, as ISO 3166 country codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_regions: Vec<String>,
}

impl License {
    /// Whether the license is free for any use, so a person need not be
    /// told anything before the download.
    pub fn is_free(&self) -> bool {
        self.commercial_use && self.limit.is_none() && self.excluded_regions.is_empty()
    }
}

/// What is known about a model before it is loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelMetadata {
    pub id: ModelRef,
    /// Name shown to a person.
    pub name: String,
    /// Size of the model file on disk.
    pub size_bytes: u64,
    pub context_length: Option<u32>,
    pub capabilities: Vec<Capability>,
    pub license: License,
}

impl ModelMetadata {
    pub fn supports(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// The provider-facing listing entry for this model.
    pub fn to_info(&self) -> ModelInfo {
        ModelInfo {
            id: self.id.as_str().to_string(),
            context_length: self.context_length,
            capabilities: self
                .capabilities
                .iter()
                .map(|c| c.as_str().to_string())
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ModelMetadata {
        ModelMetadata {
            id: ModelRef::new("tiny-chat"),
            name: "Tiny Chat".to_string(),
            size_bytes: 1024,
            context_length: Some(4096),
            capabilities: vec![Capability::Chat],
            license: License {
                name: "MIT".to_string(),
                commercial_use: true,
                url: "https://example.invalid/license".to_string(),
                limit: None,
                excluded_regions: Vec::new(),
            },
        }
    }

    #[test]
    fn metadata_round_trips_through_json() {
        let meta = sample();
        let json = serde_json::to_string(&meta).unwrap();
        assert!(json.contains("\"id\":\"tiny-chat\""));
        assert!(json.contains("\"capabilities\":[\"chat\"]"));
        let back: ModelMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(back, meta);
    }

    #[test]
    fn capabilities_answer_supports_and_map_to_the_listing() {
        let meta = sample();
        assert!(meta.supports(Capability::Chat));
        assert!(!meta.supports(Capability::Embeddings));
        let info = meta.to_info();
        assert_eq!(info.id, "tiny-chat");
        assert_eq!(info.context_length, Some(4096));
        assert_eq!(info.capabilities, vec!["chat".to_string()]);
        assert_eq!(Capability::Embeddings.as_str(), "embeddings");
        assert_eq!(Capability::Rerank.as_str(), "rerank");
        let parsed: Capability = serde_json::from_str("\"rerank\"").unwrap();
        assert_eq!(parsed, Capability::Rerank);
        assert_eq!(meta.id.to_string(), "tiny-chat");
    }
}
