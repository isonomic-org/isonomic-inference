// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The smoke test's other steps: what the probe sees, the memory estimate
//! for the chat model, a second turn that must reuse the first, one tool
//! call round trip, and one rerank.

mod evidence;

pub(crate) use evidence::require_answer;
use std::path::Path;
use std::time::Instant;

use futures_util::StreamExt;
use isonomic_estimate::{plan, read_model, Budget, Offload};
use isonomic_inference_core::{
    ChatMessage, ChatRequest, ChatTool, ReasoningChoice, ToolCallAssembler,
};
use isonomic_llama::{LaunchTuning, LlamaSupervisor};
use isonomic_probe::{ProbeRecord, ProbeSource, SystemSource};
use isonomic_provider::{InferenceProvider, LocalLlama};

use crate::smoke::row;

/// The machine as the probe sees it, and the tuning launches get from it.
pub(crate) fn machine(out: &mut String) -> (ProbeRecord, LaunchTuning) {
    let source = SystemSource::new();
    let record = source.record();
    let gb = |b: Option<u64>| {
        b.map_or("unknown".to_string(), |b| {
            format!("{:.1} GB", b as f64 / 1e9)
        })
    };
    let form = record.form.map_or("unknown".into(), |f| format!("{f:?}"));
    let model = record.hardware_model.as_deref().unwrap_or("unnamed");
    row(out, "computer", &format!("{form}, {model}"));
    let live = source.sample();
    row(
        out,
        "live",
        &format!(
            "{} available, power {:?}, thermal {:?}",
            gb(live.memory_available_bytes),
            live.power,
            live.thermal
        ),
    );
    let cpu = &record.cpu;
    let cores = |n: Option<u32>| n.map_or("?".to_string(), |n| n.to_string());
    row(
        out,
        "processor",
        &format!(
            "{} ({} threads, {} cores, {} performance)",
            cpu.name.as_deref().unwrap_or("unnamed"),
            cores(cpu.logical_cores),
            cores(cpu.physical_cores),
            cores(cpu.performance_cores),
        ),
    );
    row(out, "memory", &gb(record.memory_total_bytes));
    let accelerator = match record.accelerator() {
        Some(a) => format!("{:?} {}", a.api, a.name.as_deref().unwrap_or("")),
        None => "none".to_string(),
    };
    row(out, "accelerator", accelerator.trim());
    let tuning = LaunchTuning::from_probe(&record);
    row(out, "tuning", &format!("{:?}", tuning.gpu_layers));
    (record, tuning)
}

/// The estimate for a launch of `model` with `context` tokens in one slot,
/// fitted to this machine.
pub(crate) fn estimate(out: &mut String, record: &ProbeRecord, model: &Path, context: u32) {
    let shape = match read_model(&[model.to_path_buf()]) {
        Ok(shape) => shape,
        Err(err) => {
            row(out, "estimate", &format!("(unreadable: {err})"));
            return;
        }
    };
    let budget = Budget::from_probe(record, &SystemSource::new().sample());
    let fitted = plan(&shape, context, 1, budget);
    let e = fitted.estimate;
    let gb = |b: u64| b as f64 / 1e9;
    row(
        out,
        "estimate",
        &format!(
            "{:.2} GB: weights {:.2}, cache {:.2}, scratch {:.2} ({} layers, {context} tokens)",
            gb(e.total_bytes()),
            gb(e.weights_bytes),
            gb(e.cache_bytes),
            gb(e.compute_bytes),
            shape.layers(),
        ),
    );
    let layers = match fitted.offload {
        Offload::None => "none on the accelerator".to_string(),
        Offload::Layers(n) => format!("{n} layers on the accelerator"),
        Offload::All => "all on the accelerator".to_string(),
    };
    let fits = match fitted.fits {
        Some(true) => "fits",
        Some(false) => "does NOT fit",
        None => "fit unknown",
    };
    row(out, "plan", &format!("{layers}; {fits}"));
}

/// Two turns of one conversation: the second must reuse what the server
/// already read of the first, not read it all again.
pub(crate) async fn second_turn(
    supervisor: &LlamaSupervisor,
    provider: &LocalLlama,
    out: &mut String,
) -> Result<(), String> {
    let notes = "The lighthouse keeper wrote down the wind, the tide and the ships. ".repeat(30);
    let mut messages = vec![ChatMessage::text(
        "user",
        format!("{notes}\nWho wrote things down? Answer in one short sentence."),
    )];
    for follow_up in [Some("What did they write down?"), None] {
        let request = ChatRequest {
            messages: messages.clone(),
            temperature: Some(0.0),
            max_tokens: Some(48),
            reasoning: Some(ReasoningChoice::Off),
            ..ChatRequest::default()
        };
        if follow_up.is_none() {
            evidence::begin_follow_up(|empty| supervisor.record_reply(empty));
        }
        let mut stream = provider.chat(request).await.map_err(|e| e.to_string())?;
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            text.push_str(&item.map_err(|e| e.to_string())?.delta);
        }
        if let Some(question) = follow_up {
            require_answer(&text, "first turn")?;
            messages.push(ChatMessage::text("assistant", text));
            messages.push(ChatMessage::text("user", question));
        } else {
            require_answer(&text, "second turn")?;
        }
    }
    let reply = evidence::follow_up_timings(supervisor.metrics().last_reply)?;
    row(
        out,
        "prompt",
        &format!(
            "{} tokens reused, {} read",
            reply.cached_tokens, reply.prompt_tokens
        ),
    );
    let rate = |r: Option<f64>| r.map_or("n/a".to_string(), |r| format!("{r:.1}"));
    row(
        out,
        "tokens per second",
        &format!(
            "{} reading, {} writing",
            rate(reply.prompt_rate()),
            rate(reply.generation_rate())
        ),
    );
    // The first turn's prompt is hundreds of tokens; the second adds its
    // answer and one question.
    if reply.reused_share().unwrap_or(0.0) < 0.5 {
        return Err("the second turn read most of the first one again".to_string());
    }
    row(out, "result", "ok");
    Ok(())
}

fn weather_tool() -> ChatTool {
    ChatTool {
        name: "get_weather".to_string(),
        description: "The current weather in a city.".to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": { "city": { "type": "string", "description": "The city's name" } },
            "required": ["city"],
        }),
    }
}

/// One tool call round trip: the model calls the tool, the result goes
/// back, and the model answers with text.
pub(crate) async fn tool_call(provider: &LocalLlama, out: &mut String) -> Result<(), String> {
    let mut messages = vec![ChatMessage::text(
        "user",
        "What is the weather in Paris right now? Use the get_weather tool.",
    )];
    let request = |messages: Vec<ChatMessage>| ChatRequest {
        messages,
        temperature: Some(0.0),
        max_tokens: Some(512),
        reasoning: Some(ReasoningChoice::Off),
        tools: vec![weather_tool()],
        ..ChatRequest::default()
    };
    let asked = Instant::now();
    let mut stream = provider
        .chat(request(messages.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let mut calls = ToolCallAssembler::default();
    let mut finish = None;
    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|e| e.to_string())?;
        calls.push(&chunk.tool_calls)?;
        finish = chunk.finish_reason.or(finish);
    }
    let calls = calls.finish()?;
    row(
        out,
        "finish reason",
        &format!(
            "{} after {:.2} s",
            finish.as_deref().unwrap_or("(none)"),
            asked.elapsed().as_secs_f64()
        ),
    );
    let Some(call) = calls.first() else {
        return Err("the model made no tool call".to_string());
    };
    row(out, "call", &format!("{}({})", call.name, call.arguments));
    if call.name != "get_weather" {
        return Err(format!("the model called {:?}", call.name));
    }
    let arguments: serde_json::Value = serde_json::from_str(&call.arguments)
        .map_err(|e| format!("the call's arguments are not JSON: {e}"))?;
    if !arguments["city"].is_string() {
        return Err("the call names no city".to_string());
    }
    messages.push(ChatMessage::assistant_tool_calls("", calls.clone()));
    messages.push(ChatMessage::tool_result(
        call.id.clone(),
        r#"{"city":"Paris","sky":"sunny","celsius":21}"#,
    ));
    let mut stream = provider
        .chat(request(messages))
        .await
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    while let Some(item) = stream.next().await {
        text.push_str(&item.map_err(|e| e.to_string())?.delta);
    }
    let shown: String = text.trim().chars().take(120).collect();
    row(out, "answer", &format!("{shown:?}"));
    if !text.contains("21") {
        return Err("the answer does not use the tool's result".to_string());
    }
    row(out, "result", "ok");
    Ok(())
}

/// One rerank: the passage that answers the query scores best.
pub(crate) async fn rerank(
    supervisor: &LlamaSupervisor,
    provider: &LocalLlama,
    out: &mut String,
) -> Result<(), String> {
    let started = Instant::now();
    supervisor
        .ensure_running()
        .await
        .map_err(|e| e.to_string())?;
    row(
        out,
        "load time",
        &format!("{:.2} s", started.elapsed().as_secs_f64()),
    );
    let documents = [
        "Paris is the capital of France.",
        "The giant panda is a bear native to China, where it eats bamboo.",
        "A cup of tea is made with hot water.",
    ]
    .map(String::from);
    let scores = provider
        .rerank("What do pandas eat?", &documents)
        .await
        .map_err(|e| e.to_string())?;
    row(out, "scores", &format!("{scores:.2?}"));
    let best = scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i);
    if best != Some(1) {
        return Err("the passage that answers the query did not score best".to_string());
    }
    row(out, "result", "ok");
    Ok(())
}
