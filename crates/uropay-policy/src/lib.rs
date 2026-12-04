//! UroPay policy: what may be executed, how much, and what has already been reserved.
//!
//! Four pieces, each with one job:
//!
//! - [`limits`]: daily spending limits and reserves, persisted so a restart changes nothing;
//! - [`usd`]: how token amounts become whole cents, with no float anywhere;
//! - [`policy`]: the allowlist and limit checks a plan must pass before it can be shown;
//! - [`journal`]: the durable record of operation IDs, nonces, hashes and statuses.
//!
//! Nothing here signs, sends or reads the key. The policy engine says yes or no; stage 4.6
//! is the only place that acts on the answer.

pub mod journal;
pub mod limits;
pub mod policy;
pub mod usd;

pub use journal::{Journal, OperationRecord, OperationStatus, JOURNAL_FILE, JOURNAL_VERSION};
pub use limits::{
    day_of, DayState, LimitsStore, LIMITS_FILE, LIMITS_VERSION, SECONDS_PER_DAY, SWAP_LIMITS_FILE,
};
pub use policy::{Kind, Policy, PolicyFacts};
pub use usd::{eth_cents, usdc_cents};
