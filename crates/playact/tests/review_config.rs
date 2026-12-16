//! Regression tests for configuration, parsing, registry, and remote-loading
//! issues found during code review.

#[cfg(all(feature = "config", feature = "yaml"))]
#[test]
fn yaml_alias_behind_bom_is_rejected() {
    use playact::config::TreeSpec;

    let yaml = "{version: 1, root: &a {type: action, name: ok}, services: [\n\u{feff}*a\n]}";
    let error = TreeSpec::from_yaml_str(yaml).expect_err("BOM-prefixed alias must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("alias") || message.contains("BOM") || message.contains("FEFF"),
        "{message}"
    );
}

#[cfg(feature = "config")]
#[test]
fn trailing_json_data_is_rejected() {
    use playact::config::TreeSpec;

    let error = TreeSpec::from_json_str(r#"{"version":1,"root":{"type":"succeed"}} junk"#)
        .expect_err("trailing JSON data must be rejected");
    assert!(!error.to_string().is_empty());
    assert!(
        TreeSpec::from_json_str(r#"{"version":1,"root":{"type":"succeed"}}"#).is_ok(),
        "a valid document still parses"
    );
}

#[cfg(feature = "config")]
#[test]
fn validate_checks_service_timings_length() {
    use playact::config::{TreeSpec, ValidationLimits};

    let spec = TreeSpec::from_json_str(
        r#"{"version":1,"root":{"type":"succeed"},"services":[{"type":"succeed"}],"service_timings":[{"interval_ms":1},{"interval_ms":2}]}"#,
    )
    .expect("parse spec");
    let error = spec
        .validate(&ValidationLimits::default())
        .expect_err("mismatched service_timings must fail validation");
    assert!(error.to_string().contains("service_timings"), "{error}");
}

#[cfg(feature = "config")]
#[test]
fn service_initial_delay_works_without_interval() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use playact::config::{NodeRegistry, TreeSpec};
    use playact::prelude::*;

    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_action = Arc::clone(&calls);
    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("mark", move |_| {
            let calls = Arc::clone(&calls_in_action);
            move |_: &mut Context<'_, ()>| {
                calls.fetch_add(1, Ordering::Relaxed);
                Status::Success
            }
        })
        .expect("register mark");
    let spec = TreeSpec::from_json_str(
        r#"{"version":1,"root":{"type":"succeed"},"services":[{"type":"action","name":"mark"}],"service_timings":[{"initial_delay_ms":100}]}"#,
    )
    .expect("parse spec");
    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "delayed service ran early"
    );
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[cfg(feature = "config")]
#[test]
fn key_alias_collisions_and_cycles_are_rejected() {
    use playact::config::NodeRegistry;
    use playact::prelude::*;

    let mut registry = NodeRegistry::<()>::new();
    registry
        .key_alias("hp", "stats.hp")
        .expect("register alias");
    assert!(
        registry.compare_key(Key::<i32>::new("hp")).is_err(),
        "a later key registration must not shadow an existing alias"
    );

    let mut registry = NodeRegistry::<()>::new();
    registry.key_alias("a", "b").expect("register alias a");
    assert!(
        registry.key_alias("b", "a").is_err(),
        "alias cycles must be rejected"
    );
    assert!(
        registry.key_alias("self", "self").is_err(),
        "self aliases must be rejected"
    );
}

#[cfg(feature = "config")]
#[test]
fn precondition_specs_reject_unknown_fields() {
    use playact::config::TreeSpec;

    let error = TreeSpec::from_json_str(
        r#"{"version":1,"root":{"type":"preconditioned","skip_if":{"condition":"x","parms":{}},"child":{"type":"succeed"}}}"#,
    )
    .expect_err("unknown field in precondition spec must be rejected");
    assert!(!error.to_string().is_empty());
}

#[cfg(all(feature = "config", feature = "schema"))]
#[test]
fn schema_includes_key_aliases_and_precondition_names() {
    use playact::config::NodeRegistry;
    use playact::prelude::*;

    let mut registry = NodeRegistry::<()>::new();
    registry
        .predicate::<()>("always_skip", |_| |_: &Context<'_, ()>| true)
        .expect("predicate");
    registry
        .action::<()>("mark", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("action");
    registry
        .switch_key(Key::<u32>::new("stats.phase"))
        .expect("switch key");
    registry
        .key_alias("phase", "stats.phase")
        .expect("key alias");
    let schema = registry.json_schema();

    let expr_variants = schema
        .pointer("/$defs/PreconditionExprSpec/anyOf")
        .and_then(serde_json::Value::as_array)
        .expect("PreconditionExprSpec anyOf");
    let condition_names = expr_variants
        .iter()
        .find_map(|variant| variant.pointer("/properties/condition/enum"))
        .and_then(serde_json::Value::as_array)
        .expect("precondition condition enum");
    assert!(
        condition_names
            .iter()
            .any(|value| value.as_str() == Some("always_skip")),
        "predicate name missing from schema: {condition_names:?}"
    );

    let action_variants = schema
        .pointer("/$defs/PreconditionActionSpec/anyOf")
        .and_then(serde_json::Value::as_array)
        .expect("PreconditionActionSpec anyOf");
    let action_names = action_variants
        .iter()
        .find_map(|variant| variant.pointer("/properties/action/enum"))
        .and_then(serde_json::Value::as_array)
        .expect("precondition action enum");
    assert!(
        action_names
            .iter()
            .any(|value| value.as_str() == Some("mark")),
        "action name missing from schema: {action_names:?}"
    );

    let switch_names = schema
        .pointer("/$defs/SpecNode/oneOf")
        .and_then(serde_json::Value::as_array)
        .and_then(|variants| {
            variants.iter().find(|variant| {
                variant
                    .pointer("/properties/type/const")
                    .and_then(serde_json::Value::as_str)
                    == Some("switch")
            })
        })
        .and_then(|variant| variant.pointer("/properties/key/enum"))
        .and_then(serde_json::Value::as_array)
        .expect("switch key enum");
    assert!(
        switch_names
            .iter()
            .any(|value| value.as_str() == Some("phase")),
        "key alias missing from schema: {switch_names:?}"
    );
}

#[cfg(feature = "remote-config")]
#[test]
fn remote_http_error_redacts_credentials_and_query_tokens() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use playact::config::NodeRegistry;
    use playact::remote_config::RemoteTreeLoader;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind server");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let url = format!(
        "http://user:secretpass@127.0.0.1:{}/tree.json?token=topsecret",
        address.port()
    );
    let Err(error) = RemoteTreeLoader::<()>::json(url, NodeRegistry::<()>::new()) else {
        panic!("HTTP 500 must fail");
    };
    let text = error.to_string();
    assert!(!text.contains("secretpass"), "{text}");
    assert!(!text.contains("topsecret"), "{text}");
}
