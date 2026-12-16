//! Self-contained HTML inspection reports and a zero-dependency debug server.
//!
//! Enable the `inspector` feature to render a static page with the tree
//! structure, node IDs, last statuses, tick counts, timings, and errors.
//!
//! [`Inspector`] produces a portable report:
//!
//! ```no_run
//! use playact::inspector::Inspector;
//! use playact::{BehaviorTreeBuilder, StatsTracer, Status, Time};
//!
//! # fn main() -> std::io::Result<()> {
//! let stats = StatsTracer::new();
//! let mut tree = BehaviorTreeBuilder::<()>::new("demo")
//!     .action("work", |_| Status::Success)
//!     .build()
//!     .expect("valid tree");
//! tree.set_tracer(Some(Box::new(stats.clone())));
//!
//! let mut world = ();
//! tree.tick(&mut world, Time::ZERO);
//!
//! Inspector::new(&tree)
//!     .with_stats(&stats)
//!     .write_to("tree.html")
//! # }
//! ```
//!
//! [`InspectorServer`] serves the report from `std::net` without an async
//! runtime:
//!
//! ```no_run
//! use playact::inspector::InspectorServer;
//! use playact::{BehaviorTreeBuilder, Status};
//!
//! # fn main() -> std::io::Result<()> {
//! # let mut tree = BehaviorTreeBuilder::<()>::new("demo")
//! #     .action("work", |_| Status::Success)
//! #     .build()
//! #     .expect("valid tree");
//! let mut server = InspectorServer::bind("127.0.0.1:7878")?;
//! server.poll(&tree, None)?;
//! # Ok(())
//! # }
//! ```
//!
//! Call [`InspectorServer::poll_with_history`] to show every stored reload diff:
//! the page renders a collapsible history and `/diffs.json` serves the whole
//! [`DiffHistory`] with each entry's monotonic revision when `diff-serde` is
//! enabled. Append `?since=N` to fetch only revisions after `N`. Pass a
//! [`ReloadReport`] through [`InspectorServer::poll_with_report`] (or
//! [`Inspector::with_reload_report`]) to include the restored node count and any
//! restore error.
//!
//! The server is a debug tool. It validates the `Host` header against a
//! loopback/bound-address allowlist (which blocks DNS-rebinding reads), accepts
//! requests without `Host` for HTTP/1.0 clients, and supports an optional
//! bearer token through [`InspectorServer::with_auth_token`]. Responses set a
//! restrictive Content-Security-Policy and related headers, and reads/writes
//! have timeouts. The report exposes node names, IDs, and timings, and the
//! server has no TLS; bind it to a loopback address and never expose it on an
//! untrusted network. A non-loopback binding is rejected by [`InspectorServer::poll`]
//! unless a bearer token was configured with [`InspectorServer::with_auth_token`],
//! so the report is never served unauthenticated on the network by accident.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::blackboard::BlackboardEntry;
use crate::diff::{DiffHistory, TreeDiff};
use crate::node::Kind;
use crate::reload::ReloadReport;
use crate::stats::{NodeStats, StatsTracer};
use crate::status::Status;
use crate::tree::{BehaviorTree, NodePath, TreeDescription};

/// Maximum number of pending connections handled by one [`InspectorServer::poll`].
const MAX_CONNECTIONS_PER_POLL: usize = 8;
/// Total time allowed for reading one complete request head.
///
/// The head may arrive in several TCP segments; the server keeps reading until
/// this deadline instead of rejecting the first partial read.
const REQUEST_HEAD_DEADLINE: Duration = Duration::from_millis(250);
/// Maximum time one [`InspectorServer::poll`] call spends on connections.
const POLL_TIME_BUDGET: Duration = Duration::from_millis(250);
/// Time reserved out of the poll budget for writing an error response after a
/// read deadline expires.
const RESPONSE_WRITE_RESERVE: Duration = Duration::from_millis(50);
/// Total time allowed for writing one response before dropping the connection.
const RESPONSE_WRITE_TIMEOUT: Duration = Duration::from_millis(500);
/// Maximum request head accepted from a client.
const MAX_REQUEST_BYTES: usize = 4096;
/// Default browser refresh interval used by [`InspectorServer`].
const DEFAULT_REFRESH_SECONDS: u64 = 1;
/// Default requests accepted per peer per second.
const DEFAULT_RATE_LIMIT: u32 = 120;

/// Renders a self-contained HTML report for a behavior tree.
///
/// The report contains the structural tree, optional per-node statistics from a
/// [`StatsTracer`], service descriptions, a statistics table, and Mermaid source.
/// It uses inline CSS only: no fonts, scripts, or network resources are loaded.
pub struct Inspector<'a, W> {
    tree: &'a BehaviorTree<W>,
    stats: Option<&'a StatsTracer>,
    diff: Option<&'a TreeDiff>,
    diff_history: Option<&'a DiffHistory>,
    reload: Option<ReloadReport<'a>>,
    title: Option<String>,
    refresh_seconds: u64,
}

impl<'a, W> Inspector<'a, W> {
    /// Creates a report renderer for the tree.
    #[must_use]
    pub fn new(tree: &'a BehaviorTree<W>) -> Self {
        Self {
            tree,
            stats: None,
            diff: None,
            diff_history: None,
            reload: None,
            title: None,
            refresh_seconds: 0,
        }
    }

    /// Adds per-node statistics from a [`StatsTracer`].
    ///
    /// Install the same tracer on the tree before ticking to see live statuses
    /// and timings.
    #[must_use]
    pub fn with_stats(mut self, stats: &'a StatsTracer) -> Self {
        self.stats = Some(stats);
        self
    }

    /// Adds the structural diff from a recent reload or refresh.
    #[must_use]
    pub fn with_diff(mut self, diff: &'a TreeDiff) -> Self {
        self.diff = Some(diff);
        self
    }

    /// Adds the full reload diff history.
    ///
    /// When set, this replaces the single-diff section in the report.
    #[must_use]
    pub fn with_diff_history(mut self, history: &'a DiffHistory) -> Self {
        self.diff_history = Some(history);
        self
    }

    /// Adds reload metadata, including the restored node count and any restore
    /// error.
    ///
    /// Pass `watcher.last_reload()` / `loader.last_reload()`. The diff is still
    /// rendered through [`Inspector::with_diff`] or
    /// [`Inspector::with_diff_history`].
    #[must_use]
    pub fn with_reload_report(mut self, report: ReloadReport<'a>) -> Self {
        self.reload = Some(report);
        self
    }

    /// Overrides the page title; defaults to the tree name.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Adds `<meta http-equiv="refresh">` with the given interval.
    ///
    /// `0` disables automatic refresh, which is the default for a static file.
    /// [`InspectorServer`] enables a one-second refresh by default.
    #[must_use]
    pub fn with_refresh_seconds(mut self, seconds: u64) -> Self {
        self.refresh_seconds = seconds;
        self
    }

    /// Renders the report as a complete HTML document.
    #[must_use]
    pub fn render(&self) -> String {
        let description = self.tree.describe();
        let services = self.tree.describe_services();
        let stats = self
            .stats
            .map(|stats| stats.nodes().into_iter().collect::<BTreeMap<_, _>>());
        let title = self
            .title
            .clone()
            .unwrap_or_else(|| String::from(self.tree.name()));
        let diff = match (self.diff_history, self.diff) {
            (Some(history), _) => Some(DiffView::History(history)),
            (None, Some(diff)) => Some(DiffView::Single(diff)),
            (None, None) => None,
        };

        let blackboard = self.tree.blackboard().entries();
        render_report(
            &title,
            self.tree.name(),
            &description,
            &services,
            &blackboard,
            stats.as_ref(),
            ReportExtras {
                diff,
                reload: self.reload,
            },
            self.refresh_seconds,
        )
    }

    /// Writes the rendered report to a file.
    pub fn write_to(&self, path: impl AsRef<Path>) -> io::Result<()> {
        fs::write(path, self.render())
    }
}

/// A nonblocking HTTP server for live inspection reports.
///
/// The server uses only `std::net`. It validates the `Host` header against a
/// loopback/bound-address allowlist, which blocks DNS-rebinding reads from web
/// pages. HTTP/1.1 requests must carry a `Host` header; HTTP/1.0 requests
/// without one are accepted. Incomplete request heads are rejected instead of
/// being parsed as truncated data. [`InspectorServer::with_allowed_hosts`]
/// changes the allowlist, and [`InspectorServer::with_auth_token`] requires a
/// bearer token for local multi-process isolation.
///
/// Responses include a restrictive Content-Security-Policy,
/// `X-Content-Type-Options: nosniff`, and `X-Frame-Options: DENY`. Reads and
/// writes have timeouts, so a slow or non-reading client cannot stall the
/// calling loop indefinitely. The server still has no TLS; bind it to
/// `127.0.0.1`, run it in a debug build, and do not expose it on an untrusted
/// network.
///
/// Endpoints:
///
/// | Path | Response |
/// |---|---|
/// | `/` | HTML report (auto-refreshes every second by default) |
/// | `/metrics` | `StatsTracer` Prometheus text |
/// | `/tree` | ASCII tree with last statuses; requires a `StatsTracer` |
/// | `/status.json` | Summary JSON: tree name, root status, node/stats counts, history length, oldest/latest revision, latest timestamp, restored count, restore error |
/// | `/diff.json` | Latest `TreeDiff` JSON; requires `diff-serde` and a diff |
/// | `/diffs.json[?since=N]` | `{"revision", "diff"}` entries as a JSON array, oldest first; `since` keeps revisions above N; requires `diff-serde` |
/// | `/health` | `ok` |
pub struct InspectorServer {
    listener: TcpListener,
    title: Option<String>,
    refresh_seconds: u64,
    allowed_hosts: Vec<AllowedHost>,
    token: Option<String>,
    rate_limit: RateLimit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AllowedHost {
    Name(String),
    Ip(IpAddr),
}

struct RateLimit {
    per_second: u32,
    window: Instant,
    counts: HashMap<IpAddr, u32>,
}

impl RateLimit {
    fn new(per_second: u32) -> Self {
        Self {
            per_second,
            window: Instant::now(),
            counts: HashMap::new(),
        }
    }

    /// Returns `true` when this request should be rejected.
    fn check(&mut self, peer: IpAddr) -> bool {
        if self.per_second == 0 {
            return false;
        }
        let now = Instant::now();
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            self.window = now;
            self.counts.clear();
        }
        // Bound the per-peer table even if many addresses connect.
        if self.counts.len() > 1024 && !self.counts.contains_key(&peer) {
            self.counts.clear();
        }
        let count = self.counts.entry(peer).or_insert(0);
        *count = count.saturating_add(1);
        *count > self.per_second
    }
}

impl InspectorServer {
    /// Binds the debug server; the listener is set to nonblocking mode.
    ///
    /// The default `Host` allowlist is `localhost`, `127.0.0.1`, `::1`, and the
    /// bound IP address when it is not a wildcard address.
    pub fn bind(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?;
        let mut allowed_hosts = vec![
            AllowedHost::Name(String::from("localhost")),
            AllowedHost::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            AllowedHost::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST)),
        ];
        let ip = bound.ip();
        if !ip.is_unspecified() && !ip.is_loopback() {
            allowed_hosts.push(AllowedHost::Ip(ip));
        }
        Ok(Self {
            listener,
            title: None,
            refresh_seconds: DEFAULT_REFRESH_SECONDS,
            allowed_hosts,
            token: None,
            rate_limit: RateLimit::new(DEFAULT_RATE_LIMIT),
        })
    }

    /// The actual bound address, useful when binding to port `0`.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Overrides the report title; defaults to the tree name.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the HTML refresh interval in seconds; defaults to 1, `0` disables it.
    #[must_use]
    pub fn with_refresh_seconds(mut self, seconds: u64) -> Self {
        self.refresh_seconds = seconds;
        self
    }

    /// Sets the per-peer requests-per-second limit; `0` disables it.
    ///
    /// The default is 120 requests per second per peer. Requests above the
    /// limit receive `429 Too Many Requests`.
    #[must_use]
    pub fn with_rate_limit(mut self, requests_per_second: u32) -> Self {
        self.rate_limit = RateLimit::new(requests_per_second);
        self
    }

    /// Replaces the default `Host` allowlist.
    ///
    /// The default allows `localhost`, `127.0.0.1`, `::1`, and the bound IP
    /// address when it is not a wildcard address. Entries may be host names or
    /// IP literals, optionally with a port; an empty list rejects every request
    /// that carries a `Host` header. HTTP/1.0 requests without a `Host` header
    /// are still accepted, while HTTP/1.1 requests without one are rejected.
    #[must_use]
    pub fn with_allowed_hosts<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_hosts = hosts
            .into_iter()
            .map(|host| {
                let host = host.into();
                let trimmed = host.trim();
                let normalized = normalize_host(trimmed).unwrap_or(trimmed);
                if let Ok(ip) = normalized.parse::<IpAddr>() {
                    AllowedHost::Ip(ip)
                } else {
                    AllowedHost::Name(normalized.to_ascii_lowercase())
                }
            })
            .collect();
        self
    }

    /// Requires a bearer token on every request.
    ///
    /// The token is accepted from `Authorization: Bearer <token>` or a
    /// `token=<token>` query parameter (convenient for the HTML page). An empty
    /// token leaves authentication disabled. Query tokens can appear in browser
    /// history, so prefer the header for tooling; the token must be URL-safe
    /// when it is passed as a query parameter and should fit in the request
    /// head (4096 bytes total).
    #[must_use]
    pub fn with_auth_token(mut self, token: impl Into<String>) -> Self {
        let token = token.into();
        let token = token.trim();
        self.token = (!token.is_empty()).then(|| token.to_owned());
        self
    }

    /// Like [`InspectorServer::with_auth_token`], but rejects an empty or
    /// whitespace-only token instead of silently disabling authentication.
    ///
    /// Use this when the token comes from configuration or an environment
    /// variable, where an empty value would otherwise turn authentication off
    /// without an error.
    pub fn try_with_auth_token(self, token: impl Into<String>) -> io::Result<Self> {
        let token = token.into();
        if token.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inspector bearer token must not be empty",
            ));
        }
        Ok(self.with_auth_token(token))
    }

    /// Serves all pending requests and returns how many connections were handled.
    ///
    /// Call this from the driver loop, for example once per frame. A request
    /// head may arrive in several TCP segments; each connection gets a short
    /// total deadline for its head and for writing the response, and one call
    /// spends a bounded amount of time on connections overall, so a slow or
    /// non-reading client cannot stall the loop. At most
    /// `MAX_CONNECTIONS_PER_POLL` connections are handled per call.
    ///
    /// A non-loopback binding without a configured token is rejected with
    /// [`io::ErrorKind::PermissionDenied`].
    ///
    /// One malformed or disconnected client is ignored; listener errors are
    /// returned.
    pub fn poll<W>(
        &mut self,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
    ) -> io::Result<usize> {
        self.poll_with_diff(tree, stats, None)
    }

    /// Like [`InspectorServer::poll`], and includes a structural diff in `/`.
    ///
    /// Pass `watcher.last_diff()` / `loader.last_diff()` to show what changed in
    /// the most recent reload or refresh.
    pub fn poll_with_diff<W>(
        &mut self,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        diff: Option<&TreeDiff>,
    ) -> io::Result<usize> {
        self.poll_with_views(tree, stats, diff, None, None)
    }

    /// Like [`InspectorServer::poll`], and shows the full reload diff history.
    ///
    /// Pass `watcher.diff_history()` / `loader.diff_history()`. `/` renders every
    /// stored diff with the newest expanded, and `/diff.json` serves the newest
    /// entry. With `diff-serde`, `/diffs.json` returns the whole history as a
    /// JSON array of `{"revision", "diff"}` entries, oldest first; add
    /// `?since=N` to fetch only revisions after `N`.
    pub fn poll_with_history<W>(
        &mut self,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        history: &DiffHistory,
    ) -> io::Result<usize> {
        self.poll_with_views(tree, stats, history.latest(), Some(history), None)
    }

    /// Like [`InspectorServer::poll_with_history`], and includes reload audit
    /// metadata in `/` and `/status.json`.
    ///
    /// Pass `watcher.last_reload()` / `loader.last_reload()`. The report's diff
    /// is already part of the history; this adds the restored node count and any
    /// restore error.
    pub fn poll_with_report<W>(
        &mut self,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        history: &DiffHistory,
        report: Option<ReloadReport<'_>>,
    ) -> io::Result<usize> {
        self.poll_with_views(tree, stats, history.latest(), Some(history), report)
    }

    fn poll_with_views<W>(
        &mut self,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        diff: Option<&TreeDiff>,
        history: Option<&DiffHistory>,
        report: Option<ReloadReport<'_>>,
    ) -> io::Result<usize> {
        // The report contains node names, IDs, timings, and error messages. A
        // non-loopback binding is reachable from the network, so require an
        // explicit token instead of silently serving it unauthenticated.
        if !self.listener.local_addr()?.ip().is_loopback() && self.token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "inspector is bound to a non-loopback address; call with_auth_token before polling",
            ));
        }

        let started = Instant::now();
        let poll_deadline = started + POLL_TIME_BUDGET;
        #[cfg(target_os = "macos")]
        let mut accept_grace: Option<Instant> = None;
        let mut served = 0;
        while served < MAX_CONNECTIONS_PER_POLL {
            if Instant::now() >= poll_deadline {
                break;
            }
            let accepted = loop {
                match self.listener.accept() {
                    Ok(accepted) => break Some(accepted),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        #[cfg(target_os = "macos")]
                        {
                            let grace = *accept_grace
                                .get_or_insert_with(|| Instant::now() + Duration::from_millis(10));
                            if served == 0 && Instant::now() < grace {
                                std::thread::sleep(Duration::from_millis(1));
                                continue;
                            }
                        }
                        break None;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            };
            let Some((mut stream, peer)) = accepted else {
                break;
            };
            if self.rate_limit.check(peer.ip()) {
                // Drain the request head before closing; closing with
                // unread data can send an RST that hides the 429.
                let _ = stream.set_nonblocking(false);
                let _ = read_request_head(&mut stream, head_deadline(poll_deadline));
                let _ = write_response(
                    &mut stream,
                    "429 Too Many Requests",
                    "text/plain; charset=utf-8",
                    "rate limit exceeded\n",
                    false,
                    false,
                    poll_deadline,
                );
            } else {
                let _ = self.handle(stream, tree, stats, diff, history, report, poll_deadline);
            }
            served += 1;
        }
        Ok(served)
    }

    #[allow(clippy::too_many_arguments)]
    fn handle<W>(
        &self,
        mut stream: TcpStream,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        diff: Option<&TreeDiff>,
        history: Option<&DiffHistory>,
        report: Option<ReloadReport<'_>>,
        poll_deadline: Instant,
    ) -> io::Result<()> {
        // The listener is nonblocking; an accepted stream may inherit that
        // state on some platforms, which would make a second read return
        // WouldBlock immediately instead of waiting for the rest of the head.
        stream.set_nonblocking(false)?;
        stream.set_write_timeout(Some(RESPONSE_WRITE_TIMEOUT))?;
        let Some(head) = read_request_head(&mut stream, head_deadline(poll_deadline))? else {
            return Ok(());
        };
        let request = String::from_utf8_lossy(&head);
        let line = request.lines().next().unwrap_or_default();
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or("/");
        let version = parts.next().unwrap_or_default();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let is_get = method.eq_ignore_ascii_case("GET");
        let is_head = method.eq_ignore_ascii_case("HEAD");

        // The server reads the request head once. Reject a partial head instead
        // of parsing truncated data: a Host header pushed past the read buffer
        // would otherwise be treated as absent and bypass the allowlist.
        if !request.contains("\r\n\r\n") {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                "incomplete request head\n",
                is_head,
                false,
                poll_deadline,
            );
        }

        let host = match host_header(&request) {
            Ok(host) => host,
            Err(()) => {
                return write_response(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain; charset=utf-8",
                    "invalid Host header\n",
                    is_head,
                    false,
                    poll_deadline,
                );
            }
        };
        if host.is_none() && version.eq_ignore_ascii_case("HTTP/1.1") {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                "missing Host header\n",
                is_head,
                false,
                poll_deadline,
            );
        }
        if let Some(host) = host
            && !self.host_allowed(host)
        {
            return write_response(
                &mut stream,
                "403 Forbidden",
                "text/plain; charset=utf-8",
                "host not allowed\n",
                is_head,
                false,
                poll_deadline,
            );
        }
        if let Some(expected) = &self.token {
            let supplied = request_token(&request, query);
            if !supplied.is_some_and(|token| constant_time_eq(token, expected)) {
                return write_response(
                    &mut stream,
                    "401 Unauthorized",
                    "text/plain; charset=utf-8",
                    "missing or invalid token\n",
                    is_head,
                    true,
                    poll_deadline,
                );
            }
        }

        let (status, content_type, body) = match (is_get || is_head, path) {
            (true, "/") => {
                let mut inspector = Inspector::new(tree).with_refresh_seconds(self.refresh_seconds);
                if let Some(stats) = stats {
                    inspector = inspector.with_stats(stats);
                }
                if let Some(history) = history {
                    inspector = inspector.with_diff_history(history);
                } else if let Some(diff) = diff {
                    inspector = inspector.with_diff(diff);
                }
                if let Some(report) = report {
                    inspector = inspector.with_reload_report(report);
                }
                if let Some(title) = &self.title {
                    inspector = inspector.with_title(title.clone());
                }
                ("200 OK", "text/html; charset=utf-8", inspector.render())
            }
            #[cfg(feature = "diff-serde")]
            (true, "/diff.json") => match diff.or_else(|| history.and_then(DiffHistory::latest)) {
                Some(diff) => ("200 OK", "application/json; charset=utf-8", diff.to_json()),
                None => (
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    String::from("no diff recorded\n"),
                ),
            },
            #[cfg(feature = "diff-serde")]
            (true, "/diffs.json") => match parse_since(query) {
                Err(_) => (
                    "400 Bad Request",
                    "text/plain; charset=utf-8",
                    String::from("invalid `since` revision\n"),
                ),
                Ok(since) => match (history, diff) {
                    (Some(history), _) => {
                        let body = match since {
                            Some(revision) => history.to_json_since(revision),
                            None => history.to_json(),
                        };
                        ("200 OK", "application/json; charset=utf-8", body)
                    }
                    (None, Some(diff)) => {
                        // A lone diff has no stored revision; treat it as revision 1.
                        let body = if since.unwrap_or(0) == 0 {
                            format!("[{}]", diff.to_json())
                        } else {
                            String::from("[]")
                        };
                        ("200 OK", "application/json; charset=utf-8", body)
                    }
                    (None, None) => (
                        "404 Not Found",
                        "text/plain; charset=utf-8",
                        String::from("no diff recorded\n"),
                    ),
                },
            },
            (true, "/metrics") => match stats {
                Some(stats) => (
                    "200 OK",
                    "text/plain; charset=utf-8",
                    stats.render_prometheus(),
                ),
                None => (
                    "200 OK",
                    "text/plain; charset=utf-8",
                    String::from("# no StatsTracer installed\n"),
                ),
            },
            (true, "/tree") => match stats {
                Some(stats) => (
                    "200 OK",
                    "text/plain; charset=utf-8",
                    stats.render_tree(tree),
                ),
                None => (
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    String::from("install a StatsTracer to use /tree\n"),
                ),
            },
            (true, "/status.json") => (
                "200 OK",
                "application/json; charset=utf-8",
                render_status_json(tree, stats, history, report),
            ),
            (true, "/health") => ("200 OK", "text/plain; charset=utf-8", String::from("ok\n")),
            (true, _) => (
                "404 Not Found",
                "text/plain; charset=utf-8",
                String::from("not found\n"),
            ),
            (false, _) => (
                "405 Method Not Allowed",
                "text/plain; charset=utf-8",
                String::from("method not allowed\n"),
            ),
        };

        write_response(
            &mut stream,
            status,
            content_type,
            &body,
            is_head,
            false,
            poll_deadline,
        )
    }

    fn host_allowed(&self, raw: &str) -> bool {
        let Some(host) = normalize_host(raw) else {
            return false;
        };
        self.allowed_hosts.iter().any(|allowed| match allowed {
            AllowedHost::Name(name) => host.eq_ignore_ascii_case(name),
            AllowedHost::Ip(ip) => host
                .parse::<IpAddr>()
                .is_ok_and(|candidate| candidate == *ip),
        })
    }
}

/// A malformed `since` query parameter.
#[cfg(feature = "diff-serde")]
struct InvalidSince;

/// Reads the `since` revision from a query string.
#[cfg(feature = "diff-serde")]
fn parse_since(query: &str) -> Result<Option<u64>, InvalidSince> {
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "since" {
            return value.parse().map(Some).map_err(|_| InvalidSince);
        }
    }
    Ok(None)
}

/// Reads the `Host` header, rejecting duplicate values.
fn host_header(request: &str) -> Result<Option<&str>, ()> {
    let mut host = None;
    for line in request.lines().skip(1) {
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("host")
        {
            if host.is_some() {
                return Err(());
            }
            host = Some(value.trim());
        }
    }
    Ok(host)
}

fn header_value<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    for line in request.lines().skip(1) {
        if line.trim().is_empty() {
            break;
        }
        if let Some((header, value)) = line.split_once(':')
            && header.trim().eq_ignore_ascii_case(name)
        {
            return Some(value.trim());
        }
    }
    None
}

fn request_token<'a>(request: &'a str, query: &'a str) -> Option<&'a str> {
    let bearer = header_value(request, "authorization").and_then(|value| {
        let (scheme, token) = value.split_once(' ')?;
        scheme
            .eq_ignore_ascii_case("bearer")
            .then_some(token.trim())
    });
    bearer.or_else(|| query_param(query, "token"))
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then_some(value)
    })
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    const BLOCK: usize = 64;
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut difference = left.len() ^ right.len();
    let blocks = left.len().max(right.len()).div_ceil(BLOCK);
    for block in 0..blocks {
        let start = block * BLOCK;
        for offset in 0..BLOCK {
            let index = start + offset;
            let left_byte = left.get(index).copied().unwrap_or(0);
            let right_byte = right.get(index).copied().unwrap_or(0);
            difference |= usize::from(left_byte ^ right_byte);
        }
    }
    difference == 0
}

/// Strips an optional port and brackets from a `Host` value.
fn normalize_host(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }

    let host = if let Some(rest) = raw.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        if !rest.is_empty() {
            let port = rest.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
        }
        host
    } else if raw.contains(':') {
        let (host, port) = raw.rsplit_once(':')?;
        if host.contains(':') {
            return None;
        }
        if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        host
    } else {
        raw
    };

    let host = host.trim_end_matches('.');
    (!host.is_empty()).then_some(host)
}

/// Deadline for reading one request head while leaving time for an error
/// response inside the current poll budget.
fn head_deadline(poll_deadline: Instant) -> Instant {
    let now = Instant::now();
    let latest_read = poll_deadline
        .checked_sub(RESPONSE_WRITE_RESERVE)
        .unwrap_or(now);
    (now + REQUEST_HEAD_DEADLINE).min(latest_read)
}

/// Reads one request head, waiting until `deadline` for all of it.
///
/// Returns `None` when the peer closed or sent nothing. A non-empty partial
/// head is returned so the caller can answer 400 instead of silently dropping
/// it.
fn read_request_head(stream: &mut TcpStream, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
    let mut head = Vec::with_capacity(512);
    let mut chunk = [0_u8; 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok((!head.is_empty()).then_some(head));
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut chunk) {
            Ok(0) => return Ok((!head.is_empty()).then_some(head)),
            Ok(read) => {
                head.extend_from_slice(&chunk[..read]);
                if head.windows(4).any(|window| window == b"\r\n\r\n") {
                    return Ok(Some(head));
                }
                if head.len() > MAX_REQUEST_BYTES {
                    head.truncate(MAX_REQUEST_BYTES);
                    return Ok(Some(head));
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok((!head.is_empty()).then_some(head));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

/// Writes bytes under one absolute deadline, so a non-reading peer cannot
/// stretch a single write indefinitely.
fn write_all_with_deadline(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    while !bytes.is_empty() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "response write timed out",
            ));
        }
        stream.set_write_timeout(Some(remaining))?;
        match stream.write(bytes) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "response write made no progress",
                ));
            }
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
    head_only: bool,
    unauthorized: bool,
    poll_deadline: Instant,
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\nConnection: close\r\n",
        body.len()
    );
    if unauthorized {
        head.push_str("WWW-Authenticate: Bearer realm=\"playact\"\r\n");
    }
    head.push_str("\r\n");
    let deadline = (Instant::now() + RESPONSE_WRITE_TIMEOUT).min(poll_deadline);

    write_all_with_deadline(stream, head.as_bytes(), deadline)?;
    if !head_only {
        write_all_with_deadline(stream, body.as_bytes(), deadline)?;
    }
    stream.flush()
}

/// The diff section to render: one diff or the full bounded history.
enum DiffView<'a> {
    Single(&'a TreeDiff),
    History(&'a DiffHistory),
}

/// Optional diff and reload metadata passed to the renderer.
struct ReportExtras<'a> {
    diff: Option<DiffView<'a>>,
    reload: Option<ReloadReport<'a>>,
}

#[allow(clippy::too_many_arguments)]
fn render_report(
    title: &str,
    tree_name: &str,
    root: &TreeDescription,
    services: &[TreeDescription],
    blackboard: &[BlackboardEntry],
    stats: Option<&BTreeMap<Vec<usize>, NodeStats>>,
    extras: ReportExtras<'_>,
    refresh_seconds: u64,
) -> String {
    let nodes = count_nodes(root) + services.iter().map(count_nodes).sum::<usize>();
    let observed = stats.map_or(0, BTreeMap::len);
    let (ticks, errors, aborts) = stats.map_or((0, 0, 0), |stats| {
        stats
            .values()
            .fold((0_u64, 0_u64, 0_u64), |(ticks, errors, aborts), node| {
                (
                    ticks.saturating_add(node.ticks),
                    errors.saturating_add(node.errors),
                    aborts.saturating_add(node.aborts),
                )
            })
    });
    let root_status = stats
        .and_then(|stats| stats.get(&Vec::new()))
        .and_then(|node| node.last_status);

    let mut out = String::with_capacity(16 * 1024);
    out.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    if refresh_seconds > 0 {
        let _ = writeln!(
            out,
            "<meta http-equiv=\"refresh\" content=\"{refresh_seconds}\">"
        );
    }
    let _ = writeln!(
        out,
        "<title>{} · playact inspector</title>",
        escape_html(title)
    );
    out.push_str("<style>");
    out.push_str(STYLE);
    out.push_str("</style>\n</head>\n<body>\n<main>\n");

    out.push_str("<header class=\"top\">\n<div>\n");
    out.push_str("<p class=\"eyebrow\">playact inspector</p>\n");
    let _ = writeln!(out, "<h1>{}</h1>", escape_html(title));
    let _ = writeln!(
        out,
        "<p class=\"subtitle\">tree <code>{}</code></p>",
        escape_html(tree_name)
    );
    out.push_str("</div>\n");
    if refresh_seconds > 0 {
        let _ = writeln!(
            out,
            "<span class=\"refresh\">refreshes every {refresh_seconds}s</span>"
        );
    }
    out.push_str("</header>\n");

    out.push_str("<section class=\"cards\">\n");
    write_card(&mut out, "Nodes", &nodes.to_string(), "");
    write_card(&mut out, "Observed", &observed.to_string(), "");
    write_card(&mut out, "Node ticks", &ticks.to_string(), "");
    write_card(&mut out, "Errors", &errors.to_string(), "");
    write_card(&mut out, "Aborts", &aborts.to_string(), "");
    let (status_class, status_label) = status_parts(root_status);
    write_card(&mut out, "Root status", status_label, status_class);
    if let Some(report) = extras.reload {
        let restored = report
            .restored
            .map_or_else(|| String::from("unknown"), |count| count.to_string());
        let class = if report.restore_error.is_some() {
            "failure"
        } else {
            ""
        };
        write_card(&mut out, "Restored", &restored, class);
    }
    out.push_str("</section>\n");

    if let Some(error) = extras.reload.and_then(|report| report.restore_error) {
        out.push_str("<section>\n<h2>State restore</h2>\n<div class=\"panel\">\n");
        out.push_str(
            "<p class=\"muted\">State restore was rejected; the rebuilt tree was reset.</p>\n",
        );
        let _ = writeln!(out, "<p><code>{}</code></p>", escape_html(error));
        out.push_str("</div>\n</section>\n");
    }

    out.push_str("<section>\n<h2>Tree</h2>\n<div class=\"panel tree\">\n<ul>\n");
    let mut path = Vec::new();
    render_tree_node(&mut out, root, stats, &mut path, true);
    out.push_str("</ul>\n</div>\n</section>\n");

    out.push_str("<section>\n<h2>Services</h2>\n");
    if services.is_empty() {
        out.push_str("<p class=\"muted\">No services registered.</p>\n");
    } else {
        out.push_str("<div class=\"panel tree\">\n<ul>\n");
        for service in services {
            let mut path = Vec::new();
            render_tree_node(&mut out, service, stats, &mut path, false);
        }
        out.push_str("</ul>\n</div>\n");
    }
    out.push_str("</section>\n");

    out.push_str("<section>\n<h2>Blackboard</h2>\n");
    if blackboard.is_empty() {
        out.push_str("<p class=\"muted\">Blackboard is empty.</p>\n");
    } else {
        out.push_str(
            "<div class=\"panel table-wrap\"><table>\n<thead><tr>\
             <th>Key</th><th>Type</th><th>Value</th></tr></thead>\n<tbody>\n",
        );
        for entry in blackboard {
            let value = entry.value.as_deref().unwrap_or("no formatter");
            let _ = writeln!(
                out,
                "<tr><td><code>{}</code></td><td><code>{}</code></td>\
                 <td><code>{}</code></td></tr>",
                escape_html(entry.key),
                escape_html(entry.type_name),
                escape_html(value)
            );
        }
        out.push_str("</tbody>\n</table></div>\n");
    }
    out.push_str("</section>\n");

    let mut ids = Vec::new();
    let mut stats_path = Vec::new();
    collect_id_entries(
        &mut ids,
        root,
        NodePath::root(),
        stats,
        &mut stats_path,
        true,
    );
    for (index, service) in services.iter().enumerate() {
        let mut service_stats_path = Vec::new();
        collect_id_entries(
            &mut ids,
            service,
            NodePath::service(index),
            stats,
            &mut service_stats_path,
            false,
        );
    }

    out.push_str("<section>\n<h2>Node IDs</h2>\n");
    if ids.is_empty() {
        out.push_str("<p class=\"muted\">No NodeId values assigned.</p>\n");
    } else {
        out.push_str("<div class=\"panel table-wrap\"><table>\n<thead><tr>");
        out.push_str("<th>Path</th><th>ID</th><th>Node</th><th>Kind</th><th>Status</th>");
        out.push_str("</tr></thead>\n<tbody>\n");
        for entry in &ids {
            let (class, label) = status_parts(entry.status);
            let _ = writeln!(
                out,
                "<tr><td><code>{}</code></td><td><code>{}</code></td><td>{}</td>\
                 <td>{}</td><td><span class=\"status {class}\">{label}</span></td></tr>",
                escape_html(&entry.path.to_string()),
                escape_html(&entry.id),
                escape_html(&entry.name),
                escape_html(entry.kind.as_str()),
            );
        }
        out.push_str("</tbody>\n</table></div>\n");
    }
    out.push_str("</section>\n");

    match extras.diff {
        Some(DiffView::History(history)) => render_diff_history(&mut out, history),
        Some(DiffView::Single(diff)) => {
            out.push_str("<section>\n<h2>Reload diff</h2>\n<div class=\"panel\">\n");
            render_diff_body(&mut out, diff, true);
            out.push_str("</div>\n</section>\n");
        }
        None => {}
    }

    out.push_str("<section>\n<h2>Node statistics</h2>\n");
    match stats {
        Some(stats) if !stats.is_empty() => {
            out.push_str("<div class=\"panel table-wrap\"><table>\n<thead><tr>");
            out.push_str(
                "<th>Path</th><th>Node</th><th>Kind</th><th>ID</th><th>Status</th>\
                 <th>Ticks</th><th>OK</th><th>Fail</th><th>Run</th><th>Skip</th><th>Aborts</th>\
                 <th>Errors</th><th>Avg</th><th>Max</th>",
            );
            out.push_str("</tr></thead>\n<tbody>\n");
            for (path, node) in stats {
                let (class, label) = status_parts(node.last_status);
                let id = node.id.as_ref().map_or("—", |id| id.as_str());
                let _ = writeln!(
                    out,
                    "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td><code>{}</code></td>\
                     <td><span class=\"status {class}\">{label}</span></td>\
                     <td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
                     <td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
                     <td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                    escape_html(&format_path(path)),
                    escape_html(&node.name),
                    escape_html(node.kind.as_str()),
                    escape_html(id),
                    node.ticks,
                    node.successes,
                    node.failures,
                    node.running,
                    node.skipped,
                    node.aborts,
                    node.errors,
                    format_duration(node.average_time()),
                    format_duration(node.max_time),
                );
            }
            out.push_str("</tbody>\n</table></div>\n");
        }
        _ => out.push_str(
            "<p class=\"muted\">No statistics recorded yet. Install a <code>StatsTracer</code> \
             and tick the tree.</p>\n",
        ),
    }
    out.push_str("</section>\n");

    out.push_str("<section>\n<h2>Mermaid</h2>\n<details class=\"panel\"><summary>Show Mermaid source</summary><pre>");
    out.push_str(&escape_html(&root.to_mermaid()));
    out.push_str("</pre></details>\n</section>\n");

    out.push_str("<footer>Read-only debug view generated by playact.</footer>\n");
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

struct IdEntry {
    path: NodePath,
    id: String,
    name: String,
    kind: Kind,
    status: Option<Status>,
}

fn collect_id_entries(
    entries: &mut Vec<IdEntry>,
    node: &TreeDescription,
    path: NodePath,
    stats: Option<&BTreeMap<Vec<usize>, NodeStats>>,
    stats_path: &mut Vec<usize>,
    include_stats: bool,
) {
    if let Some(id) = &node.id {
        let status = if include_stats {
            stats
                .and_then(|stats| stats.get(stats_path))
                .and_then(|node| node.last_status)
        } else {
            None
        };
        entries.push(IdEntry {
            path: path.clone(),
            id: String::from(id.as_str()),
            name: node.name.clone(),
            kind: node.kind,
            status,
        });
    }

    for (index, child) in node.children.iter().enumerate() {
        if include_stats {
            stats_path.push(index);
        }
        collect_id_entries(
            entries,
            child,
            path.with_child(index),
            stats,
            stats_path,
            include_stats,
        );
        if include_stats {
            stats_path.pop();
        }
    }
}

/// Formats Unix milliseconds as `YYYY-MM-DD HH:MM:SSZ` (UTC).
fn format_unix_ms(unix_ms: u64) -> String {
    let seconds = unix_ms / 1_000;
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let time = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = time / 3_600;
    let minute = (time % 3_600) / 60;
    let second = time % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}Z")
}

/// Converts days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u64, u64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u64, day as u64)
}

fn render_diff_history(out: &mut String, history: &DiffHistory) {
    out.push_str("<section>\n<h2>Reload history</h2>\n<div class=\"panel\">\n");
    if history.is_empty() {
        out.push_str("<p class=\"muted\">No reload diffs recorded.</p>\n");
    } else {
        let latest = history.latest_entry().map(|entry| entry.revision);
        for entry in history.entries() {
            let is_latest = Some(entry.revision) == latest;
            let open = if is_latest { " open" } else { "" };
            let marker = if is_latest { " · latest" } else { "" };
            let timestamp = entry.timestamp.map_or_else(String::new, |unix_ms| {
                format!(" · {}", format_unix_ms(unix_ms))
            });
            let diff = entry.diff;
            let _ = writeln!(
                out,
                "<details class=\"history-entry\"{open}><summary>#{}{timestamp} · added {} · \
                 removed {} · moved {} · renamed {}{marker}</summary>",
                entry.revision,
                diff.added.len(),
                diff.removed.len(),
                diff.moved.len(),
                diff.renamed.len()
            );
            out.push_str("<div class=\"history-body\">\n");
            render_diff_body(out, diff, false);
            out.push_str("</div>\n</details>\n");
        }
    }
    out.push_str("</div>\n</section>\n");
}

fn render_diff_body(out: &mut String, diff: &TreeDiff, include_counts: bool) {
    if diff.is_empty() {
        out.push_str("<p class=\"muted\">No structural changes.</p>\n");
        return;
    }
    if include_counts {
        let _ = writeln!(
            out,
            "<p class=\"muted\">added {} · removed {} · moved {} · renamed {}</p>",
            diff.added.len(),
            diff.removed.len(),
            diff.moved.len(),
            diff.renamed.len()
        );
    }

    out.push_str("<ul class=\"diff-list\">\n");
    for node in &diff.added {
        write_diff_line(
            out,
            "added",
            "+",
            node.id.as_str(),
            &node.name,
            node.kind,
            &node.path.to_string(),
            None,
        );
    }
    for node in &diff.removed {
        write_diff_line(
            out,
            "removed",
            "-",
            node.id.as_str(),
            &node.name,
            node.kind,
            &node.path.to_string(),
            None,
        );
    }
    for node in &diff.moved {
        write_diff_line(
            out,
            "moved",
            "~",
            node.id.as_str(),
            &node.name,
            node.kind,
            &node.from.to_string(),
            Some(&node.to.to_string()),
        );
    }
    for node in &diff.renamed {
        let _ = writeln!(
            out,
            "<li><span class=\"diff-badge renamed\">*</span>\
             <code>{}</code> <span class=\"kind\">{}</span> {} &rarr; \
             <span class=\"kind\">{}</span> {} at <code>{}</code></li>",
            escape_html(node.id.as_str()),
            escape_html(node.old_kind.as_str()),
            escape_html(&node.old_name),
            escape_html(node.new_kind.as_str()),
            escape_html(&node.new_name),
            escape_html(&node.path.to_string()),
        );
    }
    out.push_str("</ul>\n");
}

#[allow(clippy::too_many_arguments)]
fn write_diff_line(
    out: &mut String,
    class: &str,
    marker: &str,
    id: &str,
    name: &str,
    kind: Kind,
    path: &str,
    to: Option<&str>,
) {
    let _ = write!(
        out,
        "<li><span class=\"diff-badge {class}\">{marker}</span>\
         <code>{}</code> {} <span class=\"kind\">{}</span> at <code>{}</code>",
        escape_html(id),
        escape_html(name),
        escape_html(kind.as_str()),
        escape_html(path)
    );
    if let Some(to) = to {
        let _ = write!(out, " &rarr; <code>{}</code>", escape_html(to));
    }
    out.push_str("</li>\n");
}

fn write_card(out: &mut String, label: &str, value: &str, class: &str) {
    let value_class = if class.is_empty() {
        String::from("card-value")
    } else {
        format!("card-value status {class}")
    };
    let _ = writeln!(
        out,
        "<div class=\"card\"><span class=\"card-label\">{}</span>\
         <span class=\"{}\">{}</span></div>",
        escape_html(label),
        value_class,
        escape_html(value)
    );
}

fn render_tree_node(
    out: &mut String,
    node: &TreeDescription,
    stats: Option<&BTreeMap<Vec<usize>, NodeStats>>,
    path: &mut Vec<usize>,
    include_stats: bool,
) {
    let node_stats = if include_stats {
        stats.and_then(|stats| stats.get(path))
    } else {
        None
    };
    let (class, label) = status_parts(node_stats.and_then(|node| node.last_status));

    out.push_str("<li>");
    if node.children.is_empty() {
        out.push_str("<div class=\"node leaf\">");
        write_node_header(out, node, class, label, node_stats);
        out.push_str("</div>");
    } else {
        out.push_str("<details open><summary class=\"node\">");
        write_node_header(out, node, class, label, node_stats);
        out.push_str("</summary>\n<ul>\n");
        for (index, child) in node.children.iter().enumerate() {
            path.push(index);
            render_tree_node(out, child, stats, path, include_stats);
            path.pop();
        }
        out.push_str("</ul>\n</details>");
    }
    out.push_str("</li>\n");
}

fn write_node_header(
    out: &mut String,
    node: &TreeDescription,
    class: &'static str,
    label: &'static str,
    stats: Option<&NodeStats>,
) {
    let _ = write!(
        out,
        "<span class=\"status {class}\">{label}</span>\
         <span class=\"kind\">{}</span><strong>{}</strong>",
        escape_html(node.kind.as_str()),
        escape_html(&node.name)
    );
    if let Some(id) = &node.id {
        let _ = write!(
            out,
            "<code class=\"node-id\">{}</code>",
            escape_html(id.as_str())
        );
    }
    if !node.details.is_empty() {
        out.push_str("<span class=\"details\">");
        for (key, value) in &node.details {
            let _ = write!(
                out,
                "<code>{}=\"{}\"</code> ",
                escape_html(key),
                escape_html(value)
            );
        }
        out.push_str("</span>");
    }
    if let Some(stats) = stats {
        let _ = write!(
            out,
            "<span class=\"stats\">{} ticks · {} ok · {} fail · {} run · {} skip",
            stats.ticks, stats.successes, stats.failures, stats.running, stats.skipped
        );
        if stats.aborts > 0 {
            let _ = write!(out, " · {} aborts", stats.aborts);
        }
        if stats.errors > 0 {
            let _ = write!(out, " · {} errors", stats.errors);
        }
        let _ = write!(
            out,
            " · avg {} · max {}</span>",
            format_duration(stats.average_time()),
            format_duration(stats.max_time)
        );
    }
}

fn render_status_json<W>(
    tree: &BehaviorTree<W>,
    stats: Option<&StatsTracer>,
    history: Option<&DiffHistory>,
    report: Option<ReloadReport<'_>>,
) -> String {
    let description = tree.describe();
    let services = tree.describe_services();
    let nodes = count_nodes(&description) + services.iter().map(count_nodes).sum::<usize>();
    let node_stats: BTreeMap<Vec<usize>, NodeStats> = stats
        .map(|stats| stats.nodes().into_iter().collect())
        .unwrap_or_default();
    let (ticks, errors, aborts) =
        node_stats
            .values()
            .fold((0_u64, 0_u64, 0_u64), |(ticks, errors, aborts), node| {
                (
                    ticks.saturating_add(node.ticks),
                    errors.saturating_add(node.errors),
                    aborts.saturating_add(node.aborts),
                )
            });
    let root_status = node_stats
        .get(&Vec::new())
        .and_then(|node| node.last_status);
    let (_, status_label) = status_parts(root_status);
    let (latest_revision, latest_timestamp) = history
        .and_then(DiffHistory::latest_entry)
        .map_or((None, None), |entry| {
            (Some(entry.revision), entry.timestamp)
        });
    let history_len = history.map_or(0, DiffHistory::len);
    let oldest_revision = history.and_then(DiffHistory::oldest_revision);

    let mut out = String::with_capacity(256);
    let _ = write!(
        out,
        "{{\"tree\":\"{}\",\"root_status\":\"{status_label}\",\"nodes\":{nodes},\
         \"services\":{},\"observed\":{},\"ticks\":{ticks},\"errors\":{errors},\
         \"aborts\":{aborts},\"history_len\":{history_len},\"oldest_revision\":",
        escape_json(tree.name()),
        services.len(),
        node_stats.len(),
    );
    match oldest_revision {
        Some(revision) => {
            let _ = write!(out, "{revision}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"latest_revision\":");
    match latest_revision {
        Some(revision) => {
            let _ = write!(out, "{revision}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"latest_timestamp\":");
    match latest_timestamp {
        Some(timestamp) => {
            let _ = write!(out, "{timestamp}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"restored\":");
    match report.and_then(|report| report.restored) {
        Some(restored) => {
            let _ = write!(out, "{restored}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"restore_error\":");
    match report.and_then(|report| report.restore_error) {
        Some(error) => {
            let _ = write!(out, "\"{}\"", escape_json(error));
        }
        None => out.push_str("null"),
    }
    out.push_str("}\n");
    out
}

fn count_nodes(node: &TreeDescription) -> usize {
    1 + node.children.iter().map(count_nodes).sum::<usize>()
}

fn format_path(path: &[usize]) -> String {
    if path.is_empty() {
        return String::from("root");
    }
    let mut out = String::new();
    for (index, segment) in path.iter().enumerate() {
        if index > 0 {
            out.push('/');
        }
        let _ = write!(out, "{segment}");
    }
    out
}

fn format_duration(duration: Duration) -> String {
    if duration.as_secs() > 0 {
        format!("{:.2} s", duration.as_secs_f64())
    } else if duration.as_millis() > 0 {
        format!("{:.2} ms", duration.as_secs_f64() * 1_000.0)
    } else {
        format!("{:.1} µs", duration.as_secs_f64() * 1_000_000.0)
    }
}

fn status_parts(status: Option<Status>) -> (&'static str, &'static str) {
    match status {
        Some(Status::Success) => ("success", "success"),
        Some(Status::Failure) => ("failure", "failure"),
        Some(Status::Running) => ("running", "running"),
        Some(Status::Skipped) => ("skipped", "skipped"),
        None => ("unknown", "unknown"),
    }
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_json(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch < ' ' => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            _ => out.push(ch),
        }
    }
    out
}

const STYLE: &str = r#"
:root {
  color-scheme: light dark;
  --bg: #f6f8fa;
  --panel: #ffffff;
  --text: #1f2328;
  --muted: #656d76;
  --border: #d0d7de;
  --accent: #0969da;
  --success: #1a7f37;
  --failure: #cf222e;
  --running: #9a6700;
  --unknown: #6e7781;
  --shadow: 0 1px 2px rgba(31, 35, 40, 0.06);
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0d1117;
    --panel: #161b22;
    --text: #e6edf3;
    --muted: #8b949e;
    --border: #30363d;
    --accent: #4493f8;
    --success: #3fb950;
    --failure: #f85149;
    --running: #d29922;
    --unknown: #8b949e;
    --shadow: 0 1px 2px rgba(1, 4, 9, 0.6);
  }
}
* { box-sizing: border-box; }
body {
  margin: 0;
  background: var(--bg);
  color: var(--text);
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
  line-height: 1.5;
}
main { max-width: 1100px; margin: 0 auto; padding: 32px 24px 56px; }
header.top {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 24px;
}
.eyebrow {
  margin: 0 0 4px;
  color: var(--muted);
  font-size: 12px;
  letter-spacing: .12em;
  text-transform: uppercase;
}
h1 { margin: 0; font-size: 28px; letter-spacing: -0.02em; }
h2 { margin: 32px 0 12px; font-size: 18px; }
.subtitle { margin: 6px 0 0; color: var(--muted); font-size: 14px; }
.refresh { color: var(--muted); font-size: 12px; white-space: nowrap; }
.cards {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(130px, 1fr));
  gap: 12px;
}
.card {
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 12px 14px;
  box-shadow: var(--shadow);
}
.card-label {
  display: block;
  color: var(--muted);
  font-size: 12px;
  letter-spacing: .06em;
  text-transform: uppercase;
}
.card-value {
  display: block;
  margin-top: 4px;
  font-size: 22px;
  font-weight: 650;
  font-variant-numeric: tabular-nums;
}
.card-value.status { font-size: 18px; }
.panel {
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 16px;
  box-shadow: var(--shadow);
}
.tree ul {
  list-style: none;
  margin: 0;
  padding-left: 18px;
  border-left: 1px solid var(--border);
}
.tree > ul { padding-left: 0; border-left: 0; }
.tree li { margin: 4px 0; }
details > summary { list-style: none; cursor: pointer; }
details > summary::-webkit-details-marker { display: none; }
.tree details > summary::before { content: "▸"; color: var(--muted); }
.tree details[open] > summary::before { content: "▾"; }
.node {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  padding: 6px 8px;
  border-radius: 6px;
}
.node:hover { background: color-mix(in srgb, var(--accent) 8%, transparent); }
.node strong { overflow-wrap: anywhere; }
.leaf { padding-left: 8px; }
.kind {
  color: var(--muted);
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 12px;
}
.node-id {
  padding: 1px 6px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  color: var(--accent);
  font-size: 12px;
}
.stats {
  flex-basis: 100%;
  color: var(--muted);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.details {
  flex-basis: 100%;
  color: var(--muted);
  font-size: 12px;
}
.details code {
  margin-right: 4px;
}
.status {
  padding: 1px 8px;
  border: 1px solid currentColor;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 650;
  letter-spacing: .04em;
  text-transform: uppercase;
}
.status.success { color: var(--success); }
.status.failure { color: var(--failure); }
.status.running { color: var(--running); }
.status.skipped { color: var(--muted); }
.status.unknown { color: var(--unknown); }
.diff-list { list-style: none; margin: 12px 0 0; padding: 0; }
.diff-list li { padding: 4px 0; border-bottom: 1px solid var(--border); }
.diff-list li:last-child { border-bottom: 0; }
.diff-badge { display: inline-block; width: 1.2em; font-weight: 700; text-align: center; }
.diff-badge.added { color: var(--success); }
.diff-badge.removed { color: var(--failure); }
.diff-badge.moved { color: var(--running); }
.diff-badge.renamed { color: var(--accent); }
.history-entry { padding: 8px 0; border-bottom: 1px solid var(--border); }
.history-entry:last-child { border-bottom: 0; }
.history-entry > summary { font-weight: 600; }
.history-entry > summary::before { content: "▸"; color: var(--muted); margin-right: 6px; }
.history-entry[open] > summary::before { content: "▾"; }
.history-body { padding: 8px 0 0 12px; }
.table-wrap { overflow-x: auto; padding: 0; }
table { width: 100%; border-collapse: collapse; font-size: 13px; }
th, td {
  padding: 8px 10px;
  border-bottom: 1px solid var(--border);
  text-align: left;
  white-space: nowrap;
}
th {
  color: var(--muted);
  font-size: 11px;
  letter-spacing: .06em;
  text-transform: uppercase;
}
tr:last-child td { border-bottom: 0; }
td.num { text-align: right; font-variant-numeric: tabular-nums; }
code {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 0.92em;
}
pre {
  margin: 12px 0 0;
  padding: 14px;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg);
  font-size: 12px;
}
details.panel > summary { font-weight: 600; }
.muted { color: var(--muted); }
footer { margin-top: 40px; color: var(--muted); font-size: 12px; }
@media (max-width: 640px) {
  header.top { align-items: flex-start; flex-direction: column; }
  main { padding: 24px 16px 48px; }
}
"#;

#[cfg(test)]
mod tests {
    use std::net::TcpStream;

    use crate::builder::BehaviorTreeBuilder;
    use crate::time::Time;

    use super::*;

    fn tree(name: &str) -> BehaviorTree<()> {
        BehaviorTreeBuilder::<()>::new(name)
            .sequence(|b| {
                b.condition("ready", |_| true)
                    .id("ready")
                    .action("work", |_| Status::Success)
                    .id("work")
            })
            .build()
            .expect("tree")
    }

    #[test]
    fn constant_time_eq_compares_equal_and_different_lengths() {
        assert!(constant_time_eq("token", "token"));
        assert!(!constant_time_eq("token", "toke"));
        assert!(!constant_time_eq("token", "tokens"));
        assert!(!constant_time_eq("", "x"));
        assert!(!constant_time_eq("x", ""));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn renders_structure_status_and_stats() {
        let stats = StatsTracer::new();
        let mut tree = tree("demo");
        tree.set_tracer(Some(Box::new(stats.clone())));
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let html = Inspector::new(&tree).with_stats(&stats).render();
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("tree <code>demo</code>"));
        assert!(html.contains("sequence"));
        assert!(html.contains("work"));
        assert!(html.contains("Node statistics"));
        assert!(html.contains("status success"));
        assert!(html.contains("ticks"));
        assert!(html.contains("Mermaid"));
        assert!(html.contains("Services"));
        assert!(html.contains("Node IDs"));
        assert!(html.contains("root.children[0]"));
        assert!(html.contains("root.children[1]"));
    }

    #[test]
    fn renders_reload_diff() {
        let old = BehaviorTreeBuilder::<()>::new("old")
            .sequence(|b| b.action("old", |_| Status::Success).id("old"))
            .build()
            .expect("old tree");
        let new = BehaviorTreeBuilder::<()>::new("new")
            .sequence(|b| b.action("new", |_| Status::Success).id("new"))
            .build()
            .expect("new tree");
        let diff = TreeDiff::between(&old, &new);

        let html = Inspector::new(&new).with_diff(&diff).render();
        assert!(html.contains("Reload diff"));
        assert!(html.contains("diff-badge added"));
        assert!(html.contains("diff-badge removed"));
        assert!(html.contains("root.children[0]"));
    }

    #[test]
    fn renders_renamed_entries() {
        let old = BehaviorTreeBuilder::<()>::new("old")
            .sequence(|b| b.action("old", |_| Status::Success).id("same"))
            .build()
            .expect("old tree");
        let new = BehaviorTreeBuilder::<()>::new("new")
            .sequence(|b| b.condition("new", |_| true).id("same"))
            .build()
            .expect("new tree");
        let diff = TreeDiff::between(&old, &new);
        assert_eq!(diff.renamed.len(), 1);

        let html = Inspector::new(&new).with_diff(&diff).render();
        assert!(html.contains("diff-badge renamed"));
        assert!(html.contains("old"));
        assert!(html.contains("new"));
        assert!(html.contains("action"));
        assert!(html.contains("condition"));
        assert!(html.contains("root.children[0]"));
    }

    /// Two trees where the second adds an action with ID `second`.
    fn reload_trees() -> (BehaviorTree<()>, BehaviorTree<()>) {
        let first = BehaviorTreeBuilder::<()>::new("first")
            .sequence(|b| b.action("first", |_| Status::Success).id("first"))
            .build()
            .expect("first tree");
        let second = BehaviorTreeBuilder::<()>::new("second")
            .sequence(|b| {
                b.action("first", |_| Status::Success)
                    .id("first")
                    .action("second", |_| Status::Success)
                    .id("second")
            })
            .build()
            .expect("second tree");
        (first, second)
    }

    #[test]
    fn renders_diff_history_with_latest_expanded() {
        let (first, second) = reload_trees();

        let mut history = DiffHistory::new(4);
        history.push(TreeDiff::between(&first, &first));
        history.push_at(TreeDiff::between(&first, &second), 1_700_000_000_000);

        let html = Inspector::new(&second).with_diff_history(&history).render();
        assert!(html.contains("Reload history"));
        assert!(html.contains("#1 · added 0"));
        assert!(html.contains("#2 · 2023-11-14 22:13:20Z · added 1"));
        assert!(html.contains("latest"));
        assert!(html.contains("<details class=\"history-entry\" open>"));
        assert!(html.contains("diff-badge added"));
        assert!(html.contains("second"));
        // The single-diff section is replaced rather than duplicated.
        assert!(!html.contains("<h2>Reload diff</h2>"));
    }

    #[test]
    fn formats_unix_milliseconds_as_utc() {
        assert_eq!(format_unix_ms(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_unix_ms(1_700_000_000_000), "2023-11-14 22:13:20Z");
        assert_eq!(format_unix_ms(1_700_000_000_999), "2023-11-14 22:13:20Z");
        assert_eq!(format_unix_ms(951_782_400_000), "2000-02-29 00:00:00Z");
        assert_eq!(format_unix_ms(1_000), "1970-01-01 00:00:01Z");
    }

    #[test]
    fn history_keeps_revisions_after_eviction() {
        let (first, second) = reload_trees();
        let mut history = DiffHistory::new(1);
        history.push(TreeDiff::between(&first, &first));
        history.push(TreeDiff::between(&first, &second));

        let html = Inspector::new(&second).with_diff_history(&history).render();
        assert!(html.contains("#2 · added 1"));
        assert!(!html.contains("#1 ·"));
    }

    #[test]
    fn renders_reload_report_metadata() {
        let (first, second) = reload_trees();
        let mut history = DiffHistory::new(4);
        history.push_at(TreeDiff::between(&first, &second), 1_600_000_000_000);
        let report = ReloadReport {
            revision: 1,
            timestamp: Some(1_600_000_000_000),
            restored: Some(3),
            restore_error: None,
            diff: history.latest().expect("diff"),
        };

        let html = Inspector::new(&second)
            .with_diff_history(&history)
            .with_reload_report(report)
            .render();
        assert!(html.contains("<span class=\"card-label\">Restored</span>"));
        assert!(html.contains("card-value\">3</span>"));

        let report = ReloadReport {
            restored: Some(0),
            restore_error: Some("node `limit` rejected its own snapshot state"),
            ..report
        };
        let html = Inspector::new(&second)
            .with_diff_history(&history)
            .with_reload_report(report)
            .render();
        assert!(html.contains("State restore"));
        assert!(html.contains("card-value status failure\">0</span>"));
        assert!(html.contains("node `limit` rejected its own snapshot state"));
    }

    #[test]
    fn renders_empty_diff_history_placeholder() {
        let empty = tree("empty");
        let history = DiffHistory::new(2);
        let html = Inspector::new(&empty).with_diff_history(&history).render();
        assert!(html.contains("Reload history"));
        assert!(html.contains("No reload diffs recorded."));
    }

    #[test]
    fn renders_node_id_audit_for_services() {
        use crate::leaf::Action;
        use crate::node::IdentifiedNode;

        let mut tree = tree("ids");
        tree.add_service(Box::new(IdentifiedNode::new(
            "sense",
            Box::new(Action::<()>::new("sense", |_| Status::Success)),
        )));

        let html = Inspector::new(&tree).render();
        assert!(html.contains("Node IDs"));
        assert!(html.contains("root.children[0]"));
        assert!(html.contains("root.children[1]"));
        assert!(html.contains("services[0]"));
        assert!(html.contains("sense"));
    }

    #[test]
    fn escapes_html_from_node_and_tree_names() {
        let mut tree = BehaviorTreeBuilder::<()>::new("<script>alert(1)</script>")
            .action("<b>&\"'", |_| Status::Success)
            .build()
            .expect("tree");
        let mut world = ();
        tree.tick(&mut world, Time::ZERO);

        let html = Inspector::new(&tree).with_title("<title>&").render();
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(!html.contains("<b>&\"'"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("&lt;b&gt;&amp;&quot;&#39;"));
        assert!(html.contains("&lt;title&gt;&amp;"));
    }

    #[test]
    fn escapes_json_strings() {
        assert_eq!(escape_json("plain"), "plain");
        assert_eq!(
            escape_json("quote\" slash\\ line\n tab\t ctrl\u{1}"),
            "quote\\\" slash\\\\ line\\n tab\\t ctrl\\u0001"
        );
    }

    #[test]
    fn refresh_meta_is_opt_in() {
        let tree = tree("demo");
        let static_html = Inspector::new(&tree).render();
        assert!(!static_html.contains("http-equiv=\"refresh\""));

        let live_html = Inspector::new(&tree).with_refresh_seconds(2).render();
        assert!(live_html.contains("<meta http-equiv=\"refresh\" content=\"2\">"));
        assert!(live_html.contains("refreshes every 2s"));
    }

    #[test]
    fn writes_a_report_file() {
        let path = std::env::temp_dir().join(format!(
            "playact_inspector_{}_{}.html",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let tree = tree("demo");
        Inspector::new(&tree).write_to(&path).expect("write report");
        let contents = std::fs::read_to_string(&path).expect("read report");
        assert!(contents.contains("demo"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn server_serves_report_metrics_and_errors() {
        let stats = StatsTracer::new();
        let mut tree = tree("server");
        tree.set_tracer(Some(Box::new(stats.clone())));
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");
        assert_eq!(server.poll(&tree, Some(&stats)).expect("idle poll"), 0);

        let html = request(
            &mut server,
            &tree,
            Some(&stats),
            addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(html.starts_with("HTTP/1.1 200 OK"));
        assert!(html.contains("<!doctype html>"));
        assert!(html.contains("server"));
        assert!(html.contains("refresh"));

        let metrics = request(
            &mut server,
            &tree,
            Some(&stats),
            addr,
            "GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(metrics.starts_with("HTTP/1.1 200 OK"));
        assert!(metrics.contains("playact_node_ticks"));

        let tree_text = request(
            &mut server,
            &tree,
            Some(&stats),
            addr,
            "GET /tree HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(tree_text.contains("sequence \"Sequence\" [success]"));

        let status = request(
            &mut server,
            &tree,
            Some(&stats),
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(status.starts_with("HTTP/1.1 200 OK"));
        assert!(status.contains("application/json"));
        let body = status.split("\r\n\r\n").nth(1).expect("status body");
        let value: serde_json::Value = serde_json::from_str(body).expect("status json");
        assert_eq!(value["tree"], "server");
        assert_eq!(value["root_status"], "success");
        assert_eq!(value["nodes"], 3);
        assert_eq!(value["services"], 0);
        assert_eq!(value["observed"], 3);
        assert_eq!(value["history_len"], 0);
        assert!(value["oldest_revision"].is_null());
        assert!(value["latest_revision"].is_null());
        assert!(value["latest_timestamp"].is_null());
        assert!(value["restored"].is_null());
        assert!(value["restore_error"].is_null());

        let missing = request(
            &mut server,
            &tree,
            Some(&stats),
            addr,
            "GET /missing HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(missing.starts_with("HTTP/1.1 404 Not Found"));

        let post = request(
            &mut server,
            &tree,
            Some(&stats),
            addr,
            "POST / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(post.starts_with("HTTP/1.1 405 Method Not Allowed"));
    }

    #[cfg(feature = "diff-serde")]
    #[test]
    fn server_serves_diff_json() {
        let old = BehaviorTreeBuilder::<()>::new("old")
            .sequence(|b| b.action("old", |_| Status::Success).id("old"))
            .build()
            .expect("old tree");
        let new = BehaviorTreeBuilder::<()>::new("new")
            .sequence(|b| b.action("new", |_| Status::Success).id("new"))
            .build()
            .expect("new tree");
        let diff = TreeDiff::between(&old, &new);

        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");
        let response = request_with_diff(
            &mut server,
            &new,
            None,
            Some(&diff),
            addr,
            "GET /diff.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );

        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("application/json"));
        assert!(response.contains("\"added\""));
        assert!(response.contains("\"id\":\"new\""));

        let response = request_with_diff(
            &mut server,
            &new,
            None,
            Some(&diff),
            addr,
            "GET /diffs.json?since=0 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("wrapped diff");
        assert_eq!(value.as_array().expect("array").len(), 1);

        let response = request_with_diff(
            &mut server,
            &new,
            None,
            Some(&diff),
            addr,
            "GET /diffs.json?since=1 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        assert_eq!(body, "[]");
    }

    #[cfg(feature = "diff-serde")]
    #[test]
    fn server_serves_diff_history() {
        let (first, second) = reload_trees();

        let mut history = DiffHistory::new(4);
        history.push(TreeDiff::between(&first, &first));
        history.push_at(TreeDiff::between(&first, &second), 1_600_000_000_000);

        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        let response = request_with_history(
            &mut server,
            &second,
            None,
            &history,
            addr,
            "GET /diffs.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("application/json"));
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("history json");
        let entries = value.as_array().expect("array");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["revision"], 1);
        assert!(
            entries[0]["diff"]["added"]
                .as_array()
                .expect("added")
                .is_empty()
        );
        assert_eq!(entries[1]["revision"], 2);
        assert_eq!(entries[1]["timestamp"], 1_600_000_000_000_u64);
        assert_eq!(entries[1]["diff"]["added"][0]["id"], "second");
        assert!(entries[0].get("timestamp").is_none());

        let response = request_with_history(
            &mut server,
            &second,
            None,
            &history,
            addr,
            "GET /diffs.json?since=1 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("incremental json");
        let entries = value.as_array().expect("array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["revision"], 2);

        let response = request_with_history(
            &mut server,
            &second,
            None,
            &history,
            addr,
            "GET /diffs.json?since=2 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("empty json");
        assert!(value.as_array().expect("array").is_empty());

        let response = request_with_history(
            &mut server,
            &second,
            None,
            &history,
            addr,
            "GET /diffs.json?since=bad HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 400 Bad Request"));

        let response = request_with_history(
            &mut server,
            &second,
            None,
            &history,
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("status json");
        assert_eq!(value["root_status"], "unknown");
        assert_eq!(value["history_len"], 2);
        assert_eq!(value["oldest_revision"], 1);
        assert_eq!(value["latest_revision"], 2);
        assert_eq!(value["latest_timestamp"], 1_600_000_000_000_u64);
        assert!(value["restored"].is_null());
        assert!(value["restore_error"].is_null());

        let response = request_with_history(
            &mut server,
            &second,
            None,
            &history,
            addr,
            "GET /diff.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("latest json");
        assert_eq!(value["added"][0]["id"], "second");
    }

    #[test]
    fn server_reports_restore_metadata() {
        let (first, second) = reload_trees();
        let mut history = DiffHistory::new(4);
        history.push(TreeDiff::between(&first, &second));
        let report = ReloadReport {
            revision: 1,
            timestamp: None,
            restored: Some(2),
            restore_error: None,
            diff: history.latest().expect("diff"),
        };

        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        let response = request_with_report(
            &mut server,
            &second,
            None,
            &history,
            Some(report),
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("status json");
        assert_eq!(value["latest_revision"], 1);
        assert_eq!(value["restored"], 2);
        assert!(value["restore_error"].is_null());

        let report = ReloadReport {
            restored: Some(0),
            restore_error: Some("quoted \"boom\""),
            ..report
        };
        let response = request_with_report(
            &mut server,
            &second,
            None,
            &history,
            Some(report),
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let body = response.split("\r\n\r\n").nth(1).expect("body");
        let value: serde_json::Value = serde_json::from_str(body).expect("status json");
        assert_eq!(value["restored"], 0);
        assert_eq!(value["restore_error"], "quoted \"boom\"");
    }

    #[test]
    fn server_rejects_foreign_and_malformed_hosts() {
        let tree = tree("hosts");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: attacker.example\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 403 Forbidden"), "{response}");
        assert!(!response.contains("<!doctype html>"));

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: localhost:not-a-port\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 403 Forbidden"), "{response}");
    }

    #[test]
    fn server_rejects_truncated_heads_and_missing_http_1_1_hosts() {
        let tree = tree("hosts");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        // The header terminator is missing from the request head.
        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: localhost",
        );
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request"),
            "{response}"
        );

        // Headers end before a later Host line; the parser must not scan past
        // the blank line and accept a Host that is not part of the head.
        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nX-Pad: value\r\n\r\nHost: attacker.example\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request"),
            "{response}"
        );

        // HTTP/1.1 requires a Host header.
        let response = request(&mut server, &tree, None, addr, "GET / HTTP/1.1\r\n\r\n");
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request"),
            "{response}"
        );
    }

    #[test]
    fn server_survives_malformed_requests_and_invalid_utf8() {
        let tree = tree("hosts");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        for case in [
            "\r\n\r\n",
            "GET\r\nHost: localhost\r\n\r\n",
            "GET / HTTP/9.9\r\nHost: localhost\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\nHost: other\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: [::1\r\n\r\n",
            "GET /?since=not-a-number HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n",
        ] {
            let response = request(&mut server, &tree, None, addr, case);
            assert!(response.starts_with("HTTP/1.1 "), "{case:?}: {response}");
            assert!(!response.contains("500"), "{case:?}: {response}");
        }

        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream
            .write_all(&[0xff, 0xfe, b'\r', b'\n', b'\r', b'\n'])
            .expect("write request");
        assert_eq!(server.poll(&tree, None).expect("poll"), 1);
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        assert!(!response.windows(3).any(|window| window == b"500"));
    }

    #[test]
    fn server_allows_loopback_hosts_and_missing_host() {
        let tree = tree("hosts");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        for host in ["localhost", "127.0.0.1", "[::1]"] {
            let response = request(
                &mut server,
                &tree,
                None,
                addr,
                &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"),
            );
            assert!(
                response.starts_with("HTTP/1.1 200 OK"),
                "{host}: {response}"
            );
        }

        let response = request(&mut server, &tree, None, addr, "GET / HTTP/1.0\r\n\r\n");
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    }

    #[test]
    fn server_allows_configured_hosts() {
        let tree = tree("hosts");
        let mut server = InspectorServer::bind("127.0.0.1:0")
            .expect("bind")
            .with_allowed_hosts(["debug.internal"]);
        let addr = server.local_addr().expect("addr");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: debug.internal:1234\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 403 Forbidden"), "{response}");
    }

    #[test]
    fn server_rate_limits_a_peer() {
        let tree = tree("rate");
        let mut server = InspectorServer::bind("127.0.0.1:0")
            .expect("bind")
            .with_rate_limit(2);
        let addr = server.local_addr().expect("addr");

        for _ in 0..2 {
            let response = request(
                &mut server,
                &tree,
                None,
                addr,
                "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
            );
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        }
        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 429 Too Many Requests"),
            "{response}"
        );
    }

    #[test]
    fn fallible_token_builder_rejects_empty_tokens() {
        let server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let error = server
            .try_with_auth_token("  ")
            .err()
            .expect("an empty token must be rejected");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");

        let server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        assert!(server.try_with_auth_token("s3cret").is_ok());
    }

    #[test]
    fn server_requires_the_configured_token() {
        let tree = tree("auth");
        let mut server = InspectorServer::bind("127.0.0.1:0")
            .expect("bind")
            .with_auth_token("s3cret");
        let addr = server.local_addr().expect("addr");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 401 Unauthorized"),
            "{response}"
        );
        assert!(response.contains("WWW-Authenticate: Bearer"), "{response}");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 401 Unauthorized"),
            "{response}"
        );

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET /status.json HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer s3cret\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET /status.json?token=s3cret HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    }

    #[test]
    fn server_sets_security_headers() {
        let tree = tree("headers");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        let response = request(
            &mut server,
            &tree,
            None,
            addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            response.contains("X-Content-Type-Options: nosniff"),
            "{response}"
        );
        assert!(response.contains("Content-Security-Policy:"), "{response}");
        assert!(response.contains("X-Frame-Options: DENY"), "{response}");
    }

    fn request<W>(
        server: &mut InspectorServer,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        addr: SocketAddr,
        request: &str,
    ) -> String {
        request_with_diff(server, tree, stats, None, addr, request)
    }

    fn request_with_diff<W>(
        server: &mut InspectorServer,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        diff: Option<&TreeDiff>,
        addr: SocketAddr,
        request: &str,
    ) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write request");
        assert_eq!(server.poll_with_diff(tree, stats, diff).expect("poll"), 1);
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        response
    }

    fn request_with_history<W>(
        server: &mut InspectorServer,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        history: &DiffHistory,
        addr: SocketAddr,
        request: &str,
    ) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write request");
        assert_eq!(
            server
                .poll_with_history(tree, stats, history)
                .expect("poll"),
            1
        );
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        response
    }

    fn request_with_report<W>(
        server: &mut InspectorServer,
        tree: &BehaviorTree<W>,
        stats: Option<&StatsTracer>,
        history: &DiffHistory,
        report: Option<ReloadReport<'_>>,
        addr: SocketAddr,
        request: &str,
    ) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write request");
        assert_eq!(
            server
                .poll_with_report(tree, stats, history, report)
                .expect("poll"),
            1
        );
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        response
    }

    #[test]
    fn server_accepts_a_request_head_split_across_writes() {
        let tree = tree("split");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).expect("connect");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: loc")
                .expect("write first segment");
            ready_tx.send(()).expect("signal ready");
            std::thread::sleep(Duration::from_millis(50));
            stream
                .write_all(b"alhost\r\n\r\n")
                .expect("write second segment");
            let mut response = String::new();
            stream.read_to_string(&mut response).expect("read response");
            response
        });

        ready_rx.recv().expect("first segment written");
        assert_eq!(server.poll(&tree, None).expect("poll"), 1);
        let response = client.join().expect("client");
        assert!(
            response.starts_with("HTTP/1.1 200 OK"),
            "a head split across writes must still be served: {response}"
        );
    }

    #[test]
    fn server_requires_a_token_for_non_loopback_bindings() {
        let tree = tree("hosts");
        let mut server = InspectorServer::bind("0.0.0.0:0").expect("bind");
        let error = server
            .poll(&tree, None)
            .expect_err("a non-loopback binding without a token must be rejected");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");

        let mut server = InspectorServer::bind("0.0.0.0:0")
            .expect("bind")
            .with_auth_token("s3cret");
        assert_eq!(server.poll(&tree, None).expect("poll"), 0);
    }

    #[test]
    fn server_poll_enforces_time_budget_across_connections() {
        let tree = tree("budget");
        let mut server = InspectorServer::bind("127.0.0.1:0").expect("bind");
        let addr = server.local_addr().expect("addr");

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).expect("connect");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: loc")
                .expect("write first segment");
            ready_tx.send(()).expect("signal ready");
            std::thread::sleep(Duration::from_millis(150));
            let _ = stream.write_all(b"alhost\r\n\r\n");
            let mut response = String::new();
            let _ = stream.read_to_string(&mut response);
            response
        });
        ready_rx.recv().expect("first segment written");

        let mut slow = TcpStream::connect(addr).expect("connect slow client");
        slow.set_read_timeout(Some(Duration::from_millis(500)))
            .expect("slow read timeout");
        slow.write_all(b"GET / HTTP/1.1\r\nHost: localhost")
            .expect("write partial slow head");

        let started = Instant::now();
        let served = server.poll(&tree, None).expect("poll");
        let elapsed = started.elapsed();
        drop(slow);
        let _ = client.join();

        assert!(served >= 1, "{served}");
        assert!(
            elapsed < Duration::from_millis(350),
            "one poll exceeded its time budget: {elapsed:?}"
        );
    }
}
