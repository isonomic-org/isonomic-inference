// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The rate book: measurements replace table figures and outlive the
//! program, on the machine and the server build they were made with.

use std::time::Duration;

use isonomic_inference_core::{ReplyTimings, WeightsId};
use isonomic_probe::{AcceleratorApi, ProbeRecord};
use isonomic_rates::{Load, RateBook, RateSource, RunsOn};

const BUILD: Option<u32> = Some(12387);

fn intel() -> ProbeRecord {
    let mut record = ProbeRecord::default();
    record.cpu.name = Some("Intel(R) Core(TM) i7-8850H CPU @ 2.60GHz".to_string());
    record
}

/// Qwen3.5 0.8B, which the table has for that processor.
fn load(runs_on: RunsOn) -> Load {
    let id = "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517";
    Load {
        weights: WeightsId::parse(id).unwrap(),
        runs_on,
    }
}

/// A reply that wrote `written` tokens at `rate` per second, after reading
/// `read` at 1,000 per second.
fn reply(written: u32, rate: f64, read: u32) -> ReplyTimings {
    ReplyTimings {
        cached_tokens: 0,
        prompt_tokens: read,
        prompt_time: Duration::from_millis(read.into()),
        generated_tokens: written,
        generation_time: Duration::from_secs_f64(f64::from(written) / rate),
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn a_measurement_replaces_the_table_figure() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = RateBook::open(dir.path().join("rates.json"), &intel());
    let load = load(RunsOn::Processor);
    let known = book.rate(&intel(), &load).unwrap();
    assert_eq!(known.source, RateSource::Table { at_least: true });
    assert_eq!(known.rate.generation, 16.0);
    // The table has nothing for another machine or another placement.
    assert_eq!(book.rate(&ProbeRecord::default(), &load), None);
    let on_gpu = Load {
        runs_on: RunsOn::Accelerator(AcceleratorApi::Metal),
        ..load.clone()
    };
    assert_eq!(book.rate(&intel(), &on_gpu), None);

    assert!(book.needs_calibration(&load, BUILD));
    // A calibration may be short: its writer knows what it measured.
    assert!(book.calibrated(&load, BUILD, &reply(12, 20.0, 9)));
    assert!(!book.needs_calibration(&load, BUILD));
    let known = book.rate(&intel(), &load).unwrap();
    assert_eq!(known.source, RateSource::Measured);
    assert!(close(known.rate.generation, 20.0));
    assert_eq!(known.rate.prompt, None);
    // One that measured nothing changes nothing.
    assert!(!book.calibrated(&load, BUILD, &ReplyTimings::default()));
}

#[test]
fn real_replies_refine_the_figure_and_short_ones_say_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = RateBook::open(dir.path().join("rates.json"), &intel());
    let load = load(RunsOn::Processor);
    assert!(!book.observe(&load, BUILD, &reply(31, 5.0, 255)));
    // A long prompt alone gives no writing speed to file it under.
    assert!(!book.observe(&load, BUILD, &reply(1, 5.0, 4000)));
    assert!(book.observe(&load, BUILD, &reply(100, 20.0, 300)));
    let rate = book.rate(&intel(), &load).unwrap().rate;
    assert!(close(rate.generation, 20.0) && close(rate.prompt.unwrap(), 1000.0));
    // A slow reply moves it a quarter of the way.
    assert!(book.observe(&load, BUILD, &reply(100, 12.0, 10)));
    let rate = book.rate(&intel(), &load).unwrap().rate;
    assert!(close(rate.generation, 18.0) && close(rate.prompt.unwrap(), 1000.0));
    // Now a long prompt with a short answer refines the reading speed only.
    assert!(book.observe(&load, BUILD, &reply(1, 5.0, 4000)));
    assert!(close(
        book.rate(&intel(), &load).unwrap().rate.generation,
        18.0
    ));
}

#[test]
fn another_server_build_is_measured_afresh() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = RateBook::open(dir.path().join("rates.json"), &intel());
    let load = load(RunsOn::Processor);
    book.observe(&load, BUILD, &reply(100, 20.0, 300));
    assert!(book.needs_calibration(&load, Some(13000)));
    // Until then the old build's figure is the best there is.
    assert!(close(
        book.rate(&intel(), &load).unwrap().rate.generation,
        20.0
    ));
    book.calibrated(&load, Some(13000), &reply(50, 40.0, 9));
    let rate = book.rate(&intel(), &load).unwrap().rate;
    assert!(close(rate.generation, 40.0));
    assert_eq!(rate.prompt, None);
}

#[test]
fn the_book_outlives_the_program_but_not_the_machine() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/rates.json");
    let on_cpu = load(RunsOn::Processor);
    let split = load(RunsOn::Both(AcceleratorApi::Cuda));
    let mut book = RateBook::open(&path, &intel());
    book.calibrated(&on_cpu, BUILD, &reply(50, 20.0, 9));
    book.calibrated(&split, None, &reply(50, 30.0, 9));
    book.save().unwrap();
    book.save().unwrap();
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );

    let again = RateBook::open(&path, &intel());
    for (load, rate) in [(&on_cpu, 20.0), (&split, 30.0)] {
        let known = again.rate(&intel(), load).unwrap();
        assert_eq!(known.source, RateSource::Measured);
        assert!(close(known.rate.generation, rate));
    }
    assert!(!again.needs_calibration(&on_cpu, BUILD));

    let mut other = intel();
    other.cpu.name = Some("Another processor".to_string());
    assert!(RateBook::open(&path, &other).needs_calibration(&on_cpu, BUILD));

    // A damaged file, or a figure that is no rate, is measured again.
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("20.0", "-1.0")).unwrap();
    assert!(RateBook::open(&path, &intel()).needs_calibration(&on_cpu, BUILD));
    std::fs::write(&path, "{").unwrap();
    assert!(RateBook::open(&path, &intel()).needs_calibration(&split, None));
}
