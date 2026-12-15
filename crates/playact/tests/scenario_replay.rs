#![cfg(feature = "trace-record")]

//! Deterministic input recording and replay, including trace capture.

use std::time::Duration;

use playact::prelude::*;
use playact::replay::{Scenario, ScenarioFrame};

fn build_tree() -> BehaviorTree<Vec<u32>> {
    BehaviorTreeBuilder::<Vec<u32>>::new("scenario")
        .sequence(|b| {
            b.wait(Duration::from_millis(100))
                .action("sum", |ctx| {
                    let total: u32 = ctx.world_ref().iter().sum();
                    if total >= 3 {
                        Status::Success
                    } else {
                        Status::Failure
                    }
                })
        })
        .build()
        .expect("tree")
}

fn record_scenario() -> Scenario<u32> {
    let mut scenario = Scenario::new();
    let mut tree = build_tree();
    let mut world = Vec::new();

    assert_eq!(
        scenario.record(
            &mut tree,
            &mut world,
            Time::from_millis(0, 50),
            1,
            |world: &mut Vec<u32>, input: &u32| world.push(*input)
        ),
        Status::Running
    );
    assert_eq!(
        scenario.record(
            &mut tree,
            &mut world,
            Time::from_millis(100, 50),
            2,
            |world: &mut Vec<u32>, input: &u32| world.push(*input)
        ),
        Status::Success
    );
    scenario
}

#[test]
fn recorded_scenario_replays_deterministically() {
    let scenario = record_scenario();
    assert_eq!(scenario.len(), 2);
    assert_eq!(
        scenario.frames(),
        &[
            ScenarioFrame {
                time: Time::from_millis(0, 50),
                input: 1
            },
            ScenarioFrame {
                time: Time::from_millis(100, 50),
                input: 2
            },
        ]
    );

    let mut tree = build_tree();
    let mut world = Vec::new();
    let statuses = scenario.replay(&mut tree, &mut world, |world, input| world.push(*input));
    assert_eq!(statuses, vec![Status::Running, Status::Success]);
    assert_eq!(world, vec![1, 2]);

    let mut second_tree = build_tree();
    let mut second_world = Vec::new();
    scenario
        .replay_checked(
            &mut second_tree,
            &mut second_world,
            |world, input| world.push(*input),
        )
        .expect("replay matches recorded statuses");
    assert_eq!(second_world, vec![1, 2]);
}

#[test]
fn replay_with_trace_captures_events() {
    let scenario = record_scenario();
    let mut tree = build_tree();
    let mut world = Vec::new();
    let (statuses, records) =
        scenario.replay_with_trace(&mut tree, &mut world, |world, input| world.push(*input));
    assert_eq!(statuses, vec![Status::Running, Status::Success]);
    assert!(!records.is_empty());
    assert!(records
        .iter()
        .any(|record| matches!(record, playact::TraceRecord::Enter { .. })));
}

#[test]
fn replay_mismatch_reports_the_first_divergent_frame() {
    let scenario = record_scenario();
    let mut tree = build_tree();
    let mut world = Vec::new();
    // Drop the first input so the recorded status sequence diverges at frame 1.
    let mismatch = scenario
        .replay_checked(&mut tree, &mut world, |world, input| {
            if *input != 1 {
                world.push(*input);
            }
        })
        .expect_err("statuses must diverge");
    assert_eq!(mismatch.index, 1);
    assert_eq!(mismatch.expected, Status::Success);
    assert_eq!(mismatch.actual, Status::Failure);
}

#[cfg(feature = "trace-serde")]
#[test]
fn scenario_json_roundtrips() {
    let scenario = record_scenario();
    let json = scenario.to_json();
    let parsed: Scenario<u32> = Scenario::from_json(&json).expect("parse scenario");
    assert_eq!(parsed, scenario);
}
