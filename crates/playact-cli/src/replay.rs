//! Trace comparison (`playact replay`).

use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use playact::{TraceDiff, TraceRecorder};
use serde::Serialize;

use crate::lint::display_path;
use crate::Outcome;

pub(crate) const REPLAY_USAGE: &str = "\
usage: playact replay [--json] EXPECTED ACTUAL

Compares two trace recordings produced by TraceRecorder::to_json (requires the
trace-serde feature in the producing application). Prints the first divergent
event and exits nonzero when the traces differ.";

#[derive(Serialize)]
struct ReplayReport {
    matches: bool,
    expected_events: usize,
    actual_events: usize,
    diff: Option<TraceDiff>,
}

pub(crate) fn replay_command(arguments: Vec<OsString>) -> Result<Outcome, Box<dyn Error>> {
    let mut json = false;
    let mut options_done = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        if !options_done {
            match argument.to_str() {
                Some("-h" | "--help") => {
                    println!("{REPLAY_USAGE}");
                    return Ok(Outcome::Success);
                }
                Some("--json") => {
                    json = true;
                    continue;
                }
                Some("--") => {
                    options_done = true;
                    continue;
                }
                Some(option) if option.starts_with('-') => {
                    return Err(format!("unknown option `{option}`").into());
                }
                _ => {}
            }
        }
        paths.push(PathBuf::from(argument));
    }
    if paths.len() != 2 {
        return Err(String::from("replay requires EXPECTED and ACTUAL trace files").into());
    }

    let expected_text = fs::read_to_string(&paths[0])
        .map_err(|error| format!("read `{}`: {error}", display_path(&paths[0])))?;
    let actual_text = fs::read_to_string(&paths[1])
        .map_err(|error| format!("read `{}`: {error}", display_path(&paths[1])))?;
    let expected = TraceRecorder::from_json(&expected_text)
        .map_err(|error| format!("parse `{}`: {error}", display_path(&paths[0])))?;
    let actual = TraceRecorder::from_json(&actual_text)
        .map_err(|error| format!("parse `{}`: {error}", display_path(&paths[1])))?;
    let diff = actual.diff(&expected.records());
    let matches = diff.is_none();
    let report = ReplayReport {
        matches,
        expected_events: expected.len(),
        actual_events: actual.len(),
        diff: diff.clone(),
    };

    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else if let Some(diff) = &diff {
        println!(
            "trace mismatch at event {} (expected {} events, actual {})",
            diff.index,
            expected.len(),
            actual.len()
        );
        if let Some(expected_record) = &diff.expected {
            println!("  expected: {expected_record:?}");
        }
        if let Some(actual_record) = &diff.actual {
            println!("  actual:   {actual_record:?}");
        }
    } else {
        println!(
            "traces match ({} events)",
            report.expected_events
        );
    }

    Ok(if matches {
        Outcome::Success
    } else {
        Outcome::Invalid
    })
}
