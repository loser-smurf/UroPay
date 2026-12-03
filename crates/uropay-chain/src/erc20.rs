//! Minimal ERC-20 metadata reads for user-added tokens (stage 9.4).
//!
//! Read-only and deliberately shallow: `eth_getCode` proves a contract exists, then
//! `symbol()`, `name()` and `decimals()` are read with plain `eth_call`s. That is enough to
//! reject an address that is not a token and to show what the contract says about itself.
//!
//! What these reads cannot prove is the part that matters for risk: transfer fees, sender
//! or receiver limits, proxy upgrades, mint authority. UroPay therefore never labels a
//! token "safe"; see `uropay_core::custom::Risk`.

use alloy_primitives::{Address, U256};

use uropay_core::redact::ExternalText;
use uropay_core::{Error, Result};

use crate::client::ChainClient;

/// `symbol()` selector.
pub const SYMBOL_SELECTOR: [u8; 4] = [0x95, 0xd8, 0x9b, 0x41];
/// `name()` selector.
pub const NAME_SELECTOR: [u8; 4] = [0x06, 0xfd, 0xde, 0x03];
/// `decimals()` selector.
pub const DECIMALS_SELECTOR: [u8; 4] = [0x31, 0x3c, 0xe5, 0x67];

/// What a token contract says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    /// Ticker returned by `symbol()`.
    pub symbol: String,
    /// Long name returned by `name()`.
    pub name: String,
    /// Decimals returned by `decimals()`.
    pub decimals: u8,
}

/// Reads `eth_getCode` and refuses an address with no contract.
///
/// # Errors
///
/// [`Error::RpcUnavailable`] / [`Error::RpcRejected`] / [`Error::RpcMalformed`] from the
/// node, and [`Error::ContractNotAllowed`] for an address with no code.
pub async fn require_contract(client: &ChainClient, address: Address) -> Result<()> {
    let code = client.code_at(address).await?;
    if code.is_empty() {
        return Err(Error::ContractNotAllowed);
    }
    Ok(())
}

/// Reads symbol, name and decimals.
///
/// # Errors
///
/// The node errors above, [`Error::UnknownToken`] for an empty symbol and
/// [`Error::RpcMalformed`] for a value that does not decode.
pub async fn metadata(client: &ChainClient, address: Address) -> Result<Metadata> {
    let symbol = call_string(client, address, SYMBOL_SELECTOR).await?;
    if symbol.trim().is_empty() {
        return Err(Error::UnknownToken);
    }
    let name = call_string(client, address, NAME_SELECTOR).await?;
    let decimals_word = client
        .eth_call(None, address, U256::ZERO, &DECIMALS_SELECTOR)
        .await?;
    let decimals = decode_u8(&decimals_word)?;

    Ok(Metadata {
        symbol: symbol.trim().to_owned(),
        name: name.trim().to_owned(),
        decimals,
    })
}

async fn call_string(client: &ChainClient, address: Address, selector: [u8; 4]) -> Result<String> {
    let word = client
        .eth_call(None, address, U256::ZERO, &selector)
        .await?;
    decode_string(&word)
}

/// Decodes an ABI `string` return, tolerating the bytes32 form some old tokens use.
///
/// # Errors
///
/// [`Error::RpcMalformed`] for a length that does not fit the answer or non-UTF-8 bytes.
pub fn decode_string(word: &[u8]) -> Result<String> {
    if word.is_empty() {
        return Err(Error::RpcMalformed {
            detail: ExternalText::new("empty string answer"),
        });
    }

    // bytes32 fallback: a full 32-byte ASCII word with no offset/length header.
    if word.len() == 32 {
        let trimmed: Vec<u8> = word.iter().copied().take_while(|byte| *byte != 0).collect();
        if trimmed
            .iter()
            .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
        {
            return String::from_utf8(trimmed).map_err(|_| Error::RpcMalformed {
                detail: ExternalText::new("string answer is not UTF-8"),
            });
        }
    }

    if word.len() < 64 {
        return Err(Error::RpcMalformed {
            detail: ExternalText::new("string answer is too short"),
        });
    }
    let offset = u256_to_usize(&word[..32])?;
    let length = u256_to_usize(&word[32..64])?;
    let start = offset.checked_add(32).ok_or(Error::Overflow)?;
    let end = start.checked_add(length).ok_or(Error::Overflow)?;
    if end > word.len() {
        return Err(Error::RpcMalformed {
            detail: ExternalText::new("string answer is truncated"),
        });
    }
    String::from_utf8(word[start..end].to_vec()).map_err(|_| Error::RpcMalformed {
        detail: ExternalText::new("string answer is not UTF-8"),
    })
}

fn decode_u8(word: &[u8]) -> Result<u8> {
    if word.len() != 32 {
        return Err(Error::RpcMalformed {
            detail: ExternalText::new("decimals answer is not one word"),
        });
    }
    if word[..31].iter().any(|byte| *byte != 0) || word[31] > 24 {
        return Err(Error::TooManyDecimals { decimals: 24 });
    }
    Ok(word[31])
}

fn u256_to_usize(bytes: &[u8]) -> Result<usize> {
    let value = U256::from_be_slice(bytes);
    usize::try_from(value).map_err(|_| Error::RpcMalformed {
        detail: ExternalText::new("ABI offset does not fit in memory"),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::keccak256;

    use super::{decode_string, decode_u8, DECIMALS_SELECTOR, NAME_SELECTOR, SYMBOL_SELECTOR};

    fn abi_string(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0u8; 31]);
        out.push(32);
        out.extend_from_slice(&[0u8; 31]);
        out.push(u8::try_from(text.len()).expect("short"));
        out.extend_from_slice(text.as_bytes());
        while out.len() % 32 != 0 {
            out.push(0);
        }
        out
    }

    #[test]
    fn selectors_are_derived_from_signatures() {
        assert_eq!(&keccak256("symbol()")[..4], &SYMBOL_SELECTOR);
        assert_eq!(&keccak256("name()")[..4], &NAME_SELECTOR);
        assert_eq!(&keccak256("decimals()")[..4], &DECIMALS_SELECTOR);
    }

    #[test]
    fn abi_strings_are_decoded_and_bytes32_is_tolerated() {
        assert_eq!(decode_string(&abi_string("USDC")).expect("abi"), "USDC");
        assert_eq!(decode_string(&abi_string("")).expect("empty"), "");

        let mut legacy = [0u8; 32];
        legacy[..4].copy_from_slice(b"MKR\0");
        assert_eq!(decode_string(&legacy).expect("bytes32"), "MKR");
    }

    #[test]
    fn truncated_answers_are_refused() {
        assert!(decode_string(&[]).is_err());
        assert!(decode_string(&[0u8; 10]).is_err());
        let mut bad = abi_string("ABC");
        bad.truncate(66);
        assert!(decode_string(&bad).is_err());
    }

    #[test]
    fn decimals_must_be_one_sane_word() {
        let mut word = [0u8; 32];
        word[31] = 6;
        assert_eq!(decode_u8(&word).expect("6"), 6);

        word[31] = 25;
        assert!(decode_u8(&word).is_err());

        word[31] = 6;
        word[0] = 1;
        assert!(decode_u8(&word).is_err());
        assert!(decode_u8(&[0u8; 31]).is_err());
    }
}
