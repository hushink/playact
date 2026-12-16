//! Regression tests for core engine audit findings.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use playact::event::BroadcastEventKey;
use playact::prelude::*;
use playact::snapshot::state;

static TRACKED_KEY: Key<u32> = Key::new("audit.blackboard.modify");
static MISSING_KEY: Key<u32> = Key::new("audit.blackboard.missing");

#[test]
fn tracked_blackboard_modify_updates_version_and_notifies() {
    let mut board = Blackboard::new();
    board.set(&TRACKED_KEY, 1_u32);
    let before = board.key_version(&TRACKED_KEY);
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in = Arc::clone(&calls);
    board.on_change(move |change| {
        if let playact::blackboard::BlackboardChange::Set { key, .. } = change
            && *key == TRACKED_KEY.name()
        {
            calls_in.fetch_add(1, Ordering::Relaxed);
        }
    });
    assert_eq!(
        board.modify(&TRACKED_KEY, |value| {
            *value += 1;
            *value
        }),
        Some(2)
    );
    assert_eq!(board.get(&TRACKED_KEY), Some(&2));
    assert!(board.key_version(&TRACKED_KEY) > before);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(board.modify(&MISSING_KEY, |value| *value), None);
}

fn success_child(name: &'static str) -> BoxedNode<()> {
    Box::new(Action::<()>::new(name, |_| Status::Success))
}

#[test]
fn mem_parallel_rejected_state_leaves_children_untouched() {
    let mut runner = Wait::<()>::new(Duration::from_millis(100));
    let mut world = ();
    let mut board = Blackboard::new();
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(5, 16));
        assert_eq!(runner.tick(&mut ctx), Status::Running);
    }
    let running_wait = runner.save_state().expect("running wait state");

    let mut parallel = MemParallel::<()>::new(
        vec![
            Box::new(Wait::<()>::new(Duration::from_millis(100))),
            success_child("b"),
        ],
        Threshold::All,
        Threshold::Any,
    );
    let before = parallel.save_state().expect("parallel state");
    let invalid = state::encode(&(vec![0_u8, 9_u8], vec![Some(running_wait), None::<Vec<u8>>]));
    assert!(
        !parallel.load_state(&invalid),
        "invalid child state bytes must be rejected"
    );
    assert_eq!(
        parallel.save_state().as_deref(),
        Some(before.as_slice()),
        "rejected state must not mutate children first"
    );
}

#[test]
fn random_sequences_reject_inconsistent_snapshot_state() {
    let mut random = RandomSequence::<()>::new(
        vec![success_child("a"), success_child("b"), success_child("c")],
        7,
    );
    let before = random.save_own_state().expect("own state");
    let empty_order_current =
        state::encode(&(7_u64, Vec::<usize>::new(), 0_usize, Some(0_usize), false));
    assert!(
        !random.load_own_state(&empty_order_current),
        "current child without an order must be rejected"
    );
    assert_eq!(random.save_own_state().as_deref(), Some(before.as_slice()));

    let partial_order = state::encode(&(7_u64, vec![1_usize], 1_usize, Some(1_usize), false));
    assert!(
        !random.load_own_state(&partial_order),
        "a partial order would skip siblings and must be rejected"
    );

    let mut weighted = WeightedRandomSequence::<()>::new(
        vec![
            WeightedChild::new(1, success_child("a")),
            WeightedChild::new(1, success_child("b")),
            WeightedChild::new(1, success_child("c")),
        ],
        7,
    );
    let before_weighted = weighted.save_own_state().expect("weighted own state");
    assert!(
        !weighted.load_own_state(&empty_order_current),
        "weighted random sequence must reject current without an order"
    );
    assert!(
        !weighted.load_own_state(&partial_order),
        "weighted random sequence must reject a partial order"
    );
    assert_eq!(
        weighted.save_own_state().as_deref(),
        Some(before_weighted.as_slice())
    );
}

static AUDIT_BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("audit.broadcast.init_bounded");

#[cfg(feature = "trace-record")]
#[test]
fn replay_checked_compares_frames_when_push_and_record_are_mixed() {
    use playact::replay::Scenario;

    fn build_tree() -> BehaviorTree<Vec<u32>> {
        BehaviorTreeBuilder::<Vec<u32>>::new("mixed")
            .action("root", |ctx| {
                if ctx.world_ref().contains(&2) {
                    Status::Success
                } else {
                    Status::Failure
                }
            })
            .build()
            .expect("tree")
    }

    let mut scenario = Scenario::<u32>::new();
    scenario.push(Time::from_millis(0, 1), 1);
    let mut tree = build_tree();
    let mut world = Vec::new();
    assert_eq!(
        scenario.record(
            &mut tree,
            &mut world,
            Time::from_millis(1, 1),
            2,
            |world: &mut Vec<u32>, input: &u32| world.push(*input)
        ),
        Status::Success
    );

    let mut replay_tree = build_tree();
    let mut replay_world = Vec::new();
    let mismatch = scenario
        .replay_checked(&mut replay_tree, &mut replay_world, |world, input| {
            if *input == 1 {
                world.push(*input);
            }
        })
        .expect_err("recorded frame 1 mismatch must be reported");
    assert_eq!(mismatch.index, 1);
    assert_eq!(mismatch.expected, Status::Success);
    assert_eq!(mismatch.actual, Status::Failure);
}

#[test]
fn init_bounded_keeps_existing_subscription_sequence() {
    let mut world = ();
    let mut board = Blackboard::new();
    let mut sub = {
        let ctx = Context::new(&mut world, &mut board, Time::ZERO);
        AUDIT_BUS.subscribe(&ctx)
    };
    AUDIT_BUS.publish(&mut Context::new(&mut world, &mut board, Time::ZERO), 1);
    {
        let ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(sub.next(&ctx), Some(1));
    }
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        AUDIT_BUS.init_bounded(&mut ctx, 2);
    }
    AUDIT_BUS.publish(&mut Context::new(&mut world, &mut board, Time::ZERO), 2);
    {
        let ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(
            sub.next(&ctx),
            Some(2),
            "subscription cursor must stay aligned across init_bounded"
        );
    }
}

#[cfg(feature = "test-util")]
#[test]
fn test_driver_run_until_terminal_stops_on_skipped() {
    use playact::testing::TestDriver;

    let tree = BehaviorTreeBuilder::<()>::new("skip")
        .action("skip", |_| Status::Skipped)
        .build()
        .expect("tree");
    let mut driver = TestDriver::new(tree, ());
    assert_eq!(
        driver.run_until_terminal(5),
        Some((1, Status::Skipped)),
        "Skipped is a terminal status and must stop the driver"
    );
}

#[test]
fn abort_after_restore_resets_restored_running_root() {
    let mut original = BehaviorTreeBuilder::<()>::new("restore_abort")
        .wait(Duration::from_millis(100))
        .build()
        .expect("original tree");
    let mut world = ();
    assert_eq!(
        original.tick(&mut world, Time::from_millis(0, 0)),
        Status::Running
    );
    let snapshot = original.snapshot();

    let mut restored = BehaviorTreeBuilder::<()>::new("restore_abort")
        .wait(Duration::from_millis(100))
        .build()
        .expect("restored tree");
    restored.restore(&snapshot).expect("restore snapshot");
    restored.abort(&mut world, Time::from_millis(0, 0));
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(100, 16)),
        Status::Running,
        "abort must reset the restored Wait so a fresh wait starts at t=100"
    );
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(200, 16)),
        Status::Success
    );
}

struct RestoredService {
    running: bool,
    aborts: Arc<AtomicU32>,
    terminal_aborts: Arc<AtomicU32>,
}

impl Node<()> for RestoredService {
    fn tick(&mut self, _ctx: &mut Context<'_, ()>) -> Status {
        self.running = true;
        Status::Running
    }

    fn abort(&mut self, _ctx: &mut Context<'_, ()>) {
        self.running = false;
        self.aborts.fetch_add(1, Ordering::Relaxed);
    }

    fn abort_terminal(&mut self, _ctx: &mut Context<'_, ()>) {
        self.terminal_aborts.fetch_add(1, Ordering::Relaxed);
    }

    fn reset(&mut self) {
        self.running = false;
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(vec![u8::from(self.running)])
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        match state {
            [value @ 0..=1] => {
                self.running = *value == 1;
                true
            }
            _ => false,
        }
    }
}

#[test]
fn abort_after_restore_aborts_restored_running_service() {
    let aborts = Arc::new(AtomicU32::new(0));
    let terminal_aborts = Arc::new(AtomicU32::new(0));
    let mut original = BehaviorTree::<()>::new(Box::new(Action::new("root", |_| Status::Success)))
        .with_service(Box::new(RestoredService {
            running: false,
            aborts: Arc::clone(&aborts),
            terminal_aborts: Arc::clone(&terminal_aborts),
        }));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Success);
    let snapshot = original.snapshot();

    let restored_aborts = Arc::new(AtomicU32::new(0));
    let restored_terminal_aborts = Arc::new(AtomicU32::new(0));
    let mut restored = BehaviorTree::<()>::new(Box::new(Action::new("root", |_| Status::Success)))
        .with_service(Box::new(RestoredService {
            running: false,
            aborts: Arc::clone(&restored_aborts),
            terminal_aborts: Arc::clone(&restored_terminal_aborts),
        }));
    restored.restore(&snapshot).expect("restore snapshot");
    restored.abort(&mut world, Time::ZERO);
    assert_eq!(restored_aborts.load(Ordering::Relaxed), 1);
    assert_eq!(restored_terminal_aborts.load(Ordering::Relaxed), 0);
}
