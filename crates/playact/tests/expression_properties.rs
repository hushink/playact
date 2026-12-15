//! Property smoke tests for the expression and script parsers.

use std::sync::Arc;

use playact::expr::{ExprKeySpec, ExprType, ExprValue, compile, compile_script};
use playact::prelude::*;
use proptest::prelude::*;

fn random_text(max_chars: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 0..=max_chars)
        .prop_map(|chars| chars.into_iter().collect())
}

proptest! {
    #[test]
    fn expression_compiler_handles_arbitrary_text_without_panicking(source in random_text(96)) {
        let keys: Vec<Arc<dyn ExprKeySpec>> = Vec::new();
        let _ = compile(&source, &keys);
    }

    #[test]
    fn script_compiler_handles_arbitrary_text_without_panicking(source in random_text(128)) {
        let keys: Vec<Arc<dyn ExprKeySpec>> = Vec::new();
        let _ = compile_script(&source, &keys);
    }

    #[test]
    fn clamped_float_results_stay_within_bounds(value in -1.0e6_f64..1.0e6_f64) {
        static MIN: Key<f64> = Key::new("test.properties.min");
        static MAX: Key<f64> = Key::new("test.properties.max");
        static VALUE: Key<f64> = Key::new("test.properties.value");
        let keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(MIN), Arc::new(MAX), Arc::new(VALUE)];
        let script = compile_script(
            "test.properties.value = clamp(test.properties.value, test.properties.min, test.properties.max);",
            &keys,
        )
        .expect("compile clamp script");
        let mut board = Blackboard::new();
        board.set(&MIN, -10.0);
        board.set(&MAX, 10.0);
        board.set(&VALUE, value);
        script.execute(&mut board).expect("execute clamp script");
        let clamped = board.get(&VALUE).copied().expect("clamped value");
        prop_assert!((-10.0..=10.0).contains(&clamped));
    }
}

#[test]
fn compile_builtin_types_are_stable() {
    let float = compile("max(1, 2.5)", &[]).expect("compile float max");
    assert_eq!(float.result_type(), ExprType::Float);
    let int = compile("max(1, 2)", &[]).expect("compile int max");
    assert_eq!(int.result_type(), ExprType::Int);
    let value = compile("floor(2.9)", &[])
        .expect("compile floor")
        .eval(&Blackboard::new())
        .expect("evaluate floor");
    assert_eq!(value, ExprValue::Float(2.0));
}
