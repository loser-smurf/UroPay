//! The operation journal: what was prepared, signed, sent and confirmed.
//!
//! The journal exists for one situation: the RPC answer is missing or ambiguous. Then the
//! program must not create a new payment. It looks up the operation by ID, finds the frozen
//! nonce and, if a hash is known, asks the node about that exact hash (stage 4.9).
//!
//! The record is written **before** broadcasting, so a crash between signing and sending
//! still leaves an ID, a nonce and a hash on disk. An operation with status
//! [`OperationStatus::Unknown`] stays that way until the node answers; unknown is neither
//! success nor failure (stage 4.10).
//!
//! File: `operations.json` next to the wallet state, `0600`, atomic writes, unknown fields
//! and foreign versions refused. The last [`MAX_RECORDS`] records are kept.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use uropay_core::config::default_data_dir;
use uropay_core::secure_fs;
use uropay_core::{Error, OperationId, Result};

use crate::policy::Kind;

/// File name of the operation journal.
pub const JOURNAL_FILE: &str = "operations.json";

/// Wire version of the journal.
pub const JOURNAL_VERSION: u32 = 1;

/// How many records are kept. Older ones are dropped from the front.
pub const MAX_RECORDS: usize = 64;

/// Lifecycle of one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationStatus {
    /// Plan built, nothing signed.
    Prepared,
    /// Signed and about to be broadcast, or broadcast without an answer yet.
    Sent,
    /// Receipt says success.
    Confirmed,
    /// Receipt says the transaction reverted.
    Reverted,
    /// Failed before broadcast; nothing was sent.
    Failed,
    /// The node's answer was ambiguous; only the known hash can resolve it.
    Unknown,
}

impl OperationStatus {
    /// Stable lowercase name for the file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Sent => "sent",
            Self::Confirmed => "confirmed",
            Self::Reverted => "reverted",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    fn from_str(text: &str) -> Option<Self> {
        match text {
            "prepared" => Some(Self::Prepared),
            "sent" => Some(Self::Sent),
            "confirmed" => Some(Self::Confirmed),
            "reverted" => Some(Self::Reverted),
            "failed" => Some(Self::Failed),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// One journal entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationRecord {
    /// Plan ID the authorization was bound to.
    pub id: OperationId,
    /// What kind of operation it was.
    pub kind: Kind,
    /// Frozen nonce.
    pub nonce: u64,
    /// Transaction hash, once known.
    pub hash: Option<String>,
    /// Current status.
    pub status: OperationStatus,
    /// When the record was created.
    pub created_unix: u64,
    /// When it last changed.
    pub updated_unix: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireJournal {
    version: u32,
    records: Vec<WireRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRecord {
    id: String,
    kind: String,
    nonce: u64,
    hash: Option<String>,
    status: String,
    created_unix: u64,
    updated_unix: u64,
}

/// A file-backed journal.
#[derive(Debug, Clone)]
pub struct Journal {
    path: PathBuf,
}

impl Journal {
    /// The file for the current user, next to the wallet state.
    ///
    /// # Errors
    ///
    /// [`Error::ConfigHomeUnknown`] when `HOME` is not set.
    pub fn default_path() -> Result<Self> {
        Ok(Self::at(default_data_dir()?.join(JOURNAL_FILE)))
    }

    /// A file at an explicit path, used by tests.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Where the journal lives.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the journal; a missing file is an empty journal, not an error.
    ///
    /// # Errors
    ///
    /// [`Error::StateRead`], [`Error::StateParse`], [`Error::StateInvalid`] for unreadable
    /// or unacceptable files.
    pub fn load(&self) -> Result<Vec<OperationRecord>> {
        let bytes = match secure_fs::read_private(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(Error::StateRead {
                    path: self.path.clone(),
                    source,
                });
            }
        };

        let wire: WireJournal =
            serde_json::from_slice(&bytes).map_err(|source| Error::StateParse {
                path: self.path.clone(),
                source,
            })?;

        if wire.version != JOURNAL_VERSION {
            return Err(Error::StateInvalid {
                reason: "unknown journal version",
            });
        }

        wire.records
            .into_iter()
            .map(|record| {
                let id = OperationId::from_hex(&record.id).map_err(|_| Error::StateInvalid {
                    reason: "invalid operation id in the journal",
                })?;
                let kind = Kind::parse(&record.kind).ok_or(Error::StateInvalid {
                    reason: "unknown operation kind in the journal",
                })?;
                let status =
                    OperationStatus::from_str(&record.status).ok_or(Error::StateInvalid {
                        reason: "unknown operation status in the journal",
                    })?;

                Ok(OperationRecord {
                    id,
                    kind,
                    nonce: record.nonce,
                    hash: record.hash,
                    status,
                    created_unix: record.created_unix,
                    updated_unix: record.updated_unix,
                })
            })
            .collect()
    }

    /// Finds one operation by ID.
    ///
    /// # Errors
    ///
    /// The errors of [`Journal::load`].
    pub fn find(&self, id: OperationId) -> Result<Option<OperationRecord>> {
        Ok(self.load()?.into_iter().find(|record| record.id == id))
    }

    /// Whether this plan ID was already used.
    ///
    /// # Errors
    ///
    /// The errors of [`Journal::load`].
    pub fn contains(&self, id: OperationId) -> Result<bool> {
        Ok(self.find(id)?.is_some())
    }

    /// Inserts or replaces the record with the same ID.
    ///
    /// # Errors
    ///
    /// The errors of [`Journal::load`] and of saving the journal.
    pub fn upsert(&self, record: OperationRecord) -> Result<()> {
        let mut records = self.load()?;

        match records.iter_mut().find(|existing| existing.id == record.id) {
            Some(existing) => *existing = record,
            None => records.push(record),
        }

        if records.len() > MAX_RECORDS {
            let excess = records.len() - MAX_RECORDS;
            records.drain(..excess);
        }

        self.save(&records)
    }

    /// Updates the status (and hash, if newly known) of an existing record.
    ///
    /// # Errors
    ///
    /// [`Error::StateInvalid`] if the operation is not in the journal: an update for an
    /// unknown operation would mean the journal and the plan disagree.
    pub fn mark(
        &self,
        id: OperationId,
        status: OperationStatus,
        hash: Option<String>,
        now_unix: u64,
    ) -> Result<OperationRecord> {
        let mut records = self.load()?;
        let record =
            records
                .iter_mut()
                .find(|record| record.id == id)
                .ok_or(Error::StateInvalid {
                    reason: "updating an operation that is not in the journal",
                })?;

        record.status = status;
        if let Some(hash) = hash {
            record.hash = Some(hash);
        }
        record.updated_unix = now_unix;

        let updated = record.clone();
        self.save(&records)?;
        Ok(updated)
    }

    fn save(&self, records: &[OperationRecord]) -> Result<()> {
        let wire = WireJournal {
            version: JOURNAL_VERSION,
            records: records
                .iter()
                .map(|record| WireRecord {
                    id: record.id.to_hex(),
                    kind: record.kind.as_str().to_owned(),
                    nonce: record.nonce,
                    hash: record.hash.clone(),
                    status: record.status.as_str().to_owned(),
                    created_unix: record.created_unix,
                    updated_unix: record.updated_unix,
                })
                .collect(),
        };

        let bytes = serde_json::to_vec(&wire).map_err(|source| Error::StateParse {
            path: self.path.clone(),
            source,
        })?;

        if let Some(parent) = self.path.parent() {
            secure_fs::ensure_private_dir(parent).map_err(|source| Error::StateWrite {
                path: self.path.clone(),
                source,
            })?;
        }
        secure_fs::write_atomic_private(&self.path, &bytes).map_err(|source| Error::StateWrite {
            path: self.path.clone(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use tempfile::TempDir;

    use super::{Journal, OperationRecord, OperationStatus, JOURNAL_VERSION, MAX_RECORDS};
    use crate::policy::Kind;
    use uropay_core::{Error, OperationId};

    fn journal_in(dir: &TempDir) -> Journal {
        Journal::at(dir.path().join("uropay").join("operations.json"))
    }

    fn id(seed: &str) -> OperationId {
        OperationId::from_hex(seed).expect("valid id")
    }

    fn record(id: OperationId, nonce: u64, now: u64) -> OperationRecord {
        OperationRecord {
            id,
            kind: Kind::Transfer,
            nonce,
            hash: None,
            status: OperationStatus::Prepared,
            created_unix: now,
            updated_unix: now,
        }
    }

    #[test]
    fn a_missing_journal_is_empty_and_reading_creates_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let journal = journal_in(&dir);

        assert!(journal.load().expect("load").is_empty());
        assert!(!journal.path().exists());
    }

    #[test]
    fn records_survive_a_restart() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let one = id("0x00112233445566778899aabbccddeeff");

        journal_in(&dir)
            .upsert(record(one, 7, now))
            .expect("upsert");

        let journal = journal_in(&dir);
        let records = journal.load().expect("load");
        assert_eq!(records, vec![record(one, 7, now)]);
        assert!(journal.contains(one).expect("contains"));
    }

    #[test]
    fn upsert_replaces_instead_of_duplicating() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let one = id("0x00112233445566778899aabbccddeeff");
        let journal = journal_in(&dir);

        journal.upsert(record(one, 7, now)).expect("upsert");
        let mut updated = record(one, 7, now);
        updated.status = OperationStatus::Sent;
        updated.hash = Some("0xabc".to_owned());
        journal.upsert(updated.clone()).expect("upsert again");

        assert_eq!(journal.load().expect("load"), vec![updated]);
    }

    #[test]
    fn mark_updates_status_and_hash() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let one = id("0x00112233445566778899aabbccddeeff");
        let journal = journal_in(&dir);

        journal.upsert(record(one, 7, now)).expect("upsert");
        let marked = journal
            .mark(
                one,
                OperationStatus::Confirmed,
                Some("0xdeadbeef".to_owned()),
                now + 5,
            )
            .expect("mark");

        assert_eq!(marked.status, OperationStatus::Confirmed);
        assert_eq!(marked.hash.as_deref(), Some("0xdeadbeef"));
        assert_eq!(marked.nonce, 7, "the nonce is frozen");
        assert_eq!(marked.updated_unix, now + 5);
    }

    #[test]
    fn marking_an_unknown_operation_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let journal = journal_in(&dir);
        let missing = id("0xffffffffffffffffffffffffffffffff");

        assert!(matches!(
            journal.mark(missing, OperationStatus::Sent, None, 1),
            Err(Error::StateInvalid { .. })
        ));
    }

    #[test]
    fn only_the_last_records_are_kept() {
        let dir = TempDir::new().expect("temp dir");
        let journal = journal_in(&dir);

        for index in 0..u32::try_from(MAX_RECORDS + 8).expect("fits") {
            let seed = format!("{index:032x}");
            journal
                .upsert(record(id(&seed), u64::from(index), 1))
                .expect("upsert");
        }

        let records = journal.load().expect("load");
        assert_eq!(records.len(), MAX_RECORDS);
        assert_eq!(records[0].nonce, 8, "the oldest records were dropped");
    }

    #[test]
    fn foreign_versions_and_unknown_fields_are_refused() {
        let dir = TempDir::new().expect("temp dir");
        let journal = journal_in(&dir);
        std::fs::create_dir_all(journal.path().parent().expect("parent")).expect("mkdir");

        std::fs::write(
            journal.path(),
            format!("{{\"version\":{},\"records\":[]}}", JOURNAL_VERSION + 1),
        )
        .expect("write");
        assert!(matches!(journal.load(), Err(Error::StateInvalid { .. })));

        std::fs::write(
            journal.path(),
            format!("{{\"version\":{JOURNAL_VERSION},\"records\":[],\"extra\":1}}"),
        )
        .expect("write");
        assert!(matches!(journal.load(), Err(Error::StateParse { .. })));
    }

    #[test]
    fn the_file_is_private() {
        let dir = TempDir::new().expect("temp dir");
        let journal = journal_in(&dir);
        journal
            .upsert(record(id("0x00112233445566778899aabbccddeeff"), 1, 1))
            .expect("upsert");

        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(journal.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
