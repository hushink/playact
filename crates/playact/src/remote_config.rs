//! Remote configuration: fetch a `TreeSpec` over HTTP(S), refresh it on an
//! interval, and preserve blackboard data.
//!
//! This is the optional `remote-config` feature, which uses `reqwest::blocking`
//! and does not pull in an async runtime. Refreshes run synchronously on the
//! thread calling `poll`/`tick`, so in high-latency environments move refreshing
//! to a worker thread or use a custom `Client` with a timeout.
//!
//! # Security defaults
//!
//! - Only `http` and `https` URLs are accepted. Plaintext `http` is rejected
//!   for non-loopback hosts; it remains available for `localhost`/loopback
//!   testing. The default client enables `https_only` for `https` URLs, follows
//!   at most five redirects, requires every redirect to stay on the same host
//!   and explicit port, and rejects `https` -> `http` downgrades. A custom
//!   client passed to [`RemoteTreeLoader::with_client`] owns its redirect and
//!   TLS policy but still has to pass URL validation.
//! - Response bodies are capped at [`MAX_REMOTE_CONFIG_BYTES`] and read with a
//!   total deadline ([`DEFAULT_BODY_TIMEOUT`]); a slow trickle cannot block the
//!   caller indefinitely. A deadline that overflows `Instant` is rejected
//!   instead of silently disabling the timeout.
//! - A [`ResponseVerifier`] runs before parsing. `verify_with_context` receives
//!   the final URL and status after redirects. If a verifier is installed it
//!   must also implement `verify_not_modified`; the default rejects 304
//!   responses so a cached representation cannot bypass verification forever.
//!
//! Refresh semantics match hot reload:
//! - Once a new configuration builds successfully it replaces the old tree (root
//!   and configured services), blackboard data is preserved, and node-internal
//!   state is reset by default;
//! - With [`RemoteTreeLoader::with_state_preservation`] enabled, node state is
//!   also restored by stable `NodeId` for nodes that still exist; renamed or
//!   removed IDs start from their reset state;
//! - Each successful refresh records a [`crate::TreeDiff`] with nodes added,
//!   removed, moved, or renamed according to their `NodeId` and structural path;
//!   [`RemoteTreeLoader::with_diff_history`] keeps a bounded history instead of
//!   only the latest diff;
//! - When a refresh is applied through [`RemoteTreeLoader::tick`] or
//!   [`RemoteTreeLoader::refresh_now_with_world`], a Running old tree is aborted
//!   before it is replaced; its blackboard is still available to abort callbacks
//!   and is then moved to the new tree;
//! - [`RemoteTreeLoader::poll`] and [`RemoteTreeLoader::refresh_now`] have no
//!   world or time and therefore cannot run abort callbacks;
//! - On parse/build/network failure the old tree stays untouched and the error
//!   is returned;
//! - ETag / Last-Modified conditional requests are supported, and a 304 skips
//!   rebuilding;
//! - Tracers are not preserved; reinstall them through
//!   [`RemoteTreeLoader::tree_mut`] after a refresh.

use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use reqwest;
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::{HeaderMap, IF_MODIFIED_SINCE, IF_NONE_MATCH};

use crate::config::{
    ConfigBuildError, ConfigError, ConfigFormat, ConfigMigrator, IncludeResolver, NodeRegistry,
    TreeParser, TreeSpec, ValidationLimits,
};
use crate::diff::{DiffHistory, TreeDiff};
use crate::reload::ReloadReport;
use crate::status::Status;
use crate::time::Time;
use crate::tree::BehaviorTree;

/// Maximum response body accepted from a remote configuration endpoint.
pub const MAX_REMOTE_CONFIG_BYTES: usize = 1024 * 1024;

/// Default total time allowed for reading one response body: 30 seconds.
pub const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum number of redirects followed by the default client.
const MAX_REDIRECTS: usize = 5;

/// Verifies remote configuration responses before parsing.
///
/// Implement this for signatures, MACs, allowlists, or other transport-level
/// checks. The verifier runs on the initial load and every refresh, before any
/// configuration is deserialized.
pub trait ResponseVerifier: Send + Sync {
    /// Returns an error message when the response must be rejected.
    fn verify(&self, headers: &HeaderMap, body: &[u8]) -> Result<(), String>;

    /// Verifies a response together with its final URL and status.
    ///
    /// The default delegates to [`ResponseVerifier::verify`]. Override this to
    /// bind a signature or allowlist to the final URL after redirects, or to
    /// reject unexpected statuses.
    fn verify_with_context(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        _final_url: &reqwest::Url,
        _status: StatusCode,
    ) -> Result<(), String> {
        self.verify(headers, body)
    }

    /// Verifies a `304 Not Modified` response.
    ///
    /// A 304 has no body and skips [`verify`](ResponseVerifier::verify); it
    /// reuses the previously verified configuration. The default rejects the
    /// response: a verifier that cannot check freshness must not silently
    /// accept a cached representation forever. Override this to accept and
    /// validate 304 responses.
    fn verify_not_modified(
        &self,
        _headers: &HeaderMap,
        _final_url: &reqwest::Url,
    ) -> Result<(), String> {
        Err(String::from(
            "304 responses require verify_not_modified to accept them",
        ))
    }
}

/// Remote configuration error.
#[derive(Debug)]
#[non_exhaustive]
pub enum RemoteConfigError {
    /// HTTP request or response error.
    Http(reqwest::Error),
    /// The URL is not a supported HTTP or HTTPS URL.
    InvalidUrl(String),
    /// Failed to read the response body.
    Io(std::io::Error),
    /// Reading the response body exceeded the configured deadline.
    BodyTimeout {
        /// Configured deadline.
        limit: Duration,
    },
    /// The response body exceeded [`MAX_REMOTE_CONFIG_BYTES`].
    ResponseTooLarge {
        /// Maximum accepted body size.
        limit: usize,
    },
    /// A [`ResponseVerifier`] rejected the response.
    Verification(String),
    /// Failed to parse or validate the configuration text.
    Parse(ConfigError),
    /// Configuration parsed but building the behavior tree failed.
    Build(ConfigBuildError),
    /// The server returned an unexpected 304 Not Modified on the initial load.
    NotModified,
}

impl std::fmt::Display for RemoteConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(error) => write!(
                f,
                "remote-config HTTP error: {}",
                redacted_reqwest_error(error)
            ),
            Self::InvalidUrl(message) => write!(f, "remote-config invalid URL: {message}"),
            Self::Io(error) => write!(f, "remote-config body read error: {error}"),
            Self::BodyTimeout { limit } => {
                write!(f, "remote-config body read exceeded {limit:?}")
            }
            Self::ResponseTooLarge { limit } => {
                write!(f, "remote-config response exceeds {limit} bytes")
            }
            Self::Verification(message) => {
                write!(f, "remote-config response verification failed: {message}")
            }
            Self::Parse(error) => write!(f, "remote-config parse error: {error}"),
            Self::Build(error) => write!(f, "remote-config build error: {error}"),
            Self::NotModified => f.write_str("remote-config initial response was 304 Not Modified"),
        }
    }
}

impl std::error::Error for RemoteConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Parse(error) => Some(error),
            Self::Build(error) => Some(error),
            Self::InvalidUrl(_)
            | Self::BodyTimeout { .. }
            | Self::ResponseTooLarge { .. }
            | Self::Verification(_)
            | Self::NotModified => None,
        }
    }
}

impl From<reqwest::Error> for RemoteConfigError {
    fn from(value: reqwest::Error) -> Self {
        Self::Http(value.without_url())
    }
}

impl From<ConfigError> for RemoteConfigError {
    fn from(value: ConfigError) -> Self {
        Self::Parse(value)
    }
}

impl From<ConfigBuildError> for RemoteConfigError {
    fn from(value: ConfigBuildError) -> Self {
        Self::Build(value)
    }
}

type Fetched<W> = Option<(BehaviorTree<W>, Option<String>, Option<String>)>;

type TextParser = Arc<dyn Fn(&str) -> Result<TreeSpec, ConfigError> + Send + Sync>;

/// Remote configuration loader.
pub struct RemoteTreeLoader<W: 'static> {
    url: String,
    client: Client,
    registry: NodeRegistry<W>,
    parser: TextParser,
    resolver: Option<Box<dyn IncludeResolver>>,
    verifier: Option<Box<dyn ResponseVerifier>>,
    tree: BehaviorTree<W>,
    refresh_interval: Duration,
    body_timeout: Duration,
    last_refresh: Instant,
    etag: Option<String>,
    last_modified: Option<String>,
    preserve_state: bool,
    last_restored: Option<usize>,
    last_restore_error: Option<String>,
    diff_history: DiffHistory,
}

impl<W: 'static> RemoteTreeLoader<W> {
    /// Creates a loader with a custom parser and the default `Client`; a failed
    /// initial load returns an error.
    pub fn with_parser(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_impl(url, registry, Arc::new(parser), None, None)
    }

    /// Creates a loader with a custom parser and include resolver.
    ///
    /// The resolver runs again on the initial load and on every refresh; a 304
    /// response does not rebuild the tree, so changes to include contents require
    /// a changed ETag/Last-Modified or a manual reload.
    pub fn with_parser_and_resolver(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_impl(
            url,
            registry,
            Arc::new(parser),
            Some(Box::new(resolver)),
            None,
        )
    }

    /// Creates a loader with a version migration pipeline.
    ///
    /// Use [`FsIncludeResolver::auto_with_migrator`](crate::config::FsIncludeResolver::auto_with_migrator)
    /// together with [`RemoteTreeLoader::with_migrator_and_resolver`] to migrate
    /// included files as well.
    pub fn with_migrator(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_impl(url, registry, Arc::new(migrator.parser(format)), None, None)
    }

    /// Creates a loader with a version migration pipeline and include resolver.
    pub fn with_migrator_and_resolver(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_impl(
            url,
            registry,
            Arc::new(migrator.parser(format)),
            Some(Box::new(resolver)),
            None,
        )
    }

    /// Creates a loader with a response verifier.
    ///
    /// The verifier runs on the initial fetch and every refresh, before parsing.
    pub fn with_parser_and_verifier(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
        verifier: impl ResponseVerifier + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_impl(
            url,
            registry,
            Arc::new(parser),
            None,
            Some(Box::new(verifier)),
        )
    }

    fn with_parser_impl(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TextParser,
        resolver: Option<Box<dyn IncludeResolver>>,
        verifier: Option<Box<dyn ResponseVerifier>>,
    ) -> Result<Self, RemoteConfigError> {
        let url = url.into();
        let client = default_client(&url)?;
        Self::with_client_impl(client, url, registry, parser, resolver, verifier)
    }

    /// Creates a loader with a custom `Client`, which is convenient for
    /// configuring proxies, timeouts, and TLS.
    ///
    /// The caller owns the client's redirect and TLS policy; the default
    /// same-host redirect restriction and `https_only` setting are not applied.
    /// Use [`ResponseVerifier::verify_with_context`] to validate the final URL
    /// when redirects are allowed.
    pub fn with_client(
        client: Client,
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_client_impl(client, url, registry, Arc::new(parser), None, None)
    }

    /// Creates a loader with a custom `Client` and include resolver.
    pub fn with_client_and_resolver(
        client: Client,
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_client_impl(
            client,
            url,
            registry,
            Arc::new(parser),
            Some(Box::new(resolver)),
            None,
        )
    }

    /// Creates a loader with a custom `Client` and a version migration
    /// pipeline.
    pub fn with_client_and_migrator(
        client: Client,
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_client_impl(
            client,
            url,
            registry,
            Arc::new(migrator.parser(format)),
            None,
            None,
        )
    }

    /// Creates a loader with a custom `Client`, version migration pipeline, and
    /// include resolver.
    pub fn with_client_and_migrator_and_resolver(
        client: Client,
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        migrator: ConfigMigrator,
        format: ConfigFormat,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_client_impl(
            client,
            url,
            registry,
            Arc::new(migrator.parser(format)),
            Some(Box::new(resolver)),
            None,
        )
    }

    /// Creates a loader with a custom `Client` and response verifier.
    pub fn with_client_and_verifier(
        client: Client,
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TreeParser,
        verifier: impl ResponseVerifier + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_client_impl(
            client,
            url,
            registry,
            Arc::new(parser),
            None,
            Some(Box::new(verifier)),
        )
    }

    fn with_client_impl(
        client: Client,
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        parser: TextParser,
        resolver: Option<Box<dyn IncludeResolver>>,
        verifier: Option<Box<dyn ResponseVerifier>>,
    ) -> Result<Self, RemoteConfigError> {
        let url = url.into();
        validate_url(&url)?;
        let Some((tree, etag, last_modified)) = fetch(FetchRequest {
            client: &client,
            url: &url,
            parser: parser.as_ref(),
            registry: &registry,
            resolver: resolver.as_deref(),
            verifier: verifier.as_deref(),
            etag: None,
            last_modified: None,
            body_timeout: DEFAULT_BODY_TIMEOUT,
        })?
        else {
            return Err(RemoteConfigError::NotModified);
        };

        Ok(Self {
            url,
            client,
            registry,
            parser,
            resolver,
            verifier,
            tree,
            refresh_interval: Duration::from_secs(30),
            body_timeout: DEFAULT_BODY_TIMEOUT,
            last_refresh: Instant::now(),
            etag,
            last_modified,
            preserve_state: false,
            last_restored: None,
            last_restore_error: None,
            diff_history: DiffHistory::default(),
        })
    }

    /// Creates a loader for a remote JSON configuration.
    pub fn json(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser(url, registry, TreeSpec::from_json_str)
    }

    /// Creates a JSON loader with a response verifier.
    pub fn json_with_verifier(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        verifier: impl ResponseVerifier + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_and_verifier(url, registry, TreeSpec::from_json_str, verifier)
    }

    /// Creates a loader for a remote JSON configuration and an include resolver.
    pub fn json_with_resolver(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
        resolver: impl IncludeResolver + 'static,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser_and_resolver(url, registry, TreeSpec::from_json_str, resolver)
    }

    /// Creates a loader for a remote TOML configuration.
    #[cfg(feature = "toml")]
    pub fn toml(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser(url, registry, TreeSpec::from_toml_str)
    }

    /// Creates a loader for a remote YAML configuration.
    #[cfg(feature = "yaml")]
    pub fn yaml(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser(url, registry, TreeSpec::from_yaml_str)
    }

    /// Creates a loader for a remote RON configuration.
    #[cfg(feature = "ron")]
    pub fn ron(
        url: impl Into<String>,
        registry: NodeRegistry<W>,
    ) -> Result<Self, RemoteConfigError> {
        Self::with_parser(url, registry, TreeSpec::from_ron_str)
    }

    /// Sets the refresh interval; defaults to 30 seconds.
    #[must_use]
    pub fn with_refresh_interval(mut self, interval: Duration) -> Self {
        self.refresh_interval = interval;
        self
    }

    /// Sets the maximum total time spent reading one response body.
    ///
    /// Defaults to [`DEFAULT_BODY_TIMEOUT`] (30 seconds). The deadline is
    /// checked between reads, so a single blocked read is additionally bounded
    /// by the HTTP client's per-operation timeout. This applies to subsequent
    /// refreshes; the initial load uses the default.
    #[must_use]
    pub fn with_body_timeout(mut self, timeout: Duration) -> Self {
        self.body_timeout = timeout;
        self
    }

    /// Enables or disables node-state preservation across refreshes.
    ///
    /// When enabled, the loader captures an ID-keyed snapshot before rebuilding
    /// and restores state for nodes whose `NodeId` still exists in the new
    /// configuration. Nodes without an ID, nodes whose ID was renamed or
    /// removed, and nodes that do not support own-state snapshots start from
    /// their reset state. The blackboard is preserved regardless of this option.
    #[must_use]
    pub fn with_state_preservation(mut self, preserve: bool) -> Self {
        self.preserve_state = preserve;
        self
    }

    /// Remote configuration URL.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Keeps up to `limit` recent refresh diffs; `0` disables history.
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

    /// Structural changes from the most recent successful refresh.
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

    /// Nodes whose own state was restored by the most recent successful refresh.
    ///
    /// `None` before the first successful refresh. `Some(0)` means the refresh
    /// succeeded but no state was restored: preservation is disabled, the
    /// snapshot could not be captured, or no stateful `NodeId` matched.
    #[must_use]
    pub fn last_restored(&self) -> Option<usize> {
        self.last_restored
    }

    /// Error from the state restore of the most recent successful refresh.
    ///
    /// `None` means the last refresh restored state successfully, did not
    /// attempt restoration, or has not happened yet. When set, the new tree was
    /// reset to avoid partially restored state, and
    /// [`RemoteTreeLoader::last_restored`] reports `Some(0)`.
    #[must_use]
    pub fn last_restore_error(&self) -> Option<&str> {
        self.last_restore_error.as_deref()
    }

    /// A unified view of the most recent successful refresh.
    ///
    /// Bundles the diff, revision, timestamp, restored node count, and restore
    /// error. Returns `None` before the first successful refresh.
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

    /// Takes the structural changes from the most recent successful refresh.
    pub fn take_last_diff(&mut self) -> Option<TreeDiff> {
        self.diff_history.pop_latest()
    }

    /// The current behavior tree.
    #[must_use]
    pub fn tree(&self) -> &BehaviorTree<W> {
        &self.tree
    }

    /// Mutable behavior tree. Use it to reinstall Tracers after a refresh.
    pub fn tree_mut(&mut self) -> &mut BehaviorTree<W> {
        &mut self.tree
    }

    /// The registry used for building and refreshing.
    #[must_use]
    pub fn registry(&self) -> &NodeRegistry<W> {
        &self.registry
    }

    /// Mutable registry; newly registered nodes take effect on the next refresh.
    pub fn registry_mut(&mut self) -> &mut NodeRegistry<W> {
        &mut self.registry
    }

    /// Fetches according to the refresh interval; returns `true` when a reload
    /// happened, `false` on 304 or when the interval has not elapsed.
    ///
    /// This method has no world or time available, so it cannot abort a Running
    /// old tree before replacing it. Use [`RemoteTreeLoader::tick`] or
    /// [`RemoteTreeLoader::refresh_now_with_world`] for that.
    pub fn poll(&mut self) -> Result<bool, RemoteConfigError> {
        self.poll_with_world(None)
    }

    fn poll_with_world(
        &mut self,
        world: Option<(&mut W, Time)>,
    ) -> Result<bool, RemoteConfigError> {
        if self.last_refresh.elapsed() < self.refresh_interval {
            return Ok(false);
        }
        self.refresh_with_world(world)
    }

    /// Fetches once immediately, ignoring the refresh interval.
    ///
    /// Returns `false` on 304, and `true` when a new tree built successfully and
    /// replaced the old one. Like [`RemoteTreeLoader::poll`], this does not
    /// abort a Running old tree; use
    /// [`RemoteTreeLoader::refresh_now_with_world`] for that.
    pub fn refresh_now(&mut self) -> Result<bool, RemoteConfigError> {
        self.refresh_with_world(None)
    }

    /// Fetches once immediately and aborts a Running old tree first.
    ///
    /// `abort` runs before the old tree is replaced and before its blackboard is
    /// moved to the new tree, so cleanup callbacks can still read old state.
    pub fn refresh_now_with_world(
        &mut self,
        world: &mut W,
        time: Time,
    ) -> Result<bool, RemoteConfigError> {
        self.refresh_with_world(Some((world, time)))
    }

    fn refresh_with_world(
        &mut self,
        world: Option<(&mut W, Time)>,
    ) -> Result<bool, RemoteConfigError> {
        self.last_refresh = Instant::now();

        let etag = self.etag.clone();
        let last_modified = self.last_modified.clone();
        let Some((mut new_tree, etag, last_modified)) = fetch(FetchRequest {
            client: &self.client,
            url: &self.url,
            parser: self.parser.as_ref(),
            registry: &self.registry,
            resolver: self.resolver.as_deref(),
            verifier: self.verifier.as_deref(),
            etag: etag.as_deref(),
            last_modified: last_modified.as_deref(),
            body_timeout: self.body_timeout,
        })?
        else {
            return Ok(false);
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
        self.etag = etag;
        self.last_modified = last_modified;
        self.last_restored = Some(restored);
        self.last_restore_error = restore_error;
        self.diff_history.push_now(diff);

        Ok(true)
    }

    /// Refreshes according to the interval first, then ticks the current tree.
    ///
    /// If a refresh is applied, the old Running tree is aborted before it is
    /// replaced, so held keys and other external side effects are released.
    /// On refresh failure it returns an error and does not tick; to keep using
    /// the old tree, use [`RemoteTreeLoader::tree_mut`] directly.
    pub fn tick(&mut self, world: &mut W, time: Time) -> Result<Status, RemoteConfigError> {
        self.poll_with_world(Some((world, time)))?;
        Ok(self.tree.tick(world, time))
    }
}

fn validate_url(url: &str) -> Result<reqwest::Url, RemoteConfigError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|error| RemoteConfigError::InvalidUrl(format!("{}: {error}", redact_url(url))))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(RemoteConfigError::InvalidUrl(format!(
            "{}: expected http or https",
            redact_url(url)
        )));
    }
    if parsed.scheme() == "http" && !is_loopback_host(&parsed) {
        return Err(RemoteConfigError::InvalidUrl(format!(
            "{}: plaintext HTTP is only allowed for loopback hosts; use HTTPS",
            redact_url(url)
        )));
    }
    Ok(parsed)
}

fn is_loopback_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Strips credentials, query parameters, and fragments from a URL.
///
/// Configuration URLs often carry signed query tokens or userinfo; errors and
/// logs must not echo them.
fn redacted_reqwest_error(error: &reqwest::Error) -> String {
    let raw = error.to_string();
    match error.url() {
        Some(url) => {
            let original = url.as_str();
            raw.replace(original, &redact_url(original))
        }
        None => raw,
    }
}

fn redact_url(input: &str) -> String {
    let Ok(url) = reqwest::Url::parse(input) else {
        return String::from("<invalid URL>");
    };
    let mut out = String::from(url.scheme());
    out.push_str("://");
    if let Some(host) = url.host_str() {
        out.push_str(host);
    }
    if let Some(port) = url.port() {
        out.push(':');
        out.push_str(&port.to_string());
    }
    out.push_str(url.path());
    out
}

fn default_client(url: &str) -> Result<Client, RemoteConfigError> {
    let parsed = validate_url(url)?;
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(secure_redirect_policy())
        .https_only(parsed.scheme() == "https")
        .build()?;
    Ok(client)
}

fn secure_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let Some(previous) = attempt.previous().last() else {
            return attempt.follow();
        };
        if redirect_target_allowed(previous, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("redirect must stay on the same host and must not downgrade HTTPS")
        }
    })
}

fn redirect_target_allowed(previous: &reqwest::Url, next: &reqwest::Url) -> bool {
    if !matches!(next.scheme(), "http" | "https") {
        return false;
    }
    if !same_host(previous, next) {
        return false;
    }
    // Stay on the same explicit port. Default ports are intentionally allowed
    // to differ (http -> https), matching the documented scheme-upgrade rule.
    if previous.port() != next.port() {
        return false;
    }
    !(previous.scheme() == "https" && next.scheme() == "http")
}

fn same_host(left: &reqwest::Url, right: &reqwest::Url) -> bool {
    left.host_str()
        .zip(right.host_str())
        .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
}

struct FetchRequest<'a, W: 'static> {
    client: &'a Client,
    url: &'a str,
    parser: &'a (dyn Fn(&str) -> Result<TreeSpec, ConfigError> + Send + Sync),
    registry: &'a NodeRegistry<W>,
    resolver: Option<&'a dyn IncludeResolver>,
    verifier: Option<&'a dyn ResponseVerifier>,
    etag: Option<&'a str>,
    last_modified: Option<&'a str>,
    body_timeout: Duration,
}

fn fetch<W: 'static>(request: FetchRequest<'_, W>) -> Result<Fetched<W>, RemoteConfigError> {
    let FetchRequest {
        client,
        url,
        parser,
        registry,
        resolver,
        verifier,
        etag,
        last_modified,
        body_timeout,
    } = request;

    let mut request = client.get(url);
    if let Some(etag) = etag {
        request = request.header(IF_NONE_MATCH, etag);
    }
    if let Some(last_modified) = last_modified {
        request = request.header(IF_MODIFIED_SINCE, last_modified);
    }

    let response = request.send()?;
    let final_url = response.url().clone();
    let status = response.status();
    if status == StatusCode::NOT_MODIFIED {
        if let Some(verifier) = verifier {
            verifier
                .verify_not_modified(response.headers(), &final_url)
                .map_err(RemoteConfigError::Verification)?;
        }
        return Ok(None);
    }

    let response = response.error_for_status()?;
    let etag = header_string(&response, "etag");
    let last_modified = header_string(&response, "last-modified");
    let headers = response.headers().clone();
    if let Some(length) = response.content_length()
        && length > MAX_REMOTE_CONFIG_BYTES as u64
    {
        return Err(RemoteConfigError::ResponseTooLarge {
            limit: MAX_REMOTE_CONFIG_BYTES,
        });
    }

    let Some(deadline) = Instant::now().checked_add(body_timeout) else {
        return Err(RemoteConfigError::BodyTimeout {
            limit: body_timeout,
        });
    };
    let mut stream = response.take((MAX_REMOTE_CONFIG_BYTES as u64) + 1);
    let mut body = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        if Instant::now() >= deadline {
            return Err(RemoteConfigError::BodyTimeout {
                limit: body_timeout,
            });
        }
        let read = match stream.read(&mut chunk) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(RemoteConfigError::Io(error)),
        };
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
        if body.len() > MAX_REMOTE_CONFIG_BYTES {
            return Err(RemoteConfigError::ResponseTooLarge {
                limit: MAX_REMOTE_CONFIG_BYTES,
            });
        }
    }

    if let Some(verifier) = verifier {
        verifier
            .verify_with_context(&headers, &body, &final_url, status)
            .map_err(RemoteConfigError::Verification)?;
    }

    let text = std::str::from_utf8(&body).map_err(|error| {
        RemoteConfigError::Parse(ConfigError::new(format!(
            "remote config is not valid UTF-8: {error}"
        )))
    })?;
    let spec = parser(text)?;
    spec.validate(&ValidationLimits::default())
        .map_err(RemoteConfigError::Parse)?;
    let tree = match resolver {
        Some(resolver) => spec.build_with_resolver(registry, resolver)?,
        None => spec.build(registry)?,
    };

    Ok(Some((tree, etag, last_modified)))
}

fn header_string(response: &Response, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use crate::blackboard::Key;
    use crate::command::CommandBuffer;
    use crate::context::Context;
    use crate::status::Status;
    use crate::time::Time;

    use super::*;

    static COMMANDS: Key<CommandBuffer<&'static str>> = crate::key!("commands");
    static MARKER: Key<u32> = crate::key!("marker");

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

    fn drain(loader: &mut RemoteTreeLoader<()>) -> Vec<&'static str> {
        loader
            .tree_mut()
            .blackboard_mut()
            .get_mut(&COMMANDS)
            .map(|buffer| buffer.drain().collect())
            .unwrap_or_default()
    }

    fn body(action: &str) -> String {
        format!(r#"{{"root":{{"type":"action","name":"{action}"}}}}"#)
    }

    fn custom_body(kind: &str) -> String {
        format!(r#"{{"version":1,"root":{{"type":"custom","kind":"{kind}"}}}}"#)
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

    fn legacy_body(action: &str) -> String {
        format!(r#"{{"version":0,"tree":{{"type":"action","name":"{action}"}}}}"#)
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

    fn limiter_body(action: &str) -> String {
        limiter_body_with_max(2, action)
    }

    fn limiter_body_with_max(max: usize, action: &str) -> String {
        format!(
            r#"{{"root":{{"type":"identified","id":"limit","child":{{"type":"limiter","max":{max},"child":{{"type":"action","name":"{action}"}}}}}}}}"#
        )
    }

    fn service_body(action: &str) -> String {
        format!(
            r#"{{"root":{{"type":"action","name":"{action}"}},"services":[{{"type":"action","name":"{action}"}}]}}"#
        )
    }

    fn serve_sequence(bodies: Vec<String>) -> String {
        serve_sequence_with_headers(bodies, "")
    }

    fn serve_sequence_with_headers(bodies: Vec<String>, extra_headers: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let address = listener.local_addr().expect("local address");

        thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = listener.accept().expect("accept request");
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        format!("http://{address}/tree.json")
    }

    #[test]
    fn loads_refreshes_and_preserves_blackboard() {
        let url = serve_sequence(vec![body("old"), body("new")]);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry()).expect("remote loader");
        loader.tree_mut().blackboard_mut().set(&MARKER, 42);

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old"]);

        assert!(loader.refresh_now().expect("refresh"));
        assert_eq!(loader.tree().blackboard().get(&MARKER), Some(&42));
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["new"]);
    }

    #[test]
    fn loads_and_refreshes_with_version_migrations() {
        let url = serve_sequence(vec![legacy_body("old"), legacy_body("new")]);
        let mut loader = RemoteTreeLoader::<()>::with_migrator(
            url,
            registry(),
            legacy_migrator(),
            ConfigFormat::Json,
        )
        .expect("remote loader");

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old"]);

        assert!(loader.refresh_now().expect("refresh"));
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["new"]);
    }

    #[test]
    fn refresh_can_preserve_node_state_by_id() {
        let url = serve_sequence(vec![limiter_body("old"), limiter_body("new")]);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry())
            .expect("remote loader")
            .with_state_preservation(true);

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old"]);

        assert!(loader.refresh_now().expect("refresh"));
        assert_eq!(loader.last_restored(), Some(1));
        let report = loader.last_reload().expect("reload report");
        assert_eq!(report.revision, 1);
        assert_eq!(report.restored, Some(1));
        assert!(report.timestamp.is_some());
        assert!(report.restore_error.is_none());
        assert_eq!(report.diff, loader.last_diff().expect("diff"));
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["new"]);
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Failure
        );
    }

    #[test]
    fn refresh_reports_rejected_state_restore() {
        let url = serve_sequence(vec![
            limiter_body_with_max(2, "old"),
            limiter_body_with_max(1, "new"),
        ]);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry())
            .expect("remote loader")
            .with_state_preservation(true);

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old"]);
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old"]);
        assert!(loader.last_restore_error().is_none());

        // The old limiter has done=1, which the new max=1 limiter rejects.
        assert!(loader.refresh_now().expect("refresh"));
        assert_eq!(loader.last_restored(), Some(0));
        let report = loader.last_reload().expect("reload report");
        assert_eq!(report.restored, Some(0));
        let error = report.restore_error.expect("restore error");
        assert!(error.contains("limit"), "unexpected error: {error}");
        assert_eq!(loader.last_restore_error(), Some(error));

        // The rejected state was reset, so the new limiter starts from zero.
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["new"]);
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Failure
        );
        assert!(drain(&mut loader).is_empty());
    }

    #[test]
    fn refresh_reports_structural_diff() {
        let old = String::from(
            r#"{"root":{"type":"sequence","children":[
                {"type":"identified","id":"a","child":{"type":"action","name":"old"}},
                {"type":"identified","id":"b","child":{"type":"action","name":"old"}}
            ]}}"#,
        );
        let new = String::from(
            r#"{"root":{"type":"sequence","children":[
                {"type":"identified","id":"b","child":{"type":"action","name":"new"}},
                {"type":"identified","id":"c","child":{"type":"action","name":"new"}}
            ]},"services":[
                {"type":"identified","id":"svc","child":{"type":"action","name":"new"}}
            ]}"#,
        );
        let url = serve_sequence(vec![old, new]);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry()).expect("remote loader");
        assert!(loader.last_diff().is_none());

        assert!(loader.refresh_now().expect("refresh"));
        assert_eq!(loader.last_revision(), Some(1));
        assert_eq!(loader.last_restored(), Some(0));
        assert!(loader.last_timestamp().is_some());
        let diff = loader.last_diff().expect("diff");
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

        assert!(loader.take_last_diff().is_some());
        assert!(loader.last_diff().is_none());
    }

    #[test]
    fn refresh_keeps_bounded_diff_history() {
        let bodies = ["a", "b", "c"]
            .into_iter()
            .map(|id| {
                format!(
                    r#"{{"root":{{"type":"sequence","children":[
                        {{"type":"identified","id":"{id}","child":{{"type":"action","name":"new"}}}}
                    ]}}}}"#
                )
            })
            .collect();
        let url = serve_sequence(bodies);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry())
            .expect("remote loader")
            .with_diff_history(2);

        assert!(loader.refresh_now().expect("first refresh"));
        assert!(loader.refresh_now().expect("second refresh"));

        assert_eq!(loader.diff_history().len(), 2);
        assert_eq!(loader.last_revision(), Some(2));
        assert_eq!(loader.diff_history().oldest_revision(), Some(1));
        let ids: Vec<&str> = loader
            .diff_history()
            .iter()
            .map(|diff| diff.added[0].id.as_str())
            .collect();
        assert_eq!(ids, vec!["b", "c"]);
        assert_eq!(
            loader.last_diff().expect("latest").added[0].id.as_str(),
            "c"
        );
    }

    #[test]
    fn refresh_rebuilds_configured_services() {
        let url = serve_sequence(vec![service_body("old"), service_body("new")]);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry()).expect("remote loader");

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old", "old"]);

        assert!(loader.refresh_now().expect("refresh"));
        assert_eq!(loader.tree().service_count(), 1);
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["new", "new"]);
    }

    #[test]
    fn loads_config_with_includes() {
        let url = serve_sequence(vec![
            r#"{"root":{"type":"include","path":"sub"}}"#.to_string(),
        ]);
        let resolver = |path: &str| -> Result<TreeSpec, ConfigError> {
            match path {
                "sub" => TreeSpec::from_json_str(&body("old")),
                other => Err(ConfigError::new(format!("unknown include `{other}`"))),
            }
        };

        let mut loader = RemoteTreeLoader::<()>::json_with_resolver(url, registry(), resolver)
            .expect("remote loader");
        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["old"]);
    }

    #[test]
    fn invalid_payload_returns_parse_error() {
        let url = serve_sequence(vec![String::from("{")]);
        let error = RemoteTreeLoader::<()>::json(url, registry())
            .err()
            .expect("parse error");
        assert!(matches!(error, RemoteConfigError::Parse(_)));
    }

    #[test]
    fn oversized_payload_is_rejected_before_parsing() {
        let url = serve_sequence(vec!["x".repeat(MAX_REMOTE_CONFIG_BYTES + 1)]);
        let error = RemoteTreeLoader::<()>::json(url, registry())
            .err()
            .expect("oversized payload");
        assert!(matches!(
            error,
            RemoteConfigError::ResponseTooLarge { limit } if limit == MAX_REMOTE_CONFIG_BYTES
        ));
    }

    struct SignatureVerifier(&'static str);

    impl ResponseVerifier for SignatureVerifier {
        fn verify(&self, headers: &HeaderMap, payload: &[u8]) -> Result<(), String> {
            let signature = headers
                .get("x-signature")
                .and_then(|value| value.to_str().ok());
            if signature == Some(self.0) && payload == body("old").as_bytes() {
                Ok(())
            } else {
                Err(String::from("invalid signature"))
            }
        }
    }

    #[test]
    fn tick_refresh_aborts_a_running_tree() {
        let url = serve_sequence(vec![custom_body("hold"), body("new")]);
        let aborts = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(Mutex::new(None));
        let mut loader = RemoteTreeLoader::<()>::json(
            url,
            registry_with_hold(Arc::clone(&aborts), Arc::clone(&seen)),
        )
        .expect("loader")
        .with_refresh_interval(Duration::ZERO);

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Running
        );
        loader.tree_mut().blackboard_mut().set(&MARKER, 9);

        assert_eq!(
            loader.tick(&mut world, Time::ZERO).expect("refresh tick"),
            Status::Success
        );
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
        assert_eq!(*seen.lock().expect("seen lock"), Some(9));
        assert_eq!(drain(&mut loader), vec!["new"]);
    }

    #[test]
    fn response_verifier_can_accept_or_reject_payloads() {
        let url = serve_sequence_with_headers(vec![body("old")], "X-Signature: good\r\n");
        let mut loader =
            RemoteTreeLoader::<()>::json_with_verifier(url, registry(), SignatureVerifier("good"))
                .expect("verified loader");
        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );

        let url = serve_sequence_with_headers(vec![body("old")], "X-Signature: bad\r\n");
        let error =
            RemoteTreeLoader::<()>::json_with_verifier(url, registry(), SignatureVerifier("good"))
                .err()
                .expect("verification error");
        assert!(matches!(
            error,
            RemoteConfigError::Verification(message) if message == "invalid signature"
        ));
    }

    fn serve_raw_response(response: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let address = listener.local_addr().expect("local address");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{address}/tree.json")
    }

    fn serve_redirect_then_body(location: &str, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let address = listener.local_addr().expect("local address");
        let location = location.to_owned();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(response.as_bytes());
            }
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{address}/tree.json")
    }

    fn serve_responses(responses: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let address = listener.local_addr().expect("local address");
        thread::spawn(move || {
            for response in responses {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut request = [0_u8; 4096];
                    let _ = stream.read(&mut request);
                    let _ = stream.write_all(response.as_bytes());
                }
            }
        });
        format!("http://{address}/tree.json")
    }

    fn serve_then_trickle(first_body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let address = listener.local_addr().expect("local address");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    first_body.len(),
                    first_body
                );
                let _ = stream.write_all(response.as_bytes());
            }
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 64\r\nConnection: close\r\n\r\n";
                if stream.write_all(head.as_bytes()).is_err() {
                    return;
                }
                for _ in 0..64 {
                    if stream.write_all(b" ").is_err() || stream.flush().is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            }
        });
        format!("http://{address}/tree.json")
    }

    #[test]
    fn rejects_non_http_urls() {
        let error = RemoteTreeLoader::<()>::json("ftp://example.com/tree.json", registry())
            .err()
            .expect("invalid scheme");
        assert!(matches!(error, RemoteConfigError::InvalidUrl(_)), "{error}");
    }

    #[test]
    fn redirect_policy_restricts_hosts_and_schemes() {
        let http_a = reqwest::Url::parse("http://example.com/a").expect("url");
        let http_b = reqwest::Url::parse("http://example.com/b").expect("url");
        let https_b = reqwest::Url::parse("https://example.com/b").expect("url");
        let other = reqwest::Url::parse("https://other.example/b").expect("url");

        assert!(redirect_target_allowed(&http_a, &http_b));
        assert!(redirect_target_allowed(&http_a, &https_b));
        assert!(!redirect_target_allowed(&https_b, &http_b));
        assert!(!redirect_target_allowed(&http_b, &other));
    }

    #[test]
    fn plaintext_http_is_rejected_for_non_loopback_hosts() {
        assert!(
            validate_url("http://example.com/config").is_err(),
            "plaintext HTTP to a remote host must be rejected"
        );
        assert!(
            validate_url("http://127.0.0.1:8080/config").is_ok(),
            "loopback HTTP is allowed for local testing"
        );
        assert!(
            validate_url("http://localhost/config").is_ok(),
            "localhost HTTP is allowed for local testing"
        );
        assert!(
            validate_url("https://example.com/config").is_ok(),
            "HTTPS to a remote host remains allowed"
        );
    }

    #[test]
    fn invalid_url_errors_redact_credentials_and_query_tokens() {
        let error = validate_url("ftp://user:pass@example.com/config?token=secret")
            .expect_err("unsupported scheme");
        let text = error.to_string();
        assert!(!text.contains("user:pass"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("example.com"), "{text}");
    }

    #[test]
    fn loader_is_send_so_refreshing_can_move_to_a_worker_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<RemoteTreeLoader<()>>();
    }

    #[test]
    fn redirect_policy_rejects_other_ports_on_the_same_host() {
        let same = reqwest::Url::parse("http://example.com/a").expect("url");
        let same_again = reqwest::Url::parse("http://example.com/b").expect("url");
        let other_port = reqwest::Url::parse("http://example.com:8080/b").expect("url");

        assert!(redirect_target_allowed(&same, &same_again));
        assert!(!redirect_target_allowed(&same, &other_port));
    }

    #[test]
    fn default_not_modified_verification_fails_closed() {
        struct VerifyOnly;

        impl ResponseVerifier for VerifyOnly {
            fn verify(&self, _headers: &HeaderMap, _body: &[u8]) -> Result<(), String> {
                Ok(())
            }
        }

        let first = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body("old").len(),
            body("old")
        );
        let second = String::from(
            "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let url = serve_responses(vec![first, second]);
        let mut loader = RemoteTreeLoader::<()>::with_parser_and_verifier(
            url,
            registry(),
            TreeSpec::from_json_str,
            VerifyOnly,
        )
        .expect("loader");

        let error = loader
            .refresh_now()
            .expect_err("a verifier that does not handle 304 must fail closed");
        assert!(
            matches!(error, RemoteConfigError::Verification(_)),
            "{error}"
        );
    }

    #[test]
    fn extreme_body_timeout_is_rejected() {
        let url = serve_responses(vec![
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body("old").len(),
                body("old")
            ),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body("new").len(),
                body("new")
            ),
        ]);
        let mut loader = RemoteTreeLoader::<()>::json(url, registry())
            .expect("loader")
            .with_body_timeout(Duration::MAX);

        let error = loader
            .refresh_now()
            .expect_err("an overflowing deadline must not disable the timeout");
        assert!(
            matches!(error, RemoteConfigError::BodyTimeout { .. }),
            "{error}"
        );
    }

    #[test]
    fn follows_same_host_redirects() {
        let url = serve_redirect_then_body("/config.json", body("new"));
        let mut loader = RemoteTreeLoader::<()>::json(url, registry()).expect("redirected loader");

        let mut world = ();
        assert_eq!(
            loader.tree_mut().tick(&mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(drain(&mut loader), vec!["new"]);
    }

    #[test]
    fn rejects_cross_host_redirects() {
        let url = serve_raw_response(String::from(
            "HTTP/1.1 302 Found\r\nLocation: http://localhost:1/tree.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ));
        let error = RemoteTreeLoader::<()>::json(url, registry())
            .err()
            .expect("cross-host redirect");
        assert!(matches!(error, RemoteConfigError::Http(_)), "{error}");
    }

    #[test]
    fn body_read_deadline_stops_a_slow_trickle() {
        let url = serve_then_trickle(body("old"));
        let client = Client::builder()
            .timeout(Duration::from_secs(1))
            .build()
            .expect("client");
        let mut loader =
            RemoteTreeLoader::<()>::with_client(client, url, registry(), TreeSpec::from_json_str)
                .expect("loader")
                .with_body_timeout(Duration::from_millis(80));

        let error = loader.refresh_now().expect_err("body deadline");
        assert!(
            matches!(error, RemoteConfigError::BodyTimeout { .. }),
            "{error}"
        );
    }

    struct ContextVerifier {
        expected_host: &'static str,
        seen: Arc<Mutex<Option<String>>>,
    }

    impl ResponseVerifier for ContextVerifier {
        fn verify(&self, _headers: &HeaderMap, _body: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn verify_with_context(
            &self,
            _headers: &HeaderMap,
            _body: &[u8],
            final_url: &reqwest::Url,
            status: StatusCode,
        ) -> Result<(), String> {
            if status != StatusCode::OK {
                return Err(format!("unexpected status {status}"));
            }
            if final_url.host_str() != Some(self.expected_host) {
                return Err(format!("unexpected final URL {final_url}"));
            }
            *self.seen.lock().expect("seen lock") = Some(final_url.to_string());
            Ok(())
        }
    }

    #[test]
    fn verifier_receives_the_final_url_and_status() {
        let url = serve_sequence(vec![body("old")]);
        let seen = Arc::new(Mutex::new(None));
        let verifier = ContextVerifier {
            expected_host: "127.0.0.1",
            seen: Arc::clone(&seen),
        };
        RemoteTreeLoader::<()>::with_parser_and_verifier(
            url,
            registry(),
            TreeSpec::from_json_str,
            verifier,
        )
        .expect("context verifier");
        assert!(seen.lock().expect("seen lock").is_some());

        let url = serve_sequence(vec![body("old")]);
        let error = RemoteTreeLoader::<()>::with_parser_and_verifier(
            url,
            registry(),
            TreeSpec::from_json_str,
            ContextVerifier {
                expected_host: "example.com",
                seen: Arc::new(Mutex::new(None)),
            },
        )
        .err()
        .expect("verifier rejects final URL");
        assert!(
            matches!(error, RemoteConfigError::Verification(_)),
            "{error}"
        );
    }

    struct RejectNotModified;

    impl ResponseVerifier for RejectNotModified {
        fn verify(&self, _headers: &HeaderMap, _body: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn verify_not_modified(
            &self,
            _headers: &HeaderMap,
            _final_url: &reqwest::Url,
        ) -> Result<(), String> {
            Err(String::from("stale response"))
        }
    }

    #[test]
    fn verifier_sees_not_modified_responses() {
        let first = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body("old").len(),
            body("old")
        );
        let second = String::from(
            "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let url = serve_responses(vec![first, second]);
        let mut loader = RemoteTreeLoader::<()>::with_parser_and_verifier(
            url,
            registry(),
            TreeSpec::from_json_str,
            RejectNotModified,
        )
        .expect("loader");

        let error = loader.refresh_now().expect_err("not modified rejected");
        assert!(
            matches!(error, RemoteConfigError::Verification(_)),
            "{error}"
        );
    }
}
