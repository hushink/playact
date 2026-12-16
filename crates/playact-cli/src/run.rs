//! Headless execution of pure configuration trees (`playact run`).

use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;

use playact::config::{FsIncludeResolver, NodeRegistry};
use playact::{BehaviorTree, Status, Time};
use serde::Serialize;

use crate::format::Format;
use crate::lint::{display_path, read_limited_string, resolve_base};
use crate::{Outcome, next_path};

const MAX_RUN_STEPS: u64 = 1_000_000;

pub(crate) const RUN_USAGE: &str = "\
usage: playact run [--include-base PATH] [--steps N] [--dt-ms MS] [--start-ms MS] [--json] CONFIG

Builds CONFIG with an empty node registry and ticks it with a virtual clock.
Useful for structural trees and built-in leaves that need no registered
actions, conditions, keys, or custom nodes (for example wait, sequence,
selector, decorators). --steps defaults to 1, --dt-ms to 16, and --start-ms to
0. --json prints one object with the tree name and per-tick statuses.";

#[derive(Serialize)]
struct TickReport {
    step: usize,
    time_ms: u64,
    status: &'static str,
}

#[derive(Serialize)]
struct RunReport {
    tree: String,
    ticks: Vec<TickReport>,
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Success => "success",
        Status::Failure => "failure",
        Status::Running => "running",
        Status::Skipped => "skipped",
        _ => "unknown",
    }
}

pub(crate) fn run_command(arguments: Vec<OsString>) -> Result<Outcome, Box<dyn Error>> {
    let mut include_base = None;
    let mut steps: u64 = 1;
    let mut dt_ms: u64 = 16;
    let mut start_ms: u64 = 0;
    let mut json = false;
    let mut options_done = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut arguments = arguments.into_iter();

    while let Some(argument) = arguments.next() {
        if !options_done {
            match argument.to_str() {
                Some("-h" | "--help") => {
                    println!("{RUN_USAGE}");
                    return Ok(Outcome::Success);
                }
                Some("-b" | "--include-base") => {
                    include_base = Some(next_path(&mut arguments, "--include-base")?);
                    continue;
                }
                Some("--steps") => {
                    steps = parse_u64(&mut arguments, "--steps")?;
                    continue;
                }
                Some("--dt-ms") => {
                    dt_ms = parse_u64(&mut arguments, "--dt-ms")?;
                    continue;
                }
                Some("--start-ms") => {
                    start_ms = parse_u64(&mut arguments, "--start-ms")?;
                    continue;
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

    if paths.len() != 1 {
        return Err(String::from("run requires one CONFIG path").into());
    }
    if steps > MAX_RUN_STEPS {
        return Err(format!("--steps must be at most {MAX_RUN_STEPS}").into());
    }
    let path = &paths[0];
    let format = Format::from_path(path)?;
    let text = read_limited_string(path)
        .map_err(|error| format!("read `{}`: {error}", display_path(path)))?;
    let spec = format.parse_spec(&text)?;
    let base = resolve_base(path, include_base.as_deref())?;
    let resolver = FsIncludeResolver::auto(base)?;
    let registry = NodeRegistry::<()>::new();
    let mut tree: BehaviorTree<()> = spec.build_with_resolver(&registry, &resolver)?;

    let mut world = ();
    let mut ticks = Vec::new();
    for step in 0..steps {
        let time_ms = start_ms.saturating_add(step.saturating_mul(dt_ms));
        let status = tree.tick(&mut world, Time::from_millis(time_ms, dt_ms));
        if json {
            ticks.push(TickReport {
                step: step as usize,
                time_ms,
                status: status_name(status),
            });
        } else {
            println!(
                "step {} t={}ms {}",
                step as usize,
                time_ms,
                status_name(status)
            );
        }
    }

    if json {
        let report = RunReport {
            tree: String::from(tree.name()),
            ticks,
        };
        println!("{}", serde_json::to_string(&report)?);
    }
    Ok(Outcome::Success)
}

fn parse_u64(
    arguments: &mut impl Iterator<Item = OsString>,
    option: &str,
) -> Result<u64, Box<dyn Error>> {
    let value = arguments
        .next()
        .ok_or_else(|| format!("{option} requires a number"))?
        .into_string()
        .map_err(|_| format!("{option} must be valid UTF-8"))?;
    value
        .parse::<u64>()
        .map_err(|_| format!("{option} expects a non-negative integer").into())
}
