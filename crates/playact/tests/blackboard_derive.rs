//! Tests for `#[derive(BlackboardState)]`.

#![cfg(feature = "macros")]

use playact::prelude::*;

#[derive(Clone, Debug, PartialEq, playact::BlackboardState)]
#[blackboard(prefix = "combat")]
struct CombatState {
    hp: i32,
    #[blackboard(rename = "max_hp")]
    max_hp: i32,
    alive: bool,
}

#[derive(Clone, Debug, PartialEq, playact::BlackboardState)]
struct LocalState {
    value: u8,
}

#[test]
fn blackboard_state_derives_keys_and_roundtrips() {
    assert_eq!(CombatState::HP.name(), "combat.hp");
    assert_eq!(CombatState::MAX_HP.name(), "combat.max_hp");
    assert_eq!(CombatState::ALIVE.name(), "combat.alive");
    assert!(LocalState::VALUE.name().contains("LocalState.value"));

    let state = CombatState {
        hp: 42,
        max_hp: 100,
        alive: true,
    };
    let mut board = Blackboard::new();
    state.write_to(&mut board);
    assert_eq!(board.get(&CombatState::HP), Some(&42));
    assert_eq!(board.get(&CombatState::MAX_HP), Some(&100));
    assert_eq!(board.get(&CombatState::ALIVE), Some(&true));
    assert_eq!(CombatState::read_from(&board), Some(state));

    board.remove(&CombatState::ALIVE);
    assert_eq!(CombatState::read_from(&board), None);
}
