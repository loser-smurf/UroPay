//! Sepolia contract addresses.
//!
//! Every address lives here and nowhere else. Each one is taken from an official source,
//! and the source is linked above the constant: an address without a reference is a
//! address nobody can check, and a wrong one sends test funds into the void.
//!
//! Rules:
//! - no address is produced at runtime and none is guessed from a ticker;
//! - a token cannot enter the system unless its decimals are known and written here;
//! - mainnet addresses do not appear in this file at all.

use alloy_primitives::{address, Address};

use uropay_core::Token;

/// USD Coin on Ethereum Sepolia, 6 decimals.
///
/// Sources:
/// - <https://developers.circle.com/stablecoins/usdc-contract-addresses>
/// - <https://sepolia.etherscan.io/token/0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238>
pub const USDC: Address = address!("0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238");

/// Wrapped ETH (WETH9) on Sepolia.
///
/// Source: <https://developers.uniswap.org/docs/protocols/v3/deployments/v3-ethereum-deployments>
pub const WETH9: Address = address!("0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14");

/// Uniswap v3 SwapRouter02 on Sepolia.
///
/// Source: <https://developers.uniswap.org/docs/protocols/v3/deployments/v3-ethereum-deployments>
pub const SWAP_ROUTER_02: Address = address!("0x3bFA4769FB09eefC5a80d6E87c3B9C650f7Ae48E");

/// Uniswap v3 QuoterV2 on Sepolia.
///
/// Source: <https://developers.uniswap.org/docs/protocols/v3/deployments/v3-ethereum-deployments>
pub const QUOTER_V2: Address = address!("0xEd1f6473345F45b75F8179591dd5bA1888CF2FB3");

/// Canonical ENS registry. ENS is deployed at the same address on Sepolia and mainnet;
/// UroPay uses it to resolve names to addresses before a confirmation (stage 5.7).
pub const ENS_REGISTRY: Address = address!("0x00000000000C2E074eC69A0dFb2997BA6C7d2e1e");

/// Uniswap v3 factory on Sepolia, needed to find pools by fee tier.
///
/// Source: <https://developers.uniswap.org/docs/protocols/v3/deployments/v3-ethereum-deployments>
pub const UNISWAP_V3_FACTORY: Address = address!("0x0227628f3F023bb0B980b67D528571c95c6DaC1c");

/// ERC-20 `balanceOf(address)` selector, first 4 bytes of `keccak256("balanceOf(address)")`.
pub const BALANCE_OF_SELECTOR: [u8; 4] = [0x70, 0xa0, 0x82, 0x31];

/// Contract address of an ERC-20, or `None` for the native coin.
#[must_use]
pub const fn token_address(token: Token) -> Option<Address> {
    match token {
        Token::Eth => None,
        Token::Usdc => Some(USDC),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{keccak256, Address};

    use super::{
        token_address, BALANCE_OF_SELECTOR, QUOTER_V2, SWAP_ROUTER_02, UNISWAP_V3_FACTORY, USDC,
        WETH9,
    };
    use uropay_core::Token;

    #[test]
    fn every_address_is_non_zero() {
        for (name, address) in [
            ("USDC", USDC),
            ("WETH9", WETH9),
            ("SWAP_ROUTER_02", SWAP_ROUTER_02),
            ("QUOTER_V2", QUOTER_V2),
            ("UNISWAP_V3_FACTORY", UNISWAP_V3_FACTORY),
        ] {
            assert_ne!(
                address,
                Address::ZERO,
                "{name} must not be the zero address"
            );
        }
    }

    #[test]
    fn addresses_are_distinct() {
        let all = [USDC, WETH9, SWAP_ROUTER_02, QUOTER_V2, UNISWAP_V3_FACTORY];
        for (index, left) in all.iter().enumerate() {
            for right in &all[index + 1..] {
                assert_ne!(left, right, "two contracts share one address");
            }
        }
    }

    #[test]
    fn usdc_decimals_match_the_token_definition() {
        // 6 decimals is why `TokenAmount` is scaled by 10^6 for USDC; a mismatch here
        // would silently misprice every balance by six orders of magnitude.
        assert_eq!(Token::Usdc.decimals(), 6);
    }

    #[test]
    fn eth_has_no_contract_address() {
        assert_eq!(token_address(Token::Eth), None);
        assert_eq!(token_address(Token::Usdc), Some(USDC));
    }

    #[test]
    fn balance_of_selector_is_derived_not_guessed() {
        let digest = keccak256(b"balanceOf(address)");
        assert_eq!(&digest[..4], &BALANCE_OF_SELECTOR);
    }
}
