//! Snapshot and restore of behavior tree node state.
//!
//! A snapshot contains only node-internal state and structural information; it
//! does not include the world, blackboard values, closure captures,
//! `AsyncAction` tasks, `SubtreeSlot` dynamic subtrees, or external resources.
//! Restore into the same tree structure; each node owns its custom state format.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::node::{BoxedNode, Kind, Node, NodeId};

/// Current structural snapshot format version.
pub const SNAPSHOT_VERSION: u32 = 2;

/// Legacy structural snapshot format accepted for reading.
const LEGACY_SNAPSHOT_VERSION: u32 = 1;

/// Current ID-keyed snapshot format version.
pub const NODE_ID_SNAPSHOT_VERSION: u32 = 2;

/// Legacy ID-keyed snapshot format accepted for reading.
const LEGACY_NODE_ID_SNAPSHOT_VERSION: u32 = 1;

pub(crate) fn is_supported_snapshot_version(version: u32) -> bool {
    version == LEGACY_SNAPSHOT_VERSION || version == SNAPSHOT_VERSION
}

pub(crate) fn is_supported_node_id_snapshot_version(version: u32) -> bool {
    version == LEGACY_NODE_ID_SNAPSHOT_VERSION || version == NODE_ID_SNAPSHOT_VERSION
}

/// A state snapshot of a behavior tree.
///
/// The bytes in `root` and `services` are defined by each node's
/// `Node::save_state`; `None` means that node (or a key node in its subtree) does
/// not support snapshots. A snapshot contains no world, blackboard, or closure
/// capture state.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "snapshot-serde",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct TreeSnapshot {
    /// Snapshot format version, normally equal to [`SNAPSHOT_VERSION`].
    pub version: u32,
    /// Root node state.
    pub root: Option<Vec<u8>>,
    /// Service node states, in service registration order.
    pub services: Vec<Option<Vec<u8>>>,
}

/// Difference between two structural tree snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TreeSnapshotDiff {
    /// Whether the snapshot format version differs.
    pub version_changed: bool,
    /// Whether the root state differs.
    pub root_changed: bool,
    /// Service indices present in the newer snapshot but not the older one.
    pub services_added: Vec<usize>,
    /// Service indices present in the older snapshot but not the newer one.
    pub services_removed: Vec<usize>,
    /// Service indices whose state differs.
    pub services_changed: Vec<usize>,
}

impl TreeSnapshotDiff {
    /// Whether the two snapshots have identical versions, root, and services.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.version_changed
            && !self.root_changed
            && self.services_added.is_empty()
            && self.services_removed.is_empty()
            && self.services_changed.is_empty()
    }
}

impl TreeSnapshot {
    /// Compares this snapshot with `other` and reports state differences.
    #[must_use]
    pub fn diff(&self, other: &Self) -> TreeSnapshotDiff {
        let mut diff = TreeSnapshotDiff {
            version_changed: self.version != other.version,
            root_changed: self.root != other.root,
            ..TreeSnapshotDiff::default()
        };
        let max_services = self.services.len().max(other.services.len());
        for index in 0..max_services {
            match (self.services.get(index), other.services.get(index)) {
                (None, Some(_)) => diff.services_added.push(index),
                (Some(_), None) => diff.services_removed.push(index),
                (Some(left), Some(right)) if left != right => diff.services_changed.push(index),
                _ => {}
            }
        }
        diff
    }
}

/// Difference between two ID-keyed node snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NodeIdSnapshotDiff {
    /// Whether the snapshot format version differs.
    pub version_changed: bool,
    /// IDs present in the newer snapshot but not the older one.
    pub added: Vec<NodeId>,
    /// IDs present in the older snapshot but not the newer one.
    pub removed: Vec<NodeId>,
    /// IDs whose state bytes differ.
    pub changed: Vec<NodeId>,
}

impl NodeIdSnapshotDiff {
    /// Whether the two snapshots have identical versions and node states.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.version_changed
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.changed.is_empty()
    }
}

impl NodeIdSnapshot {
    /// Compares this snapshot with `other` and reports added, removed, and
    /// changed node IDs in sorted order.
    #[must_use]
    pub fn diff(&self, other: &Self) -> NodeIdSnapshotDiff {
        let mut diff = NodeIdSnapshotDiff {
            version_changed: self.version != other.version,
            ..NodeIdSnapshotDiff::default()
        };
        for id in self.nodes.keys() {
            match other.nodes.get(id) {
                None => diff.removed.push(id.clone()),
                Some(other_state) if self.nodes[id] != *other_state => {
                    diff.changed.push(id.clone());
                }
                Some(_) => {}
            }
        }
        for id in other.nodes.keys() {
            if !self.nodes.contains_key(id) {
                diff.added.push(id.clone());
            }
        }
        diff
    }
}

/// Version of the signed snapshot wrapper format.
#[cfg(feature = "snapshot-serde")]
pub const SIGNED_SNAPSHOT_VERSION: u32 = 1;

/// A JSON snapshot wrapped with an application-provided signature.
///
/// The signature covers the exact UTF-8 bytes in `payload`, so the payload
/// must be verified before it is parsed. Implement [`SnapshotSigner`] with
/// HMAC-SHA256, Ed25519, or another authenticity scheme; the engine does not
/// bundle a cryptographic dependency.
#[cfg(feature = "snapshot-serde")]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SignedSnapshot {
    /// Wrapper format version.
    pub version: u32,
    /// The exact snapshot JSON bytes, UTF-8.
    pub payload: String,
    /// Application-defined signature over `payload.as_bytes()`.
    pub signature: Vec<u8>,
}

/// Signs and verifies the exact snapshot JSON bytes.
#[cfg(feature = "snapshot-serde")]
pub trait SnapshotSigner {
    /// Returns a signature over `bytes`.
    fn sign(&self, bytes: &[u8]) -> Vec<u8>;

    /// Returns whether `signature` is valid for `bytes`.
    fn verify(&self, bytes: &[u8], signature: &[u8]) -> bool;
}

/// Errors produced by signed snapshot encoding or decoding.
#[cfg(feature = "snapshot-serde")]
#[derive(Debug)]
#[non_exhaustive]
pub enum SignedSnapshotError {
    /// The wrapper JSON is invalid.
    Json(serde_json::Error),
    /// The wrapper version is not supported.
    UnsupportedVersion {
        /// Version found in the wrapper.
        found: u32,
        /// Currently supported version.
        supported: u32,
    },
    /// The signature did not verify.
    Verification,
    /// The verified payload is not a valid snapshot.
    Payload(serde_json::Error),
}

#[cfg(feature = "snapshot-serde")]
impl fmt::Display for SignedSnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(f, "invalid signed snapshot JSON: {error}"),
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "signed snapshot version {found} is not supported (expected {supported})"
            ),
            Self::Verification => f.write_str("signed snapshot verification failed"),
            Self::Payload(error) => write!(f, "verified snapshot payload is invalid: {error}"),
        }
    }
}

#[cfg(feature = "snapshot-serde")]
impl std::error::Error for SignedSnapshotError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) | Self::Payload(error) => Some(error),
            Self::UnsupportedVersion { .. } | Self::Verification => None,
        }
    }
}

#[cfg(feature = "snapshot-serde")]
impl From<serde_json::Error> for SignedSnapshotError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[cfg(feature = "snapshot-serde")]
impl TreeSnapshot {
    /// Serializes the snapshot as compact JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("TreeSnapshot serialization cannot fail")
    }

    /// Parses a snapshot from JSON produced by [`TreeSnapshot::to_json`].
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Serializes the snapshot and signs the exact JSON bytes.
    pub fn to_signed_json(&self, signer: &dyn SnapshotSigner) -> Result<String, serde_json::Error> {
        let payload = self.to_json();
        let signature = signer.sign(payload.as_bytes());
        serde_json::to_string(&SignedSnapshot {
            version: SIGNED_SNAPSHOT_VERSION,
            payload,
            signature,
        })
    }

    /// Verifies the signature, then parses the snapshot.
    pub fn from_signed_json(
        json: &str,
        verifier: &dyn SnapshotSigner,
    ) -> Result<Self, SignedSnapshotError> {
        let wrapper: SignedSnapshot = serde_json::from_str(json)?;
        if wrapper.version != SIGNED_SNAPSHOT_VERSION {
            return Err(SignedSnapshotError::UnsupportedVersion {
                found: wrapper.version,
                supported: SIGNED_SNAPSHOT_VERSION,
            });
        }
        if !verifier.verify(wrapper.payload.as_bytes(), &wrapper.signature) {
            return Err(SignedSnapshotError::Verification);
        }
        Self::from_json(&wrapper.payload).map_err(SignedSnapshotError::Payload)
    }
}

/// A snapshot keyed by stable [`NodeId`].
///
/// Unlike [`TreeSnapshot`], this format is independent of child order: every
/// stateful node with an ID stores its own state in `nodes`. Nodes without IDs
/// or without [`Node::save_own_state`] support are not included.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "snapshot-serde",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct NodeIdSnapshot {
    /// Snapshot format version, normally [`NODE_ID_SNAPSHOT_VERSION`].
    pub version: u32,
    /// Own state for each stateful node that has an ID.
    pub nodes: BTreeMap<NodeId, Vec<u8>>,
}

#[cfg(feature = "snapshot-serde")]
impl NodeIdSnapshot {
    /// Serializes the snapshot as compact JSON.
    ///
    /// Node IDs become JSON object keys.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("NodeIdSnapshot serialization cannot fail")
    }

    /// Parses a snapshot from JSON produced by [`NodeIdSnapshot::to_json`].
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

/// Errors produced while capturing or restoring an ID-keyed snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeIdSnapshotError {
    /// The snapshot version is not supported.
    UnsupportedVersion {
        /// Version found in the snapshot.
        found: u32,
        /// Currently supported version.
        supported: u32,
    },
    /// The tree contains the same [`NodeId`] more than once.
    DuplicateId(String),
    /// The snapshot contains an ID that does not exist in the tree.
    UnknownId(String),
    /// A node rejected its own state.
    InvalidState {
        /// Node identity.
        id: String,
    },
    /// The stored state was captured from a different node kind.
    KindMismatch {
        /// Node identity.
        id: String,
        /// Kind expected by the tree.
        expected: String,
        /// Kind recorded in the snapshot.
        found: String,
    },
}

impl fmt::Display for NodeIdSnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "unsupported ID snapshot version {found}; supported is {supported}"
            ),
            Self::DuplicateId(id) => write!(f, "duplicate node id `{id}`"),
            Self::UnknownId(id) => write!(f, "ID snapshot contains unknown node `{id}`"),
            Self::InvalidState { id } => write!(f, "node `{id}` rejected its own snapshot state"),
            Self::KindMismatch {
                id,
                expected,
                found,
            } => write!(
                f,
                "node `{id}` state was captured from kind `{found}`, but the tree has `{expected}`"
            ),
        }
    }
}

impl core::error::Error for NodeIdSnapshotError {}

/// Errors found while restoring a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestoreError {
    /// The snapshot version is not supported.
    UnsupportedVersion {
        /// Version found in the snapshot.
        found: u32,
        /// Currently supported version.
        supported: u32,
    },
    /// The number of services in the snapshot does not match the current tree.
    ServiceCountMismatch {
        /// Number of services in the snapshot.
        snapshot: usize,
        /// Number of services in the current tree.
        tree: usize,
    },
    /// A node rejected the state (usually meaning the tree structure changed or
    /// the state bytes are corrupt).
    InvalidState {
        /// Node name, or `service[i] name`.
        node: String,
    },
    /// The stored state was captured from a different root or service kind.
    KindMismatch {
        /// Node name, or `service[i] name`.
        node: String,
        /// Kind expected by the tree.
        expected: String,
        /// Kind recorded in the snapshot.
        found: String,
    },
}

impl fmt::Display for RestoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { found, supported } => {
                write!(
                    f,
                    "unsupported snapshot version {found}; supported is {supported}"
                )
            }
            Self::ServiceCountMismatch { snapshot, tree } => write!(
                f,
                "snapshot has {snapshot} services but the tree has {tree}"
            ),
            Self::InvalidState { node } => write!(f, "node `{node}` rejected snapshot state"),
            Self::KindMismatch {
                node,
                expected,
                found,
            } => write!(
                f,
                "node `{node}` state was captured from kind `{found}`, but the tree has `{expected}`"
            ),
        }
    }
}

impl core::error::Error for RestoreError {}

pub(crate) struct RestoredRunning {
    pub(crate) root: bool,
    pub(crate) services: Vec<bool>,
}

pub(crate) fn capture<W>(
    root: &BoxedNode<W>,
    services: &[BoxedNode<W>],
    root_running: bool,
    service_running: &[bool],
) -> TreeSnapshot {
    TreeSnapshot {
        version: SNAPSHOT_VERSION,
        root: root
            .save_state()
            .map(|state| tag_own_state_with_running(root.kind(), &state, Some(root_running))),
        services: services
            .iter()
            .enumerate()
            .map(|(index, service)| {
                service.save_state().map(|state| {
                    tag_own_state_with_running(
                        service.kind(),
                        &state,
                        Some(service_running.get(index).copied().unwrap_or(false)),
                    )
                })
            })
            .collect(),
    }
}

pub(crate) fn apply<W>(
    root: &mut BoxedNode<W>,
    services: &mut [BoxedNode<W>],
    snapshot: &TreeSnapshot,
) -> Result<RestoredRunning, RestoreError> {
    if !is_supported_snapshot_version(snapshot.version) {
        return Err(RestoreError::UnsupportedVersion {
            found: snapshot.version,
            supported: SNAPSHOT_VERSION,
        });
    }
    if snapshot.services.len() != services.len() {
        return Err(RestoreError::ServiceCountMismatch {
            snapshot: snapshot.services.len(),
            tree: services.len(),
        });
    }

    root.reset();
    for service in services.iter_mut() {
        service.reset();
    }

    let mut root_running = false;
    if let Some(state) = &snapshot.root {
        let kind = root.kind();
        let (state, running) = match untag_own_state_with_running(kind, state) {
            Ok(parsed) => parsed,
            Err(StateTagError::KindMismatch(found)) => {
                return Err(RestoreError::KindMismatch {
                    node: String::from(root.name()),
                    expected: String::from(kind.as_str()),
                    found,
                });
            }
            Err(StateTagError::Malformed) => {
                return Err(RestoreError::InvalidState {
                    node: String::from(root.name()),
                });
            }
        };
        root_running = running.unwrap_or(true);
        if !root.load_state(state) {
            return Err(RestoreError::InvalidState {
                node: String::from(root.name()),
            });
        }
    }

    let mut services_running = alloc::vec![false; services.len()];
    for (index, (service, state)) in services.iter_mut().zip(&snapshot.services).enumerate() {
        if let Some(state) = state {
            let kind = service.kind();
            let node = alloc::format!("service[{index}] {}", service.name());
            let (state, running) = match untag_own_state_with_running(kind, state) {
                Ok(parsed) => parsed,
                Err(StateTagError::KindMismatch(found)) => {
                    return Err(RestoreError::KindMismatch {
                        node,
                        expected: String::from(kind.as_str()),
                        found,
                    });
                }
                Err(StateTagError::Malformed) => {
                    return Err(RestoreError::InvalidState { node });
                }
            };
            services_running[index] = running.unwrap_or(true);
            if !service.load_state(state) {
                return Err(RestoreError::InvalidState { node });
            }
        }
    }

    Ok(RestoredRunning {
        root: root_running,
        services: services_running,
    })
}

pub(crate) fn save_children<W>(children: &[BoxedNode<W>]) -> Vec<Option<Vec<u8>>> {
    children.iter().map(|child| child.save_state()).collect()
}

pub(crate) fn load_children<W>(children: &mut [BoxedNode<W>], states: &[Option<Vec<u8>>]) -> bool {
    if children.len() != states.len() {
        return false;
    }

    for (child, state) in children.iter_mut().zip(states) {
        if let Some(state) = state
            && !child.load_state(state)
        {
            return false;
        }
    }

    true
}

/// Magic prefix for kind-tagged own-state values in ID-keyed snapshots.
const STATE_TAG_MAGIC: &[u8; 4] = b"PLS1";
/// Marker used by the extended tag that also stores a running flag.
const STATE_TAG_RUNNING_MARKER: u32 = u32::MAX;

fn push_tagged(kind: Kind, state: &[u8], mut header: Vec<u8>) -> Vec<u8> {
    let name = kind.as_str();
    header.extend_from_slice(&(name.len() as u32).to_le_bytes());
    header.extend_from_slice(name.as_bytes());
    header.extend_from_slice(state);
    header
}

fn tag_own_state(kind: Kind, state: &[u8]) -> Vec<u8> {
    let mut tagged =
        Vec::with_capacity(STATE_TAG_MAGIC.len() + 4 + kind.as_str().len() + state.len());
    tagged.extend_from_slice(STATE_TAG_MAGIC);
    push_tagged(kind, state, tagged)
}

fn tag_own_state_with_running(kind: Kind, state: &[u8], running: Option<bool>) -> Vec<u8> {
    let Some(running) = running else {
        return tag_own_state(kind, state);
    };
    let extra = 4 + 1;
    let mut tagged =
        Vec::with_capacity(STATE_TAG_MAGIC.len() + extra + 4 + kind.as_str().len() + state.len());
    tagged.extend_from_slice(STATE_TAG_MAGIC);
    tagged.extend_from_slice(&STATE_TAG_RUNNING_MARKER.to_le_bytes());
    tagged.push(u8::from(running));
    push_tagged(kind, state, tagged)
}

enum StateTagError {
    KindMismatch(String),
    Malformed,
}

fn untag_own_state_with_running(
    kind: Kind,
    bytes: &[u8],
) -> Result<(&[u8], Option<bool>), StateTagError> {
    if !bytes.starts_with(STATE_TAG_MAGIC) {
        // Legacy snapshot written before kind tags; accept it unchanged.
        return Ok((bytes, None));
    }
    let rest = &bytes[STATE_TAG_MAGIC.len()..];
    if rest.len() < 4 {
        return Err(StateTagError::Malformed);
    }
    let marker = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
    if marker == STATE_TAG_RUNNING_MARKER {
        if rest.len() < 5 {
            return Err(StateTagError::Malformed);
        }
        let running = match rest[4] {
            0 => false,
            1 => true,
            _ => return Err(StateTagError::Malformed),
        };
        return parse_tag_body(kind, &rest[5..]).map(|state| (state, Some(running)));
    }
    parse_tag_body(kind, rest).map(|state| (state, None))
}

fn parse_tag_body(kind: Kind, rest: &[u8]) -> Result<&[u8], StateTagError> {
    if rest.len() < 4 {
        return Err(StateTagError::Malformed);
    }
    let name_len = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
    let rest = &rest[4..];
    if rest.len() < name_len {
        return Err(StateTagError::Malformed);
    }
    let (name, state) = rest.split_at(name_len);
    if name != kind.as_str().as_bytes() {
        return Err(StateTagError::KindMismatch(
            String::from_utf8_lossy(name).into_owned(),
        ));
    }
    Ok(state)
}

pub(crate) fn capture_by_id<W>(
    root: &BoxedNode<W>,
    services: &[BoxedNode<W>],
    root_running: bool,
    service_running: &[bool],
) -> Result<NodeIdSnapshot, NodeIdSnapshotError> {
    let mut nodes = BTreeMap::new();
    let mut seen = BTreeSet::new();

    capture_node_by_id(root.as_ref(), &mut nodes, &mut seen, Some(root_running))?;
    for (index, service) in services.iter().enumerate() {
        capture_node_by_id(
            service.as_ref(),
            &mut nodes,
            &mut seen,
            Some(service_running.get(index).copied().unwrap_or(false)),
        )?;
    }

    Ok(NodeIdSnapshot {
        version: NODE_ID_SNAPSHOT_VERSION,
        nodes,
    })
}

fn capture_node_by_id<W>(
    node: &(dyn Node<W> + Send),
    nodes: &mut BTreeMap<NodeId, Vec<u8>>,
    seen: &mut BTreeSet<NodeId>,
    running: Option<bool>,
) -> Result<(), NodeIdSnapshotError> {
    if let Some(id) = node.id() {
        if !seen.insert(id.clone()) {
            return Err(NodeIdSnapshotError::DuplicateId(String::from(id.as_str())));
        }
        if let Some(state) = node.save_own_state() {
            nodes.insert(
                id.clone(),
                tag_own_state_with_running(node.kind(), &state, running),
            );
        }
    }

    // Dynamic subtrees are created at runtime and have no stable position in
    // the snapshot; the module contract excludes them from ID-keyed snapshots.
    // They also have no `children_mut`, so capturing them could never be
    // restored and would surface as a spurious `UnknownId`.
    if node.kind() == Kind::SubtreeSlot {
        return Ok(());
    }

    for child in node.children() {
        capture_node_by_id(child.as_ref(), nodes, seen, None)?;
    }

    Ok(())
}

pub(crate) fn precheck_by_id<W>(
    root: &BoxedNode<W>,
    services: &[BoxedNode<W>],
    snapshot: &NodeIdSnapshot,
    deny_unknown: bool,
) -> Result<(), NodeIdSnapshotError> {
    if !is_supported_node_id_snapshot_version(snapshot.version) {
        return Err(NodeIdSnapshotError::UnsupportedVersion {
            found: snapshot.version,
            supported: NODE_ID_SNAPSHOT_VERSION,
        });
    }

    let mut seen = BTreeSet::new();
    collect_ids(root.as_ref(), &mut seen)?;
    for service in services {
        collect_ids(service.as_ref(), &mut seen)?;
    }

    if deny_unknown {
        for id in snapshot.nodes.keys() {
            if !seen.contains(id) {
                return Err(NodeIdSnapshotError::UnknownId(String::from(id.as_str())));
            }
        }
    }

    Ok(())
}

fn collect_ids<W>(
    node: &(dyn Node<W> + Send),
    seen: &mut BTreeSet<NodeId>,
) -> Result<(), NodeIdSnapshotError> {
    if let Some(id) = node.id()
        && !seen.insert(id.clone())
    {
        return Err(NodeIdSnapshotError::DuplicateId(String::from(id.as_str())));
    }
    if node.kind() == Kind::SubtreeSlot {
        return Ok(());
    }
    for child in node.children() {
        collect_ids(child.as_ref(), seen)?;
    }
    Ok(())
}

pub(crate) struct RestoredById {
    pub(crate) restored: usize,
    pub(crate) running: RestoredRunning,
}

pub(crate) fn apply_by_id<W>(
    root: &mut BoxedNode<W>,
    services: &mut [BoxedNode<W>],
    snapshot: &NodeIdSnapshot,
) -> Result<RestoredById, NodeIdSnapshotError> {
    apply_by_id_with_policy(root, services, snapshot, true)
}

pub(crate) fn apply_by_id_matching<W>(
    root: &mut BoxedNode<W>,
    services: &mut [BoxedNode<W>],
    snapshot: &NodeIdSnapshot,
) -> Result<RestoredById, NodeIdSnapshotError> {
    apply_by_id_with_policy(root, services, snapshot, false)
}

fn apply_by_id_with_policy<W>(
    root: &mut BoxedNode<W>,
    services: &mut [BoxedNode<W>],
    snapshot: &NodeIdSnapshot,
    deny_unknown: bool,
) -> Result<RestoredById, NodeIdSnapshotError> {
    if !is_supported_node_id_snapshot_version(snapshot.version) {
        return Err(NodeIdSnapshotError::UnsupportedVersion {
            found: snapshot.version,
            supported: NODE_ID_SNAPSHOT_VERSION,
        });
    }

    root.reset();
    for service in services.iter_mut() {
        service.reset();
    }

    let mut seen = BTreeSet::new();
    let mut restored = 0;
    let root_running =
        restore_node_by_id(root.as_mut(), snapshot, &mut seen, &mut restored)?.unwrap_or(false);
    let mut services_running = Vec::with_capacity(services.len());
    for service in services.iter_mut() {
        let running = restore_node_by_id(service.as_mut(), snapshot, &mut seen, &mut restored)?
            .unwrap_or(false);
        services_running.push(running);
    }

    if deny_unknown {
        for id in snapshot.nodes.keys() {
            if !seen.contains(id) {
                return Err(NodeIdSnapshotError::UnknownId(String::from(id.as_str())));
            }
        }
    }

    Ok(RestoredById {
        restored,
        running: RestoredRunning {
            root: root_running,
            services: services_running,
        },
    })
}

fn restore_node_by_id<W>(
    node: &mut (dyn Node<W> + Send),
    snapshot: &NodeIdSnapshot,
    seen: &mut BTreeSet<NodeId>,
    restored: &mut usize,
) -> Result<Option<bool>, NodeIdSnapshotError> {
    let mut own_running = None;
    if let Some(id) = node.id().cloned() {
        if !seen.insert(id.clone()) {
            return Err(NodeIdSnapshotError::DuplicateId(String::from(id.as_str())));
        }
        if let Some(state) = snapshot.nodes.get(&id) {
            let kind = node.kind();
            let (state, running) = match untag_own_state_with_running(kind, state) {
                Ok(parsed) => parsed,
                Err(StateTagError::KindMismatch(found)) => {
                    return Err(NodeIdSnapshotError::KindMismatch {
                        id: String::from(id.as_str()),
                        expected: String::from(kind.as_str()),
                        found,
                    });
                }
                Err(StateTagError::Malformed) => {
                    return Err(NodeIdSnapshotError::InvalidState {
                        id: String::from(id.as_str()),
                    });
                }
            };
            if !node.load_own_state(state) {
                return Err(NodeIdSnapshotError::InvalidState {
                    id: String::from(id.as_str()),
                });
            }
            *restored += 1;
            own_running = Some(running.unwrap_or(true));
        }
    }

    for child in node.children_mut() {
        restore_node_by_id(child.as_mut(), snapshot, seen, restored)?;
    }

    Ok(own_running)
}

/// Compact binary encoding/decoding of node state.
///
/// Custom nodes can use this module to implement
/// [`crate::Node::save_own_state`], [`crate::Node::load_own_state`],
/// [`crate::Node::save_state`], and [`crate::Node::load_state`] without
/// pulling in a serialization dependency. Implement `Codec` for a custom state
/// type and call `encode` / `decode`. Built-in codecs cover primitive integers,
/// `bool`, `usize`, `String`, [`Duration`](core::time::Duration), `Option`,
/// `Vec`, and tuples up to five elements.
pub mod state {
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::time::Duration;

    /// Per-`Vec` length limit, preventing corrupt or malicious bytes from
    /// triggering huge allocations.
    const MAX_ITEMS: usize = 1 << 20;

    /// Encodes `value` into a new byte buffer.
    #[must_use]
    pub fn encode<T: Codec>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out);
        out
    }

    /// Decodes a complete value from `bytes`; trailing bytes are rejected.
    #[must_use]
    pub fn decode<T: Codec>(bytes: &[u8]) -> Option<T> {
        let mut reader = Reader { bytes, pos: 0 };
        let value = T::decode(&mut reader)?;
        if reader.pos == bytes.len() {
            Some(value)
        } else {
            None
        }
    }

    /// Binary encoding for one node-state value.
    pub trait Codec: Sized {
        /// Appends the wire representation of `self` to `out`.
        fn encode(&self, out: &mut Vec<u8>);

        /// Reads a value from `reader`, returning `None` on invalid input.
        fn decode(reader: &mut Reader<'_>) -> Option<Self>;
    }

    /// A bounds-checked cursor over encoded state bytes.
    pub struct Reader<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> Reader<'a> {
        /// Reads the next `len` bytes.
        pub fn take(&mut self, len: usize) -> Option<&'a [u8]> {
            let end = self.pos.checked_add(len)?;
            let bytes = self.bytes.get(self.pos..end)?;
            self.pos = end;
            Some(bytes)
        }

        /// Bytes left to decode.
        #[must_use]
        pub fn remaining(&self) -> usize {
            self.bytes.len().saturating_sub(self.pos)
        }

        /// Reads one byte.
        pub fn u8(&mut self) -> Option<u8> {
            Some(*self.take(1)?.first()?)
        }

        /// Reads a little-endian `u32`.
        pub fn u32(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }

        /// Reads a little-endian `u64`.
        pub fn u64(&mut self) -> Option<u64> {
            Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
        }
    }

    impl Codec for u8 {
        fn encode(&self, out: &mut Vec<u8>) {
            out.push(*self);
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            reader.u8()
        }
    }

    impl Codec for u16 {
        fn encode(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&self.to_le_bytes());
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            let bytes: [u8; 2] = reader.take(2)?.try_into().ok()?;
            Some(u16::from_le_bytes(bytes))
        }
    }

    impl Codec for u32 {
        fn encode(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&self.to_le_bytes());
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            reader.u32()
        }
    }

    impl Codec for String {
        fn encode(&self, out: &mut Vec<u8>) {
            (self.len() as u64).encode(out);
            out.extend_from_slice(self.as_bytes());
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            let len = usize::try_from(reader.u64()?).ok()?;
            if len > MAX_ITEMS || len > reader.remaining() {
                return None;
            }
            let bytes = reader.take(len)?;
            core::str::from_utf8(bytes).ok().map(String::from)
        }
    }

    impl Codec for u64 {
        fn encode(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&self.to_le_bytes());
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            reader.u64()
        }
    }

    impl Codec for usize {
        fn encode(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&(*self as u64).to_le_bytes());
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            usize::try_from(reader.u64()?).ok()
        }
    }

    impl Codec for bool {
        fn encode(&self, out: &mut Vec<u8>) {
            out.push(u8::from(*self));
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            match reader.u8()? {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            }
        }
    }

    impl Codec for Duration {
        fn encode(&self, out: &mut Vec<u8>) {
            self.as_secs().encode(out);
            self.subsec_nanos().encode(out);
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            let secs = u64::decode(reader)?;
            let nanos = u32::decode(reader)?;
            if nanos >= 1_000_000_000 {
                return None;
            }
            Duration::from_secs(secs).checked_add(Duration::from_nanos(u64::from(nanos)))
        }
    }

    impl<T: Codec> Codec for Option<T> {
        fn encode(&self, out: &mut Vec<u8>) {
            match self {
                Some(value) => {
                    out.push(1);
                    value.encode(out);
                }
                None => out.push(0),
            }
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            match reader.u8()? {
                0 => Some(None),
                1 => Some(Some(T::decode(reader)?)),
                _ => None,
            }
        }
    }

    impl<T: Codec> Codec for Vec<T> {
        fn encode(&self, out: &mut Vec<u8>) {
            (self.len() as u64).encode(out);
            for value in self {
                value.encode(out);
            }
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            let len = usize::try_from(reader.u64()?).ok()?;
            if len > MAX_ITEMS {
                return None;
            }
            // Every encoded element occupies at least one byte, so the
            // remaining input is a hard upper bound on the element count. Do
            // not let a tiny malicious input trigger a large up-front
            // allocation before decoding fails.
            let mut values = Vec::with_capacity(len.min(reader.remaining()));
            for _ in 0..len {
                values.push(T::decode(reader)?);
            }
            Some(values)
        }
    }

    impl<A: Codec, B: Codec> Codec for (A, B) {
        fn encode(&self, out: &mut Vec<u8>) {
            self.0.encode(out);
            self.1.encode(out);
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            Some((A::decode(reader)?, B::decode(reader)?))
        }
    }

    impl<A: Codec, B: Codec, C: Codec> Codec for (A, B, C) {
        fn encode(&self, out: &mut Vec<u8>) {
            self.0.encode(out);
            self.1.encode(out);
            self.2.encode(out);
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            Some((A::decode(reader)?, B::decode(reader)?, C::decode(reader)?))
        }
    }

    impl<A: Codec, B: Codec, C: Codec, D: Codec> Codec for (A, B, C, D) {
        fn encode(&self, out: &mut Vec<u8>) {
            self.0.encode(out);
            self.1.encode(out);
            self.2.encode(out);
            self.3.encode(out);
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            Some((
                A::decode(reader)?,
                B::decode(reader)?,
                C::decode(reader)?,
                D::decode(reader)?,
            ))
        }
    }

    impl<A: Codec, B: Codec, C: Codec, D: Codec, E: Codec> Codec for (A, B, C, D, E) {
        fn encode(&self, out: &mut Vec<u8>) {
            self.0.encode(out);
            self.1.encode(out);
            self.2.encode(out);
            self.3.encode(out);
            self.4.encode(out);
        }

        fn decode(reader: &mut Reader<'_>) -> Option<Self> {
            Some((
                A::decode(reader)?,
                B::decode(reader)?,
                C::decode(reader)?,
                D::decode(reader)?,
                E::decode(reader)?,
            ))
        }
    }

    #[cfg(test)]
    mod vector_tests {
        use super::{Reader, decode, encode};

        #[test]
        fn vector_roundtrip_is_unchanged() {
            let value = vec![1_u8, 2, 3];
            let bytes = encode(&value);
            assert_eq!(decode::<Vec<u8>>(&bytes), Some(value));
        }

        #[test]
        fn declared_length_beyond_the_input_is_rejected() {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&(1_u64 << 20).to_le_bytes());
            assert!(decode::<Vec<u8>>(&bytes).is_none());
        }

        #[test]
        fn reader_reports_remaining_bytes() {
            let bytes = [1_u8, 2, 3];
            let mut reader = Reader {
                bytes: &bytes,
                pos: 0,
            };
            assert_eq!(reader.remaining(), 3);
            assert_eq!(reader.take(1), Some(&bytes[..1]));
            assert_eq!(reader.remaining(), 2);
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "snapshot-serde")]
    #[test]
    fn signed_snapshot_roundtrips_and_rejects_tampering() {
        struct Fnv;

        impl SnapshotSigner for Fnv {
            fn sign(&self, bytes: &[u8]) -> Vec<u8> {
                let mut hash = 0xcbf2_9ce4_8422_2325_u64;
                for byte in bytes {
                    hash ^= u64::from(*byte);
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                }
                hash.to_le_bytes().to_vec()
            }

            fn verify(&self, bytes: &[u8], signature: &[u8]) -> bool {
                self.sign(bytes) == signature
            }
        }

        let snapshot = TreeSnapshot {
            version: SNAPSHOT_VERSION,
            root: Some(vec![1, 2, 3]),
            services: vec![None],
        };
        let json = snapshot.to_signed_json(&Fnv).expect("signed snapshot");
        assert_eq!(
            TreeSnapshot::from_signed_json(&json, &Fnv).expect("verified snapshot"),
            snapshot
        );

        let mut wrapper: SignedSnapshot = serde_json::from_str(&json).expect("wrapper");
        wrapper.payload = wrapper.payload.replace("[1,2,3]", "[9,9,9]");
        let tampered = serde_json::to_string(&wrapper).expect("tampered snapshot");
        assert!(matches!(
            TreeSnapshot::from_signed_json(&tampered, &Fnv),
            Err(SignedSnapshotError::Verification)
        ));
    }

    use std::num::NonZeroUsize;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use crate::builder::BehaviorTreeBuilder;
    use crate::leaf::{Action, Wait};
    use crate::status::Status;
    use crate::time::Time;

    use super::*;

    #[test]
    fn restores_sequence_progress() {
        fn build(first_calls: Arc<AtomicU32>) -> crate::BehaviorTree<()> {
            BehaviorTreeBuilder::<()>::new("snap")
                .sequence(|b| {
                    b.action("first", move |_| {
                        first_calls.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    })
                    .action("second", |_| Status::Running)
                })
                .build()
                .expect("tree")
        }

        let first_calls = Arc::new(AtomicU32::new(0));
        let mut original = build(Arc::clone(&first_calls));

        let mut world = ();
        assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(first_calls.load(Ordering::Relaxed), 1);

        let snapshot = original.snapshot();
        let mut restored = build(Arc::clone(&first_calls));
        restored.restore(&snapshot).expect("restore");

        let mut world = ();
        assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(first_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn restores_wait_start() {
        let mut original =
            crate::BehaviorTree::new(Box::new(Wait::<()>::new(Duration::from_millis(100))));

        let mut world = ();
        assert_eq!(
            original.tick(&mut world, Time::from_millis(0, 0)),
            Status::Running
        );
        let snapshot = original.snapshot();

        let mut restored =
            crate::BehaviorTree::new(Box::new(Wait::<()>::new(Duration::from_millis(100))));
        restored.restore(&snapshot).expect("restore");

        let mut world = ();
        assert_eq!(
            restored.tick(&mut world, Time::from_millis(100, 100)),
            Status::Success
        );
    }

    #[test]
    fn restore_by_id_rejects_state_from_a_different_kind() {
        let source = BehaviorTreeBuilder::<()>::new("source")
            .limiter(NonZeroUsize::new(2).expect("non-zero"), |b| {
                b.action("work", |_| Status::Success)
            })
            .id("step")
            .build()
            .expect("source");
        let snapshot = source.snapshot_by_id().expect("snapshot");
        assert!(
            snapshot
                .nodes
                .get(&crate::NodeId::new("step"))
                .is_some_and(|state| state.starts_with(b"PLS1")),
            "captured state must carry a kind tag"
        );

        let mut target = BehaviorTreeBuilder::<()>::new("target")
            .action("work", |_| Status::Success)
            .id("step")
            .build()
            .expect("target");
        let error = target.restore_by_id(&snapshot).expect_err("kind mismatch");
        assert!(
            matches!(error, NodeIdSnapshotError::KindMismatch { .. }),
            "{error}"
        );
    }

    #[test]
    fn id_snapshot_restores_reordered_wait_state() {
        let mut original = BehaviorTreeBuilder::<()>::new("original")
            .selector(|b| {
                b.wait(Duration::from_millis(100))
                    .id("a")
                    .wait(Duration::from_millis(50))
                    .id("b")
            })
            .build()
            .expect("tree");
        let mut world = ();
        assert_eq!(
            original.tick(&mut world, Time::from_millis(0, 0)),
            Status::Running
        );

        let snapshot = original.snapshot_by_id().expect("snapshot");
        assert_eq!(snapshot.nodes.len(), 2);
        assert!(snapshot.nodes.contains_key(&crate::NodeId::new("a")));
        assert!(snapshot.nodes.contains_key(&crate::NodeId::new("b")));

        let mut reordered = BehaviorTreeBuilder::<()>::new("reordered")
            .selector(|b| {
                b.wait(Duration::from_millis(50))
                    .id("b")
                    .wait(Duration::from_millis(100))
                    .id("a")
            })
            .build()
            .expect("tree");
        reordered.restore_by_id(&snapshot).expect("restore");

        // b must start at 50 ms; if a's state had been applied structurally,
        // b would have started at 0 ms and already succeeded.
        let mut world = ();
        assert_eq!(
            reordered.tick(&mut world, Time::from_millis(50, 50)),
            Status::Running
        );
    }

    #[test]
    fn id_snapshot_restores_sequence_progress() {
        fn build(calls: Arc<AtomicU32>) -> crate::BehaviorTree<()> {
            BehaviorTreeBuilder::<()>::new("sequence")
                .sequence(|b| {
                    b.action("first", move |_| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    })
                    .id("first")
                    .action("second", |_| Status::Running)
                    .id("second")
                })
                .id("sequence")
                .build()
                .expect("tree")
        }

        let calls = Arc::new(AtomicU32::new(0));
        let mut original = build(Arc::clone(&calls));
        let mut world = ();
        assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let snapshot = original.snapshot_by_id().expect("snapshot");
        let mut restored = build(Arc::clone(&calls));
        restored.restore_by_id(&snapshot).expect("restore");
        assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn id_snapshot_rejects_unknown_duplicate_and_invalid_state() {
        let mut original = BehaviorTreeBuilder::<()>::new("original")
            .wait(Duration::from_millis(10))
            .id("a")
            .build()
            .expect("tree");
        let snapshot = original.snapshot_by_id().expect("snapshot");

        let mut target = BehaviorTreeBuilder::<()>::new("target")
            .wait(Duration::from_millis(10))
            .id("b")
            .build()
            .expect("tree");
        assert!(matches!(
            target.restore_by_id(&snapshot),
            Err(NodeIdSnapshotError::UnknownId(id)) if id == "a"
        ));

        let duplicate = crate::BehaviorTree::new(Box::new(crate::composite::Selector::new(vec![
            Box::new(crate::node::IdentifiedNode::new(
                "same",
                Box::new(Wait::<()>::new(Duration::from_millis(1))),
            )),
            Box::new(crate::node::IdentifiedNode::new(
                "same",
                Box::new(Wait::<()>::new(Duration::from_millis(1))),
            )),
        ])));
        assert!(matches!(
            duplicate.snapshot_by_id(),
            Err(NodeIdSnapshotError::DuplicateId(id)) if id == "same"
        ));

        let mut corrupt = snapshot.clone();
        corrupt.nodes.insert(crate::NodeId::new("a"), vec![0xff]);
        assert!(matches!(
            original.restore_by_id(&corrupt),
            Err(NodeIdSnapshotError::InvalidState { id }) if id == "a"
        ));
    }

    #[test]
    fn id_snapshot_matching_ignores_unknown_ids() {
        let mut original = BehaviorTreeBuilder::<()>::new("original")
            .wait(Duration::from_millis(100))
            .id("a")
            .build()
            .expect("tree");
        let mut world = ();
        assert_eq!(
            original.tick(&mut world, Time::from_millis(20, 20)),
            Status::Running
        );
        let snapshot = original.snapshot_by_id().expect("snapshot");

        let mut renamed = BehaviorTreeBuilder::<()>::new("renamed")
            .wait(Duration::from_millis(100))
            .id("b")
            .build()
            .expect("tree");
        assert!(matches!(
            renamed.restore_by_id(&snapshot),
            Err(NodeIdSnapshotError::UnknownId(id)) if id == "a"
        ));
        assert_eq!(
            renamed.restore_by_id_matching(&snapshot).expect("matching"),
            0
        );

        let mut matching = BehaviorTreeBuilder::<()>::new("matching")
            .wait(Duration::from_millis(100))
            .id("a")
            .build()
            .expect("tree");
        assert_eq!(
            matching
                .restore_by_id_matching(&snapshot)
                .expect("matching"),
            1
        );
        assert_eq!(
            matching.tick(&mut world, Time::from_millis(100, 80)),
            Status::Running
        );
        assert_eq!(
            matching.tick(&mut world, Time::from_millis(120, 20)),
            Status::Success
        );
    }

    #[test]
    fn id_snapshot_restores_decorator_state() {
        fn build() -> crate::BehaviorTree<()> {
            BehaviorTreeBuilder::<()>::new("cooldown")
                .cooldown(Duration::from_millis(100), |b| {
                    b.action("hit", |_| Status::Success)
                })
                .id("cooldown")
                .build()
                .expect("tree")
        }

        let mut original = build();
        let mut world = ();
        assert_eq!(
            original.tick(&mut world, Time::from_millis(0, 0)),
            Status::Success
        );
        let snapshot = original.snapshot_by_id().expect("snapshot");

        let mut restored = build();
        restored.restore_by_id(&snapshot).expect("restore");
        assert_eq!(
            restored.tick(&mut world, Time::from_millis(50, 50)),
            Status::Failure
        );
        assert_eq!(
            restored.tick(&mut world, Time::from_millis(150, 100)),
            Status::Success
        );
    }

    #[test]
    fn restores_limiter_quota() {
        fn build() -> crate::BehaviorTree<()> {
            BehaviorTreeBuilder::<()>::new("limit")
                .limiter(NonZeroUsize::new(1).expect("non-zero"), |b| {
                    b.action("one", |_| Status::Success)
                })
                .build()
                .expect("tree")
        }

        let mut original = build();
        let mut world = ();
        assert_eq!(original.tick(&mut world, Time::ZERO), Status::Success);
        let snapshot = original.snapshot();

        let mut restored = build();
        restored.restore(&snapshot).expect("restore");
        assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Failure);
    }

    #[test]
    fn restores_cooldown_timestamp() {
        fn build() -> crate::BehaviorTree<()> {
            BehaviorTreeBuilder::<()>::new("cooldown")
                .cooldown(Duration::from_millis(100), |b| {
                    b.action("hit", |_| Status::Success)
                })
                .build()
                .expect("tree")
        }

        let mut original = build();
        let mut world = ();
        assert_eq!(
            original.tick(&mut world, Time::from_millis(0, 0)),
            Status::Success
        );
        let snapshot = original.snapshot();

        let mut restored = build();
        restored.restore(&snapshot).expect("restore");

        assert_eq!(
            restored.tick(&mut world, Time::from_millis(50, 50)),
            Status::Failure
        );
        assert_eq!(
            restored.tick(&mut world, Time::from_millis(150, 100)),
            Status::Success
        );
    }

    #[test]
    fn rejects_unsupported_version_and_service_mismatch() {
        let mut tree = BehaviorTreeBuilder::<()>::new("version")
            .action("ok", |_| Status::Success)
            .build()
            .expect("tree");

        let mut bad = tree.snapshot();
        bad.version = 999;
        assert!(matches!(
            tree.restore(&bad),
            Err(RestoreError::UnsupportedVersion { .. })
        ));

        let snapshot = tree.snapshot();
        tree.add_service(Box::new(Action::<()>::new("service", |_| Status::Running)));
        assert!(matches!(
            tree.restore(&snapshot),
            Err(RestoreError::ServiceCountMismatch { .. })
        ));
    }

    #[test]
    fn rejects_different_tree_shape() {
        let mut left = BehaviorTreeBuilder::<()>::new("left")
            .sequence(|b| {
                b.action("a", |_| Status::Success)
                    .action("b", |_| Status::Running)
            })
            .build()
            .expect("left");

        let mut world = ();
        assert_eq!(left.tick(&mut world, Time::ZERO), Status::Running);
        let snapshot = left.snapshot();

        let mut right = BehaviorTreeBuilder::<()>::new("right")
            .sequence(|b| b.action("only", |_| Status::Success))
            .build()
            .expect("right");

        assert!(matches!(
            right.restore(&snapshot),
            Err(RestoreError::InvalidState { .. })
        ));
    }

    #[test]
    fn tree_snapshot_rejects_a_different_root_kind() {
        let source = BehaviorTreeBuilder::<()>::new("source")
            .sequence(|b| b.action("work", |_| Status::Success))
            .build()
            .expect("source");
        let snapshot = source.snapshot();
        assert!(
            snapshot
                .root
                .as_ref()
                .is_some_and(|state| state.starts_with(b"PLS1")),
            "tree snapshot root must carry a kind tag"
        );

        let mut target = BehaviorTreeBuilder::<()>::new("target")
            .selector(|b| b.action("work", |_| Status::Success))
            .build()
            .expect("target");
        let error = target.restore(&snapshot).expect_err("root kind mismatch");
        assert!(
            matches!(error, RestoreError::KindMismatch { .. }),
            "{error}"
        );
    }

    #[cfg(feature = "snapshot-serde")]
    #[test]
    fn tree_snapshot_json_roundtrip() {
        let mut tree = BehaviorTreeBuilder::<()>::new("snap")
            .wait(Duration::from_secs(1))
            .build()
            .expect("tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);

        let snapshot = tree.snapshot();
        let json = snapshot.to_json();
        assert!(json.contains("\"version\""));
        assert!(json.contains("\"root\""));

        let parsed = TreeSnapshot::from_json(&json).expect("parse snapshot");
        assert_eq!(parsed, snapshot);
    }

    #[cfg(feature = "snapshot-serde")]
    #[test]
    fn node_id_snapshot_json_roundtrip() {
        let mut tree = BehaviorTreeBuilder::<()>::new("ids")
            .wait(Duration::from_secs(1))
            .id("waiter")
            .build()
            .expect("tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);

        let snapshot = tree.snapshot_by_id().expect("snapshot by id");
        assert_eq!(snapshot.nodes.len(), 1);
        let json = snapshot.to_json();
        assert!(json.contains("\"waiter\""));

        let parsed = NodeIdSnapshot::from_json(&json).expect("parse snapshot");
        assert_eq!(parsed, snapshot);
    }

    type MixedState = (u64, Vec<u8>, Option<usize>, bool);

    fn mixed_state() -> MixedState {
        (42, alloc::vec![1, 2, 3], Some(7), true)
    }

    #[test]
    fn state_decoder_rejects_truncated_and_trailing_bytes() {
        let bytes = state::encode(&mixed_state());
        assert_eq!(state::decode::<MixedState>(&bytes), Some(mixed_state()));

        for end in 0..bytes.len() {
            assert!(
                state::decode::<MixedState>(&bytes[..end]).is_none(),
                "a truncated state of {end} bytes must be rejected"
            );
        }

        let mut trailing = bytes;
        trailing.push(0);
        assert!(state::decode::<MixedState>(&trailing).is_none());
    }

    #[test]
    fn state_decoder_rejects_oversized_lengths_and_invalid_tags() {
        let oversized = ((1_u64 << 20) + 1).to_le_bytes();
        assert!(state::decode::<Vec<u8>>(&oversized).is_none());
        assert!(state::decode::<bool>(&[2]).is_none());
        assert!(state::decode::<Option<u8>>(&[2]).is_none());

        let mut invalid_duration = 0_u64.to_le_bytes().to_vec();
        invalid_duration.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(state::decode::<Duration>(&invalid_duration).is_none());
    }

    #[test]
    fn state_decoder_never_panics_on_random_bytes() {
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        for _ in 0..1_024 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let len = ((seed >> 32) as usize) % 33;
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    seed as u8
                })
                .collect();

            let _ = state::decode::<MixedState>(&bytes);
            let _ = state::decode::<Vec<Option<Vec<u8>>>>(&bytes);
            let _ = state::decode::<Duration>(&bytes);
        }
    }
}
