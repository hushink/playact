//! Deterministic parser-boundary tests for untrusted input.
//!
//! These tests are a lightweight, always-on substitute for a fuzzing harness:
//! they exercise configuration, YAML alias scanning, and snapshot JSON with
//! pseudo-random text, and verify that deeply nested documents are rejected by
//! the parsers instead of overflowing the stack.

#![cfg(feature = "config")]

use playact::config::TreeSpec;
#[cfg(feature = "yaml")]
use playact::config::check_yaml_aliases;
#[cfg(feature = "snapshot-serde")]
use playact::snapshot::{NodeIdSnapshot, TreeSnapshot};

/// Small deterministic PRNG; the exact sequence is irrelevant, only stability.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn below(&mut self, upper: usize) -> usize {
        (self.next() % upper as u64) as usize
    }
}

const ALPHABET: &[char] = &[
    '{', '}', '[', ']', '(', ')', '"', '\'', ':', ';', ',', '*', '&', '#', '|', '>', '!', '?', '-',
    '=', '\\', '/', ' ', '\n', '\r', '\t', 'a', 'z', '0', '9', 'é', '名',
];

fn random_text(rng: &mut Lcg, max_len: usize) -> String {
    let len = rng.below(max_len + 1);
    (0..len)
        .map(|_| ALPHABET[rng.below(ALPHABET.len())])
        .collect()
}

#[test]
fn config_parsers_never_panic_on_random_text() {
    let mut rng = Lcg::new(0x5EED_1234_5678_9ABC);
    for _ in 0..500 {
        let input = random_text(&mut rng, 96);
        let _ = TreeSpec::from_json_str(&input);
        #[cfg(feature = "toml")]
        let _ = TreeSpec::from_toml_str(&input);
        #[cfg(feature = "yaml")]
        {
            let _ = check_yaml_aliases(&input);
            let _ = TreeSpec::from_yaml_str(&input);
        }
        #[cfg(feature = "ron")]
        let _ = TreeSpec::from_ron_str(&input);
    }
}

#[cfg(feature = "snapshot-serde")]
#[test]
fn snapshot_json_parsers_never_panic_on_random_text() {
    let mut rng = Lcg::new(0xC0FF_EE00_1234_5678);
    for _ in 0..500 {
        let input = random_text(&mut rng, 96);
        let _ = TreeSnapshot::from_json(&input);
        let _ = NodeIdSnapshot::from_json(&input);
    }
}

#[test]
fn deeply_nested_configs_are_rejected_without_overflow() {
    const DEPTH: usize = 1_024;

    let mut json = String::from(r#"{"version":1,"root":"#);
    for _ in 0..DEPTH {
        json.push_str(r#"{"type":"sequence","children":["#);
    }
    json.push_str(r#"{"type":"action","name":"ok"}"#);
    for _ in 0..DEPTH {
        json.push_str("]}");
    }
    json.push('}');
    assert!(
        TreeSpec::from_json_str(&json).is_err(),
        "serde_json must reject nesting beyond its recursion limit"
    );

    #[cfg(feature = "yaml")]
    {
        let mut yaml = String::from("version: 1\nroot: ");
        for _ in 0..DEPTH {
            yaml.push_str("{type: sequence, children: [");
        }
        yaml.push_str("{type: action, name: ok}");
        for _ in 0..DEPTH {
            yaml.push_str("]}");
        }
        assert!(
            TreeSpec::from_yaml_str(&yaml).is_err(),
            "YAML must reject nesting beyond its recursion limit"
        );
    }

    #[cfg(feature = "ron")]
    {
        let mut ron = String::from("(version:1,root:");
        for _ in 0..DEPTH {
            ron.push_str(r#"(type:"sequence",children:["#);
        }
        ron.push_str(r#"(type:"action",name:"ok")"#);
        for _ in 0..DEPTH {
            ron.push_str("])");
        }
        ron.push(')');
        assert!(
            TreeSpec::from_ron_str(&ron).is_err(),
            "RON must reject nesting beyond its recursion limit"
        );
    }

    #[cfg(feature = "toml")]
    {
        let mut toml = String::from("version = 1\nroot = ");
        for _ in 0..DEPTH {
            toml.push_str(r#"{ type = "sequence", children = ["#);
        }
        toml.push_str(r#"{ type = "action", name = "ok" }"#);
        for _ in 0..DEPTH {
            toml.push_str("] }");
        }
        assert!(
            TreeSpec::from_toml_str(&toml).is_err(),
            "TOML must reject nesting beyond its recursion limit"
        );
    }
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_alias_indicator_positions_are_rejected() {
    let cases = [
        "*alias\n",
        "root: *alias\n",
        "root:\r\n  *alias\r\n",
        "- *alias\n",
        "root: {key: *alias}\n",
        "root: {*alias: value}\n",
        "root: [item,*alias]\n",
        "root: [\n  *alias\n]\n",
        "root:\n  ? *alias\n  : value\n",
        "--- *alias\n",
        "root: *名\n",
    ];

    for case in cases {
        let error = check_yaml_aliases(case).expect_err(case);
        assert!(
            error.to_string().contains("alias"),
            "{case:?}: unexpected error: {error}"
        );
    }
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_tagged_alias_is_invalid() {
    // A tag cannot be attached to an alias node; if the parser ever starts
    // accepting this form, the lexical alias guard must reject it instead.
    let yaml = r#"
version: 1
root:
  type: sequence
  children:
    - &big
      type: action
      name: ok
    - !!map *big
"#;
    assert!(
        TreeSpec::from_yaml_str(yaml).is_err(),
        "a tagged alias must not be expanded"
    );
}
