//! Configuration format detection and parsing.

use std::path::Path;

use playact::config::{ConfigError, TreeSpec};
use serde_json::Value;

/// Supported configuration formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Toml,
    Yaml,
    Ron,
}

impl Format {
    /// Selects a format from a file extension.
    ///
    /// # Errors
    ///
    /// Returns a message for missing or unsupported extensions.
    pub fn from_path(path: &Path) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("json") => Ok(Self::Json),
            Some("toml") => Ok(Self::Toml),
            Some("yaml" | "yml") => Ok(Self::Yaml),
            Some("ron") => Ok(Self::Ron),
            Some(other) => Err(format!(
                "unsupported extension `.{other}`; expected .json, .toml, .yaml, .yml, or .ron"
            )),
            None => Err(String::from(
                "configuration path has no extension; expected .json, .toml, .yaml, .yml, or .ron",
            )),
        }
    }

    /// Parses a format name such as `json`, `toml`, `yaml`, `yml`, or `ron`.
    ///
    /// # Errors
    ///
    /// Returns a message for an unsupported format name.
    pub fn from_name(name: &str) -> Result<Self, String> {
        match name.to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "toml" => Ok(Self::Toml),
            "yaml" | "yml" => Ok(Self::Yaml),
            "ron" => Ok(Self::Ron),
            _ => Err(format!(
                "unsupported format `{name}`; expected json, toml, yaml, yml, or ron"
            )),
        }
    }

    /// Human-readable format name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Ron => "RON",
        }
    }

    /// Preferred file extension for this format.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Toml => "toml",
            Self::Yaml => "yaml",
            Self::Ron => "ron",
        }
    }

    /// Parses into a generic JSON value for schema validation.
    ///
    /// # Errors
    ///
    /// Returns the format parser's message.
    pub fn parse_document(self, text: &str) -> Result<Value, String> {
        match self {
            Self::Json => serde_json::from_str(text).map_err(|error| error.to_string()),
            Self::Toml => {
                let value: toml::Value = toml::from_str(text).map_err(|error| error.to_string())?;
                reject_non_finite_toml(&value)?;
                serde_json::to_value(value).map_err(|error| error.to_string())
            }
            Self::Yaml => {
                playact::config::check_yaml_aliases(text).map_err(|error| error.to_string())?;
                let value: serde_yaml_ng::Value =
                    serde_yaml_ng::from_str(text).map_err(|error| error.to_string())?;
                reject_non_finite_yaml(&value)?;
                serde_json::to_value(value).map_err(|error| error.to_string())
            }
            Self::Ron => ron::from_str(text).map_err(|error| error.to_string()),
        }
    }

    /// Parses into a `TreeSpec` with the matching library constructor.
    ///
    /// # Errors
    ///
    /// Returns the configuration parser's error.
    pub fn parse_spec(self, text: &str) -> Result<TreeSpec, ConfigError> {
        match self {
            Self::Json => TreeSpec::from_json_str(text),
            Self::Toml => TreeSpec::from_toml_str(text),
            Self::Yaml => TreeSpec::from_yaml_str(text),
            Self::Ron => TreeSpec::from_ron_str(text),
        }
    }

    /// Serializes a parsed configuration document in this format.
    ///
    /// This preserves which optional fields were present instead of expanding
    /// them to nulls. A trailing newline is always added.
    ///
    /// # Errors
    ///
    /// Returns the format serializer's message.
    pub fn serialize_document(self, document: &Value) -> Result<Vec<u8>, String> {
        let text = match self {
            Self::Json => serde_json::to_string_pretty(document).map_err(|error| error.to_string()),
            Self::Toml => toml::to_string_pretty(document).map_err(|error| error.to_string()),
            Self::Yaml => serde_yaml_ng::to_string(document).map_err(|error| error.to_string()),
            Self::Ron => ron::ser::to_string_pretty(document, ron::ser::PrettyConfig::default())
                .map_err(|error| error.to_string()),
        }?;
        Ok(ensure_newline(text))
    }

    /// Serializes a `TreeSpec` in this format.
    ///
    /// # Errors
    ///
    /// Returns the format serializer's message.
    pub fn serialize_spec(self, spec: &TreeSpec) -> Result<Vec<u8>, String> {
        let bytes = match self {
            Self::Json => serde_json::to_vec_pretty(spec).map_err(|error| error.to_string()),
            Self::Toml => serialize_toml(spec),
            Self::Yaml => serde_yaml_ng::to_string(spec)
                .map(String::into_bytes)
                .map_err(|error| error.to_string()),
            Self::Ron => ron::ser::to_string_pretty(spec, ron::ser::PrettyConfig::default())
                .map(String::into_bytes)
                .map_err(|error| error.to_string()),
        }?;
        Ok(ensure_newline_bytes(bytes))
    }

    /// Serializes the document for `fmt`.
    ///
    /// RON's generic map syntax does not deserialize as a `TreeSpec`, so RON
    /// formatting uses the parsed spec instead. Other formats preserve the
    /// original field presence.
    ///
    /// # Errors
    ///
    /// Returns the format serializer's message.
    pub fn format_config(self, document: &Value, spec: &TreeSpec) -> Result<Vec<u8>, String> {
        match self {
            Self::Ron => self.serialize_spec(spec),
            _ => self.serialize_document(document),
        }
    }
}

fn ensure_newline(mut text: String) -> Vec<u8> {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.into_bytes()
}

fn ensure_newline_bytes(mut bytes: Vec<u8>) -> Vec<u8> {
    if !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    bytes
}

fn serialize_toml(spec: &TreeSpec) -> Result<Vec<u8>, String> {
    let value = serde_json::to_value(spec).map_err(|error| error.to_string())?;
    let value = strip_nulls(value)?;
    let value: toml::Value = serde_json::from_value(value)
        .map_err(|error| format!("TOML cannot represent this configuration: {error}"))?;
    toml::to_string_pretty(&value)
        .map(String::into_bytes)
        .map_err(|error| error.to_string())
}

fn strip_nulls(value: Value) -> Result<Value, String> {
    match value {
        Value::Object(object) => {
            let mut cleaned = serde_json::Map::new();
            for (key, value) in object {
                if !value.is_null() {
                    cleaned.insert(key, strip_nulls(value)?);
                }
            }
            Ok(Value::Object(cleaned))
        }
        Value::Array(values) => values
            .into_iter()
            .map(strip_nulls)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Null => Err(String::from("TOML cannot represent null values")),
        other => Ok(other),
    }
}

fn non_finite_message() -> String {
    String::from("non-finite floating point values (NaN or infinity) are not supported")
}

fn reject_non_finite_toml(value: &toml::Value) -> Result<(), String> {
    match value {
        toml::Value::Float(number) if !number.is_finite() => Err(non_finite_message()),
        toml::Value::Array(items) => {
            for item in items {
                reject_non_finite_toml(item)?;
            }
            Ok(())
        }
        toml::Value::Table(table) => {
            for value in table.values() {
                reject_non_finite_toml(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn reject_non_finite_yaml(value: &serde_yaml_ng::Value) -> Result<(), String> {
    match value {
        serde_yaml_ng::Value::Number(number)
            if number.as_f64().is_some_and(|value| !value.is_finite()) =>
        {
            Err(non_finite_message())
        }
        serde_yaml_ng::Value::Sequence(items) => {
            for item in items {
                reject_non_finite_yaml(item)?;
            }
            Ok(())
        }
        serde_yaml_ng::Value::Mapping(mapping) => {
            for (_, value) in mapping {
                reject_non_finite_yaml(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_extensions() {
        assert_eq!(Format::from_path(Path::new("tree.JSON")), Ok(Format::Json));
        assert_eq!(Format::from_path(Path::new("tree.toml")), Ok(Format::Toml));
        assert_eq!(Format::from_path(Path::new("tree.yml")), Ok(Format::Yaml));
        assert_eq!(Format::from_path(Path::new("tree.ron")), Ok(Format::Ron));
        assert!(Format::from_path(Path::new("tree.txt")).is_err());
        assert!(Format::from_path(Path::new("tree")).is_err());
    }

    #[test]
    fn serializes_documents_back_into_parseable_specs() {
        let cases = [
            (
                Format::Json,
                r#"{"version":1,"root":{"type":"action","name":"wait"}}"#,
            ),
            (
                Format::Toml,
                "version = 1\n[root]\ntype = \"action\"\nname = \"wait\"\n",
            ),
            (
                Format::Yaml,
                "version: 1\nroot:\n  type: action\n  name: wait\n",
            ),
            (
                Format::Ron,
                "(version: 1, root: (type: \"action\", name: \"wait\"))",
            ),
        ];
        for (format, text) in cases {
            let document = format.parse_document(text).expect("parse document");
            let spec = format.parse_spec(text).expect("parse spec");
            let bytes = format
                .format_config(&document, &spec)
                .unwrap_or_else(|error| panic!("{format:?}: {error}"));
            let output = std::str::from_utf8(&bytes).expect("UTF-8 output");
            format
                .parse_spec(output)
                .unwrap_or_else(|error| panic!("{format:?}: {error}\n{output}"));
            assert!(output.ends_with('\n'), "{format:?}");
        }
    }

    #[test]
    fn serializes_specs_in_all_formats() {
        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"action","name":"wait"}}"#)
            .expect("valid TreeSpec");
        for format in [Format::Json, Format::Toml, Format::Yaml, Format::Ron] {
            let bytes = format
                .serialize_spec(&spec)
                .unwrap_or_else(|error| panic!("{format:?}: {error}"));
            let text = std::str::from_utf8(&bytes).expect("UTF-8 output");
            let reparsed = format
                .parse_spec(text)
                .unwrap_or_else(|error| panic!("{format:?}: {error}\n{text}"));
            assert_eq!(reparsed.version, spec.version, "{format:?}");
        }
    }

    #[test]
    fn parses_names_and_prefers_canonical_extensions() {
        assert_eq!(Format::from_name("JSON"), Ok(Format::Json));
        assert_eq!(Format::from_name("toml"), Ok(Format::Toml));
        assert_eq!(Format::from_name("yml"), Ok(Format::Yaml));
        assert_eq!(Format::from_name("ron"), Ok(Format::Ron));
        assert!(Format::from_name("xml").is_err());
        for format in [Format::Json, Format::Toml, Format::Yaml, Format::Ron] {
            assert_eq!(
                Format::from_path(Path::new(&format!("tree.{}", format.extension()))),
                Ok(format)
            );
        }
    }

    #[test]
    fn rejects_yaml_aliases_in_documents() {
        let yaml = "root: &a ok\nother: *a\n";
        let error = Format::Yaml
            .parse_document(yaml)
            .expect_err("alias rejected");
        assert!(error.contains("alias"), "{error}");
    }

    #[test]
    fn parses_all_formats_into_specs() {
        let cases = [
            (Format::Json, r#"{"root":{"type":"action","name":"wait"}}"#),
            (
                Format::Toml,
                "version = 1\n[root]\ntype = \"action\"\nname = \"wait\"\n",
            ),
            (
                Format::Yaml,
                "version: 1\nroot:\n  type: action\n  name: wait\n",
            ),
            (
                Format::Ron,
                "(version: 1, root: (type: \"action\", name: \"wait\"))",
            ),
        ];
        for (format, text) in cases {
            let document = format
                .parse_document(text)
                .unwrap_or_else(|error| panic!("{format:?}: {error}"));
            assert!(document.get("root").is_some(), "{format:?}");
            let spec = format
                .parse_spec(text)
                .unwrap_or_else(|error| panic!("{format:?}: {error}"));
            assert_eq!(spec.version, 1, "{format:?}");
        }
    }
}
