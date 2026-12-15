//! Blackboard change observers and per-key versions.

use std::sync::{Arc, Mutex};

use playact::blackboard::{Blackboard, BlackboardChange};
use playact::prelude::*;

static A: Key<u32> = Key::new("test.observers.a");
static B: Key<String> = Key::new("test.observers.b");

#[test]
fn listeners_observe_set_replace_remove_and_clear() {
    let events: Arc<Mutex<Vec<BlackboardChange>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let mut board = Blackboard::new();
    let id = board.on_change(move |change| sink.lock().expect("lock").push(change.clone()));

    board.set(&A, 1_u32);
    board.set(&A, 2_u32);
    board.remove(&A);
    board.remove(&A);
    board.set(&B, String::from("x"));
    board.clear_key(&B);
    board.clear_key(&B);
    board.set(&A, 3_u32);
    board.clear();

    let observed = events.lock().expect("lock").clone();
    assert_eq!(observed.len(), 7, "{observed:?}");
    assert!(matches!(
        &observed[0],
        BlackboardChange::Set { key, type_name }
            if *key == A.name() && type_name.contains("u32")
    ));
    assert!(matches!(&observed[1], BlackboardChange::Set { key, .. } if *key == A.name()));
    assert!(matches!(&observed[2], BlackboardChange::Removed { key, .. } if *key == A.name()));
    assert!(matches!(&observed[3], BlackboardChange::Set { key, .. } if *key == B.name()));
    assert!(matches!(&observed[4], BlackboardChange::Removed { key, .. } if *key == B.name()));
    assert!(matches!(&observed[5], BlackboardChange::Set { key, .. } if *key == A.name()));
    assert_eq!(observed[6], BlackboardChange::Cleared);

    assert!(board.remove_listener(id));
    assert!(!board.remove_listener(id));
    board.set(&A, 9_u32);
    assert_eq!(events.lock().expect("lock").len(), 7);
}

#[test]
fn get_or_insert_notifies_only_when_inserting() {
    let events: Arc<Mutex<Vec<BlackboardChange>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let mut board = Blackboard::new();
    board.on_change(move |change| sink.lock().expect("lock").push(change.clone()));

    assert_eq!(*board.get_or_insert_with(&A, || 5), 5);
    assert_eq!(*board.get_or_insert_with(&A, || 9), 5);
    let observed = events.lock().expect("lock").clone();
    assert_eq!(observed.len(), 1);
    assert!(matches!(&observed[0], BlackboardChange::Set { .. }));
}

#[test]
fn listeners_do_not_see_changes_made_before_registration() {
    let mut board = Blackboard::new();
    board.set(&A, 1_u32);
    let seen = Arc::new(Mutex::new(0_usize));
    let counter = Arc::clone(&seen);
    board.on_change(move |_| *counter.lock().expect("lock") += 1);
    board.set(&B, String::from("y"));
    assert_eq!(*seen.lock().expect("lock"), 1);
}

#[test]
fn key_versions_advance_only_for_changed_keys() {
    let mut board = Blackboard::new();
    let initial_a = board.key_version(&A);
    let initial_b = board.key_version(&B);
    assert_eq!(initial_a, 0);
    assert_eq!(initial_b, 0);
    assert_eq!(board.revision(), 0);

    board.set(&A, 1_u32);
    let after_a = board.key_version(&A);
    assert!(after_a > initial_a);
    assert_eq!(board.key_version(&B), initial_b);
    assert!(board.revision() > 0);

    board.set(&B, String::from("y"));
    assert_eq!(board.key_version(&A), after_a);
    assert!(board.key_version(&B) > initial_b);

    let before_remove = board.key_version(&A);
    board.remove(&A);
    assert!(board.key_version(&A) > before_remove);

    let before_clear = board.key_version(&B);
    board.set(&A, 2_u32);
    board.clear();
    assert!(board.key_version(&B) > before_clear);
    assert!(board.key_version(&A) > 0);
}

#[test]
fn multiple_listeners_run_in_registration_order() {
    let order: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let first = Arc::clone(&order);
    let second = Arc::clone(&order);
    let mut board = Blackboard::new();
    board.on_change(move |_| first.lock().expect("lock").push(1));
    board.on_change(move |_| second.lock().expect("lock").push(2));
    board.set(&A, 1_u32);
    assert_eq!(*order.lock().expect("lock"), vec![1, 2]);
}

#[test]
fn blackboard_remains_send_with_listeners() {
    fn assert_send<T: Send>() {}
    assert_send::<Blackboard>();
}
