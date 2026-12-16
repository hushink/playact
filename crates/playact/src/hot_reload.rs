//! Configuration hot reload: watch file changes, rebuild the behavior tree, and
//! preserve blackboard data.
//!
//! This is the optional `hot-reload` feature, which depends on [`notify`] and
//! does not pull in an async runtime. Have the driver call [`TreeWatcher::poll`]
//! or [`TreeWatcher::tick`] once per frame.
//!
//! Reload semantics:
//! - New configuration parses/builds successfully: the new tree (root and
//!   configured services) replaces the old one and **blackboard data is
//!   preserved**; node-internal state is reset by default;
//! - With [`TreeWatcher::with_state_preservation`] enabled, node state is also
//!   restored by stable `NodeId` for nodes that still exist in the new tree;
//!   renamed or removed IDs start from their reset state;
//! - Each successful reload records a [`crate::TreeDiff`] with nodes added,
//!   removed, moved, or renamed according to their `NodeId` and structural path;
//!   [`TreeWatcher::with_diff_history`] keeps a bounded history instead of only
//!   the latest diff;
//! - When a reload is applied through [`TreeWatcher::tick`] or
//!   [`TreeWatcher::reload_now_with_world`], a Running old tree is aborted
//!   before it is replaced; its blackboard is still available to abort
//!   callbacks and is then moved to the new tree;
//! - [`TreeWatcher::poll`] and [`TreeWatcher::reload_now`] have no world or time
//!   and therefore cannot run abort callbacks;
//! - Parse/build failure: the old tree stays untouched and the error is returned
//!   to the caller;
//! - Tracers are not preserved; reinstall them through [`TreeWatcher::tree_mut`]
//!   after a reload;
//! - `include` files are re-resolved on every reload, and the watcher polls the
//!   paths reported by [`IncludeResolver::watched_paths`] (plus the root file),
//!   so editing an include on its own triggers a reload. `FsIncludeResolver`
//!   records every file it resolves; custom resolvers can implement
//!   [`IncludeResolver::watched_paths`] and
//!   [`IncludeResolver::reset_watched_paths`].

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::config::{
    ConfigBuildError, ConfigError, ConfigFormat, ConfigMigrator, IncludeResolver, NodeRegistry,
    TreeParser, TreeSpec,
};
use crate::diff::{DiffHistory, TreeDiff};
use crate::reload::ReloadReport;
use crate::status::Status;
use crate::time::Time;
use crate::tree::BehaviorTree;

/// Default maximum size of a watched configuration file: 8 MiB.
pub const DEFAULT_MAX_CONFIG_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of filesystem events queued between polls.
///
/// Events beyond this limit are dropped; the next poll still reloads when the
/// watched files changed.
const MAX_PENDING_EVENTS: usize = 1024;

/// How long a changed configuration is retried after a parse failure before
/// reporting the error. A writer that truncates and rewrites the file can
/// expose a transient partial snapshot; retrying within this budget avoids
/// failing on that window while still returning persistent parse errors.
const RELOAD_PARSE_RETRY_BUDGET: Duration = Duration::from_millis(500);

/// Delay between transient parse-failure retries.
const RELOAD_PARSE_RETRY_DELAY: Duration = Duration::from_millis(5);

/// Hot reload error.
#[derive(Debug)]
#[non_exhaustive]
pub enum HotReloadError {
    /// Failed to read the configuration file.
    Io(std::io::Error),
    /// The configuration file exceeded the watcher's size limit.
    ConfigTooLarge {
        /// Watched path.
        path: PathBuf,
        /// Configured limit in bytes.
        limit: usize,
        /// Observed size in bytes.
        actual: u64,
    },
    /// Failed to parse the configuration text.
    Parse(ConfigError),
    /// Configuration parsed but building the behavior tree failed.
    Build(ConfigBuildError),
    /// File watcher error.
    Watch(notify::Error),
}

impl std::fmt::Display for HotReloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "hot-reload I/O error: {error}"),
            Self::ConfigTooLarge {
                path,
                limit,
                actual,
            } => write!(
                f,
                "hot-reload configuration `{}` is {actual} bytes; limit is {limit} bytes",
                path.display()
            ),
            Self::Parse(error) => write!(f, "hot-reload parse error: {error}"),
            Self::Build(error) => write!(f, "hot-reload build error: {error}"),
            Self::Watch(error) => write!(f, "hot-reload watch error: {error}"),
        }
    }
}

impl std::error::Error for HotReloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::ConfigTooLarge { .. } => None,
            Self::Parse(error) => Some(error),
            Self::Build(error) => Some(error),
            Self::Watch(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for HotReloadError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<ConfigError> for HotReloadError {
    fn from(value: ConfigError) -> Self {
        Self::Parse(value)
    }
}

impl From<ConfigBuildError> for HotReloadError {
    fn from(value: ConfigBuildError) -> Self {
        Self::Build(value)
    }
}

impl From<notify::Error> for HotReloadError {
    fn from(value: notify::Error) -> Self {
        Self::Watch(value)
    }
}

/// A file reported by the include resolver, with its last observed stamp.
#[derive(Debug, Clone)]
struct WatchedInclude {
    path: PathBuf,
    stamp: Option<FileStamp>,
}

/// Cheap file identity used to notice include edits while polling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    fs::metadata(path).ok().map(|metadata| FileStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

fn content_fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn read_config_text(
    path: &Path,
    limit: usize,
) -> Result<(String, Option<FileStamp>), HotReloadError> {
    let file = fs::File::open(path)?;
    let metadata = file.metadata()?;
    if metadata.len() > limit as u64 {
        return Err(HotReloadError::ConfigTooLarge {
            path: path.to_path_buf(),
            limit,
            actual: metadata.len(),
        });
    }
    let stamp = Some(FileStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    });
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(HotReloadError::ConfigTooLarge {
            path: path.to_path_buf(),
            limit,
            actual: text.len() as u64,
        });
    }
    Ok((text, stamp))
}

fn collect_watched_includes(resolver: &dyn IncludeResolver) -> Vec<WatchedInclude> {
    resolver
        .watched_files()
        .into_iter()
        .map(|file| {
            let stamp = if file.modified.is_none() && file.len == 0 {
                None
            } else {
                Some(FileStamp {
                    modified: file.modified,
                    len: file.len,
                })
            };
            WatchedInclude {
                stamp,
                path: file.path,
            }
        })
        .collect()
}

type TextParser = Arc<dyn Fn(&str) -> Result<TreeSpec, ConfigError> + Send + Sync>;

/// Watches a configuration file and maintains its behavior tree.
///
/// It watches the directory containing the configuration file (filtering events
/// by file name), so atomic saves that write a temp file and then rename it are
/// also observed. Include files reported by the resolver are polled on every
/// [`TreeWatcher::poll`], and a change to any of them triggers a reload too.
///
/// The initial configuration is limited to [`DEFAULT_MAX_CONFIG_BYTES`]
/// (8 MiB); [`TreeWatcher::with_max_config_bytes`] changes the limit for later
/// reloads. Every build is bounded by [`crate::config::BuildLimits::default`].
pub struct TreeWatcher<W: 'static> {
    path: PathBuf,
    registry: NodeRegistry<W>,
    parser: TextParser,
    tree: BehaviorTree<W>,
    resolver: Option<Box<dyn IncludeResolver>>,
    watched_includes: Vec<WatchedInclude>,
    root_stamp: Option<FileStamp>,
    root_fingerprint: u64,
    _watcher: RecommendedWatcher,
    events: Receiver<notify::Result<Event>>,
    debounce: Duration,
    max_config_bytes: usize,
    pending_since: Option<Instant>,
    preserve_state: bool,
    last_restored: Option<usize>,
    last_restore_error: Option<String>,
    diff_history: DiffHistory,
}

impl<W: 'static> TreeWatcher<W> {
    /// Creates a watcher with a custom parser; the initial file must build
    /// successfully.
    pub fn with_parser(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
    ) -> Result<Self, HotReloadError> {
        Self::with_text_parser_impl(path, registry, Arc::new(parser), None)
    }

    /// Creates a watcher with a custom parser and include resolver.
    ///
    /// The resolver runs again on the initial build and on every reload. Its
    /// [`IncludeResolver::watched_paths`] report is polled alongside the root
    /// file, so a resolver that records local files (such as
    /// [`FsIncludeResolver`](crate::config::FsIncludeResolver)) also reloads
    /// when an include changes on its own.
    pub fn with_parser_and_resolver(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, HotReloadError> {
        Self::with_text_parser_impl(path, registry, Arc::new(parser), Some(Box::new(resolver)))
    }

    /// Creates a watcher with a version migration pipeline.
    ///
    /// Use [`FsIncludeResolver::auto_with_migrator`](crate::config::FsIncludeResolver::auto_with_migrator)
    /// together with [`TreeWatcher::with_migrator_and_resolver`] to migrate
    /// included files as well.
    pub fn with_migrator(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
    ) -> Result<Self, HotReloadError> {
        Self::with_text_parser_impl(path, registry, Arc::new(migrator.parser(format)), None)
    }

    /// Creates a watcher with a version migration pipeline and include resolver.
    pub fn with_migrator_and_resolver(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, HotReloadError> {
        Self::with_text_parser_impl(
            path,
            registry,
            Arc::new(migrator.parser(format)),
            Some(Box::new(resolver)),
        )
    }

    /// Creates a watcher with a JSON configuration and an include resolver.
    pub fn json_with_resolver(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, HotReloadError> {
        Self::with_parser_and_resolver(path, registry, TreeSpec::from_json_str, resolver)
    }

    fn with_text_parser_impl(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
        parser: TextParser,
        resolver: Option<Box<dyn IncludeResolver>>,
    ) -> Result<Self, HotReloadError> {
        let path = path.into();
        let (text, root_stamp) = read_config_text(&path, DEFAULT_MAX_CONFIG_BYTES)?;
        let root_fingerprint = content_fingerprint(text.as_bytes());
        let spec = parser.as_ref()(&text)?;
        let tree = match resolver.as_deref() {
            Some(resolver) => {
                resolver.reset_watched_paths();
                spec.build_with_resolver(&registry, resolver)?
            }
            None => spec.build(&registry)?,
        };
        let watched_includes = resolver
            .as_deref()
            .map(collect_watched_includes)
            .unwrap_or_default();

        // Bound the queue between the notify callback and `poll`. The callback
        // runs on notify's thread and can fire faster than the driver polls; an
        // unbounded channel would grow without limit if the directory is also
        // used for logs or temporary files. Dropped events are safe because
        // `poll` compares file stamps and reloads from the filesystem.
        let (sender, events) = mpsc::sync_channel(MAX_PENDING_EVENTS);
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = sender.try_send(event);
        })?;

        let watch_root = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        watcher.watch(watch_root, RecursiveMode::NonRecursive)?;

        Ok(Self {
            path,
            registry,
            parser,
            tree,
            resolver,
            watched_includes,
            root_stamp,
            root_fingerprint,
            _watcher: watcher,
            events,
            debounce: Duration::from_millis(200),
            max_config_bytes: DEFAULT_MAX_CONFIG_BYTES,
            pending_since: None,
            preserve_state: false,
            last_restored: None,
            last_restore_error: None,
            diff_history: DiffHistory::default(),
        })
    }

    /// Creates a watcher with a JSON configuration.
    pub fn json(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, HotReloadError> {
        Self::with_parser(path, registry, TreeSpec::from_json_str)
    }

    /// Creates a watcher with a TOML configuration.
    #[cfg(feature = "toml")]
    pub fn toml(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, HotReloadError> {
        Self::with_parser(path, registry, TreeSpec::from_toml_str)
    }

    /// Creates a watcher with a YAML configuration.
    #[cfg(feature = "yaml")]
    pub fn yaml(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, HotReloadError> {
        Self::with_parser(path, registry, TreeSpec::from_yaml_str)
    }

    /// Creates a watcher with a RON configuration.
    #[cfg(feature = "ron")]
    pub fn ron(
        path: impl Into<PathBuf>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, HotReloadError> {
        Self::with_parser(path, registry, TreeSpec::from_ron_str)
    }

    /// Sets the event debounce duration; defaults to 200ms.
    #[must_use]
    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce = debounce;
        self
    }

    /// Overrides the maximum size of the configuration file read on reload.
    ///
    /// The initial file is limited by [`DEFAULT_MAX_CONFIG_BYTES`] (8 MiB);
    /// this method applies to subsequent reloads.
    #[must_use]
    pub fn with_max_config_bytes(mut self, bytes: usize) -> Self {
        self.max_config_bytes = bytes;
        self
    }

    /// Enables or disables node-state preservation across reloads.
    ///
    /// When enabled, the watcher captures an ID-keyed snapshot before rebuilding
    /// and restores state for nodes whose `NodeId` still exists in the new
    /// configuration. Nodes without an ID, nodes whose ID was renamed or
    /// removed, and nodes that do not support own-state snapshots start from
    /// their reset state. The blackboard is preserved regardless of this option.
    #[must_use]
    pub fn with_state_preservation(mut self, preserve: bool) -> Self {
        self.preserve_state = preserve;
        self
    }

    /// The current behavior tree.
    #[must_use]
    pub fn tree(&self) -> &BehaviorTree<W> {
        &self.tree
    }

    /// Mutable behavior tree. Use it to reinstall Tracers after a reload.
    pub fn tree_mut(&mut self) -> &mut BehaviorTree<W> {
        &mut self.tree
    }

    /// The configuration file currently being watched.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Include files polled for changes in addition to the root file.
    ///
    /// The list comes from the resolver's watched-path report after each build;
    /// it is empty without a resolver or when the resolver reads no files.
    pub fn include_paths(&self) -> impl Iterator<Item = &Path> {
        self.watched_includes
            .iter()
            .map(|include| include.path.as_path())
    }

    /// The registry used for building and reloading.
    #[must_use]
    pub fn registry(&self) -> &NodeRegistry<W> {
        &self.registry
    }

    /// Mutable registry; newly registered nodes take effect on the next reload.
    pub fn registry_mut(&mut self) -> &mut NodeRegistry<W> {
        &mut self.registry
    }

    /// Keeps up to `limit` recent reload diffs; `0` disables history.
    ///
    /// The default keeps only the most recent diff.
    #[must_use]
    pub fn with_diff_history(mut self, limit: usize) -> Self {
        self.diff_history.set_limit(limit);
        self
    }

    /// Recent structural diffs, ordered oldest to newest.
    #[must_use]
    pub fn diff_history(&self) -> &DiffHistory {
        &self.diff_history
    }

    /// Structural changes from the most recent successful reload.
    #[must_use]
    pub fn last_diff(&self) -> Option<&TreeDiff> {
        self.diff_history.latest()
    }

    /// Revision assigned to the most recent diff, if any.
    #[must_use]
    pub fn last_revision(&self) -> Option<u64> {
        self.diff_history.latest_revision()
    }

    /// Unix-millisecond timestamp of the most recent diff, if any.
    #[must_use]
    pub fn last_timestamp(&self) -> Option<u64> {
        self.diff_history
            .latest_entry()
            .and_then(|entry| entry.timestamp)
    }

    /// Nodes whose own state was restored by the most recent successful reload.
    ///
    /// `None` before the first successful reload. `Some(0)` means the reload
    /// succeeded but no state was restored: preservation is disabled, the
    /// snapshot could not be captured, or no stateful `NodeId` matched.
    #[must_use]
    pub fn last_restored(&self) -> Option<usize> {
        self.last_restored
    }

    /// Error from the state restore of the most recent successful reload.
    ///
    /// `None` means the last reload restored state successfully, did not attempt
    /// restoration, or has not happened yet. When set, the new tree was reset to
    /// avoid partially restored state, and [`TreeWatcher::last_restored`]
    /// reports `Some(0)`.
    #[must_use]
    pub fn last_restore_error(&self) -> Option<&str> {
        self.last_restore_error.as_deref()
    }

    /// A unified view of the most recent successful reload.
    ///
    /// Bundles the diff, revision, timestamp, restored node count, and restore
    /// error. Returns `None` before the first successful reload.
    #[must_use]
    pub fn last_reload(&self) -> Option<ReloadReport<'_>> {
        let entry = self.diff_history.latest_entry()?;
        Some(ReloadReport {
            revision: entry.revision,
            timestamp: entry.timestamp,
            restored: self.last_restored,
            restore_error: self.last_restore_error.as_deref(),
            diff: entry.diff,
        })
    }

    /// Takes the structural changes from the most recent successful reload.
    pub fn take_last_diff(&mut self) -> Option<TreeDiff> {
        self.diff_history.pop_latest()
    }

    /// Processes file events; returns `true` if a reload completed successfully.
    ///
    /// On a parse/build failure it returns an error and the old tree stays
    /// unchanged; retrying requires waiting for the next file event.
    ///
    /// This method has no world or time available, so it cannot abort a
    /// Running old tree before replacing it. Use [`TreeWatcher::tick`] or
    /// [`TreeWatcher::reload_now_with_world`] when external side effects from
    /// the old tree must be cleaned up.
    pub fn poll(&mut self) -> Result<bool, HotReloadError> {
        self.reload_if_ready(None)
    }

    /// Reloads from disk once immediately, without waiting for a file event or
    /// debounce.
    ///
    /// Like [`TreeWatcher::poll`], this does not abort a Running old tree; use
    /// [`TreeWatcher::reload_now_with_world`] for that.
    pub fn reload_now(&mut self) -> Result<(), HotReloadError> {
        self.pending_since = None;
        self.reload_with_world(None)
    }

    /// Reloads from disk immediately and aborts a Running old tree first.
    ///
    /// `abort` runs before the old tree is replaced and before its blackboard is
    /// moved to the new tree, so cleanup callbacks can still read old state.
    pub fn reload_now_with_world(
        &mut self,
        world: &mut W,
        time: Time,
    ) -> Result<(), HotReloadError> {
        self.pending_since = None;
        self.reload_with_world(Some((world, time)))
    }

    /// Processes hot reload first, then ticks the current tree.
    ///
    /// If a reload is applied, the old Running tree is aborted before it is
    /// replaced, so held keys and other external side effects are released.
    /// If the reload fails, this returns an error and does not tick; to keep
    /// using the old tree, tick it directly via [`TreeWatcher::tree_mut`], which
    /// is still valid.
    pub fn tick(&mut self, world: &mut W, time: Time) -> Result<Status, HotReloadError> {
        self.reload_if_ready(Some((world, time)))?;
        Ok(self.tree.tick(world, time))
    }

    fn reload_if_ready(&mut self, world: Option<(&mut W, Time)>) -> Result<bool, HotReloadError> {
        let mut relevant = false;
        let mut watch_error = None;
        let mut disconnected = false;

        loop {
            match self.events.try_recv() {
                Ok(Ok(event)) => {
                    if self.is_relevant(&event) {
                        relevant = true;
                    }
                }
                Ok(Err(error)) => {
                    if watch_error.is_none() {
                        watch_error = Some(error);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        // Start the debounce clock on the first relevant event of a burst.
        // Resetting it on every event would let a writer that edits more often
        // than the debounce interval postpone the reload forever.
        if relevant && self.pending_since.is_none() {
            self.pending_since = Some(Instant::now());
        }
        if self.pending_since.is_none() && self.files_changed() {
            self.pending_since = Some(Instant::now());
        }
        if let Some(error) = watch_error {
            return Err(HotReloadError::Watch(error));
        }
        if disconnected {
            return Err(HotReloadError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "hot-reload event channel disconnected",
            )));
        }

        let Some(since) = self.pending_since else {
            return Ok(false);
        };
        if since.elapsed() < self.debounce {
            return Ok(false);
        }

        self.pending_since = None;
        self.reload_with_world(world)?;
        Ok(true)
    }

    fn read_spec_with_retry(&mut self) -> Result<TreeSpec, HotReloadError> {
        let deadline = Instant::now() + RELOAD_PARSE_RETRY_BUDGET;
        loop {
            let (text, stamp) = match read_config_text(&self.path, self.max_config_bytes) {
                Ok(result) => result,
                Err(error) => {
                    self.root_stamp = file_stamp(&self.path);
                    return Err(error);
                }
            };
            self.root_stamp = stamp;
            self.root_fingerprint = content_fingerprint(text.as_bytes());
            match self.parser.as_ref()(&text) {
                Ok(spec) => return Ok(spec),
                Err(error) if Instant::now() >= deadline => return Err(error.into()),
                Err(_) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(RELOAD_PARSE_RETRY_DELAY.min(remaining));
                }
            }
        }
    }

    fn reload_with_world(&mut self, world: Option<(&mut W, Time)>) -> Result<(), HotReloadError> {
        let result = self.reload_inner(world);
        // Only a successful build describes the current include graph. Keeping
        // the previous list after a failure lets a deleted-and-recreated
        // include trigger a later reload instead of silently dropping out of
        // the watched set.
        if result.is_ok() {
            self.watched_includes = self
                .resolver
                .as_deref()
                .map(collect_watched_includes)
                .unwrap_or_default();
        } else {
            for include in &mut self.watched_includes {
                include.stamp = file_stamp(&include.path);
            }
            if let Some(resolver) = self.resolver.as_deref() {
                for include in collect_watched_includes(resolver) {
                    if let Some(existing) = self
                        .watched_includes
                        .iter_mut()
                        .find(|existing| existing.path == include.path)
                    {
                        existing.stamp = include.stamp;
                    } else {
                        self.watched_includes.push(include);
                    }
                }
            }
        }
        result
    }

    fn reload_inner(&mut self, world: Option<(&mut W, Time)>) -> Result<(), HotReloadError> {
        let spec = self.read_spec_with_retry()?;
        let mut new_tree = match self.resolver.as_deref() {
            Some(resolver) => {
                resolver.reset_watched_paths();
                spec.build_with_resolver(&self.registry, resolver)?
            }
            None => spec.build(&self.registry)?,
        };

        let snapshot = if self.preserve_state {
            self.tree.snapshot_by_id().ok()
        } else {
            None
        };

        if let Some((world, time)) = world {
            self.tree.abort(world, time);
        }

        let board = std::mem::take(self.tree.blackboard_mut());
        *new_tree.blackboard_mut() = board;

        let (restored, restore_error) = match &snapshot {
            Some(snapshot) => match new_tree.restore_by_id_matching(snapshot) {
                Ok(count) => (count, None),
                Err(error) => {
                    new_tree.reset();
                    (0, Some(error.to_string()))
                }
            },
            None => (0, None),
        };

        let diff = TreeDiff::between(&self.tree, &new_tree);
        self.tree = new_tree;
        self.last_restored = Some(restored);
        self.last_restore_error = restore_error;
        self.diff_history.push_now(diff);

        Ok(())
    }

    fn includes_changed(&self) -> bool {
        self.watched_includes
            .iter()
            .any(|include| file_stamp(&include.path) != include.stamp)
    }

    fn files_changed(&self) -> bool {
        if file_stamp(&self.path) != self.root_stamp {
            return true;
        }
        self.root_content_changed() || self.includes_changed()
    }

    fn root_content_changed(&self) -> bool {
        let Some(stamp) = self.root_stamp else {
            return false;
        };
        let Some(modified) = stamp.modified else {
            return false;
        };
        let now = SystemTime::now();
        let recent = now
            .duration_since(modified)
            .is_ok_and(|age| age <= Duration::from_secs(2))
            || modified.duration_since(now).is_ok();
        if !recent {
            return false;
        }
        match fs::read(&self.path) {
            Ok(bytes) => content_fingerprint(&bytes) != self.root_fingerprint,
            Err(_) => true,
        }
    }

    fn is_relevant(&self, event: &Event) -> bool {
        if !matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
        ) {
            return false;
        }

        match self.path.file_name() {
            Some(name) => event
                .paths
                .iter()
                .any(|event_path| event_path.file_name() == Some(name)),
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use crate::blackboard::Key;
    use crate::command::CommandBuffer;
    use crate::config::FsIncludeResolver;
    use crate::context::Context;
    use crate::status::Status;
    use crate::time::Time;

    use super::*;

    static COMMANDS: Key<CommandBuffer<&'static str>> = crate::key!("commands");
    static MARKER: Key<u32> = crate::key!("marker");
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    fn temp_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "playact_hot_reload_{}_{}.json",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn registry() -> NodeRegistry<()> {
        let mut registry = NodeRegistry::<()>::new();

        registry
            .action::<()>("old", |_| {
                move |ctx: &mut Context<'_, ()>| {
                    push(ctx, "old");
                    Status::Success
                }
            })
            .expect("register old");
        registry
            .action::<()>("new", |_| {
                move |ctx: &mut Context<'_, ()>| {
                    push(ctx, "new");
                    Status::Success
                }
            })
            .expect("register new");

        registry
    }

    fn push(ctx: &mut Context<'_, ()>, value: &'static str) {
        ctx.blackboard()
            .get_or_insert_with(&COMMANDS, CommandBuffer::new)
            .push(value);
    }

    fn drain(watcher: &mut TreeWatcher<()>) -> Vec<&'static str> {
        watcher
            .tree_mut()
            .blackboard_mut()
            .get_mut(&COMMANDS)
            .map(|buffer| buffer.drain().collect())
            .unwrap_or_default()
    }

    #[test]
    fn watcher_is_send_when_the_world_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<TreeWatcher<()>>();
    }

    #[test]
    fn files_changed_detects_root_stamp_without_events() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
        )
        .expect("write initial");
        let watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"new"}}"#,
        )
        .expect("write new");
        assert!(
            watcher.files_changed(),
            "root stamp changes must be detected even when notify events are lost"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn poll_reports_disconnected_event_channel() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
        )
        .expect("write initial");
        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        let (sender, receiver) = mpsc::channel();
        drop(sender);
        watcher.events = receiver;
        let error = watcher
            .poll()
            .expect_err("a disconnected watcher channel must be reported");
        assert!(
            error.to_string().contains("disconnected"),
            "unexpected error: {error}"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn drain_error_preserves_pending_relevant_event() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
        )
        .expect("write initial");
        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        let (sender, receiver) = mpsc::sync_channel(4);
        let event =
            Event::new(EventKind::Modify(notify::event::ModifyKind::Any)).add_path(path.clone());
        sender.send(Ok(event)).expect("send relevant event");
        sender
            .send(Err(notify::Error::generic("watch failure")))
            .expect("send watch error");
        watcher.events = receiver;
        let error = watcher.poll().expect_err("a watch error must be reported");
        assert!(
            error.to_string().contains("watch failure"),
            "unexpected error: {error}"
        );
        assert!(
            watcher.pending_since.is_some(),
            "a relevant event drained before the error must still arm the debounce"
        );
        let _ = fs::remove_file(&path);
    }

    static TRANSIENT_PARSER_CALLS: AtomicU32 = AtomicU32::new(0);
    static TRANSIENT_PARSER_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

    fn transient_parser(text: &str) -> Result<TreeSpec, ConfigError> {
        let call = TRANSIENT_PARSER_CALLS.fetch_add(1, Ordering::SeqCst);
        if call == 1 {
            // Simulate the writer completing the file after the watcher read a
            // partial snapshot of it.
            fs::write(
                TRANSIENT_PARSER_PATH.get().expect("parser path"),
                r#"{"version":1,"root":{"type":"action","name":"new"}}"#,
            )
            .expect("finish write");
            return Err(ConfigError::new("EOF while parsing a value"));
        }
        TreeSpec::from_json_str(text)
    }

    #[test]
    fn reload_retries_a_transient_parse_failure() {
        let path = temp_path();
        let _ = TRANSIENT_PARSER_PATH.set(path.clone());
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
        )
        .expect("write initial");
        let mut watcher =
            TreeWatcher::<()>::with_parser(path.clone(), registry(), transient_parser)
                .expect("watcher");
        let mut world = ();
        fs::write(&path, r#"{"version":1,"#).expect("write partial");
        watcher
            .reload_now()
            .expect("a transient parse failure should be retried");
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reload_retries_until_a_slow_writer_finishes() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
        )
        .expect("write initial");
        let mut watcher = TreeWatcher::<()>::json(path.clone(), registry()).expect("watcher");
        let mut world = ();
        fs::write(&path, "").expect("truncate config");
        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            fs::write(
                &writer_path,
                r#"{"version":1,"root":{"type":"action","name":"new"}}"#,
            )
            .expect("write new config");
        });
        watcher
            .reload_now()
            .expect("a slow writer should be retried until it finishes");
        writer.join().expect("writer");
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn continuous_writes_do_not_starve_the_debounce() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
        )
        .expect("write config");
        let mut watcher = TreeWatcher::json(path.clone(), registry())
            .expect("watcher")
            .with_debounce(Duration::from_millis(150));

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer_path = path.clone();
        let writer_stop = Arc::clone(&stop);
        let writer = std::thread::spawn(move || {
            while !writer_stop.load(Ordering::Relaxed) {
                fs::write(
                    &writer_path,
                    r#"{"version":1,"root":{"type":"action","name":"old"}}"#,
                )
                .expect("rewrite config");
                std::thread::sleep(Duration::from_millis(30));
            }
        });

        let started = Instant::now();
        let mut reloaded = false;
        while started.elapsed() < Duration::from_millis(900) {
            if watcher.poll().expect("poll") {
                reloaded = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        stop.store(true, Ordering::Relaxed);
        writer.join().expect("writer");
        let _ = fs::remove_file(&path);

        assert!(
            reloaded,
            "continuous writes must not starve the debounce forever"
        );
    }

    fn registry_with_hold(
        aborts: Arc<AtomicU32>,
        seen: Arc<Mutex<Option<u32>>>,
    ) -> NodeRegistry<()> {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .custom::<()>(
                "hold",
                move |_params: (), _children: Vec<crate::node::BoxedNode<()>>| {
                    let aborts = Arc::clone(&aborts);
                    let seen = Arc::clone(&seen);
                    Ok(Box::new(
                        crate::leaf::Action::<()>::new("hold", |_| Status::Running).with_abort(
                            move |ctx| {
                                aborts.fetch_add(1, Ordering::Relaxed);
                                *seen.lock().expect("seen lock") =
                                    ctx.blackboard_ref().get(&MARKER).copied();
                            },
                        ),
                    ))
                },
            )
            .expect("register hold");
        registry
            .action::<()>("new", |_| {
                move |ctx: &mut Context<'_, ()>| {
                    push(ctx, "new");
                    Status::Success
                }
            })
            .expect("register new");
        registry
    }

    fn legacy_migrator() -> ConfigMigrator {
        ConfigMigrator::new()
            .with_migration(0, |mut document: serde_json::Value| {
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

    fn write_limiter_config(path: &Path, action: &str) {
        write_limiter_config_with_max(path, 2, action);
    }

    fn write_limiter_config_with_max(path: &Path, max: usize, action: &str) {
        let config = format!(
            r#"{{"root":{{"type":"identified","id":"limit","child":{{"type":"limiter","max":{max},"child":{{"type":"action","name":"{action}"}}}}}}}}"#
        );
        fs::write(path, config).expect("write limiter config");
    }

    #[test]
    fn reload_rebuilds_and_preserves_blackboard() {
        let path = temp_path();
        fs::write(&path, r#"{"root":{"type":"action","name":"old"}}"#).expect("write initial");

        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        watcher.tree_mut().blackboard_mut().set(&MARKER, 42);

        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        fs::write(&path, r#"{"root":{"type":"action","name":"new"}}"#).expect("write new");
        watcher.reload_now().expect("reload");

        assert_eq!(watcher.tree().blackboard().get(&MARKER), Some(&42));
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);

        fs::write(&path, "{").expect("write invalid");
        assert!(watcher.reload_now().is_err());

        // The old tree remains usable after a failure.
        assert_eq!(watcher.tree().blackboard().get(&MARKER), Some(&42));
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn migrations_apply_on_initial_load_and_reload() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":0,"tree":{"type":"action","name":"old"}}"#,
        )
        .expect("write initial");

        let mut watcher = TreeWatcher::<()>::with_migrator(
            &path,
            registry(),
            legacy_migrator(),
            ConfigFormat::Json,
        )
        .expect("watcher");
        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        fs::write(
            &path,
            r#"{"version":0,"tree":{"type":"action","name":"new"}}"#,
        )
        .expect("write new");
        watcher.reload_now().expect("reload");
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reload_rebuilds_configured_services() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"root":{"type":"action","name":"old"},"services":[{"type":"action","name":"old"}]}"#,
        )
        .expect("write initial");

        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old", "old"]);

        fs::write(
            &path,
            r#"{"root":{"type":"action","name":"new"},"services":[{"type":"action","name":"new"}]}"#,
        )
        .expect("write new");
        watcher.reload_now().expect("reload");
        assert_eq!(watcher.tree().service_count(), 1);

        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new", "new"]);

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reload_reports_structural_diff() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"root":{"type":"sequence","children":[
                {"type":"identified","id":"a","child":{"type":"action","name":"old"}},
                {"type":"identified","id":"b","child":{"type":"action","name":"old"}}
            ]}}"#,
        )
        .expect("write initial");

        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        assert!(watcher.last_diff().is_none());

        fs::write(
            &path,
            r#"{"root":{"type":"sequence","children":[
                {"type":"identified","id":"b","child":{"type":"action","name":"new"}},
                {"type":"identified","id":"c","child":{"type":"action","name":"new"}}
            ]},"services":[
                {"type":"identified","id":"svc","child":{"type":"action","name":"new"}}
            ]}"#,
        )
        .expect("write new");
        watcher.reload_now().expect("reload");

        assert_eq!(watcher.last_revision(), Some(1));
        assert!(watcher.last_timestamp().is_some());

        let diff = watcher.last_diff().expect("diff");
        assert_eq!(diff.added.len(), 2);
        assert_eq!(diff.added[0].id.as_str(), "c");
        assert_eq!(diff.added[1].id.as_str(), "svc");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].id.as_str(), "a");
        assert_eq!(diff.moved.len(), 1);
        assert_eq!(diff.moved[0].id.as_str(), "b");
        assert_eq!(diff.moved[0].from.to_string(), "root.children[1]");
        assert_eq!(diff.moved[0].to.to_string(), "root.children[0]");
        // `b` also changed its action name, so it is reported as moved and renamed.
        assert_eq!(diff.renamed.len(), 1);
        let renamed = &diff.renamed[0];
        assert_eq!(renamed.id.as_str(), "b");
        assert_eq!(renamed.path.to_string(), "root.children[0]");
        assert_eq!(renamed.old_name, "old");
        assert_eq!(renamed.new_name, "new");

        assert!(watcher.take_last_diff().is_some());
        assert!(watcher.last_diff().is_none());

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reload_keeps_bounded_diff_history() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"root":{"type":"sequence","children":[
                {"type":"identified","id":"a","child":{"type":"action","name":"old"}}
            ]}}"#,
        )
        .expect("write initial");

        let mut watcher = TreeWatcher::<()>::json(&path, registry())
            .expect("watcher")
            .with_diff_history(2);

        for (id, action) in [("b", "new"), ("c", "new")] {
            fs::write(
                &path,
                format!(
                    r#"{{"root":{{"type":"sequence","children":[
                        {{"type":"identified","id":"{id}","child":{{"type":"action","name":"{action}"}}}}
                    ]}}}}"#
                ),
            )
            .expect("write config");
            watcher.reload_now().expect("reload");
        }

        assert_eq!(watcher.diff_history().len(), 2);
        assert_eq!(watcher.last_revision(), Some(2));
        assert_eq!(watcher.diff_history().oldest_revision(), Some(1));
        let ids: Vec<&str> = watcher
            .diff_history()
            .iter()
            .map(|diff| diff.added[0].id.as_str())
            .collect();
        assert_eq!(ids, vec!["b", "c"]);
        assert_eq!(
            watcher.last_diff().expect("latest").added[0].id.as_str(),
            "c"
        );

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reload_resets_node_state_by_default() {
        let path = temp_path();
        write_limiter_config(&path, "old");

        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);
        assert_eq!(watcher.last_restored(), None);

        write_limiter_config(&path, "new");
        watcher.reload_now().expect("reload");
        assert_eq!(watcher.last_restored(), Some(0));

        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Failure
        );

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reload_can_preserve_node_state_by_id() {
        let path = temp_path();
        write_limiter_config(&path, "old");

        let mut watcher = TreeWatcher::<()>::json(&path, registry())
            .expect("watcher")
            .with_state_preservation(true);
        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);
        assert_eq!(watcher.last_restored(), None);

        write_limiter_config(&path, "new");
        watcher.reload_now().expect("reload");
        assert_eq!(watcher.last_restored(), Some(1));
        let report = watcher.last_reload().expect("reload report");
        assert_eq!(report.revision, 1);
        assert_eq!(report.restored, Some(1));
        assert!(report.timestamp.is_some());
        assert!(report.restore_error.is_none());
        assert_eq!(report.diff, watcher.last_diff().expect("diff"));

        // The limiter already consumed one of its two runs before the reload.
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Failure
        );
        assert!(drain(&mut watcher).is_empty());

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reload_reports_rejected_state_restore() {
        let path = temp_path();
        write_limiter_config_with_max(&path, 2, "old");

        let mut watcher = TreeWatcher::<()>::json(&path, registry())
            .expect("watcher")
            .with_state_preservation(true);
        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);
        assert!(watcher.last_restore_error().is_none());

        // The old limiter has done=1, which the new max=1 limiter rejects.
        write_limiter_config_with_max(&path, 1, "new");
        watcher.reload_now().expect("reload");
        assert_eq!(watcher.last_restored(), Some(0));
        let report = watcher.last_reload().expect("reload report");
        assert_eq!(report.restored, Some(0));
        let error = report.restore_error.expect("restore error");
        assert!(error.contains("limit"), "unexpected error: {error}");
        assert_eq!(watcher.last_restore_error(), Some(error));

        // The rejected state was reset, so the new limiter starts from zero.
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Failure
        );
        assert!(drain(&mut watcher).is_empty());

        drop(watcher);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn failed_reload_keeps_the_watched_include_list() {
        use crate::config::FsIncludeResolver;

        let dir = std::env::temp_dir().join(format!(
            "playact_hot_reload_keep_include_{}_{}",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create dir");
        let root = dir.join("root.json");
        let sub = dir.join("sub.json");
        fs::write(&root, r#"{"root":{"type":"include","path":"sub.json"}}"#).expect("write root");
        fs::write(&sub, r#"{"root":{"type":"action","name":"old"}}"#).expect("write sub");

        let resolver = FsIncludeResolver::json(&dir).expect("resolver");
        let mut watcher =
            TreeWatcher::<()>::json_with_resolver(&root, registry(), resolver).expect("watcher");
        assert!(
            !watcher.watched_includes.is_empty(),
            "the initial build must record the include"
        );

        fs::remove_file(&sub).expect("remove include");
        watcher
            .reload_now()
            .expect_err("a missing include must fail");

        assert!(
            !watcher.watched_includes.is_empty(),
            "a failed reload must keep the previous include list"
        );

        drop(watcher);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_resolves_includes() {
        use crate::config::FsIncludeResolver;

        let dir = std::env::temp_dir().join(format!(
            "playact_hot_reload_include_{}_{}",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create dir");
        let root = dir.join("root.json");
        let sub = dir.join("sub.json");
        fs::write(&root, r#"{"root":{"type":"include","path":"sub.json"}}"#).expect("write root");
        fs::write(&sub, r#"{"root":{"type":"action","name":"old"}}"#).expect("write sub");

        let resolver = FsIncludeResolver::json(&dir).expect("resolver");
        let mut watcher =
            TreeWatcher::<()>::json_with_resolver(&root, registry(), resolver).expect("watcher");

        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        fs::write(&sub, r#"{"root":{"type":"action","name":"new"}}"#).expect("write sub new");
        watcher.reload_now().expect("reload include");
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);

        drop(watcher);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn poll_reloads_when_an_include_changes() {
        use crate::config::FsIncludeResolver;

        let dir = std::env::temp_dir().join(format!(
            "playact_hot_reload_include_poll_{}_{}",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create dir");
        let root = dir.join("root.json");
        let sub = dir.join("sub.json");
        let leaf = dir.join("leaf.json");
        fs::write(&root, r#"{"root":{"type":"include","path":"sub.json"}}"#).expect("write root");
        fs::write(&sub, r#"{"root":{"type":"include","path":"leaf.json"}}"#).expect("write sub");
        fs::write(
            &leaf,
            "{\n  \"root\": { \"type\": \"action\", \"name\": \"old\" }\n}\n",
        )
        .expect("write leaf");

        let resolver = FsIncludeResolver::json(&dir).expect("resolver");
        let mut watcher = TreeWatcher::<()>::json_with_resolver(&root, registry(), resolver)
            .expect("watcher")
            .with_debounce(Duration::ZERO);

        let mut watched: Vec<PathBuf> = watcher.include_paths().map(Path::to_path_buf).collect();
        watched.sort();
        let mut expected = vec![
            sub.canonicalize().expect("canonical sub"),
            leaf.canonicalize().expect("canonical leaf"),
        ];
        expected.sort();
        assert_eq!(watched, expected);

        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        // Change only the nested include; neither the root nor filesystem events
        // for it are needed: the watcher polls the recorded include paths.
        fs::write(&leaf, r#"{"root":{"type":"action","name":"new"}}"#).expect("write leaf new");
        assert!(watcher.poll().expect("poll reload"));
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);

        drop(watcher);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn tick_aborts_a_running_tree_before_applying_a_reload() {
        let dir = std::env::temp_dir().join(format!(
            "playact_hot_reload_abort_{}_{}",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create dir");
        let root = dir.join("root.json");
        let sub = dir.join("sub.json");
        fs::write(
            &root,
            r#"{"version":1,"root":{"type":"include","path":"sub.json"}}"#,
        )
        .expect("write root");
        fs::write(
            &sub,
            r#"{"version":1,"root":{"type":"custom","kind":"hold"}}"#,
        )
        .expect("write sub");

        let aborts = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(Mutex::new(None));
        let registry = registry_with_hold(Arc::clone(&aborts), Arc::clone(&seen));
        let mut watcher = TreeWatcher::<()>::json_with_resolver(
            &root,
            registry,
            FsIncludeResolver::json(&dir).expect("resolver"),
        )
        .expect("watcher")
        .with_debounce(Duration::ZERO);

        let mut world = ();
        assert_eq!(
            watcher.tick(&mut world, Time::ZERO).expect("initial tick"),
            Status::Running
        );
        watcher.tree_mut().blackboard_mut().set(&MARKER, 42);

        fs::write(
            &sub,
            r#"{"version":1,"root":{"type":"action","name":"new"}}"#,
        )
        .expect("write new sub");
        assert_eq!(
            watcher
                .tick(&mut world, Time::from_millis(10, 10))
                .expect("reload tick"),
            Status::Success
        );
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
        assert_eq!(*seen.lock().expect("seen lock"), Some(42));
        assert_eq!(drain(&mut watcher), vec!["new"]);

        drop(watcher);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_now_with_world_aborts_a_running_tree() {
        let path = temp_path();
        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"custom","kind":"hold"}}"#,
        )
        .expect("write initial");

        let aborts = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(Mutex::new(None));
        let registry = registry_with_hold(Arc::clone(&aborts), Arc::clone(&seen));
        let mut watcher = TreeWatcher::<()>::json(&path, registry).expect("watcher");

        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Running
        );
        watcher.tree_mut().blackboard_mut().set(&MARKER, 7);

        fs::write(
            &path,
            r#"{"version":1,"root":{"type":"action","name":"new"}}"#,
        )
        .expect("write new");
        watcher
            .reload_now_with_world(&mut world, Time::from_millis(10, 10))
            .expect("world-aware reload");
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
        assert_eq!(*seen.lock().expect("seen lock"), Some(7));
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["new"]);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reload_rejects_oversized_config_and_keeps_tree() {
        let path = temp_path();
        fs::write(&path, r#"{"root":{"type":"action","name":"old"}}"#).expect("write initial");

        let mut watcher = TreeWatcher::<()>::json(&path, registry())
            .expect("watcher")
            .with_max_config_bytes(32);

        let mut world = ();
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        fs::write(&path, "x".repeat(64)).expect("write oversized config");
        let error = watcher.reload_now().expect_err("oversized config");
        assert!(
            matches!(error, HotReloadError::ConfigTooLarge { .. }),
            "unexpected error: {error}"
        );

        // The old tree is still usable.
        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        let _ = fs::remove_file(&path);
    }

    fn wide_config(actions: usize) -> String {
        let children = (0..actions)
            .map(|_| r#"{"type":"action","name":"old"}"#)
            .collect::<Vec<_>>()
            .join(",");
        format!(r#"{{"version":1,"root":{{"type":"sequence","children":[{children}]}}}}"#)
    }

    #[test]
    fn initial_config_over_build_limits_is_rejected() {
        let path = temp_path();
        fs::write(&path, wide_config(10_001)).expect("write wide config");

        let error = TreeWatcher::<()>::json(&path, registry())
            .err()
            .expect("node budget");
        assert!(
            matches!(error, HotReloadError::Build(_)),
            "unexpected error: {error}"
        );
        assert!(
            error.to_string().contains("max_nodes"),
            "unexpected error: {error}"
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reload_rejects_config_over_build_limits_and_keeps_tree() {
        let path = temp_path();
        fs::write(&path, r#"{"root":{"type":"action","name":"old"}}"#).expect("write initial");

        let mut watcher = TreeWatcher::<()>::json(&path, registry()).expect("watcher");
        let mut world = ();

        fs::write(&path, wide_config(10_001)).expect("write wide config");
        let error = watcher.reload_now().expect_err("node budget");
        assert!(
            matches!(error, HotReloadError::Build(_)),
            "unexpected error: {error}"
        );
        assert!(
            error.to_string().contains("max_nodes"),
            "unexpected error: {error}"
        );

        assert_eq!(
            watcher.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut watcher), vec!["old"]);

        let _ = fs::remove_file(&path);
    }
}
