#![cfg(all(feature = "inspector", feature = "trace-record"))]

//! Observability: service/scoped traces, blackboard entries, node parameter
//! details, StatsTracer ID aggregation, and tracer sampling.

use std::time::Duration;

use playact::Inspector;
use playact::blackboard::{Blackboard, BlackboardEntry};
use playact::prelude::*;
use playact::stats::StatsTracer;
use playact::trace::SERVICE_PATH_PREFIX;

static A: Key<u32> = Key::new("test.observability.a");
static B: Key<String> = Key::new("test.observability.b");

#[test]
fn services_and_scoped_subtrees_emit_trace_events() {
    let mut tree = BehaviorTreeBuilder::<()>::new("trace")
        .sequence(|b| {
            b.raw(Box::new(ScopedSubtree::new(
                "scoped",
                Box::new(Action::new("scoped_child", |_| Status::Success)),
            )))
            .action("main_child", |_| Status::Success)
        })
        .build()
        .expect("tree");
    tree.add_service(Box::new(Action::new("svc", |_| Status::Success)));

    let recorder = TraceRecorder::new();
    tree.set_tracer(Some(Box::new(recorder.clone())));
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    let records = recorder.records();

    let find_path = |name: &str, enter: bool| {
        records.iter().find_map(|record| match record {
            TraceRecord::Enter {
                name: record_name,
                path,
                ..
            } if enter && record_name == name => Some(path.clone()),
            TraceRecord::Exit {
                name: record_name,
                path,
                ..
            } if !enter && record_name == name => Some(path.clone()),
            _ => None,
        })
    };
    assert_eq!(find_path("svc", true), Some(vec![SERVICE_PATH_PREFIX, 0]));
    assert_eq!(find_path("svc", false), Some(vec![SERVICE_PATH_PREFIX, 0]));
    assert_eq!(find_path("scoped_child", true), Some(vec![0, 0]));
    assert_eq!(find_path("main_child", true), Some(vec![1]));
}

#[derive(Debug)]
#[allow(dead_code)]
struct Custom(u8);

#[test]
fn blackboard_entries_format_builtin_and_registered_types() {
    let mut board = Blackboard::new();
    board.set(&A, 7_u32);
    board.set(&B, String::from("hello"));
    board.set(&CustomKey::KEY, Custom(5));

    let entries = board.entries();
    let by_key = |key: &str| {
        entries
            .iter()
            .find(|entry| entry.key == key)
            .unwrap_or_else(|| panic!("missing entry {key}"))
    };
    assert_eq!(
        by_key(Key::name(A)),
        &BlackboardEntry {
            key: Key::name(A),
            type_name: core::any::type_name::<u32>(),
            value: Some(String::from("7")),
        }
    );
    assert_eq!(by_key(Key::name(B)).value.as_deref(), Some("\"hello\""));
    assert_eq!(by_key(Key::name(CustomKey::KEY)).value, None);

    board.register_debug::<Custom>();
    let entries = board.entries();
    let custom = entries
        .iter()
        .find(|entry| entry.key == Key::name(CustomKey::KEY))
        .expect("custom entry");
    assert_eq!(custom.value.as_deref(), Some("Custom(5)"));
}

struct CustomKey;
impl CustomKey {
    const KEY: Key<Custom> = Key::new("test.observability.custom");
}

#[test]
fn tree_description_and_inspector_show_parameters_and_blackboard() {
    let mut tree = BehaviorTreeBuilder::<()>::new("inspector")
        .sequence(|b| {
            b.wait(Duration::from_millis(250))
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&A, 42_u32);

    let description = tree.describe();
    let wait = &description.children[0];
    assert_eq!(wait.kind, Kind::Wait);
    assert!(
        wait.details
            .iter()
            .any(|(key, value)| key == "duration_ms" && value == "250")
    );

    let html = Inspector::new(&tree).render();
    assert!(
        html.contains("duration_ms"),
        "missing node parameter details"
    );
    assert!(html.contains("250"));
    assert!(html.contains(Key::name(A)), "missing blackboard key");
    assert!(html.contains("42"), "missing blackboard value");
    assert!(html.contains("Blackboard"));
}

#[test]
fn stats_tracer_aggregates_by_node_id_across_paths() {
    let stats = StatsTracer::new();

    let mut first = BehaviorTreeBuilder::<()>::new("first")
        .sequence(|b| b.action("work", |_| Status::Success).id("worker"))
        .build()
        .expect("tree");
    first.set_tracer(Some(Box::new(stats.clone())));
    let mut second = BehaviorTreeBuilder::<()>::new("second")
        .selector(|b| {
            b.action("skip", |_| Status::Failure)
                .action("work", |_| Status::Success)
                .id("worker")
        })
        .build()
        .expect("tree");
    second.set_tracer(Some(Box::new(stats.clone())));

    let mut world = ();
    first.tick(&mut world, Time::ZERO);
    second.tick(&mut world, Time::ZERO);

    let worker = stats
        .node_by_id(&NodeId::new("worker"))
        .expect("worker stats");
    assert_eq!(worker.ticks, 2);
    assert_eq!(worker.successes, 2);
    assert_eq!(worker.name, "work");
    let by_id = stats.nodes_by_id();
    assert_eq!(by_id.len(), 1);
    assert_eq!(by_id[0].0.as_str(), "worker");
    assert_eq!(
        stats.nodes().len(),
        3,
        "two worker paths plus the second root"
    );
}

#[test]
fn sampled_tracer_forwards_every_nth_event() {
    let recorder = TraceRecorder::new();
    let mut tree = BehaviorTreeBuilder::<()>::new("sample")
        .action("ok", |_| Status::Success)
        .build()
        .expect("tree");
    tree.set_tracer(Some(Box::new(SampledTracer::new(
        Box::new(recorder.clone()),
        2,
    ))));
    let mut world = ();
    tree.tick(&mut world, Time::ZERO);
    let records = recorder.records();
    assert_eq!(records.len(), 1, "Enter+Exit sampled every 2nd event");
    assert!(matches!(records[0], TraceRecord::Exit { .. }));

    let all = TraceRecorder::new();
    let mut tree = BehaviorTreeBuilder::<()>::new("sample")
        .action("ok", |_| Status::Success)
        .build()
        .expect("tree");
    tree.set_tracer(Some(Box::new(SampledTracer::new(Box::new(all.clone()), 1))));
    tree.tick(&mut world, Time::ZERO);
    assert_eq!(all.len(), 2);
}
