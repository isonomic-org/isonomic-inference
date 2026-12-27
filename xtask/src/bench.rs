// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! `cargo xtask bench`: how fast a model reads and writes on this machine,
//! on a real model server, with the launch tuning the engine would use. With
//! `--id` it ends with a line for `crates/rates/table.json`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::{
    ChatMessage, ChatRequest, FixedGate, ModelRef, ReasoningChoice, SystemClock,
};
use isonomic_llama::{server_build, GpuLayers, LaunchTuning, LlamaConfig, LlamaSupervisor};
use isonomic_model_library::Manifest;
use isonomic_probe::{ProbeRecord, ProbeSource, SystemSource};
use isonomic_provider::{InferenceProvider, LocalLlama};
use isonomic_rates::RunsOn;

use crate::args::Args;

/// Tokens each round writes at most.
const WRITTEN: u32 = 128;

struct Options {
    server: PathBuf,
    model: PathBuf,
    id: Option<ModelRef>,
    rounds: u64,
    tuning: LaunchTuning,
    runs_on: RunsOn,
}

pub fn run(argv: &[String]) -> Result<(), String> {
    let args = Args::parse(argv, &["server", "model", "id", "rounds", "on"])?;
    let record = SystemSource::new().record();
    let mut tuning = LaunchTuning::from_probe(&record);
    match args.get("on") {
        None => {}
        Some("processor") => tuning.gpu_layers = Some(GpuLayers::Count(0)),
        Some(other) => return Err(format!("--on takes \"processor\", got {other:?}")),
    }
    let runs_on = match (tuning.gpu_layers, record.accelerator()) {
        (Some(GpuLayers::All), Some(a)) => RunsOn::Accelerator(a.api),
        _ => RunsOn::Processor,
    };
    let options = Options {
        server: args.require("server")?.into(),
        model: args.require("model")?.into(),
        id: args.get("id").map(ModelRef::new),
        rounds: args.positive("rounds", 3, 100)?,
        tuning,
        runs_on,
    };
    let weights = match &options.id {
        None => None,
        Some(id) => Some(catalogue_weights(id, &options)?),
    };
    crate::block_on(bench(&options, &record, weights))
}

/// The weights id of catalogue entry `id`, after a check that the file
/// given has its size.
fn catalogue_weights(id: &ModelRef, options: &Options) -> Result<String, String> {
    let manifest = Manifest::builtin();
    let entry = manifest
        .get(id)
        .ok_or_else(|| format!("no model named {id}; run `cargo xtask models`"))?;
    let size = std::fs::metadata(&options.model)
        .map_err(|e| format!("{}: {e}", options.model.display()))?
        .len();
    // The file given is the one the engine loads first.
    let first = entry.spec().size_bytes;
    if size != first {
        return Err(format!(
            "{} is not {id}: it has {size} bytes, not {first}",
            options.model.display(),
        ));
    }
    Ok(entry.weights_hash())
}

async fn bench(
    options: &Options,
    record: &ProbeRecord,
    weights: Option<String>,
) -> Result<(), String> {
    let mut config = LlamaConfig::new(options.server.clone(), options.model.clone());
    config.tuning = options.tuning;
    config.idle_unload = None;
    config.start_timeout = Duration::from_secs(600);
    let build = server_build(&config, &SystemClock)
        .await
        .map_err(|e| e.to_string())?;
    let supervisor = Arc::new(LlamaSupervisor::new(
        config,
        Arc::new(FixedGate::unlimited()),
    ));
    let provider = LocalLlama::new(Arc::clone(&supervisor), "bench");
    let outcome = measure(options, &supervisor, &provider).await;
    let logs = supervisor.last_logs();
    supervisor.stop().await;
    let (prompt, generation) = outcome.map_err(|e| format!("{e}\n{}", logs.join("\n")))?;

    let cpu = record.cpu.name.as_deref().unwrap_or("unnamed");
    let accelerator = record.accelerator().and_then(|a| a.name.as_deref());
    crate::say!("processor     {cpu}");
    crate::say!("accelerator   {}", accelerator.unwrap_or("none"));
    crate::say!("runs on       {:?}", options.runs_on);
    crate::say!("server build  {build}");
    crate::say!("reading       {prompt:.1} tokens per second");
    crate::say!("writing       {generation:.1} tokens per second");
    if let (Some(id), Some(weights)) = (&options.id, weights) {
        let mut line = serde_json::json!({
            "runs_on": options.runs_on,
            "model": id.as_str(),
            "weights": weights,
            "prompt": tenths(prompt),
            "generation": tenths(generation),
            "server_build": build,
            "measured": "YYYY-MM-DD",
        });
        match options.runs_on {
            RunsOn::Processor => line["processor"] = cpu.into(),
            _ => line["accelerator"] = accelerator.unwrap_or("unnamed").into(),
        }
        crate::say!("\nfor crates/rates/table.json, with the date filled in, and");
        crate::say!("\"at_least\": true if the machine was busy:\n{line}");
    }
    Ok(())
}

fn tenths(rate: f64) -> f64 {
    (rate * 10.0).round() / 10.0
}

/// The middle reading and writing speed of the rounds, after a first one
/// that only warms the server up; then one calibration, to compare.
async fn measure(
    options: &Options,
    supervisor: &LlamaSupervisor,
    provider: &LocalLlama,
) -> Result<(f64, f64), String> {
    let (mut reading, mut writing) = (Vec::new(), Vec::new());
    for round in 0..=options.rounds {
        // Each round starts differently, so none reuses another's prompt.
        let text = format!("{round}. The keeper wrote down the wind and the tide. ").repeat(45);
        let request = ChatRequest {
            messages: vec![ChatMessage::text(
                "user",
                format!("{text}\nTell a long story about the keeper."),
            )],
            temperature: Some(0.0),
            max_tokens: Some(WRITTEN),
            reasoning: Some(ReasoningChoice::Off),
            ..ChatRequest::default()
        };
        let mut stream = provider.chat(request).await.map_err(|e| e.to_string())?;
        while let Some(item) = stream.next().await {
            item.map_err(|e| e.to_string())?;
        }
        drop(stream);
        let reply = supervisor.metrics().last_reply;
        let rates = reply.and_then(|r| Some((r.prompt_rate()?, r.generation_rate()?)));
        let (read, write) = rates.ok_or("the server reported no timings")?;
        crate::note!("round {round}: reading {read:.1}, writing {write:.1}");
        if round > 0 {
            reading.push(read);
            writing.push(write);
        }
    }
    let calibration = provider.calibrate().await.map_err(|e| e.to_string())?;
    match calibration.and_then(|c| c.generation_rate()) {
        Some(rate) => crate::note!("calibration: writing {rate:.1}"),
        None => crate::note!("calibration: no figure"),
    }
    Ok((middle(reading), middle(writing)))
}

fn middle(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}
