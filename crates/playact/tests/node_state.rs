//! Public node-state codec helpers and closure state hooks.

use std::sync::{Arc, Mutex};

use playact::prelude::*;
use playact::snapshot::state::{self, Codec};

#[derive(Debug, PartialEq)]
struct CounterState(u32);

impl Codec for CounterState {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }

    fn decode(reader: &mut state::Reader<'_>) -> Option<Self> {
        Some(Self(u32::decode(reader)?))
    }
}

#[test]
fn public_state_codec_roundtrips_builtin_and_custom_types() {
    let payload = (Some(7_u32), vec![1_u8, 2, 3], String::from("phase"));
    let bytes = state::encode(&payload);
    assert_eq!(
        state::decode::<(Option<u32>, Vec<u8>, String)>(&bytes),
        Some(payload)
    );

    let custom = CounterState(42);
    let bytes = state::encode(&custom);
    assert_eq!(
        state::decode::<CounterState>(&bytes),
        Some(CounterState(42))
    );
    assert_eq!(state::decode::<CounterState>(&[1, 2]), None);
}

struct CounterNode {
    value: u32,
}

impl Node<()> for CounterNode {
    fn tick(&mut self, _ctx: &mut Context<'_, ()>) -> Status {
        self.value += 1;
        if self.value >= 3 {
            Status::Success
        } else {
            Status::Running
        }
    }

    fn name(&self) -> &str {
        "counter"
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&CounterState(self.value)))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some(state) = state::decode::<CounterState>(bytes) else {
            return false;
        };
        self.value = state.0;
        true
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.save_state()
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        self.load_state(bytes)
    }
}

#[test]
fn custom_node_state_roundtrips_through_tree_snapshots() {
    let mut original = BehaviorTree::new(Box::new(CounterNode { value: 0 }));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();

    let mut restored = BehaviorTree::new(Box::new(CounterNode { value: 0 }));
    restored.restore(&snapshot).expect("restore");
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn action_closure_state_is_saved_and_loaded() {
    let state = Arc::new(Mutex::new(0_u32));
    let tick_state = Arc::clone(&state);
    let save_state = Arc::clone(&state);
    let load_state = Arc::clone(&state);
    let action = Action::<()>::new("count", move |_| {
        let mut value = tick_state.lock().expect("lock");
        *value += 1;
        Status::Running
    })
    .with_state(
        move || save_state.lock().expect("lock").to_le_bytes().to_vec(),
        move |bytes: &[u8]| {
            let Ok(array) = <[u8; 4]>::try_from(bytes) else {
                return false;
            };
            *load_state.lock().expect("lock") = u32::from_le_bytes(array);
            true
        },
    );

    let mut tree = BehaviorTree::new(Box::new(action));
    let mut world = ();
    tree.tick(&mut world, Time::ZERO);
    tree.tick(&mut world, Time::ZERO);
    assert_eq!(*state.lock().expect("lock"), 2);
    let snapshot = tree.snapshot();

    tree.tick(&mut world, Time::ZERO);
    assert_eq!(*state.lock().expect("lock"), 3);
    tree.restore(&snapshot).expect("restore");
    assert_eq!(*state.lock().expect("lock"), 2);
    tree.tick(&mut world, Time::ZERO);
    assert_eq!(*state.lock().expect("lock"), 3);

    // The hooks also cover ID-keyed snapshots through the same methods.
    let node = tree.into_root();
    assert!(node.save_own_state().is_some());
    let mut node = node;
    assert!(node.load_own_state(&node.save_own_state().expect("state")));
}

#[test]
fn try_action_and_async_action_expose_state_hooks() {
    let state = Arc::new(Mutex::new(5_u32));
    let save = {
        let state = Arc::clone(&state);
        move || state.lock().expect("lock").to_le_bytes().to_vec()
    };
    let load = {
        let state = Arc::clone(&state);
        move |bytes: &[u8]| {
            let Ok(array) = <[u8; 4]>::try_from(bytes) else {
                return false;
            };
            *state.lock().expect("lock") = u32::from_le_bytes(array);
            true
        }
    };
    let mut try_action = TryAction::<(), &'static str>::new("try", |_| Ok(Status::Success))
        .with_state(save.clone(), load.clone());
    let bytes = try_action.save_state().expect("state");
    assert_eq!(state::decode::<u32>(&bytes), Some(5));
    try_action.load_state(&state::encode(&9_u32));
    assert_eq!(*state.lock().expect("lock"), 9);

    let mut async_action =
        AsyncAction::<()>::new("async", |_| Box::new(ImmediateTask) as Box<dyn AsyncTask>)
            .with_state(save, load);
    let bytes = async_action.save_state().expect("state");
    assert_eq!(state::decode::<u32>(&bytes), Some(9));
    async_action.load_state(&state::encode(&11_u32));
    assert_eq!(*state.lock().expect("lock"), 11);
    // Restoring task state does not resurrect an in-flight task.
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(async_action.tick(&mut ctx), Status::Success);
}

struct ImmediateTask;

impl AsyncTask for ImmediateTask {
    fn poll(&mut self) -> Status {
        Status::Success
    }

    fn cancel(&mut self) {}
}

#[test]
fn builder_action_and_try_action_with_state_roundtrip() {
    let state = Arc::new(Mutex::new(0_u32));
    let tick_state = Arc::clone(&state);
    let save_state = Arc::clone(&state);
    let load_state = Arc::clone(&state);
    let mut tree = BehaviorTreeBuilder::<()>::new("builder_state")
        .action_with_state(
            "count",
            move |_| {
                *tick_state.lock().expect("lock") += 1;
                Status::Running
            },
            move || save_state.lock().expect("lock").to_le_bytes().to_vec(),
            move |bytes: &[u8]| {
                let Ok(array) = <[u8; 4]>::try_from(bytes) else {
                    return false;
                };
                *load_state.lock().expect("lock") = u32::from_le_bytes(array);
                true
            },
        )
        .build()
        .expect("tree");
    let mut world = ();
    tree.tick(&mut world, Time::ZERO);
    let snapshot = tree.snapshot();
    tree.tick(&mut world, Time::ZERO);
    assert_eq!(*state.lock().expect("lock"), 2);
    tree.restore(&snapshot).expect("restore");
    assert_eq!(*state.lock().expect("lock"), 1);

    let try_state = Arc::new(Mutex::new(9_u32));
    let save_try = {
        let try_state = Arc::clone(&try_state);
        move || try_state.lock().expect("lock").to_le_bytes().to_vec()
    };
    let load_try = {
        let try_state = Arc::clone(&try_state);
        move |bytes: &[u8]| {
            let Ok(array) = <[u8; 4]>::try_from(bytes) else {
                return false;
            };
            *try_state.lock().expect("lock") = u32::from_le_bytes(array);
            true
        }
    };
    let mut try_tree = BehaviorTreeBuilder::<()>::new("try_state")
        .try_action_with_state(
            "try",
            |_| Ok::<Status, &'static str>(Status::Success),
            save_try,
            load_try,
        )
        .build()
        .expect("tree");
    try_tree.tick(&mut world, Time::ZERO);
    let snapshot = try_tree.snapshot();
    *try_state.lock().expect("lock") = 1;
    try_tree.restore(&snapshot).expect("restore");
    assert_eq!(*try_state.lock().expect("lock"), 9);
}
