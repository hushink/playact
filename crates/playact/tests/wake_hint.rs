//! Wake hints and event-driven wake signals.

use std::sync::Arc;
use std::time::Duration;

use playact::prelude::*;
use playact::wake::WakeSignal;
use playact::{Parallel, Threshold, WakeHint};

static EVENTS: EventKey<u32> = playact::event_key!("wake_events");
static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.wake.bus");

fn tick_once(tree: &mut BehaviorTree<()>, now_ms: u64) -> Status {
    let mut world = ();
    tree.tick(&mut world, Time::from_millis(now_ms, 16))
}

#[test]
fn wait_node_reports_an_absolute_deadline_instead_of_polling() {
    let mut tree = BehaviorTreeBuilder::<()>::new("wait")
        .wait(Duration::from_millis(100))
        .build()
        .expect("tree");
    assert_eq!(tick_once(&mut tree, 0), Status::Running);
    let hint = tree.wake_hint();
    assert_eq!(
        hint,
        WakeHint {
            poll: false,
            deadline: Some(Duration::from_millis(100)),
            on_event: false,
        }
    );

    assert_eq!(tick_once(&mut tree, 40), Status::Running);
    assert_eq!(
        tree.wake_hint().deadline,
        Some(Duration::from_millis(100))
    );

    assert_eq!(tick_once(&mut tree, 100), Status::Success);
    assert_eq!(tree.wake_hint(), WakeHint::poll());
}

#[test]
fn wait_for_event_reports_event_waiting_without_polling() {
    let mut tree = BehaviorTreeBuilder::<()>::new("event")
        .wait_for_event(EVENTS)
        .build()
        .expect("tree");
    assert_eq!(tick_once(&mut tree, 0), Status::Running);
    let hint = tree.wake_hint();
    assert!(!hint.poll);
    assert!(hint.on_event);
    assert_eq!(hint.deadline, None);

    let mut world = ();
    EVENTS.push(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        1,
    );
    assert_eq!(tick_once(&mut tree, 1), Status::Success);
    assert!(tree.wake_hint().poll);
}

#[test]
fn broadcast_wait_reports_event_waiting() {
    let mut tree = BehaviorTreeBuilder::<()>::new("broadcast")
        .wait_for_broadcast_event(BUS)
        .build()
        .expect("tree");
    assert_eq!(tick_once(&mut tree, 0), Status::Running);
    let hint = tree.wake_hint();
    assert!(!hint.poll);
    assert!(hint.on_event);
}

#[test]
fn closure_running_actions_require_polling() {
    let mut tree = BehaviorTreeBuilder::<()>::new("action")
        .action("running", |_| Status::Running)
        .build()
        .expect("tree");
    assert_eq!(tick_once(&mut tree, 0), Status::Running);
    assert!(tree.wake_hint().poll);
}

#[test]
fn sequence_condition_plus_wait_does_not_force_polling() {
    let mut tree = BehaviorTreeBuilder::<()>::new("seq")
        .sequence(|b| {
            b.condition("always", |_| true)
                .wait(Duration::from_millis(50))
        })
        .build()
        .expect("tree");
    assert_eq!(tick_once(&mut tree, 0), Status::Running);
    let hint = tree.wake_hint();
    assert!(!hint.poll);
    assert_eq!(hint.deadline, Some(Duration::from_millis(50)));
}

#[test]
fn parallel_combines_deadlines_and_event_waits_but_running_actions_force_poll() {
    let mut wait_and_event = BehaviorTree::new(Box::new(Parallel::new(
        vec![
            Box::new(Wait::<()>::new(Duration::from_millis(80))) as BoxedNode<()>,
            Box::new(WaitForBroadcastEvent::new(BUS)),
        ],
        Threshold::All,
        Threshold::Any,
    )));
    assert_eq!(tick_once(&mut wait_and_event, 0), Status::Running);
    let hint = wait_and_event.wake_hint();
    assert!(!hint.poll);
    assert!(hint.on_event);
    assert_eq!(hint.deadline, Some(Duration::from_millis(80)));

    let mut wait_and_action = BehaviorTree::new(Box::new(Parallel::new(
        vec![
            Box::new(Wait::<()>::new(Duration::from_millis(80))) as BoxedNode<()>,
            Box::new(Action::new("running", |_| Status::Running)),
        ],
        Threshold::All,
        Threshold::Any,
    )));
    assert_eq!(tick_once(&mut wait_and_action, 0), Status::Running);
    assert!(wait_and_action.wake_hint().poll);
}

#[test]
fn scheduled_services_contribute_a_deadline_and_default_services_force_poll() {
    let mut tree = BehaviorTreeBuilder::<()>::new("services")
        .wait(Duration::from_millis(100))
        .build()
        .expect("tree");
    tree.add_service_scheduled(
        Box::new(Action::new("svc", |_| Status::Success)),
        Duration::from_millis(30),
        Duration::from_millis(0),
    );
    assert_eq!(tick_once(&mut tree, 0), Status::Running);
    let hint = tree.wake_hint();
    assert!(!hint.poll);
    assert_eq!(hint.deadline, Some(Duration::from_millis(30)));

    let mut polled = BehaviorTreeBuilder::<()>::new("services")
        .wait(Duration::from_millis(100))
        .build()
        .expect("tree");
    polled.add_service(Box::new(Action::new("svc", |_| Status::Success)));
    assert_eq!(tick_once(&mut polled, 0), Status::Running);
    assert!(polled.wake_hint().poll);
}

#[test]
fn event_pushes_notify_an_installed_wake_signal() {
    let signal = WakeSignal::new();
    let mut world = ();
    let mut board = Blackboard::new();
    signal.install(&mut board);
    let before = signal.generation();
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        EVENTS.push(&mut ctx, 5);
    }
    let after_event = signal.generation();
    assert!(after_event > before);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        BUS.publish(&mut ctx, 9);
    }
    assert!(signal.generation() > after_event);
}

#[test]
fn wake_signal_blocks_until_notified_or_times_out() {
    let signal = WakeSignal::new();
    assert!(!signal.wait_timeout(Duration::from_millis(1)));
    let sender = signal.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        sender.notify();
    });
    assert!(signal.wait_timeout(Duration::from_secs(2)));
    handle.join().expect("thread");

    let signal = Arc::new(WakeSignal::new());
    let clone = Arc::clone(&signal);
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        clone.notify();
    });
    signal.wait();
    handle.join().expect("thread");
}
