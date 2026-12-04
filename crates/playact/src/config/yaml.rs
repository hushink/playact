//! YAML input hardening.
//!
//! `serde_yaml_ng` resolves aliases while deserializing. Its built-in limit
//! bounds the number of alias jumps, not the size of the expanded value, so a
//! small document can materialize an arbitrarily large tree before any
//! validation runs. Configuration documents use `include` for reuse; aliases
//! are therefore rejected in untrusted input.

use super::ConfigError;

/// Rejects YAML aliases (`*name`) before deserialization.
///
/// The scan is lexical and deliberately conservative: quoted scalars,
/// comments, and block scalar contents are ignored. A plain scalar
/// continuation line that begins with `*` can be rejected; quote such values.
///
/// # Errors
///
/// Returns a [`ConfigError`] naming the line of the first alias.
pub fn check_yaml_aliases(input: &str) -> Result<(), ConfigError> {
    let mut quote: Option<char> = None;
    let mut block_scalar_parent: Option<usize> = None;

    for (line_index, raw_line) in input.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let indent = line.chars().take_while(|ch| *ch == ' ').count();

        if let Some(parent) = block_scalar_parent {
            if line.trim().is_empty() || indent > parent {
                continue;
            }
            block_scalar_parent = None;
        }

        let chars: Vec<char> = line.chars().collect();
        let mut previous_significant: Option<char> = None;
        let mut index = 0;

        while index < chars.len() {
            let ch = chars[index];

            if let Some(active_quote) = quote {
                if active_quote == '"' && ch == '\\' {
                    index += 2;
                    continue;
                }
                if ch == active_quote {
                    if active_quote == '\'' && chars.get(index + 1) == Some(&'\'') {
                        index += 2;
                        continue;
                    }
                    quote = None;
                    previous_significant = Some(active_quote);
                }
                index += 1;
                continue;
            }

            match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    previous_significant = Some(ch);
                }
                '#' if index == 0 || chars[index - 1].is_whitespace() => break,
                '|' | '>' if block_scalar_start(&chars, index, previous_significant) => {
                    block_scalar_parent = Some(indent);
                    break;
                }
                '*' if alias_indicator(&chars, index, previous_significant) => {
                    let name: String = chars[index + 1..]
                        .iter()
                        .take_while(|ch| is_anchor_char(**ch))
                        .collect();
                    return Err(ConfigError::new(format!(
                        "YAML alias `*{name}` on line {} is not supported; use `include` or repeat the value",
                        line_index + 1
                    )));
                }
                _ => {}
            }

            if !ch.is_whitespace() {
                previous_significant = Some(ch);
            }
            index += 1;
        }
    }

    Ok(())
}

fn block_scalar_start(chars: &[char], index: usize, previous: Option<char>) -> bool {
    if !matches!(previous, None | Some(':') | Some('-') | Some('?')) {
        return false;
    }

    let mut rest = index + 1;
    if matches!(chars.get(rest), Some('+') | Some('-')) {
        rest += 1;
    }
    if matches!(chars.get(rest), Some(ch) if ch.is_ascii_digit()) {
        rest += 1;
    }
    while chars.get(rest).is_some_and(|ch| ch.is_whitespace()) {
        rest += 1;
    }

    rest == chars.len() || chars[rest] == '#'
}

fn alias_indicator(chars: &[char], index: usize, previous: Option<char>) -> bool {
    let Some(next) = chars.get(index + 1) else {
        return false;
    };
    if !is_anchor_char(*next) {
        return false;
    }
    matches!(
        previous,
        None | Some('[') | Some('{') | Some(',') | Some(':') | Some('-') | Some('?')
    )
}

fn is_anchor_char(ch: char) -> bool {
    !ch.is_whitespace() && !matches!(ch, '[' | ']' | '{' | '}' | ',' | '#')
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
}
