//! Daily spending limits and reserves, persisted on disk.
//!
//! Two rules this module exists to enforce:
//!
//! 1. **A restart does not reset the day.** The file is read on every check; an absent file
//!    means "nothing spent today", not "no limits".
//! 2. **Reserved money is spent money.** An authorized but unfinished operation holds its
//!    cents in `reserved`; the day limit counts `spent + reserved`, so two confirmations
//!    cannot both fit under one limit.
//!
//! Day boundary: **UTC midnight**, `unix / 86_400`. UTC rather than local time because it
//! does not move with the machine's timezone and cannot be stretched by a clock change in
//! the middle of a day.
//!
//! File format: `limits.json` in the UroPay data directory, `0600`, parent `0700`, written
//! atomically. Unknown fields and foreign versions are refused, not repaired.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use uropay_core::config::default_data_dir;
use uropay_core::secure_fs;
use uropay_core::{Error, Result, UsdCents};

/// File name of the persisted daily state of payments.
pub const LIMITS_FILE: &str = "limits.json";

/// File name of the persisted daily state of swaps: the same format, its own count, so
/// swaps and payments do not use up each other's daily limit.
pub const SWAP_LIMITS_FILE: &str = "swap_limits.json";

/// Wire version of the file.
pub const LIMITS_VERSION: u32 = 1;

/// Seconds in one day, the divisor that defines the day boundary.
pub const SECONDS_PER_DAY: u64 = 86_400;

/// The UTC day a unix timestamp belongs to.
#[must_use]
pub const fn day_of(unix: u64) -> u64 {
    unix / SECONDS_PER_DAY
}

/// One day's spending: what is already spent and what is held for unfinished operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayState {
    /// UTC day this state belongs to.
    pub day: u64,
    /// Consumed limit, in whole cents.
    pub spent: UsdCents,
    /// Held for authorized operations that have not finished yet.
    pub reserved: UsdCents,
}

impl DayState {
    /// Zero spent and zero reserved for `day`.
    #[must_use]
    pub const fn empty(day: u64) -> Self {
        Self {
            day,
            spent: UsdCents::ZERO,
            reserved: UsdCents::ZERO,
        }
    }

    /// Whether nothing was spent or reserved today.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.spent.as_cents() == 0 && self.reserved.as_cents() == 0
    }

    /// `spent + reserved`, the amount the daily limit is measured against.
    ///
    /// # Errors
    ///
    /// [`Error::Overflow`] if the sum does not fit in `u64`.
    pub fn used(self) -> Result<UsdCents> {
        self.spent.checked_add(self.reserved)
    }

    /// What is left under `daily` right now.
    ///
    /// # Errors
    ///
    /// [`Error::Overflow`] from [`DayState::used`] and [`Error::InsufficientAmount`] when
    /// the day is already over its limit (for example after the limit was lowered).
    pub fn available(self, daily: UsdCents) -> Result<UsdCents> {
        daily.checked_sub(self.used()?)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireLimits {
    version: u32,
    day: u64,
    spent_cents: u64,
    reserved_cents: u64,
}

/// A file-backed daily state.
#[derive(Debug, Clone)]
pub struct LimitsStore {
    path: PathBuf,
}

impl LimitsStore {
    /// The file for the current user, next to the wallet state.
    ///
    /// # Errors
    ///
    /// [`Error::ConfigHomeUnknown`] when `HOME` is not set.
    pub fn default_path() -> Result<Self> {
        Ok(Self::at(default_data_dir()?.join(LIMITS_FILE)))
    }

    /// A file at an explicit path, used by tests.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Where this state lives.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Today's state, rolling over at UTC midnight.
    ///
    /// A missing file means a fresh day with nothing spent. A file from an earlier day is
    /// treated as empty and is not rewritten until something changes it: reading a limit
    /// must not create files.
    ///
    /// # Errors
    ///
    /// [`Error::StateRead`], [`Error::StateParse`], [`Error::StateInvalid`] for unreadable
    /// or unacceptable files. None of them is silently treated as zero: a broken limit
    /// file must stop spending rather than reset it.
    pub fn load(&self, now_unix: u64) -> Result<DayState> {
        let today = day_of(now_unix);

        let bytes = match secure_fs::read_private(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(DayState::empty(today));
            }
            Err(source) => {
                return Err(Error::StateRead {
                    path: self.path.clone(),
                    source,
                });
            }
        };

        let wire: WireLimits =
            serde_json::from_slice(&bytes).map_err(|source| Error::StateParse {
                path: self.path.clone(),
                source,
            })?;

        if wire.version != LIMITS_VERSION {
            return Err(Error::StateInvalid {
                reason: "unknown limits file version",
            });
        }
        if wire.day != today {
            return Ok(DayState::empty(today));
        }

        Ok(DayState {
            day: wire.day,
            spent: UsdCents::from_cents(wire.spent_cents),
            reserved: UsdCents::from_cents(wire.reserved_cents),
        })
    }

    /// Reserves `cents` for an authorized operation.
    ///
    /// Counts `spent + reserved` against `daily`, so money promised to an unfinished
    /// operation cannot be promised twice.
    ///
    /// # Errors
    ///
    /// [`Error::LimitExceededDaily`] when the limit cannot cover the reserve, plus the
    /// errors of [`LimitsStore::load`] and [`LimitsStore::save`].
    pub fn reserve(&self, now_unix: u64, cents: UsdCents, daily: UsdCents) -> Result<DayState> {
        let mut state = self.load(now_unix)?;

        if cents > state.available(daily)? {
            return Err(Error::LimitExceededDaily);
        }

        state.reserved = state.reserved.checked_add(cents)?;
        self.save(&state)?;
        Ok(state)
    }

    /// Releases a reserve that will not be spent (a cancelled prompt, a failed send).
    ///
    /// # Errors
    ///
    /// [`Error::StateInvalid`] if more is released than was reserved; that would mean the
    /// bookkeeping has drifted, and guessing is worse than stopping.
    pub fn release(&self, now_unix: u64, cents: UsdCents) -> Result<DayState> {
        let mut state = self.load(now_unix)?;

        state.reserved = state
            .reserved
            .checked_sub(cents)
            .map_err(|_| Error::StateInvalid {
                reason: "released more than was reserved",
            })?;
        self.save(&state)?;
        Ok(state)
    }

    /// Turns a reserve into spending after a successful receipt.
    ///
    /// # Errors
    ///
    /// [`Error::StateInvalid`] if more is committed than was reserved, plus save errors.
    pub fn commit(&self, now_unix: u64, cents: UsdCents) -> Result<DayState> {
        let mut state = self.load(now_unix)?;

        state.reserved = state
            .reserved
            .checked_sub(cents)
            .map_err(|_| Error::StateInvalid {
                reason: "committed more than was reserved",
            })?;
        state.spent = state.spent.checked_add(cents)?;
        self.save(&state)?;
        Ok(state)
    }

    fn save(&self, state: &DayState) -> Result<()> {
        let wire = WireLimits {
            version: LIMITS_VERSION,
            day: state.day,
            spent_cents: state.spent.as_cents(),
            reserved_cents: state.reserved.as_cents(),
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

    use super::{day_of, DayState, LimitsStore, LIMITS_VERSION, SECONDS_PER_DAY};
    use uropay_core::{Error, UsdCents};

    fn store_in(dir: &TempDir) -> LimitsStore {
        LimitsStore::at(dir.path().join("uropay").join("limits.json"))
    }

    fn cents(raw: u64) -> UsdCents {
        UsdCents::from_cents(raw)
    }

    #[test]
    fn the_day_boundary_is_utc_midnight() {
        assert_eq!(day_of(0), 0);
        assert_eq!(day_of(SECONDS_PER_DAY - 1), 0);
        assert_eq!(day_of(SECONDS_PER_DAY), 1);
        assert_eq!(day_of(SECONDS_PER_DAY + 5), 1);
    }

    #[test]
    fn a_missing_file_means_nothing_spent_today() {
        let dir = TempDir::new().expect("temp dir");
        let store = store_in(&dir);

        let state = store.load(1_700_000_000).expect("load");
        assert_eq!(state, DayState::empty(day_of(1_700_000_000)));
        assert!(state.is_empty());
        assert!(!store.path().exists(), "reading must not create files");
    }

    #[test]
    fn reserves_survive_a_restart_and_count_against_the_limit() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let daily = cents(5_000);

        store_in(&dir)
            .reserve(now, cents(1_500), daily)
            .expect("reserve");

        // «Перезапуск»: другой экземпляр читает тот же файл.
        let store = store_in(&dir);
        let state = store.load(now).expect("load");
        assert_eq!(state.reserved, cents(1_500));
        assert_eq!(state.used().expect("used"), cents(1_500));

        // Второй резерв на остаток возможен, на всю сумму — уже нет.
        store
            .reserve(now, cents(3_500), daily)
            .expect("reserve rest");
        assert!(matches!(
            store.reserve(now, cents(1), daily),
            Err(Error::LimitExceededDaily)
        ));
    }

    #[test]
    fn a_new_day_does_not_inherit_yesterday() {
        let dir = TempDir::new().expect("temp dir");
        let start = 1_700_000_000;
        let daily = cents(5_000);
        let store = store_in(&dir);

        store.reserve(start, cents(1_500), daily).expect("reserve");
        store.commit(start, cents(1_500)).expect("commit");

        let state = store.load(start + SECONDS_PER_DAY).expect("load next day");
        assert_eq!(state.day, day_of(start + SECONDS_PER_DAY));
        assert!(state.is_empty());
    }

    #[test]
    fn commit_moves_the_reserve_into_spending() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let store = store_in(&dir);

        store
            .reserve(now, cents(1_500), cents(5_000))
            .expect("reserve");
        let state = store.commit(now, cents(1_500)).expect("commit");
        assert_eq!(state.spent, cents(1_500));
        assert_eq!(state.reserved, cents(0));
    }

    #[test]
    fn release_returns_reserved_money() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let store = store_in(&dir);

        store
            .reserve(now, cents(1_500), cents(5_000))
            .expect("reserve");
        let state = store.release(now, cents(1_500)).expect("release");
        assert_eq!(state.reserved, cents(0));
        assert_eq!(state.spent, cents(0));
    }

    #[test]
    fn releasing_or_committing_more_than_reserved_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let store = store_in(&dir);

        store
            .reserve(now, cents(100), cents(5_000))
            .expect("reserve");
        assert!(matches!(
            store.release(now, cents(101)),
            Err(Error::StateInvalid { .. })
        ));
        assert!(matches!(
            store.commit(now, cents(101)),
            Err(Error::StateInvalid { .. })
        ));
    }

    #[test]
    fn the_file_is_private_and_versioned() {
        let dir = TempDir::new().expect("temp dir");
        let now = 1_700_000_000;
        let store = store_in(&dir);

        store
            .reserve(now, cents(100), cents(5_000))
            .expect("reserve");

        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(store.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "limits are not world-readable");

        let text = std::fs::read_to_string(store.path()).expect("read");
        assert!(text.contains("\"version\":1"), "version is pinned: {text}");
        assert_eq!(LIMITS_VERSION, 1);
    }

    #[test]
    fn a_broken_or_foreign_file_is_refused_not_reset() {
        let dir = TempDir::new().expect("temp dir");
        let store = store_in(&dir);
        std::fs::create_dir_all(store.path().parent().expect("parent")).expect("mkdir");

        std::fs::write(
            store.path(),
            r#"{"version":99,"day":0,"spent_cents":0,"reserved_cents":0}"#,
        )
        .expect("write");
        assert!(matches!(
            store.load(1_700_000_000),
            Err(Error::StateInvalid { .. })
        ));

        std::fs::write(
            store.path(),
            r#"{"version":1,"day":0,"spent_cents":0,"reserved_cents":0,"extra":1}"#,
        )
        .expect("write");
        assert!(matches!(
            store.load(1_700_000_000),
            Err(Error::StateParse { .. })
        ));
    }
}
