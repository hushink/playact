//! Include resolution and a sandboxed filesystem resolver.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use super::{ConfigError, ConfigFormat, ConfigMigrator, TreeParser, TreeSpec};

/// Default per-file limit for [`FsIncludeResolver`]: 8 MiB.
pub const DEFAULT_INCLUDE_FILE_BYTES: usize = 8 * 1024 * 1024;

/// A watched include file and the metadata stamp observed when it was read.
///
/// Returning the read-time stamp avoids missing a change that happens after a
/// file was read but before the watcher records its paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedFile {
    /// Canonical path of the include file.
    pub path: PathBuf,
    /// Last modification time observed when the file was read.
    pub modified: Option<SystemTime>,
    /// File length in bytes observed when the file was read.
    pub len: u64,
}

fn stat_watched_file(path: PathBuf) -> WatchedFile {
    match fs::metadata(&path) {
        Ok(metadata) => WatchedFile {
            path,
            modified: metadata.modified().ok(),
            len: metadata.len(),
        },
        Err(_) => WatchedFile {
            path,
            modified: None,
            len: 0,
        },
    }
}

/// Resolves an include path into a [`TreeSpec`].
///
/// Implementations may read files, issue HTTP requests, or look up an in-memory
/// table; the engine only handles recursive building plus depth/cycle
/// protection. The closure `Fn(&str) -> Result<TreeSpec, ConfigError>`
/// implements this trait automatically.
pub trait IncludeResolver: Send + Sync {
    /// Resolves one include path.
    fn resolve(&self, path: &str) -> Result<TreeSpec, ConfigError>;

    /// A stable identity for an include path, used for cycle detection.
    ///
    /// Returning the canonical file path lets the builder recognize the same
    /// file spelled as `a.json`, `./a.json`, or `sub/../a.json`. The default
    /// returns `None`; the builder then compares the raw include strings.
    fn identity(&self, _path: &str) -> Option<PathBuf> {
        None
    }

    /// Files whose changes should trigger a hot reload, in addition to the root
    /// configuration file.
    ///
    /// [`TreeWatcher`](crate::hot_reload::TreeWatcher) polls these paths after
    /// every build. Implementations that read local files should record them in
    /// [`reset_watched_paths`](IncludeResolver::reset_watched_paths) and return
    /// them here. The default reports no extra paths.
    fn watched_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Files to poll for changes together with the metadata observed when each
    /// file was read.
    ///
    /// The default stats [`watched_paths`](IncludeResolver::watched_paths) at
    /// call time; resolvers that read local files, such as
    /// [`FsIncludeResolver`], should override this to report the stamp captured
    /// at read time so an edit during a build is not missed.
    fn watched_files(&self) -> Vec<WatchedFile> {
        self.watched_paths()
            .into_iter()
            .map(stat_watched_file)
            .collect()
    }

    /// Clears the paths reported by [`watched_paths`](IncludeResolver::watched_paths).
    ///
    /// The watcher calls this before every build so the next report reflects
    /// only the current include graph. The default does nothing.
    fn reset_watched_paths(&self) {}
}

impl<F> IncludeResolver for F
where
    F: Fn(&str) -> Result<TreeSpec, ConfigError> + Send + Sync,
{
    fn resolve(&self, path: &str) -> Result<TreeSpec, ConfigError> {
        self(path)
    }
}

enum ParserMode {
    Fixed(TreeParser),
    Auto,
    Migrating {
        migrator: ConfigMigrator,
        format: Option<ConfigFormat>,
    },
}

/// Resolver that reads include files from a base directory.
///
/// Target paths are canonicalized and must resolve inside the base directory,
/// which rejects symlink escapes and absolute paths that point outside it.
/// Lexical `..` and absolute paths inside the base are accepted. Files larger
/// than [`DEFAULT_INCLUDE_FILE_BYTES`] (8 MiB) are rejected; use
/// [`FsIncludeResolver::with_max_file_bytes`] to change the limit. The base
/// directory is canonicalized and checked for existence at construction time.
pub struct FsIncludeResolver {
    base: PathBuf,
    parser: ParserMode,
    max_file_bytes: usize,
    watched: Mutex<Vec<WatchedFile>>,
}

impl FsIncludeResolver {
    /// Creates a resolver from a base directory and parser; the base directory
    /// must exist and be a directory.
    pub fn new(base: impl Into<PathBuf>, parser: TreeParser) -> Result<Self, ConfigError> {
        Self::with_parser(base, ParserMode::Fixed(parser))
    }

    /// Reads includes, choosing the parser from each file's extension.
    ///
    /// `.json` is always available. `.toml`, `.yaml`/`.yml`, and `.ron` require
    /// the corresponding `toml`, `yaml`, and `ron` features. Includes without a
    /// supported extension are rejected.
    pub fn auto(base: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        Self::with_parser(base, ParserMode::Auto)
    }

    /// Reads includes in a fixed format and applies a version migration
    /// pipeline.
    ///
    /// The included documents are upgraded to [`CURRENT_VERSION`](super::CURRENT_VERSION)
    /// before they are returned.
    pub fn with_migrator(
        base: impl Into<PathBuf>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
    ) -> Result<Self, ConfigError> {
        Self::with_parser(
            base,
            ParserMode::Migrating {
                migrator,
                format: Some(format),
            },
        )
    }

    /// Reads includes, choosing the parser from each file's extension and
    /// applying a version migration pipeline.
    ///
    /// Supported extensions are `.json`, `.toml`, `.yaml`/`.yml`, and `.ron`;
    /// the optional parsers require their matching features. The included
    /// documents are upgraded to [`CURRENT_VERSION`](super::CURRENT_VERSION)
    /// before they are returned.
    pub fn auto_with_migrator(
        base: impl Into<PathBuf>,
        migrator: ConfigMigrator,
    ) -> Result<Self, ConfigError> {
        Self::with_parser(
            base,
            ParserMode::Migrating {
                migrator,
                format: None,
            },
        )
    }

    fn with_parser(base: impl Into<PathBuf>, parser: ParserMode) -> Result<Self, ConfigError> {
        let base = base.into();
        let base = base.canonicalize().map_err(|error| {
            ConfigError::new(format!(
                "include base directory `{}`: {error}",
                base.display()
            ))
        })?;
        if !base.is_dir() {
            return Err(ConfigError::new(format!(
                "include base `{}` is not a directory",
                base.display()
            )));
        }
        Ok(Self {
            base,
            parser,
            max_file_bytes: DEFAULT_INCLUDE_FILE_BYTES,
            watched: Mutex::new(Vec::new()),
        })
    }

    /// Overrides the maximum size of one include file; defaults to
    /// [`DEFAULT_INCLUDE_FILE_BYTES`] (8 MiB).
    #[must_use]
    pub fn with_max_file_bytes(mut self, bytes: usize) -> Self {
        self.max_file_bytes = bytes;
        self
    }

    /// Reads JSON includes from the base directory.
    pub fn json(base: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        Self::new(base, TreeSpec::from_json_str)
    }

    /// Reads TOML includes from the base directory.
    #[cfg(feature = "toml")]
    pub fn toml(base: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        Self::new(base, TreeSpec::from_toml_str)
    }

    /// Reads YAML includes from the base directory.
    #[cfg(feature = "yaml")]
    pub fn yaml(base: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        Self::new(base, TreeSpec::from_yaml_str)
    }

    /// Reads RON includes from the base directory.
    #[cfg(feature = "ron")]
    pub fn ron(base: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        Self::new(base, TreeSpec::from_ron_str)
    }

    /// The canonicalized base directory.
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base
    }

    fn record_watched(&self, path: PathBuf, modified: Option<SystemTime>, len: u64) {
        if let Ok(mut watched) = self.watched.lock()
            && !watched.iter().any(|entry| entry.path == path)
        {
            watched.push(WatchedFile {
                path,
                modified,
                len,
            });
        }
    }

    fn record_existing(&self, path: &Path) {
        match fs::metadata(path) {
            Ok(metadata) => {
                self.record_watched(path.to_path_buf(), metadata.modified().ok(), metadata.len())
            }
            Err(_) => self.record_watched(path.to_path_buf(), None, 0),
        }
    }
}

fn lexical_watch_path(base: &Path, candidate: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in candidate.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized.starts_with(base).then_some(normalized)
}

impl IncludeResolver for FsIncludeResolver {
    fn identity(&self, path: &str) -> Option<PathBuf> {
        self.base
            .join(path)
            .canonicalize()
            .ok()
            .filter(|canonical| canonical.starts_with(&self.base))
    }

    fn resolve(&self, path: &str) -> Result<TreeSpec, ConfigError> {
        let candidate = self.base.join(path);
        let canonical = match candidate.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) => {
                if let Some(watch_path) = lexical_watch_path(&self.base, &candidate) {
                    self.record_watched(watch_path, None, 0);
                }
                return Err(ConfigError::with_path(
                    path,
                    format!("include path: {error}"),
                ));
            }
        };

        if !canonical.starts_with(&self.base) {
            return Err(ConfigError::with_path(
                path,
                "include path escapes the base directory",
            ));
        }
        if !canonical.is_file() {
            self.record_existing(&canonical);
            return Err(ConfigError::with_path(path, "include path is not a file"));
        }

        let file = match fs::File::open(&canonical) {
            Ok(file) => file,
            Err(error) => {
                self.record_existing(&canonical);
                return Err(ConfigError::with_path(
                    path,
                    format!("read include: {error}"),
                ));
            }
        };
        let metadata = file
            .metadata()
            .map_err(|error| ConfigError::with_path(path, format!("include metadata: {error}")))?;
        self.record_watched(canonical.clone(), metadata.modified().ok(), metadata.len());
        if metadata.len() > self.max_file_bytes as u64 {
            return Err(ConfigError::with_path(
                path,
                format!(
                    "include file is {} bytes; limit is {} bytes",
                    metadata.len(),
                    self.max_file_bytes
                ),
            ));
        }

        let mut text = String::new();
        file.take(self.max_file_bytes as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|error| ConfigError::with_path(path, format!("read include: {error}")))?;
        if text.len() > self.max_file_bytes {
            return Err(ConfigError::with_path(
                path,
                format!(
                    "include file is {} bytes; limit is {} bytes",
                    text.len(),
                    self.max_file_bytes
                ),
            ));
        }
        let spec = match &self.parser {
            ParserMode::Fixed(parser) => parser(&text),
            ParserMode::Auto => parse_auto(&canonical, &text),
            ParserMode::Migrating { migrator, format } => match format {
                Some(format) => migrator.parse_str(*format, &text),
                None => migrator.parse_path(&canonical, &text),
            },
        }
        .map_err(|error| ConfigError::with_path(path, format!("parse include: {error}")))?;
        Ok(spec)
    }

    fn watched_paths(&self) -> Vec<PathBuf> {
        self.watched
            .lock()
            .map(|watched| watched.iter().map(|entry| entry.path.clone()).collect())
            .unwrap_or_default()
    }

    fn watched_files(&self) -> Vec<WatchedFile> {
        self.watched
            .lock()
            .map(|watched| watched.clone())
            .unwrap_or_default()
    }

    fn reset_watched_paths(&self) {
        if let Ok(mut watched) = self.watched.lock() {
            watched.clear();
        }
    }
}

fn parse_auto(path: &Path, text: &str) -> Result<TreeSpec, ConfigError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("json") => TreeSpec::from_json_str(text),
        #[cfg(feature = "toml")]
        Some("toml") => TreeSpec::from_toml_str(text),
        #[cfg(not(feature = "toml"))]
        Some("toml") => Err(ConfigError::new("TOML includes require the `toml` feature")),
        #[cfg(feature = "yaml")]
        Some("yaml" | "yml") => TreeSpec::from_yaml_str(text),
        #[cfg(not(feature = "yaml"))]
        Some("yaml" | "yml") => Err(ConfigError::new("YAML includes require the `yaml` feature")),
        #[cfg(feature = "ron")]
        Some("ron") => TreeSpec::from_ron_str(text),
        #[cfg(not(feature = "ron"))]
        Some("ron") => Err(ConfigError::new("RON includes require the `ron` feature")),
        Some(other) => Err(ConfigError::new(format!(
            "unsupported include extension `.{other}`; expected .json, .toml, .yaml, .yml, or .ron"
        ))),
        None => Err(ConfigError::new(
            "include path has no extension; expected .json, .toml, .yaml, .yml, or .ron",
        )),
    }
}

impl core::fmt::Debug for FsIncludeResolver {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FsIncludeResolver")
            .field("base", &self.base)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "playact-include-{}-{id}-{label}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[test]
    fn resolves_files_inside_base() {
        let base = temp_dir("base");
        fs::write(
            base.join("sub.json"),
            r#"{"root":{"type":"action","name":"ok"}}"#,
        )
        .expect("write include");

        let resolver = FsIncludeResolver::json(&base).expect("resolver");
        let spec = resolver.resolve("sub.json").expect("resolve");
        assert!(matches!(spec.root, super::super::SpecNode::Action { .. }));

        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn rejects_paths_outside_base() {
        let parent = temp_dir("parent");
        let base = parent.join("base");
        fs::create_dir_all(&base).expect("create base");
        fs::write(
            parent.join("outside.json"),
            r#"{"root":{"type":"action","name":"ok"}}"#,
        )
        .expect("write outside");

        let resolver = FsIncludeResolver::json(&base).expect("resolver");
        let error = resolver
            .resolve("../outside.json")
            .expect_err("escape rejected");
        assert!(error.to_string().contains("escapes"));

        fs::remove_dir_all(&parent).expect("cleanup");
    }

    #[test]
    fn records_watched_paths_and_resets() {
        let base = temp_dir("watch");
        let sub = base.join("sub.json");
        fs::write(&sub, r#"{"root":{"type":"action","name":"ok"}}"#).expect("write include");

        let resolver = FsIncludeResolver::json(&base).expect("resolver");
        assert!(resolver.watched_paths().is_empty());

        resolver.resolve("sub.json").expect("resolve");
        resolver.resolve("sub.json").expect("resolve again");
        let expected = sub.canonicalize().expect("canonical include");
        assert_eq!(resolver.watched_paths(), vec![expected]);

        resolver.reset_watched_paths();
        assert!(resolver.watched_paths().is_empty());

        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn watched_files_keep_the_stamp_observed_when_read() {
        let base = temp_dir("watch-stamp");
        let sub = base.join("sub.json");
        let contents = r#"{"version":1,"root":{"type":"action","name":"ok"}}"#;
        fs::write(&sub, contents).expect("write include");
        let original_len = contents.len() as u64;

        let resolver = FsIncludeResolver::json(&base).expect("resolver");
        resolver.resolve("sub.json").expect("resolve");
        // Rewriting the file after it was read must not change the recorded
        // read-time stamp; it is how the watcher notices the edit later.
        fs::write(
            &sub,
            r#"{"version":1,"root":{"type":"action","name":"changed-and-longer"}}"#,
        )
        .expect("rewrite include");

        let watched = resolver.watched_files();
        assert_eq!(watched.len(), 1);
        assert_eq!(watched[0].path, sub.canonicalize().expect("canonical"));
        assert_eq!(watched[0].len, original_len);

        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn auto_detects_supported_extensions() {
        let base = temp_dir("auto");
        fs::write(
            base.join("sub.json"),
            r#"{"version":1,"root":{"type":"action","name":"ok"}}"#,
        )
        .expect("write json");
        #[cfg(feature = "toml")]
        fs::write(
            base.join("sub.toml"),
            "version = 1\n[root]\ntype = \"action\"\nname = \"ok\"\n",
        )
        .expect("write toml");
        #[cfg(feature = "yaml")]
        fs::write(
            base.join("sub.yaml"),
            "version: 1\nroot:\n  type: action\n  name: ok\n",
        )
        .expect("write yaml");
        #[cfg(feature = "ron")]
        fs::write(
            base.join("sub.ron"),
            "(version: 1, root: (type: \"action\", name: \"ok\"))",
        )
        .expect("write ron");

        let resolver = FsIncludeResolver::auto(&base).expect("resolver");
        let mut names = vec!["sub.json"];
        #[cfg(feature = "toml")]
        names.push("sub.toml");
        #[cfg(feature = "yaml")]
        names.push("sub.yaml");
        #[cfg(feature = "ron")]
        names.push("sub.ron");
        for name in names {
            let spec = resolver.resolve(name).expect("resolve");
            assert!(
                matches!(spec.root, super::super::SpecNode::Action { .. }),
                "{name}"
            );
        }

        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn auto_rejects_unsupported_extensions() {
        let base = temp_dir("auto-unsupported");
        fs::write(base.join("sub.txt"), "{}").expect("write txt");
        fs::write(base.join("noext"), "{}").expect("write extensionless");

        let resolver = FsIncludeResolver::auto(&base).expect("resolver");
        let error = resolver
            .resolve("sub.txt")
            .expect_err("unsupported extension");
        assert!(
            error.to_string().contains("unsupported include extension"),
            "{error}"
        );
        let error = resolver.resolve("noext").expect_err("missing extension");
        assert!(error.to_string().contains("no extension"), "{error}");

        fs::remove_dir_all(&base).expect("cleanup");
    }

    fn legacy_migrator() -> ConfigMigrator {
        ConfigMigrator::new()
            .with_migration(0, |mut document| {
                let object = document
                    .as_object_mut()
                    .ok_or_else(|| ConfigError::new("migration input must be an object"))?;
                let root = object
                    .remove("tree")
                    .ok_or_else(|| ConfigError::with_path("tree", "missing legacy tree field"))?;
                object.insert(String::from("root"), root);
                Ok(document)
            })
            .expect("register migration")
    }

    #[test]
    fn migrating_auto_applies_migrations_to_includes() {
        let base = temp_dir("migrate-auto");
        fs::write(
            base.join("sub.json"),
            r#"{"version":0,"tree":{"type":"action","name":"ok"}}"#,
        )
        .expect("write legacy include");

        let resolver =
            FsIncludeResolver::auto_with_migrator(&base, legacy_migrator()).expect("resolver");
        let spec = resolver.resolve("sub.json").expect("resolve");
        assert_eq!(spec.version, super::super::CURRENT_VERSION);
        assert!(matches!(spec.root, super::super::SpecNode::Action { .. }));

        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn migrating_fixed_format_ignores_the_include_extension() {
        let base = temp_dir("migrate-fixed");
        fs::write(
            base.join("sub.txt"),
            r#"{"version":0,"tree":{"type":"action","name":"ok"}}"#,
        )
        .expect("write legacy include");

        let resolver =
            FsIncludeResolver::with_migrator(&base, legacy_migrator(), ConfigFormat::Json)
                .expect("resolver");
        let spec = resolver.resolve("sub.txt").expect("resolve");
        assert_eq!(spec.version, super::super::CURRENT_VERSION);

        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn missing_file_reports_path() {
        let base = temp_dir("missing");
        let resolver = FsIncludeResolver::json(&base).expect("resolver");
        let error = resolver.resolve("nope.json").expect_err("missing error");
        assert!(error.to_string().contains("nope.json"));

        fs::remove_dir_all(&base).expect("cleanup");
    }
}
