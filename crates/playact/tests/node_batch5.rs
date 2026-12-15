//! Batch 5: async task wake notifications, hook tracing, and context wake
//! notifier access.

#![cfg(feature = "std")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use playact::prelude::*;
use playact::trace::{ENTRY_HOOK_PATH_INDEX, EXIT_HOOK_PATH_INDEX};

struct FlagTask {
    ready: Arc<AtomicBool>,
    event_driven: bool,
}

impl AsyncTask for FlagTask {
    fn poll(&mut self) -> Status {
        if self.ready.load(Ordering::SeqCst) {
            Status::Success
        } else {
            Status::Running
        }
    }

    fn cancel(&mut self) {}

    fn is_event_driven(&self) -> bool {
        self.event_driven
    }
}

struct PollingTask;

impl AsyncTask for PollingTask {
    fn poll(&mut self) -> Status {
        Status::Running
    }

    fn cancel(&mut self) {}
}

fn flag_starter(ready: Arc<AtomicBool>, event_driven: bool) -> AsyncTaskStarter<()> {
    AsyncTaskStarter::new(move |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
        Box::new(FlagTask {
            ready: Arc::clone(&ready),
            event_driven,
        })
    })
}

#[test]
fn event_driven_async_task_notifies_wake_driver_on_completion() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_in = Arc::clone(&gate);
    let mut tree = BehaviorTreeBuilder::<()>::new("async_wake")
        .async_action("blocking", move |ctx| {
            let wake = ctx.wake_notifier();
            let gate = Arc::clone(&gate_in);
            Box::new(ThreadTask::spawn_with_wake(
                move |_cancel| {
                    let (lock, condvar) = &*gate;
                    let mut released = lock.lock().expect("gate lock");
                    while !*released {
                        released = condvar.wait(released).expect("gate wait");
                    }
                    Status::Success
                },
                wake,
            ))
        })
        .build()
        .expect("async wake tree");
    let driver = WakeDriver::new();
    driver.install(tree.blackboard_mut());

    let generation = driver.generation();
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    let hint = tree.wake_hint();
    assert!(!hint.poll, "event-driven task should not require polling");
    assert!(hint.on_event);
    assert_eq!(hint.deadline, None);

    {
        let (lock, condvar) = &*gate;
        *lock.lock().expect("release lock") = true;
        condvar.notify_all();
    }
    assert!(
        driver
            .signal()
            .wait_for_change(generation, Some(Duration::from_secs(2))),
        "task completion must notify the wake signal"
    );
    assert_eq!(
        driver.wait(hint, Duration::ZERO, generation),
        WakeOutcome::Notified
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn async_wake_hints_require_all_running_tasks_to_be_event_driven() {
    let ready = Arc::new(AtomicBool::new(false));
    let mut sequence = BehaviorTreeBuilder::<()>::new("event_sequence")
        .async_sequence(vec![flag_starter(Arc::clone(&ready), true)])
        .build()
        .expect("event sequence");
    assert_eq!(sequence.tick(&mut (), Time::ZERO), Status::Running);
    let hint = sequence.wake_hint();
    assert!(!hint.poll);
    assert!(hint.on_event);

    ready.store(true, Ordering::SeqCst);
    assert_eq!(sequence.tick(&mut (), Time::ZERO), Status::Success);

    let ready = Arc::new(AtomicBool::new(false));
    let mut parallel = BehaviorTreeBuilder::<()>::new("mixed_parallel")
        .async_parallel(vec![
            flag_starter(Arc::clone(&ready), true),
            flag_starter(Arc::clone(&ready), false),
        ])
        .build()
        .expect("mixed parallel");
    assert_eq!(parallel.tick(&mut (), Time::ZERO), Status::Running);
    assert!(
        parallel.wake_hint().poll,
        "a polling task forces immediate polling"
    );

    let mut polling = BehaviorTreeBuilder::<()>::new("polling_action")
        .async_action("poll", |_| Box::new(PollingTask) as Box<dyn AsyncTask>)
        .build()
        .expect("polling action");
    assert_eq!(polling.tick(&mut (), Time::ZERO), Status::Running);
    assert!(polling.wake_hint().poll);
    assert!(!polling.wake_hint().on_event);
}

#[test]
fn context_exposes_the_installed_wake_notifier() {
    let mut world = ();
    let mut board = Blackboard::new();
    {
        let ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert!(ctx.wake_notifier().is_none());
    }
    let signal = WakeSignal::new();
    signal.install(&mut board);
    let generation = signal.generation();
    {
        let ctx = Context::new(&mut world, &mut board, Time::ZERO);
        let notifier = ctx.wake_notifier().expect("installed notifier");
        notifier();
    }
    assert_eq!(signal.generation(), generation + 1);
}

#[derive(Debug, Clone)]
struct RecordedEvent {
    name: String,
    kind: Kind,
    path: Vec<usize>,
    exit_status: Option<Status>,
}

struct RecordingTracer {
    events: Arc<Mutex<Vec<RecordedEvent>>>,
}

impl Tracer for RecordingTracer {
    fn event(&mut self, event: TraceEvent<'_>) {
        let recorded = match event {
            TraceEvent::Enter {
                name, kind, path, ..
            } => RecordedEvent {
                name: name.to_string(),
                kind,
                path: path.to_vec(),
                exit_status: None,
            },
            TraceEvent::Exit {
                name,
                kind,
                path,
                status,
                ..
            } => RecordedEvent {
                name: name.to_string(),
                kind,
                path: path.to_vec(),
                exit_status: Some(status),
            },
            TraceEvent::Abort {
                name, kind, path, ..
            } => RecordedEvent {
                name: name.to_string(),
                kind,
                path: path.to_vec(),
                exit_status: None,
            },
            TraceEvent::Error {
                name, kind, path, ..
            } => RecordedEvent {
                name: name.to_string(),
                kind,
                path: path.to_vec(),
                exit_status: None,
            },
            _ => return,
        };
        self.events.lock().expect("events lock").push(recorded);
    }
}

fn install_recorder(tree: &mut BehaviorTree<()>, events: &Arc<Mutex<Vec<RecordedEvent>>>) {
    tree.set_tracer(Some(Box::new(RecordingTracer {
        events: Arc::clone(events),
    })));
}

#[test]
fn entry_and_exit_action_nodes_emit_trace_events_with_distinct_paths() {
    let entry_events = Arc::new(Mutex::new(Vec::new()));
    let mut entry_tree = BehaviorTreeBuilder::<()>::new("entry_trace")
        .raw(Box::new(
            EntryAction::from_node(
                "entry",
                Box::new(Action::new("enter_hook", |_| Status::Success)),
                Box::new(Action::new("child", |_| Status::Success)),
            )
            .with_name("entry"),
        ))
        .build()
        .expect("entry trace tree");
    install_recorder(&mut entry_tree, &entry_events);
    assert_eq!(entry_tree.tick(&mut (), Time::ZERO), Status::Success);
    let events = entry_events.lock().expect("events").clone();
    let hook_enter = events
        .iter()
        .find(|event| event.name == "enter_hook" && event.exit_status.is_none())
        .expect("entry hook enter event");
    assert_eq!(hook_enter.kind, Kind::Action);
    assert_eq!(hook_enter.path, vec![ENTRY_HOOK_PATH_INDEX]);
    let hook_exit = events
        .iter()
        .find(|event| event.name == "enter_hook" && event.exit_status.is_some())
        .expect("entry hook exit event");
    assert_eq!(hook_exit.exit_status, Some(Status::Success));
    assert!(
        events
            .iter()
            .any(|event| event.name == "child" && event.path == vec![0]),
        "wrapped child keeps its normal path"
    );

    let exit_events = Arc::new(Mutex::new(Vec::new()));
    let mut exit_tree = BehaviorTreeBuilder::<()>::new("exit_trace")
        .raw(Box::new(ExitAction::from_node(
            "exit",
            Box::new(Action::new("leave_hook", |_| Status::Success)),
            Box::new(Action::new("child", |_| Status::Success)),
        )))
        .build()
        .expect("exit trace tree");
    install_recorder(&mut exit_tree, &exit_events);
    assert_eq!(exit_tree.tick(&mut (), Time::ZERO), Status::Success);
    let events = exit_events.lock().expect("events").clone();
    let hook_enter = events
        .iter()
        .find(|event| event.name == "leave_hook" && event.exit_status.is_none())
        .expect("exit hook enter event");
    assert_eq!(hook_enter.path, vec![EXIT_HOOK_PATH_INDEX]);
    let hook_exit = events
        .iter()
        .find(|event| event.name == "leave_hook" && event.exit_status.is_some())
        .expect("exit hook exit event");
    assert_eq!(hook_exit.exit_status, Some(Status::Success));
}
