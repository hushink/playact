//! YAML input hardening.
//!
//! `serde_yaml_ng` resolves aliases while deserializing. Its built-in limit
//! bounds the number of alias jumps, not the size of the expanded value, so a
//! small document can materialize an arbitrarily large tree before any
//! validation runs. Configuration documents use `include` for reuse; aliases
//! are therefore rejected in untrusted input.
//!
//! The check parses the document into YAML events with `yaml-rust2` and rejects
//! the first `Alias` event. Event parsing happens before alias expansion, so a
//! document cannot amplify memory use before the rejection. This replaces an
//! earlier lexical scan that missed aliases hidden after CR-only line breaks,
//! comments, or quotes inside plain scalars.

use super::ConfigError;
use yaml_rust2::parser::{Event, Parser};

/// Rejects YAML aliases (`*name`) before deserialization.
///
/// The document is parsed into an event stream; the first alias event is
/// rejected. Anchors without aliases remain allowed because they do not amplify
/// the document.
///
/// # Errors
///
/// Returns a [`ConfigError`] naming the line of the first alias, or describing
/// a YAML syntax error.
pub fn check_yaml_aliases(input: &str) -> Result<(), ConfigError> {
    // libyaml, which `serde_yaml_ng` uses, treats NEL, LINE SEPARATOR, and
    // PARAGRAPH SEPARATOR as line breaks (YAML 1.1), and treats U+FEFF as
    // whitespace. yaml-rust2 follows YAML 1.2 and keeps them as ordinary
    // characters, so normalize them here to make both parsers see the same
    // structure (including aliases hidden after a BOM at column 0).
    let normalized: Option<String> = input
        .chars()
        .any(|ch| is_unicode_line_separator(ch) || ch == '\u{feff}')
        .then(|| {
            input
                .chars()
                .map(|ch| match ch {
                    '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
                    '\u{feff}' => ' ',
                    other => other,
                })
                .collect()
        });
    let input = normalized.as_deref().unwrap_or(input);

    let mut parser = Parser::new_from_str(input);
    loop {
        match parser.next_token() {
            Ok((Event::Alias(_), marker)) => {
                return Err(ConfigError::new(format!(
                    "YAML alias on line {} is not supported; use `include` or repeat the value",
                    marker.line()
                )));
            }
            Ok((Event::StreamEnd, _)) => return Ok(()),
            Ok(_) => {}
            Err(error) => {
                let message = error.to_string();
                if message.contains("unknown anchor") || message.contains("alias") {
                    return Err(ConfigError::new(format!(
                        "YAML alias is not supported; use `include` or repeat the value ({message})"
                    )));
                }
                return Err(ConfigError::new(format!(
                    "invalid YAML; aliases are not supported ({message})"
                )));
            }
        }
    }
}

fn is_unicode_line_separator(ch: char) -> bool {
    matches!(ch, '\u{85}' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_block_aliases() {
        let yaml = "root:\n  - &a\n    type: action\n  - *a\n";
        let error = check_yaml_aliases(yaml).expect_err("alias rejected");
        assert!(error.to_string().contains("alias"), "{error}");
    }

    #[test]
    fn rejects_flow_aliases() {
        let error = check_yaml_aliases("root: [*a]\n").expect_err("alias rejected");
        assert!(error.to_string().contains("alias"), "{error}");
    }

    #[test]
    fn ignores_quoted_and_block_scalar_content() {
        let yaml = r#"
name: "a*b"
note: 'x*y'
plain: a * b
script: |
  *not an alias
# comment *also not
"#;
        check_yaml_aliases(yaml).expect("no aliases");
    }

    #[test]
    fn allows_anchors_without_aliases() {
        check_yaml_aliases("name: &n value\n").expect("an anchor alone is not amplification");
    }

    #[test]
    fn rejects_aliases_hidden_after_cr_separated_comment() {
        // YAML treats CR as a line break. A scanner that only splits on LF sees
        // one line that starts with a comment, hiding the alias from the check.
        let yaml = "#x\rroot:\r  type: action\r  name: &a ok\rref: *a\r";
        let error = check_yaml_aliases(yaml).expect_err("alias rejected");
        assert!(error.to_string().contains("alias"), "{error}");
    }

    #[test]
    fn rejects_aliases_after_plain_scalar_quotes() {
        // A quote inside a plain scalar does not open a quoted scalar in YAML,
        // so the alias below is real even though a lexical scanner may treat
        // everything after `don't` as quoted content.
        let yaml = "name: don't\nroot: &a {type: action, name: ok}\nref: *a\n";
        let error = check_yaml_aliases(yaml).expect_err("alias rejected");
        assert!(error.to_string().contains("alias"), "{error}");
    }

    proptest::proptest! {
        #[test]
        fn arbitrary_text_never_panics(text in ".*") {
            let _ = check_yaml_aliases(&text);
        }
    }

    #[test]
    fn rejects_aliases_after_unicode_line_separators() {
        // NEL, LINE SEPARATOR, and PARAGRAPH SEPARATOR also end YAML lines.
        for separator in ['\u{85}', '\u{2028}', '\u{2029}'] {
            let yaml = format!(
                "#x{separator}root: &a {{type: action, name: ok}}{separator}ref: *a{separator}"
            );
            let error = check_yaml_aliases(&yaml).expect_err("alias rejected");
            assert!(error.to_string().contains("alias"), "{error}");
        }
    }
}
