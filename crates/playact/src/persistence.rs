//! Serializable blackboard snapshots.
//!
//! The blackboard deliberately erases value types at runtime. Persistence is
//! therefore opt-in: the application registers the typed [`Key`] values it wants
//! to save. Unknown keys and malformed values are rejected instead of being
//! silently ignored. Node state is persisted separately through
//! [`crate::BehaviorTree::snapshot`].

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use std::collections::BTreeMap;
use std::error::Error;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blackboard::{Blackboard, Key};
use crate::snapshot::{RestoreError, TreeSnapshot};
use crate::time::Time;
use crate::tree::BehaviorTree;

/// Current blackboard snapshot format version.
pub const BLACKBOARD_SNAPSHOT_VERSION: u32 = 2;

const LEGACY_BLACKBOARD_SNAPSHOT_VERSION: u32 = 1;

/// Largest restored revision/version value accepted. Leaving headroom ensures
/// ordinary mutations can always increment the revision without overflow.
const MAX_RESTORED_VERSION: u64 = u64::MAX / 2;

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Serialize, Deserialize)]
struct Payload {
    version: u32,
    values: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    versions: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    revision: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    clear_revision: u64,
}

trait KeyCodec: Send + Sync {
    fn encode(&self, board: &Blackboard) -> Result<Option<(Value, u64)>, BlackboardCodecError>;
    fn validate(&self, value: &Value) -> Result<(), BlackboardCodecError>;
    fn decode(&self, board: &mut Blackboard, value: &Value) -> Result<(), BlackboardCodecError>;
    fn set_version(&self, board: &mut Blackboard, version: u64);
}

struct TypedKeyCodec<T: Send + Sync + 'static> {
    key: Key<T>,
}

impl<T> KeyCodec for TypedKeyCodec<T>
where
    T: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    fn encode(&self, board: &Blackboard) -> Result<Option<(Value, u64)>, BlackboardCodecError> {
        let Some(value) = board.get(&self.key) else {
            return Ok(None);
        };
        let version = board.key_version(&self.key);

        serde_json::to_value(value)
            .map(|value| Some((value, version)))
            .map_err(|source| BlackboardCodecError::Encode {
                key: String::from(self.key.name()),
                source,
            })
    }

    fn validate(&self, value: &Value) -> Result<(), BlackboardCodecError> {
        serde_json::from_value::<T>(value.clone())
            .map(|_| ())
            .map_err(|source| BlackboardCodecError::Decode {
                key: String::from(self.key.name()),
                source,
            })
    }

    fn decode(&self, board: &mut Blackboard, value: &Value) -> Result<(), BlackboardCodecError> {
        let decoded = serde_json::from_value::<T>(value.clone()).map_err(|source| {
            BlackboardCodecError::Decode {
                key: String::from(self.key.name()),
                source,
            }
        })?;
        if let Some(current) = board.get(&self.key)
            && serde_json::to_value(current).is_ok_and(|current| current == *value)
        {
            return Ok(());
        }
        board.set(&self.key, decoded);
        Ok(())
    }

    fn set_version(&self, board: &mut Blackboard, version: u64) {
        board.restore_key_version(&self.key, version);
    }
}

/// Registry of typed blackboard keys used for persistence.
///
/// Register every key that should be saved or restored. The codec is reusable
/// and can encode/decode multiple blackboards; it never borrows a tree.
#[derive(Default)]
pub struct BlackboardCodec {
    keys: BTreeMap<&'static str, Box<dyn KeyCodec>>,
}

impl BlackboardCodec {
    /// Creates an empty codec.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a typed blackboard key.
    ///
    /// Returns an error when the same key name is registered twice.
    pub fn register<T>(&mut self, key: &Key<T>) -> Result<&mut Self, BlackboardCodecError>
    where
        T: Serialize + DeserializeOwned + Send + Sync + 'static,
    {
        if self.keys.contains_key(key.name()) {
            return Err(BlackboardCodecError::DuplicateKey(String::from(key.name())));
        }

        self.keys
            .insert(key.name(), Box::new(TypedKeyCodec { key: *key }));
        Ok(self)
    }

    /// Number of registered keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether no keys are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Whether a key name is registered.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.keys.contains_key(name)
    }

    /// Serializes all registered values currently present on the blackboard.
    ///
    /// Missing keys are omitted from the output. Deserializing the result into a
    /// blackboard leaves those key slots untouched.
    pub fn encode(&self, board: &Blackboard) -> Result<Vec<u8>, BlackboardCodecError> {
        let mut values = BTreeMap::new();
        let mut versions = BTreeMap::new();
        for (name, codec) in &self.keys {
            if let Some((value, version)) = codec.encode(board)? {
                let name = String::from(*name);
                values.insert(name.clone(), value);
                versions.insert(name, version);
            }
        }

        let payload = Payload {
            version: BLACKBOARD_SNAPSHOT_VERSION,
            values,
            versions,
            revision: board.revision(),
            clear_revision: board.clear_revision(),
        };
        serde_json::to_vec(&payload).map_err(BlackboardCodecError::Serialize)
    }

    /// Restores values from [`BlackboardCodec::encode`].
    ///
    /// Unknown keys, unsupported versions, or wrong value types return an error.
    /// Every value is validated before the first key is written, so a failed
    /// decode leaves the blackboard unchanged.
    pub fn decode(&self, board: &mut Blackboard, bytes: &[u8]) -> Result<(), BlackboardCodecError> {
        let payload: Payload =
            serde_json::from_slice(bytes).map_err(BlackboardCodecError::Deserialize)?;

        if payload.version != LEGACY_BLACKBOARD_SNAPSHOT_VERSION
            && payload.version != BLACKBOARD_SNAPSHOT_VERSION
        {
            return Err(BlackboardCodecError::UnsupportedVersion {
                found: payload.version,
                supported: BLACKBOARD_SNAPSHOT_VERSION,
            });
        }

        for (name, value) in &payload.values {
            let Some(codec) = self.keys.get(name.as_str()) else {
                return Err(BlackboardCodecError::UnknownKey(name.clone()));
            };
            codec.validate(value)?;
        }
        for name in payload.versions.keys() {
            if !self.keys.contains_key(name.as_str()) {
                return Err(BlackboardCodecError::UnknownKey(name.clone()));
            }
        }
        if payload.revision > MAX_RESTORED_VERSION {
            return Err(BlackboardCodecError::VersionOutOfRange {
                field: "revision",
                value: payload.revision,
            });
        }
        if payload.clear_revision > MAX_RESTORED_VERSION {
            return Err(BlackboardCodecError::VersionOutOfRange {
                field: "clear_revision",
                value: payload.clear_revision,
            });
        }
        for version in payload.versions.values() {
            if *version > MAX_RESTORED_VERSION {
                return Err(BlackboardCodecError::VersionOutOfRange {
                    field: "version",
                    value: *version,
                });
            }
        }

        for (name, value) in &payload.values {
            let Some(codec) = self.keys.get(name.as_str()) else {
                return Err(BlackboardCodecError::UnknownKey(name.clone()));
            };
            codec.decode(board, value)?;
        }
        for (name, version) in &payload.versions {
            if payload.values.contains_key(name)
                && let Some(codec) = self.keys.get(name.as_str())
            {
                codec.set_version(board, *version);
            }
        }
        if payload.version >= BLACKBOARD_SNAPSHOT_VERSION {
            board.restore_versioning(payload.revision, payload.clear_revision);
        }

        Ok(())
    }
}

impl fmt::Debug for BlackboardCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlackboardCodec")
            .field("keys", &self.keys.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// A combined checkpoint of tree node state and the tree's blackboard.
///
/// Saves both layers through the tree's [`TreeSnapshot`] and a
/// [`BlackboardCodec`]. Convertible to/from JSON when the `snapshot-serde`
/// feature is also enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "snapshot-serde",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct Checkpoint {
    /// Snapshot of node state (root and services).
    pub tree: TreeSnapshot,
    /// Encoded registered blackboard values.
    pub blackboard: Vec<u8>,
}

/// Errors produced while restoring a [`Checkpoint`].
#[derive(Debug)]
#[non_exhaustive]
pub enum CheckpointError {
    /// Tree node state could not be restored.
    Restore(RestoreError),
    /// Blackboard values could not be encoded or decoded.
    Blackboard(BlackboardCodecError),
}

impl fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Restore(error) => write!(f, "checkpoint tree restore failed: {error}"),
            Self::Blackboard(error) => write!(f, "checkpoint blackboard failed: {error}"),
        }
    }
}

impl Error for CheckpointError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Restore(error) => Some(error),
            Self::Blackboard(error) => Some(error),
        }
    }
}

impl<W> BehaviorTree<W> {
    /// Captures the whole tree state: node state and registered blackboard
    /// values from the tree's own blackboard.
    pub fn save_checkpoint(
        &self,
        codec: &BlackboardCodec,
    ) -> Result<Checkpoint, BlackboardCodecError> {
        Ok(Checkpoint {
            tree: self.snapshot(),
            blackboard: codec.encode(self.blackboard())?,
        })
    }

    /// Restores a checkpoint atomically where possible.
    ///
    /// The blackboard payload is validated against a scratch blackboard before
    /// the tree snapshot is applied, so malformed payloads leave the tree and
    /// board untouched. On success both node state and blackboard values are
    /// restored.
    pub fn restore_checkpoint(
        &mut self,
        codec: &BlackboardCodec,
        checkpoint: &Checkpoint,
    ) -> Result<(), CheckpointError> {
        self.restore_checkpoint_inner(codec, checkpoint, None)
    }

    /// Like [`BehaviorTree::restore_checkpoint`], but clamps absolute node
    /// timestamps to `now` after restoring (see
    /// [`BehaviorTree::restore_at`]).
    pub fn restore_checkpoint_at(
        &mut self,
        codec: &BlackboardCodec,
        checkpoint: &Checkpoint,
        now: Time,
    ) -> Result<(), CheckpointError> {
        self.restore_checkpoint_inner(codec, checkpoint, Some(now))
    }

    fn restore_checkpoint_inner(
        &mut self,
        codec: &BlackboardCodec,
        checkpoint: &Checkpoint,
        now: Option<Time>,
    ) -> Result<(), CheckpointError> {
        let mut scratch = Blackboard::new();
        codec
            .decode(&mut scratch, &checkpoint.blackboard)
            .map_err(CheckpointError::Blackboard)?;
        let restored = match now {
            Some(now) => self.restore_at(&checkpoint.tree, now),
            None => self.restore(&checkpoint.tree),
        };
        restored.map_err(CheckpointError::Restore)?;
        codec
            .decode(self.blackboard_mut(), &checkpoint.blackboard)
            .map_err(CheckpointError::Blackboard)
    }
}

/// Errors produced while encoding or decoding a blackboard snapshot.
#[derive(Debug)]
#[non_exhaustive]
pub enum BlackboardCodecError {
    /// The same key name was registered more than once.
    DuplicateKey(String),
    /// The payload contains a key that is not registered.
    UnknownKey(String),
    /// The payload version is not supported.
    UnsupportedVersion {
        /// Version found in the payload.
        found: u32,
        /// Version supported by this build.
        supported: u32,
    },
    /// A restored revision or key version is too large to increment safely.
    VersionOutOfRange {
        /// Metadata field name (`revision`, `clear_revision`, or `version`).
        field: &'static str,
        /// Rejected value.
        value: u64,
    },
    /// Top-level JSON serialization failed.
    Serialize(serde_json::Error),
    /// Top-level JSON deserialization failed.
    Deserialize(serde_json::Error),
    /// A registered value could not be encoded.
    Encode {
        /// Blackboard key name.
        key: String,
        /// Underlying serialization error.
        source: serde_json::Error,
    },
    /// A registered value could not be decoded.
    Decode {
        /// Blackboard key name.
        key: String,
        /// Underlying deserialization error.
        source: serde_json::Error,
    },
}

impl fmt::Display for BlackboardCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateKey(key) => write!(f, "blackboard key `{key}` is registered twice"),
            Self::UnknownKey(key) => write!(f, "blackboard payload contains unknown key `{key}`"),
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "unsupported blackboard snapshot version {found}; supported is {supported}"
            ),
            Self::VersionOutOfRange { field, value } => {
                write!(
                    f,
                    "blackboard snapshot `{field}` value {value} is too large"
                )
            }
            Self::Serialize(error) => write!(f, "could not serialize blackboard snapshot: {error}"),
            Self::Deserialize(error) => {
                write!(f, "could not deserialize blackboard snapshot: {error}")
            }
            Self::Encode { key, source } => {
                write!(f, "could not encode blackboard key `{key}`: {source}")
            }
            Self::Decode { key, source } => {
                write!(f, "could not decode blackboard key `{key}`: {source}")
            }
        }
    }
}

impl Error for BlackboardCodecError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Serialize(error) | Self::Deserialize(error) => Some(error),
            Self::Encode { source, .. } | Self::Decode { source, .. } => Some(source),
            Self::DuplicateKey(_) | Self::UnknownKey(_) | Self::UnsupportedVersion { .. } => None,
            Self::VersionOutOfRange { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static COUNT: Key<u32> = Key::new("test.blackboard.count");
    static LABEL: Key<String> = Key::new("test.blackboard.label");

    #[test]
    fn roundtrip_registered_keys() {
        let mut codec = BlackboardCodec::new();
        codec.register(&COUNT).unwrap();
        codec.register(&LABEL).unwrap();

        let mut board = Blackboard::new();
        board.set(&COUNT, 42_u32);
        board.set(&LABEL, String::from("hello"));

        let bytes = codec.encode(&board).unwrap();
        let mut restored = Blackboard::new();
        codec.decode(&mut restored, &bytes).unwrap();

        assert_eq!(restored.get(&COUNT), Some(&42));
        assert_eq!(restored.get(&LABEL).map(String::as_str), Some("hello"));
    }

    #[test]
    fn missing_values_are_omitted_and_left_untouched() {
        let mut codec = BlackboardCodec::new();
        codec.register(&COUNT).unwrap();

        let board = Blackboard::new();
        let bytes = codec.encode(&board).unwrap();

        let mut restored = Blackboard::new();
        restored.set(&COUNT, 9_u32);
        codec.decode(&mut restored, &bytes).unwrap();
        assert_eq!(restored.get(&COUNT), Some(&9));
    }

    #[test]
    fn duplicate_registration_is_rejected() {
        let mut codec = BlackboardCodec::new();
        codec.register(&COUNT).unwrap();
        assert!(matches!(
            codec.register(&COUNT),
            Err(BlackboardCodecError::DuplicateKey(_))
        ));
    }

    #[test]
    fn failed_decode_does_not_partially_update_the_blackboard() {
        let mut codec = BlackboardCodec::new();
        codec.register(&COUNT).unwrap();
        codec.register(&LABEL).unwrap();

        let payload =
            br#"{"version":1,"values":{"test.blackboard.count":7,"test.blackboard.label":123}}"#;
        let mut board = Blackboard::new();
        board.set(&COUNT, 1_u32);
        board.set(&LABEL, String::from("original"));

        let error = codec
            .decode(&mut board, payload)
            .expect_err("wrong label type");
        assert!(
            matches!(error, BlackboardCodecError::Decode { .. }),
            "{error}"
        );
        assert_eq!(
            board.get(&COUNT),
            Some(&1),
            "an earlier key must not be written before validation finishes"
        );
        assert_eq!(board.get(&LABEL).map(String::as_str), Some("original"));
    }

    #[test]
    fn unknown_keys_and_bad_types_are_rejected() {
        let mut codec = BlackboardCodec::new();
        codec.register(&COUNT).unwrap();
        let payload = br#"{"version":1,"values":{"test.blackboard.count":"oops"}}"#;
        assert!(matches!(
            codec.decode(&mut Blackboard::new(), payload),
            Err(BlackboardCodecError::Decode { .. })
        ));

        let unknown = br#"{"version":1,"values":{"test.blackboard.unknown":1}}"#;
        assert!(matches!(
            codec.decode(&mut Blackboard::new(), unknown),
            Err(BlackboardCodecError::UnknownKey(_))
        ));
    }

    #[test]
    fn unsupported_versions_are_rejected() {
        let codec = BlackboardCodec::new();
        let payload = br#"{"version":99,"values":{}}"#;
        assert!(matches!(
            codec.decode(&mut Blackboard::new(), payload),
            Err(BlackboardCodecError::UnsupportedVersion { .. })
        ));
    }
}
