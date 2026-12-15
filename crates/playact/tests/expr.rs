//! Core expression engine tests.

use std::sync::Arc;

use playact::blackboard::{Blackboard, Key};
use playact::expr::{ExprType, ExprValue, ExprKeySpec, compile};

static HP: Key<i64> = Key::new("test.expr.hp");
static READY: Key<bool> = Key::new("test.expr.ready");
static NAME: Key<String> = Key::new("test.expr.name");

fn keys() -> Vec<Arc<dyn ExprKeySpec>> {
    vec![
        Arc::new(HP) as Arc<dyn ExprKeySpec>,
        Arc::new(READY),
        Arc::new(NAME),
    ]
}

fn eval(source: &str, board: &Blackboard) -> ExprValue {
    compile(source, &keys())
        .expect("compile expression")
        .eval(board)
        .expect("evaluate expression")
}

#[test]
fn literals_and_arithmetic_precedence() {
    let board = Blackboard::new();
    assert_eq!(eval("1 + 2 * 3", &board), ExprValue::Int(7));
    assert_eq!(eval("(1 + 2) * 3", &board), ExprValue::Int(9));
    assert_eq!(eval("1.5 * 2", &board), ExprValue::Float(3.0));
    assert_eq!(eval("-(3 - 5)", &board), ExprValue::Int(2));
    assert_eq!(eval("7 % 3", &board), ExprValue::Int(1));
    assert_eq!(eval("!false && true", &board), ExprValue::Bool(true));
    assert_eq!(eval("\"a\" == \"a\"", &board), ExprValue::Bool(true));
    assert_eq!(
        eval("2 < 2.5 && 2.5 <= 3.0", &board),
        ExprValue::Bool(true)
    );
    assert_eq!(eval("true || false", &board), ExprValue::Bool(true));
}

#[test]
fn reads_registered_typed_keys_from_the_blackboard() {
    let mut board = Blackboard::new();
    board.set(&HP, 20_i64);
    board.set(&READY, true);
    board.set(&NAME, String::from("goblin"));

    assert_eq!(
        eval("test.expr.hp < 30 && test.expr.ready", &board),
        ExprValue::Bool(true)
    );
    assert_eq!(
        eval("test.expr.name == \"goblin\"", &board),
        ExprValue::Bool(true)
    );

    board.set(&HP, 40_i64);
    assert_eq!(
        eval("test.expr.hp < 30 && test.expr.ready", &board),
        ExprValue::Bool(false)
    );
}

#[test]
fn missing_key_is_a_runtime_error() {
    let board = Blackboard::new();
    let compiled = compile("test.expr.hp < 30", &keys()).expect("compile");
    assert!(compiled.eval(&board).is_err());

    // Short-circuiting must not evaluate the missing right-hand side.
    let mut board = Blackboard::new();
    board.set(&READY, false);
    assert_eq!(
        eval("test.expr.ready && test.expr.hp < 30", &board),
        ExprValue::Bool(false)
    );
}

#[test]
fn type_errors_are_rejected_at_compile_time() {
    let keys = keys();
    let ok = compile("test.expr.hp + 1", &keys).expect("numeric expression");
    assert_eq!(ok.result_type(), ExprType::Int);

    for source in [
        "test.expr.hp && true",
        "1 + true",
        "!\"text\"",
        "\"a\" < 1",
        "missing_key",
        "",
        "1 +",
        "(1 + 2",
        "1 2",
        "1 $ 2",
    ] {
        assert!(
            compile(source, &keys).is_err(),
            "`{source}` must fail to compile"
        );
    }
}

#[test]
fn runtime_errors_are_reported() {
    let board = Blackboard::new();
    for source in [
        "1 / 0",
        "1 % 0",
        "9223372036854775807 + 1",
        "1e999",
    ] {
        let result = compile(source, &keys()).and_then(|expr| expr.eval(&board));
        assert!(result.is_err(), "`{source}` must fail at runtime or compile");
    }
}

#[test]
fn compile_errors_carry_positions_for_syntax_problems() {
    let keys = keys();
    let error = compile("1 + )", &keys).expect_err("syntax error");
    assert!(error.position().is_some(), "{error}");
    assert!(error.to_string().contains("at"), "{error}");

    let long = format!("{}1{}", "(".repeat(200), ")".repeat(200));
    assert!(compile(&long, &keys).is_err(), "nesting must be bounded");
}

#[test]
fn converts_common_key_value_types() {
    let mut board = Blackboard::new();
    static COUNT: Key<u32> = Key::new("test.expr.count");
    static RATIO: Key<f64> = Key::new("test.expr.ratio");
    board.set(&COUNT, 7_u32);
    board.set(&RATIO, 0.25_f64);
    let keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(COUNT), Arc::new(RATIO)];
    let compiled = compile("test.expr.count * 2 + test.expr.ratio", &keys).expect("compile");
    assert_eq!(compiled.eval(&board), Ok(ExprValue::Float(14.25)));
}
