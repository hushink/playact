//! Service scheduling: intervals and initial delays.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use playact::prelude::*;

fn counting_service(counter: Arc<AtomicUsize>) -> BoxedNode<()> {
    Box::new(Action::new("service", move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
        Status::Running
    }))
}

fn root_tree() -> BehaviorTree<()> {
    BehaviorTreeBuilder::<()>::new("scheduled")
        .action("root", |_| Status::Success)
        .build()
        .expect("tree")
}

#[test]
fn service_interval_and_initial_delay_are_respected() {
    let counter = Arc::new(AtomicUsize::new(0));
    let mut tree = root_tree();
    tree.add_service_scheduled(
        counting_service(Arc::clone(&counter)),
        Duration::from_millis(100),
        Duration::from_millis(50),
    );

    let mut world = ();
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(0, 0)),
        Status::Success
    );
    assert_eq!(counter.load(Ordering::Relaxed), 0);

    tree.tick(&mut world, Time::from_millis(49, 49));
    assert_eq!(counter.load(Ordering::Relaxed), 0);

    tree.tick(&mut world, Time::from_millis(50, 1));
    assert_eq!(counter.load(Ordering::Relaxed), 1);

    tree.tick(&mut world, Time::from_millis(149, 99));
    assert_eq!(counter.load(Ordering::Relaxed), 1);

    tree.tick(&mut world, Time::from_millis(150, 1));
    assert_eq!(counter.load(Ordering::Relaxed), 2);

    tree.tick(&mut world, Time::from_millis(250, 100));
    assert_eq!(counter.load(Ordering::Relaxed), 3);
}

#[test]
fn default_services_still_run_every_tick() {
    let counter = Arc::new(AtomicUsize::new(0));
    let mut tree = root_tree();
    tree.add_service(counting_service(Arc::clone(&counter)));
    let mut world = ();
    tree.tick(&mut world, Time::from_millis(0, 0));
    tree.tick(&mut world, Time::from_millis(1, 1));
    tree.tick(&mut world, Time::from_millis(2, 1));
    assert_eq!(counter.load(Ordering::Relaxed), 3);
}

#[test]
fn reset_and_abort_restart_the_schedule() {
    let counter = Arc::new(AtomicUsize::new(0));
    let mut tree = root_tree();
    tree.add_service_scheduled(
        counting_service(Arc::clone(&counter)),
        Duration::from_millis(100),
        Duration::from_millis(20),
    );
    let mut world = ();
    tree.tick(&mut world, Time::from_millis(0, 0));
    tree.tick(&mut world, Time::from_millis(20, 0));
    assert_eq!(counter.load(Ordering::Relaxed), 1);

    tree.reset();
    tree.tick(&mut world, Time::from_millis(20, 0));
    assert_eq!(
        counter.load(Ordering::Relaxed),
        1,
        "delay restarts after reset"
    );
    tree.tick(&mut world, Time::from_millis(40, 0));
    assert_eq!(counter.load(Ordering::Relaxed), 2);

    tree.abort(&mut world, Time::from_millis(40, 0));
    tree.tick(&mut world, Time::from_millis(40, 0));
    assert_eq!(
        counter.load(Ordering::Relaxed),
        2,
        "delay restarts after abort"
    );
    tree.tick(&mut world, Time::from_millis(60, 0));
    assert_eq!(counter.load(Ordering::Relaxed), 3);
}

#[cfg(feature = "config")]
#[test]
fn service_timings_build_from_config() {
    use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};

    let counter = Arc::new(AtomicUsize::new(0));
    let counter_in_action = Arc::clone(&counter);
    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("root_ok", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("action");
    registry
        .action::<()>("sense", move |_| {
            let counter = Arc::clone(&counter_in_action);
            move |_: &mut Context<'_, ()>| {
                counter.fetch_add(1, Ordering::Relaxed);
                Status::Success
            }
        })
        .expect("action");

    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": { "type": "action", "name": "root_ok" },
          "services": [{ "type": "action", "name": "sense" }],
          "service_timings": [{ "interval_ms": 100, "initial_delay_ms": 50 }]
        }
        "#,
    )
    .expect("parse spec");
    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    tree.tick(&mut world, Time::from_millis(0, 0));
    assert_eq!(counter.load(Ordering::Relaxed), 0);
    tree.tick(&mut world, Time::from_millis(50, 50));
    assert_eq!(counter.load(Ordering::Relaxed), 1);
    tree.tick(&mut world, Time::from_millis(100, 50));
    assert_eq!(counter.load(Ordering::Relaxed), 1);
    tree.tick(&mut world, Time::from_millis(150, 50));
    assert_eq!(counter.load(Ordering::Relaxed), 2);

    let mismatch = TreeSpec::from_json_str(
        r#"
        {
          "root": { "type": "action", "name": "root_ok" },
          "services": [{ "type": "action", "name": "sense" }],
          "service_timings": []
        }
        "#,
    )
    .expect("empty timings default");
    assert!(mismatch.build(&registry).is_ok());

    let wrong_length = TreeSpec::from_json_str(
        r#"
        {
          "root": { "type": "action", "name": "root_ok" },
          "services": [{ "type": "action", "name": "sense" }],
          "service_timings": [
            { "interval_ms": 10 },
            { "interval_ms": 20 }
          ]
        }
        "#,
    )
    .expect("parse spec");
    let error = wrong_length.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::InvalidTree { .. }
    ));
    assert_eq!(error.path(), Some("service_timings"));
}
