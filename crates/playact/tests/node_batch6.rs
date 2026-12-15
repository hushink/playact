//! Batch 6: expression script control flow and bounded execution.

use std::sync::Arc;

use playact::expr::{ExprKeySpec, compile_script};
use playact::prelude::*;

static HP: Key<i32> = Key::new("test.batch6.hp");
static COUNT: Key<i32> = Key::new("test.batch6.count");

fn keys() -> Vec<Arc<dyn ExprKeySpec>> {
    vec![Arc::new(HP), Arc::new(COUNT)]
}

#[test]
fn expr_script_if_else_and_else_if_select_branches() {
    let script = compile_script(
        r#"
        if (test.batch6.hp < 10) {
            test.batch6.hp = test.batch6.hp + 100;
        } else if (test.batch6.hp < 20) {
            test.batch6.hp = test.batch6.hp + 50;
        } else {
            test.batch6.hp = 0;
        }
        "#,
        &keys(),
    )
    .expect("compile if script");
    assert!(script.source().contains("else if"));
    assert!(script.statement_count() >= 4);

    let mut board = Blackboard::new();
    board.set(&HP, 5);
    script.execute(&mut board).expect("execute low");
    assert_eq!(board.get(&HP), Some(&105));

    board.set(&HP, 15);
    script.execute(&mut board).expect("execute mid");
    assert_eq!(board.get(&HP), Some(&65));

    board.set(&HP, 30);
    script.execute(&mut board).expect("execute high");
    assert_eq!(board.get(&HP), Some(&0));

    let without_else = compile_script("if (test.batch6.hp < 0) { test.batch6.hp = 1 }", &keys())
        .expect("compile block without semicolon");
    board.set(&HP, 7);
    without_else.execute(&mut board).expect("execute false");
    assert_eq!(board.get(&HP), Some(&7));

    let nested = compile_script(
        r#"
        if (test.batch6.hp > 0) {
            if (test.batch6.hp > 10) {
                test.batch6.count = 2;
            } else {
                test.batch6.count = 1;
            }
        }
        "#,
        &keys(),
    )
    .expect("compile nested if");
    board.set(&HP, 5);
    nested.execute(&mut board).expect("execute nested");
    assert_eq!(board.get(&COUNT), Some(&1));
}

#[test]
fn expr_script_while_loops_until_condition_is_false() {
    let script = compile_script(
        r#"
        while (test.batch6.hp > 0) {
            test.batch6.hp = test.batch6.hp - 1;
            test.batch6.count = test.batch6.count + 1;
        }
        "#,
        &keys(),
    )
    .expect("compile while");
    let mut board = Blackboard::new();
    board.set(&HP, 4);
    board.set(&COUNT, 0);
    script.execute(&mut board).expect("execute while");
    assert_eq!(board.get(&HP), Some(&0));
    assert_eq!(board.get(&COUNT), Some(&4));

    board.set(&HP, 0);
    board.set(&COUNT, 9);
    script.execute(&mut board).expect("execute skipped while");
    assert_eq!(board.get(&COUNT), Some(&9));

    let nested = compile_script(
        r#"
        while (test.batch6.hp > 0) {
            if (test.batch6.hp > 2) {
                test.batch6.count = test.batch6.count + 10;
            } else {
                test.batch6.count = test.batch6.count + 1;
            }
            test.batch6.hp = test.batch6.hp - 1;
        }
        "#,
        &keys(),
    )
    .expect("compile nested while");
    board.set(&HP, 4);
    board.set(&COUNT, 0);
    nested.execute(&mut board).expect("execute nested while");
    assert_eq!(board.get(&COUNT), Some(&22));
}

#[test]
fn expr_script_while_is_bounded_by_step_budget() {
    let infinite = compile_script("while (true) { }", &keys()).expect("compile infinite");
    let mut board = Blackboard::new();
    let mut budget = 10usize;
    let error = infinite
        .execute_with_budget(&mut board, &mut budget)
        .expect_err("budget must stop loop");
    assert!(error.message().contains("budget"));
    assert_eq!(budget, 0);

    let script = compile_script("while (true) { }", &keys()).expect("compile");
    let mut tree = BehaviorTreeBuilder::<()>::new("bounded_script")
        .expr_script("spin", script)
        .build()
        .expect("script tree")
        .with_step_budget(7);
    assert_eq!(tree.tick(&mut (), Time::ZERO), Status::Failure);
}

#[test]
fn expr_script_reports_malformed_control_flow() {
    assert!(compile_script("if (true) { test.batch6.hp = 1;", &keys()).is_err());
    assert!(compile_script("while (true test.batch6.hp = 1;", &keys()).is_err());
    assert!(compile_script("else { test.batch6.hp = 1; }", &keys()).is_err());
    assert!(compile_script("if (true) test.batch6.hp = 1;", &keys()).is_err());
    assert!(compile_script("while (test.batch6.hp) { }", &keys()).is_err());
    assert!(compile_script("if (true) { }", &keys()).is_ok());
    assert!(compile_script("{ test.batch6.hp = 1; }", &keys()).is_err());
    assert!(compile_script("test.batch6.hp = 1; }", &keys()).is_err());
}
