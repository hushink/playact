//! Configuration linting against a TreeSpec JSON Schema.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use playact::config::{MAX_INCLUDE_DEPTH, TreeSpec, ValidationLimits};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::format::Format;

const MAX_NODE_DEPTH: usize = 128;

/// Maximum configuration file size accepted by lint, matching the library's
/// include limit. Reading and parsing a larger file is the first step of a
/// resource-exhaustion attack against CI.
pub(crate) const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Maximum number of included files resolved for one root configuration.
const MAX_INCLUDE_FILES: usize = 256;

/// Error returned by the bounded file readers.
#[derive(Debug)]
pub(crate) enum ReadLimitError {
    /// Opening or reading the file failed.
    Io(std::io::Error),
    /// The file is larger than [`MAX_FILE_BYTES`].
    TooLarge(u64),
    /// The file contained invalid UTF-8.
    InvalidUtf8(std::string::FromUtf8Error),
}

impl fmt::Display for ReadLimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::TooLarge(bytes) => {
                write!(f, "file is {bytes} bytes; limit is {MAX_FILE_BYTES} bytes")
            }
            Self::InvalidUtf8(error) => {
                write!(f, "file is not valid UTF-8: {}", error.utf8_error())
            }
        }
    }
}

impl std::error::Error for ReadLimitError {}

impl From<std::io::Error> for ReadLimitError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub(crate) fn read_limited_bytes(path: &Path) -> Result<Vec<u8>, ReadLimitError> {
    let file = fs::File::open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_file() && metadata.len() > MAX_FILE_BYTES {
        return Err(ReadLimitError::TooLarge(metadata.len()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(ReadLimitError::TooLarge(bytes.len() as u64));
    }
    Ok(bytes)
}

pub(crate) fn read_limited_string(path: &Path) -> Result<String, ReadLimitError> {
    String::from_utf8(read_limited_bytes(path)?).map_err(ReadLimitError::InvalidUtf8)
}

/// One lint finding.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LintIssue {
    /// Origin of the issue, such as `schema`, `parse`, `limits`, `include`, `format`, or `io`.
    pub source: &'static str,
    /// JSON pointer or configuration path, depending on the source.
    pub path: String,
    /// Human-readable message.
    pub message: String,
    /// Included file the issue belongs to, when it is not the root file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl LintIssue {
    pub(crate) fn new(
        source: &'static str,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            source,
            path: path.into(),
            message: message.into(),
            file: None,
        }
    }

    fn in_file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }
}

/// Result of linting one file.
#[derive(Debug, Serialize)]
pub struct LintReport {
    /// File path as provided on the command line.
    pub file: String,
    /// Whether the file and its includes passed every check.
    pub valid: bool,
    /// Findings in reporting order.
    pub issues: Vec<LintIssue>,
    /// Canonical paths of included files, for watch mode.
    #[serde(skip)]
    pub included: Vec<PathBuf>,
    /// Candidate paths of unresolved includes, for watch mode.
    #[serde(skip)]
    pub missing_includes: Vec<PathBuf>,
}

/// Lints each file against `schema`.
///
/// Includes are resolved against `include_base`, or against each root file's
/// parent directory when no base is given.
#[must_use]
pub fn lint_files(
    schema: &Value,
    files: &[PathBuf],
    include_base: Option<&Path>,
) -> Vec<LintReport> {
    files
        .iter()
        .map(|path| lint_file(schema, path, include_base))
        .collect()
}

pub(crate) fn lint_file(schema: &Value, path: &Path, include_base: Option<&Path>) -> LintReport {
    let file = path.display().to_string();
    let mut issues = Vec::new();

    let format = match Format::from_path(path) {
        Ok(format) => format,
        Err(message) => {
            return LintReport {
                file,
                valid: false,
                issues: vec![LintIssue::new("format", "", message)],
                included: Vec::new(),
                missing_includes: Vec::new(),
            };
        }
    };
    let text = match read_limited_string(path) {
        Ok(text) => text,
        Err(ReadLimitError::TooLarge(bytes)) => {
            return LintReport {
                file,
                valid: false,
                issues: vec![LintIssue::new(
                    "limits",
                    "",
                    format!("file is {bytes} bytes; limit is {MAX_FILE_BYTES} bytes"),
                )],
                included: Vec::new(),
                missing_includes: Vec::new(),
            };
        }
        Err(error) => {
            return LintReport {
                file,
                valid: false,
                issues: vec![LintIssue::new("io", "", error.to_string())],
                included: Vec::new(),
                missing_includes: Vec::new(),
            };
        }
    };
    let document = match format.parse_document(&text) {
        Ok(document) => document,
        Err(error) => {
            issues.push(LintIssue::new(
                "parse",
                "",
                format!("invalid {}: {error}", format.name()),
            ));
            return LintReport {
                file,
                valid: false,
                issues,
                included: Vec::new(),
                missing_includes: Vec::new(),
            };
        }
    };
    let limits = ValidationLimits::default();
    let node_count = spec_node_count(&document);
    let over_limit = node_count > limits.max_nodes;
    if over_limit {
        issues.push(LintIssue::new(
            "limits",
            "",
            format!(
                "configuration has {node_count} type-tagged objects; lint limit is {} (stopped before schema checking)",
                limits.max_nodes
            ),
        ));
    } else {
        issues.extend(schema_issues(schema, &document));
    }

    match format.parse_spec(&text) {
        Ok(spec) => {
            if let Err(error) = spec.validate(&limits) {
                issues.push(LintIssue::new(
                    "limits",
                    error.path().unwrap_or(""),
                    error.message(),
                ));
            }
        }
        Err(error) => issues.push(LintIssue::new(
            "parse",
            error.path().unwrap_or(""),
            error.message(),
        )),
    }

    let mut included = Vec::new();
    let mut missing_includes = Vec::new();
    if !over_limit {
        lint_includes(
            schema,
            &document,
            path,
            format,
            include_base,
            node_count,
            &limits,
            &mut issues,
            &mut included,
            &mut missing_includes,
        );
    }

    LintReport {
        file,
        valid: issues.is_empty(),
        issues,
        included,
        missing_includes,
    }
}

/// Counts configuration-like objects carrying a string `type` field anywhere
/// in the raw document, including inside action `params`.
///
/// This is a conservative document-size budget checked before schema
/// validation, which is the expensive part of linting: an oversized document
/// must be rejected instead of compiling one schema per node first.
fn spec_node_count(document: &Value) -> usize {
    let mut count = 0usize;
    let mut stack = vec![document];
    while let Some(value) = stack.pop() {
        match value {
            Value::Array(items) => stack.extend(items),
            Value::Object(map) => {
                if map.get("type").is_some_and(Value::is_string) {
                    count = count.saturating_add(1);
                }
                stack.extend(map.values());
            }
            _ => {}
        }
    }
    count
}

#[allow(clippy::too_many_arguments)]
fn lint_includes(
    schema: &Value,
    document: &Value,
    root: &Path,
    format: Format,
    include_base: Option<&Path>,
    root_nodes: usize,
    limits: &ValidationLimits,
    issues: &mut Vec<LintIssue>,
    included: &mut Vec<PathBuf>,
    missing: &mut Vec<PathBuf>,
) {
    let base = match resolve_base(root, include_base) {
        Ok(base) => base,
        Err(message) => {
            issues.push(LintIssue::new("include", "", message));
            return;
        }
    };
    let mut state = IncludeState {
        schema,
        base,
        visited: HashSet::new(),
        stack: Vec::new(),
        included: Vec::new(),
        missing: Vec::new(),
        total_nodes: root_nodes,
        max_nodes: limits.max_nodes,
    };
    if let Ok(root) = root.canonicalize() {
        state.visited.insert(root.clone());
        state.stack.push(root);
    }
    state.walk(document, root_path_label(root), format, issues, 0);
    *included = state.included;
    *missing = state.missing;
}

struct IncludeState<'a> {
    schema: &'a Value,
    base: PathBuf,
    visited: HashSet<PathBuf>,
    stack: Vec<PathBuf>,
    included: Vec<PathBuf>,
    missing: Vec<PathBuf>,
    total_nodes: usize,
    max_nodes: usize,
}

impl IncludeState<'_> {
    fn walk(
        &mut self,
        document: &Value,
        current_file: &str,
        current_format: Format,
        issues: &mut Vec<LintIssue>,
        depth: usize,
    ) {
        for (location, include) in collect_includes(document) {
            if depth >= MAX_INCLUDE_DEPTH {
                issues.push(
                    LintIssue::new(
                        "include",
                        location,
                        format!("include nesting exceeds {MAX_INCLUDE_DEPTH} levels"),
                    )
                    .in_file(current_file),
                );
                continue;
            }
            let (path, format) = match resolve_include(&self.base, &include, current_format) {
                Ok(resolved) => resolved,
                Err(message) => {
                    let candidate = self.base.join(&include);
                    if !self.missing.contains(&candidate) {
                        self.missing.push(candidate);
                    }
                    issues.push(LintIssue::new("include", location, message).in_file(current_file));
                    continue;
                }
            };
            if self.stack.contains(&path) {
                issues.push(
                    LintIssue::new(
                        "include",
                        location,
                        format!("include cycle through `{}`", display_path(&path)),
                    )
                    .in_file(current_file),
                );
                continue;
            }
            if self.visited.contains(&path) {
                continue;
            }
            if self.included.len() >= MAX_INCLUDE_FILES {
                issues.push(
                    LintIssue::new(
                        "include",
                        location,
                        format!("include count exceeds limit of {MAX_INCLUDE_FILES} files"),
                    )
                    .in_file(current_file),
                );
                continue;
            }
            self.visited.insert(path.clone());
            self.included.push(path.clone());
            let file = display_path(&path);

            let text = match read_limited_string(&path) {
                Ok(text) => text,
                Err(ReadLimitError::TooLarge(bytes)) => {
                    issues.push(
                        LintIssue::new(
                            "limits",
                            "",
                            format!("file is {bytes} bytes; limit is {MAX_FILE_BYTES} bytes"),
                        )
                        .in_file(file),
                    );
                    continue;
                }
                Err(error) => {
                    issues.push(LintIssue::new("io", "", error.to_string()).in_file(file));
                    continue;
                }
            };
            let included_document = match format.parse_document(&text) {
                Ok(document) => document,
                Err(error) => {
                    issues.push(
                        LintIssue::new("parse", "", format!("invalid {}: {error}", format.name()))
                            .in_file(file),
                    );
                    continue;
                }
            };
            let included_nodes = spec_node_count(&included_document);
            let total_nodes = self.total_nodes.saturating_add(included_nodes);
            if total_nodes > self.max_nodes {
                issues.push(
                    LintIssue::new(
                        "limits",
                        "",
                        format!(
                            "include graph has {total_nodes} type-tagged objects; lint limit is {}",
                            self.max_nodes
                        ),
                    )
                    .in_file(file),
                );
                continue;
            }
            self.total_nodes = total_nodes;
            for issue in schema_issues(self.schema, &included_document) {
                issues.push(issue.in_file(file.clone()));
            }
            match format.parse_spec(&text) {
                Ok(spec) => {
                    if let Err(error) = spec.validate(&ValidationLimits::default()) {
                        issues.push(
                            LintIssue::new("limits", error.path().unwrap_or(""), error.message())
                                .in_file(file.clone()),
                        );
                    }
                }
                Err(error) => issues.push(
                    LintIssue::new("parse", error.path().unwrap_or(""), error.message())
                        .in_file(file.clone()),
                ),
            }

            self.stack.push(path.clone());
            self.walk(&included_document, &file, format, issues, depth + 1);
            self.stack.pop();
        }
    }
}

pub(crate) fn resolve_include(
    base: &Path,
    include: &str,
    fallback: Format,
) -> Result<(PathBuf, Format), String> {
    let candidate = base.join(include);
    let canonical = candidate
        .canonicalize()
        .map_err(|error| format!("cannot resolve include `{include}`: {error}"))?;
    if !canonical.starts_with(base) {
        return Err(format!("include `{include}` escapes the include base"));
    }
    if !canonical.is_file() {
        return Err(format!("include `{include}` is not a file"));
    }
    let format = Format::from_path(&canonical).unwrap_or(fallback);
    Ok((canonical, format))
}

pub(crate) fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    text
}

pub(crate) fn resolve_base(root: &Path, include_base: Option<&Path>) -> Result<PathBuf, String> {
    let base = include_base.unwrap_or_else(|| {
        root.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    });
    let base = base
        .canonicalize()
        .map_err(|error| format!("include base `{}`: {error}", base.display()))?;
    if !base.is_dir() {
        return Err(format!(
            "include base `{}` is not a directory",
            base.display()
        ));
    }
    Ok(base)
}

fn root_path_label(root: &Path) -> &str {
    root.to_str().unwrap_or("<non-UTF-8 path>")
}

pub(crate) fn collect_includes(document: &Value) -> Vec<(String, String)> {
    let mut includes = Vec::new();
    if let Some(root) = document.get("root") {
        collect_node_includes(root, "/root", &mut includes);
    }
    if let Some(services) = document.get("services").and_then(Value::as_array) {
        for (index, service) in services.iter().enumerate() {
            collect_node_includes(service, &format!("/services/{index}"), &mut includes);
        }
    }
    includes
}

fn collect_node_includes(node: &Value, path: &str, includes: &mut Vec<(String, String)>) {
    let Some(object) = node.as_object() else {
        return;
    };
    if object.get("type").and_then(Value::as_str) == Some("include") {
        if let Some(include) = object.get("path").and_then(Value::as_str) {
            includes.push((path.to_string(), include.to_string()));
        }
        return;
    }
    if let Some(child) = object.get("child") {
        collect_node_includes(child, &format!("{path}/child"), includes);
    }
    if let Some(then) = object.get("then") {
        collect_node_includes(then, &format!("{path}/then"), includes);
    }
    if let Some(otherwise) = object.get("else") {
        collect_node_includes(otherwise, &format!("{path}/else"), includes);
    }
    if let Some(default) = object.get("default") {
        collect_node_includes(default, &format!("{path}/default"), includes);
    }
    if let Some(main) = object.get("main") {
        collect_node_includes(main, &format!("{path}/main"), includes);
    }
    if let Some(background) = object.get("background") {
        collect_node_includes(background, &format!("{path}/background"), includes);
    }
    if let Some(children) = object.get("children").and_then(Value::as_array) {
        for (index, child) in children.iter().enumerate() {
            collect_node_includes(child, &format!("{path}/children/{index}"), includes);
        }
    }
    if let Some(branches) = object.get("branches").and_then(Value::as_array) {
        for (index, branch) in branches.iter().enumerate() {
            if let Some(child) = branch.get("child") {
                collect_node_includes(child, &format!("{path}/branches/{index}/child"), includes);
            }
        }
    }
}

/// Validates a raw document against the schema and current `TreeSpec` limits.
///
/// Include traversal is the caller's responsibility. Used by migration after
/// applying version rules and before writing.
pub(crate) fn validate_value(schema: &Value, document: &Value) -> Vec<LintIssue> {
    let mut issues = schema_issues(schema, document);
    match serde_json::to_string(document) {
        Ok(text) => match TreeSpec::from_json_str(&text) {
            Ok(spec) => {
                if let Err(error) = spec.validate(&ValidationLimits::default()) {
                    issues.push(LintIssue::new(
                        "limits",
                        error.path().unwrap_or(""),
                        error.message(),
                    ));
                }
            }
            Err(error) => issues.push(LintIssue::new(
                "parse",
                error.path().unwrap_or(""),
                error.message(),
            )),
        },
        Err(error) => issues.push(LintIssue::new(
            "parse",
            "",
            format!("serialize migrated document: {error}"),
        )),
    }
    issues
}

pub(crate) fn schema_issues(schema: &Value, document: &Value) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    let mut cache = NodeSchemaCache::new(schema);

    match document.get("root") {
        Some(root) => lint_node(&mut cache, root, "/root", &mut issues, 0),
        None => issues.push(LintIssue::new("schema", "/root", "missing root node")),
    }
    if let Some(services) = document.get("services") {
        match services.as_array() {
            Some(services) => {
                for (index, service) in services.iter().enumerate() {
                    lint_node(
                        &mut cache,
                        service,
                        &format!("/services/{index}"),
                        &mut issues,
                        0,
                    );
                }
            }
            None => issues.push(LintIssue::new(
                "schema",
                "/services",
                "services must be an array",
            )),
        }
    }

    if let Ok(validator) = jsonschema::validator_for(schema) {
        let full_errors: Vec<_> = validator.iter_errors(document).collect();
        for error in &full_errors {
            let path = error.instance_path().to_string();
            if path.is_empty() || path.starts_with("/root") || path.starts_with("/services") {
                continue;
            }
            issues.push(LintIssue::new("schema", path, error.to_string()));
        }
        if issues.is_empty()
            && let Some(error) = full_errors.first()
        {
            let path = if error.instance_path().is_empty() {
                String::from("#")
            } else {
                error.instance_path().to_string()
            };
            issues.push(LintIssue::new("schema", path, schema_message(error)));
        }
    }

    issues
}

enum CompiledNodeSchema {
    Ready(jsonschema::Validator),
    Failed(String),
    Missing,
}

struct NodeSchemaCache<'a> {
    root: &'a Value,
    validators: HashMap<String, CompiledNodeSchema>,
}

impl<'a> NodeSchemaCache<'a> {
    fn new(root: &'a Value) -> Self {
        Self {
            root,
            validators: HashMap::new(),
        }
    }

    fn get(&mut self, kind: &str) -> &CompiledNodeSchema {
        if !self.validators.contains_key(kind) {
            let compiled = match node_schema(self.root, kind) {
                None => CompiledNodeSchema::Missing,
                Some(schema) => match jsonschema::validator_for(&schema) {
                    Ok(validator) => CompiledNodeSchema::Ready(validator),
                    Err(error) => CompiledNodeSchema::Failed(format!(
                        "cannot compile schema for `{kind}`: {error}"
                    )),
                },
            };
            self.validators.insert(kind.to_owned(), compiled);
        }
        &self.validators[kind]
    }
}

fn lint_node(
    cache: &mut NodeSchemaCache<'_>,
    node: &Value,
    path: &str,
    issues: &mut Vec<LintIssue>,
    depth: usize,
) {
    if depth > MAX_NODE_DEPTH {
        issues.push(LintIssue::new(
            "schema",
            path,
            format!("node nesting exceeds {MAX_NODE_DEPTH} levels"),
        ));
        return;
    }
    let Some(object) = node.as_object() else {
        issues.push(LintIssue::new("schema", path, "node must be an object"));
        return;
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        issues.push(LintIssue::new(
            "schema",
            format!("{path}/type"),
            "missing node type",
        ));
        return;
    };

    match cache.get(kind) {
        CompiledNodeSchema::Missing => {
            issues.push(LintIssue::new(
                "schema",
                format!("{path}/type"),
                format!("unknown node type `{kind}`"),
            ));
            return;
        }
        CompiledNodeSchema::Failed(message) => {
            issues.push(LintIssue::new("schema", path, message.clone()));
        }
        CompiledNodeSchema::Ready(validator) => {
            let node_errors: Vec<_> = validator.iter_errors(node).collect();
            let enum_paths: HashSet<String> = node_errors
                .iter()
                .filter(|error| {
                    matches!(
                        error.kind(),
                        jsonschema::error::ValidationErrorKind::Enum { .. }
                    )
                })
                .map(|error| error.instance_path().to_string())
                .collect();
            for error in &node_errors {
                // Description metadata adds const-based oneOf entries on top of
                // the enum; report the more specific enum error instead.
                if matches!(
                    error.kind(),
                    jsonschema::error::ValidationErrorKind::OneOfNotValid { .. }
                ) && enum_paths.contains(&error.instance_path().to_string())
                {
                    continue;
                }
                issues.push(LintIssue::new(
                    "schema",
                    format!("{path}{}", error.instance_path()),
                    error.to_string(),
                ));
            }
        }
    }

    if let Some(child) = object.get("child") {
        lint_node(cache, child, &format!("{path}/child"), issues, depth + 1);
    }
    if let Some(then) = object.get("then") {
        lint_node(cache, then, &format!("{path}/then"), issues, depth + 1);
    }
    if let Some(otherwise) = object.get("else") {
        lint_node(cache, otherwise, &format!("{path}/else"), issues, depth + 1);
    }
    if let Some(default) = object.get("default") {
        lint_node(
            cache,
            default,
            &format!("{path}/default"),
            issues,
            depth + 1,
        );
    }
    if let Some(main) = object.get("main") {
        lint_node(cache, main, &format!("{path}/main"), issues, depth + 1);
    }
    if let Some(background) = object.get("background") {
        lint_node(
            cache,
            background,
            &format!("{path}/background"),
            issues,
            depth + 1,
        );
    }
    if let Some(children) = object.get("children").and_then(Value::as_array) {
        for (index, child) in children.iter().enumerate() {
            lint_node(
                cache,
                child,
                &format!("{path}/children/{index}"),
                issues,
                depth + 1,
            );
        }
    }
    if let Some(branches) = object.get("branches").and_then(Value::as_array) {
        for (index, branch) in branches.iter().enumerate() {
            if let Some(child) = branch.get("child") {
                lint_node(
                    cache,
                    child,
                    &format!("{path}/branches/{index}/child"),
                    issues,
                    depth + 1,
                );
            }
        }
    }
}

fn node_schema(root: &Value, kind: &str) -> Option<Value> {
    let mut schema = root
        .pointer("/$defs/SpecNode/oneOf")?
        .as_array()?
        .iter()
        .find(|variant| {
            variant
                .pointer("/properties/type/const")
                .and_then(Value::as_str)
                == Some(kind)
        })?
        .clone();

    let object = schema.as_object_mut()?;
    if let Some(defs) = root.get("$defs") {
        object.insert(String::from("$defs"), defs.clone());
    }
    if let Some(meta) = root.get("$schema") {
        object.insert(String::from("$schema"), meta.clone());
    }
    neutralize_child_refs(&mut schema);
    Some(schema)
}

/// Replaces recursive SpecNode references with `{}` so one node can be checked
/// in isolation. Child nodes are visited separately with their own paths.
fn neutralize_child_refs(value: &mut Value) {
    if value.get("$ref").and_then(Value::as_str) == Some("#/$defs/SpecNode") {
        *value = json!({});
        return;
    }
    match value {
        Value::Object(object) => {
            for child in object.values_mut() {
                neutralize_child_refs(child);
            }
        }
        Value::Array(array) => {
            for child in array {
                neutralize_child_refs(child);
            }
        }
        _ => {}
    }
}

fn schema_message(error: &jsonschema::ValidationError<'_>) -> String {
    match error.kind() {
        jsonschema::error::ValidationErrorKind::OneOfNotValid { .. }
        | jsonschema::error::ValidationErrorKind::OneOfMultipleValid { .. } => {
            String::from("configuration does not match any known node shape")
        }
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playact::config::{NodeCategory, NodeRegistry};
    use playact::prelude::*;

    fn registry_schema() -> Value {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("patrol", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .condition::<()>("always", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
            .describe(NodeCategory::Action, "patrol", "Walk the route.")
            .unwrap();
        registry.json_schema()
    }

    #[test]
    fn reports_unknown_action_at_node_path() {
        let issues = schema_issues(
            &registry_schema(),
            &json!({
                "root": {
                    "type": "sequence",
                    "children": [{"type": "action", "name": "missing"}]
                }
            }),
        );
        assert!(
            issues.iter().any(|issue| {
                issue.path == "/root/children/0/name" && issue.message.contains("missing")
            }),
            "{issues:?}"
        );
    }

    #[test]
    fn reports_unknown_node_type() {
        let issues = schema_issues(
            &registry_schema(),
            &json!({"root": {"type": "no_such_node"}}),
        );
        assert!(
            issues.iter().any(|issue| {
                issue.path == "/root/type" && issue.message.contains("no_such_node")
            }),
            "{issues:?}"
        );
    }

    #[test]
    fn base_schema_has_no_registered_name_errors() {
        let issues = schema_issues(
            &playact::config::TreeSpec::json_schema(),
            &json!({"root": {"type": "action", "name": "anything"}}),
        );
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn lint_records_missing_includes_for_watch() {
        let directory = std::env::temp_dir().join(format!(
            "playact-cli-lint-missing-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create directory");
        let root = directory.join("root.json");
        std::fs::write(
            &root,
            r#"{"version":1,"root":{"type":"include","path":"missing.json"}}"#,
        )
        .expect("write root");
        let schema = playact::config::TreeSpec::json_schema();
        let report = lint_file(&schema, &root, None);
        assert!(!report.valid);
        assert!(
            report
                .missing_includes
                .iter()
                .any(|path| path.ends_with("missing.json")),
            "missing include candidate must be recorded for watch: {:?}",
            report.missing_includes
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn node_schema_cache_reuses_compiled_validator_per_kind() {
        let schema = registry_schema();
        let mut cache = NodeSchemaCache::new(&schema);
        let first = match cache.get("action") {
            CompiledNodeSchema::Ready(validator) => validator as *const _,
            CompiledNodeSchema::Failed(error) => panic!("unexpected compile failure: {error}"),
            CompiledNodeSchema::Missing => panic!("action kind must exist"),
        };
        let second = match cache.get("action") {
            CompiledNodeSchema::Ready(validator) => validator as *const _,
            CompiledNodeSchema::Failed(error) => panic!("unexpected compile failure: {error}"),
            CompiledNodeSchema::Missing => panic!("action kind must exist"),
        };
        assert!(
            core::ptr::eq(first, second),
            "repeated nodes of the same kind must reuse one compiled validator"
        );
        let sequence = match cache.get("sequence") {
            CompiledNodeSchema::Ready(validator) => validator as *const _,
            CompiledNodeSchema::Failed(error) => panic!("unexpected compile failure: {error}"),
            CompiledNodeSchema::Missing => panic!("sequence kind must exist"),
        };
        assert!(
            !core::ptr::eq(first, sequence),
            "different node kinds must have their own validators"
        );
    }
}
