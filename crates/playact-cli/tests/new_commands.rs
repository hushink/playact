//! End-to-end tests for `playact run` and `playact replay`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use playact::prelude::*;
use serde_json::Value;

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(extension: &str, contents: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "playact-cli-new-{}-{}.{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
            extension
        ));
        fs::write(&path, contents).expect("write temp file");
        Self { path }
    }

    fn as_str(&self) -> &str {
        self.path.to_str().expect("utf-8 path")
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_playact"))
        .args(arguments)
        .output()
        .expect("run playact")
}

#[test]
fn run_ticks_a_pure_configuration_with_a_virtual_clock() {
    let config = TempFile::new(
        "json",
        r#"{"name":"wait_tree","root":{"type":"wait","duration_ms":100}}"#,
    );
    let output = run(&[
        "run",
        "--steps",
        "2",
        "--dt-ms",
        "100",
        "--start-ms",
        "0",
        "--json",
        config.as_str(),
    ]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("json report");
    assert_eq!(report["tree"], "wait_tree");
    assert_eq!(report["ticks"][0]["status"], "running");
    assert_eq!(report["ticks"][1]["status"], "success");
    assert_eq!(report["ticks"][1]["time_ms"], 100);

    let human = run(&["run", "--steps", "1", config.as_str()]);
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("step 0 t=0ms running"), "{text}");
}

#[test]
fn run_reports_config_build_errors() {
    let config = TempFile::new("json", r#"{"root":{"type":"action","name":"missing"}}"#);
    let output = run(&["run", config.as_str()]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown action"), "{stderr}");
}

fn recorded_trace(name: &'static str) -> String {
    let mut tree = BehaviorTreeBuilder::<()>::new("trace")
        .action(name, |_| Status::Success)
        .build()
        .expect("tree");
    let recorder = TraceRecorder::new();
    tree.set_tracer(Some(Box::new(recorder.clone())));
    let mut world = ();
    tree.tick(&mut world, Time::ZERO);
    recorder.to_json()
}

#[test]
fn replay_matches_and_reports_trace_divergence() {
    let expected = TempFile::new("json", &recorded_trace("same"));
    let actual = TempFile::new("json", &recorded_trace("same"));
    let output = run(&["replay", expected.as_str(), actual.as_str()]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("traces match"), "{text}");

    let different = TempFile::new("json", &recorded_trace("other"));
    let output = run(&[
        "replay",
        "--json",
        expected.as_str(),
        different.as_str(),
    ]);
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).expect("json report");
    assert_eq!(report["matches"], false);
    assert_eq!(report["diff"]["index"], 0);
}
