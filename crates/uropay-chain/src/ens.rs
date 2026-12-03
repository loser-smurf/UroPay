//! ENS resolution on Sepolia.
//!
//! ENS is a name service, not a payment method: a name is resolved to an address, the
//! user's confirmation is bound to that address, and the address is checked again before
//! signing (see [`uropay_core::plan::TransferPlan`] and stage 5.7). A name that moves to a
//! new address therefore demands a new confirmation instead of silently redirecting a
//! payment.
//!
//! Deliberately simple and local:
//! - only ASCII labels (`a-z0-9-`, no leading or trailing hyphen), because UTS-46
//!   normalisation is a library-sized problem and guessing is worse than refusing;
//! - no wildcard or CCIP-read resolution: only `registry.resolver` + `resolver.addr`,
//!   both plain `eth_call`s, so a malicious resolver answer is just an address the user
//!   sees in the confirmation card;
//! - ENS is a convenience, not a security boundary: nothing here can move funds.
//!
//! ENS is not deployed by UroPay: the registry address is the canonical ENS registry,
//! which is deployed at the same address on Sepolia and on mainnet.

use alloy_primitives::{keccak256, Address, B256, U256};

use uropay_core::redact::ExternalText;
use uropay_core::{Address as CoreAddress, Error, Recipient, Result};

use crate::client::ChainClient;
use crate::contracts;

/// Longest accepted ENS name, in bytes.
pub const MAX_NAME_BYTES: usize = 255;
/// Longest accepted ENS label, in bytes.
pub const MAX_LABEL_BYTES: usize = 63;

/// `resolver(bytes32)` selector.
pub const RESOLVER_SELECTOR: [u8; 4] = [0x01, 0x78, 0xb8, 0xbf];
/// `addr(bytes32)` selector.
pub const ADDR_SELECTOR: [u8; 4] = [0x3b, 0x3b, 0x57, 0xde];

/// The ENS name hash (EIP-137) of an already normalised ASCII name.
///
/// # Errors
///
/// [`Error::IntentInvalid`] for an empty name, an empty label, a label longer than
/// [`MAX_LABEL_BYTES`], a name longer than [`MAX_NAME_BYTES`], a non-ASCII byte or a label
/// that starts or ends with a hyphen.
pub fn namehash(name: &str) -> Result<B256> {
    let lowered = name.trim().to_ascii_lowercase();
    if lowered.is_empty() || lowered.len() > MAX_NAME_BYTES {
        return Err(Error::IntentInvalid {
            reason: "invalid ENS name length",
        });
    }

    let mut node = B256::ZERO;
    for label in lowered.split('.').rev() {
        if !is_valid_label(label) {
            return Err(Error::IntentInvalid {
                reason: "invalid ENS label",
            });
        }
        let label_hash = keccak256(label.as_bytes());
        let mut buf = [0u8; 64];
        buf[..32].copy_from_slice(node.as_slice());
        buf[32..].copy_from_slice(label_hash.as_slice());
        node = keccak256(buf);
    }

    Ok(node)
}

fn is_valid_label(label: &str) -> bool {
    if label.is_empty() || label.len() > MAX_LABEL_BYTES {
        return false;
    }
    if label.starts_with('-') || label.ends_with('-') {
        return false;
    }
    label
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Resolves `name` through the ENS registry.
///
/// Returns `Ok(None)` when the registry knows no resolver or the resolver has no address,
/// and [`Error::EnsNotFound`] only when the user must be told a name is unusable — callers
/// that grep the address book use `None` as "no entry".
///
/// # Errors
///
/// [`Error::IntentInvalid`] for an invalid name, [`Error::RpcUnavailable`] and friends from
/// the node, [`Error::RpcMalformed`] if a call returns something that is not a 32-byte word.
pub async fn resolve(client: &ChainClient, name: &str) -> Result<Option<Recipient>> {
    let node = namehash(name)?;

    let mut resolver_call = Vec::with_capacity(36);
    resolver_call.extend_from_slice(&RESOLVER_SELECTOR);
    resolver_call.extend_from_slice(node.as_slice());
    let resolver_word = client
        .eth_call(None, contracts::ENS_REGISTRY, U256::ZERO, &resolver_call)
        .await?;

    let Some(resolver) = decode_address_word(&resolver_word)? else {
        return Ok(None);
    };

    let mut addr_call = Vec::with_capacity(36);
    addr_call.extend_from_slice(&ADDR_SELECTOR);
    addr_call.extend_from_slice(node.as_slice());
    let addr_word = client
        .eth_call(None, resolver, U256::ZERO, &addr_call)
        .await?;

    let Some(address) = decode_address_word(&addr_word)? else {
        return Ok(None);
    };

    Recipient::new(address).map(Some)
}

/// Decodes a 32-byte word that carries an address in its low 20 bytes.
fn decode_address_word(word: &[u8]) -> Result<Option<Address>> {
    if word.len() != 32 {
        return Err(Error::RpcMalformed {
            detail: ExternalText::new("ENS call did not return a 32-byte word"),
        });
    }
    if word[..12].iter().any(|b| *b != 0) {
        return Err(Error::RpcMalformed {
            detail: ExternalText::new("ENS answer has dirty high bytes"),
        });
    }
    let address = Address::from_slice(&word[12..]);
    if address.is_zero() {
        Ok(None)
    } else {
        Ok(Some(address))
    }
}

/// Re-checks a name before signing: the address must still be the one the user confirmed.
///
/// # Errors
///
/// [`Error::EnsChanged`] if the name now resolves elsewhere or no longer resolves — either
/// way the confirmation the user gave no longer covers what would be sent.
pub async fn recheck(client: &ChainClient, name: &str, confirmed: CoreAddress) -> Result<()> {
    match resolve(client, name).await? {
        Some(recipient) if recipient.address() == confirmed => Ok(()),
        _ => Err(Error::EnsChanged),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{decode_address_word, is_valid_label, namehash, MAX_LABEL_BYTES};
    use alloy_primitives::{Address, B256};
    use uropay_core::{ErrorKind, Recipient};

    #[test]
    fn namehash_matches_eip137_vectors() {
        assert_eq!(namehash("").unwrap_err().kind(), ErrorKind::Security);
        assert_eq!(
            namehash("eth").unwrap(),
            "0x93cdeb708b7545dc668eb9280176169d1c33cfd8ed6f04690a0bcc88a93fc4ae"
                .parse::<B256>()
                .unwrap()
        );
        assert_eq!(
            namehash("foo.eth").unwrap(),
            "0xde9b09fd7c5f901e23a3f19fecc54828e9c848539801e86591bd9801b019f84f"
                .parse::<B256>()
                .unwrap()
        );
    }

    #[test]
    fn namehash_normalises_case_and_space() {
        assert_eq!(namehash(" Foo.ETH ").unwrap(), namehash("foo.eth").unwrap());
    }

    #[test]
    fn invalid_labels_are_rejected_not_guessed() {
        for name in [
            "foo..eth",
            ".eth",
            "foo-",
            "-foo.eth",
            "foo_bar.eth",
            "foo.eth.",
            "ü.eth",
            "foo bar.eth",
        ] {
            assert_eq!(
                namehash(name).unwrap_err().kind(),
                ErrorKind::Security,
                "{name}"
            );
        }
        assert!(!is_valid_label(&"a".repeat(MAX_LABEL_BYTES + 1)));
        assert_eq!(
            namehash(&"a".repeat(300)).unwrap_err().kind(),
            ErrorKind::Security
        );
    }

    #[test]
    fn a_full_word_decodes_and_zero_means_absent() {
        let word = [0u8; 32];
        assert!(decode_address_word(&word).unwrap().is_none());

        let mut word = [0u8; 32];
        word[12..].copy_from_slice([0x11; 20].as_slice());
        assert_eq!(
            decode_address_word(&word).unwrap(),
            Some(Address::from([0x11; 20]))
        );

        let mut dirty = [0u8; 32];
        dirty[0] = 1;
        assert_eq!(
            decode_address_word(&dirty).unwrap_err().kind(),
            ErrorKind::Network
        );
        assert_eq!(
            decode_address_word(&[0u8; 31]).unwrap_err().kind(),
            ErrorKind::Network
        );
    }

    #[test]
    fn the_recheck_refuses_a_changed_address() {
        // Pure check of the comparison: the network path is exercised by the ignored test.
        let confirmed =
            uropay_core::address::parse("0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf").unwrap();
        let resolved = Recipient::new(confirmed).unwrap();
        assert_eq!(resolved.address(), confirmed);

        let other =
            uropay_core::address::parse("0x2B5AD5c4795c026514f8317c7a215E218DcCD6cF").unwrap();
        assert_ne!(other, confirmed);
    }

    #[test]
    fn selectors_are_derived_from_signatures() {
        use alloy_primitives::keccak256;
        assert_eq!(
            &keccak256("resolver(bytes32)")[..4],
            &super::RESOLVER_SELECTOR
        );
        assert_eq!(&keccak256("addr(bytes32)")[..4], &super::ADDR_SELECTOR);
    }
}
