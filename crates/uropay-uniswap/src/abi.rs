//! Minimal Uniswap v3 ABI: selectors, calldata and return data.
//!
//! No generated bindings: the two calls UroPay makes are small enough to encode by hand,
//! and hand-encoding means the calldata is visible and testable. Every selector is
//! derived from the signature with `keccak256` in a unit test, so a typo in a string
//! fails the build instead of sending funds to a wrong function.
//!
//! Sources for the function shapes:
//! - QuoterV2: <https://docs.uniswap.org/contracts/v3/reference/periphery/lens/QuoterV2>
//! - SwapRouter02: <https://docs.uniswap.org/contracts/v3/reference/periphery/SwapRouter02>

use alloy_primitives::{keccak256, Address, U256};

use uropay_core::redact::ExternalText;
use uropay_core::{Error, Result};

/// First four bytes of `keccak256(signature)`.
#[must_use]
pub fn selector(signature: &str) -> [u8; 4] {
    let digest = keccak256(signature.as_bytes());
    [digest[0], digest[1], digest[2], digest[3]]
}

/// The selector of `quoteExactInputSingle((address,address,uint256,uint24,uint160))`.
#[must_use]
pub fn quote_exact_input_single_selector() -> [u8; 4] {
    selector("quoteExactInputSingle((address,address,uint256,uint24,uint160))")
}

/// The selector of `exactInputSingle((address,address,uint24,address,uint256,uint256,uint160))`.
///
/// This is the SwapRouter02 shape: no `deadline` field, it is enforced by `multicall`.
#[must_use]
pub fn exact_input_single_selector() -> [u8; 4] {
    selector("exactInputSingle((address,address,uint24,address,uint256,uint256,uint160))")
}

/// A 32-byte word holding an address, left-padded with twelve zero bytes.
#[must_use]
pub fn word_address(address: Address) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[12..].copy_from_slice(address.as_slice());
    word
}

/// A 32-byte word holding a 256-bit integer.
#[must_use]
pub fn word_u256(value: U256) -> [u8; 32] {
    value.to_be_bytes::<32>()
}

/// A 32-byte word holding a `u32` (`uint24` and `uint32` share the encoding).
#[must_use]
pub fn word_u32(value: u32) -> [u8; 32] {
    word_u256(U256::from(value))
}

/// Calldata for `quoteExactInputSingle`.
#[must_use]
pub fn quote_exact_input_single(
    token_in: Address,
    token_out: Address,
    amount_in: U256,
    fee: u32,
    sqrt_price_limit_x96: U256,
) -> Vec<u8> {
    let mut data = Vec::with_capacity(4 + 5 * 32);
    data.extend_from_slice(&quote_exact_input_single_selector());
    data.extend_from_slice(&word_address(token_in));
    data.extend_from_slice(&word_address(token_out));
    data.extend_from_slice(&word_u256(amount_in));
    data.extend_from_slice(&word_u32(fee));
    data.extend_from_slice(&word_u256(sqrt_price_limit_x96));
    data
}

/// Calldata for `exactInputSingle` in the SwapRouter02 shape.
#[must_use]
pub fn exact_input_single(
    token_in: Address,
    token_out: Address,
    fee: u32,
    recipient: Address,
    amount_in: U256,
    amount_out_min: U256,
    sqrt_price_limit_x96: U256,
) -> Vec<u8> {
    let mut data = Vec::with_capacity(4 + 7 * 32);
    data.extend_from_slice(&exact_input_single_selector());
    data.extend_from_slice(&word_address(token_in));
    data.extend_from_slice(&word_address(token_out));
    data.extend_from_slice(&word_u32(fee));
    data.extend_from_slice(&word_address(recipient));
    data.extend_from_slice(&word_u256(amount_in));
    data.extend_from_slice(&word_u256(amount_out_min));
    data.extend_from_slice(&word_u256(sqrt_price_limit_x96));
    data
}

/// Calldata for `multicall(uint256,bytes[])`.
///
/// SwapRouter02 has no `deadline` field on the swap struct; the deadline comes from this
/// wrapper and the router reverts when the block timestamp passed it.
#[must_use]
pub fn multicall_with_deadline(deadline: u64, calls: &[Vec<u8>]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&selector("multicall(uint256,bytes[])"));
    data.extend_from_slice(&word_u256(U256::from(deadline)));
    // Head: offset of the dynamic array, then its length.
    data.extend_from_slice(&word_u256(U256::from(0x40)));
    data.extend_from_slice(&word_u256(U256::from(calls.len())));

    // Tail: for each element an offset relative to the start of the array data,
    // which begins after the head of element offsets.
    let mut tail = Vec::new();
    let mut offsets = Vec::new();
    let head_len = calls.len() * 32;
    for call in calls {
        offsets.push(head_len + tail.len());
        tail.extend_from_slice(&word_u256(U256::from(call.len())));

        let mut padded = call.clone();
        let padding = (32 - padded.len() % 32) % 32;
        padded.resize(padded.len() + padding, 0);
        tail.extend_from_slice(&padded);
    }

    for offset in offsets {
        data.extend_from_slice(&word_u256(U256::from(offset)));
    }
    data.extend_from_slice(&tail);

    data
}

/// Calldata for `unwrapWETH9(uint256,address)`.
#[must_use]
pub fn unwrap_weth9(amount_min: U256, recipient: Address) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&selector("unwrapWETH9(uint256,address)"));
    data.extend_from_slice(&word_u256(amount_min));
    data.extend_from_slice(&word_address(recipient));
    data
}

/// Calldata for `refundETH()`.
#[must_use]
pub fn refund_eth() -> Vec<u8> {
    selector("refundETH()").to_vec()
}

/// Calldata for ERC-20 `approve(address,uint256)`.
#[must_use]
pub fn approve(spender: Address, amount: U256) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&selector("approve(address,uint256)"));
    data.extend_from_slice(&word_address(spender));
    data.extend_from_slice(&word_u256(amount));
    data
}

/// Calldata for ERC-20 `allowance(address,address)`.
#[must_use]
pub fn allowance(owner: Address, spender: Address) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&selector("allowance(address,address)"));
    data.extend_from_slice(&word_address(owner));
    data.extend_from_slice(&word_address(spender));
    data
}

/// The decoded `quoteExactInputSingle` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuoteReturn {
    /// Amount the pool would send out.
    pub amount_out: U256,
    /// Pool price after the swap.
    pub sqrt_price_x96_after: U256,
    /// How many initialized ticks the swap would cross.
    pub initialized_ticks_crossed: u32,
    /// Gas the swap itself would use, as estimated by the quoter.
    pub gas_estimate: U256,
}

/// Decodes the `quoteExactInputSingle` answer: four ABI words.
///
/// # Errors
///
/// [`Error::RpcMalformed`] for short or non-word data.
pub fn decode_quote(data: &[u8]) -> Result<QuoteReturn> {
    let [amount_out, sqrt_price_x96_after, ticks, gas_estimate] = read_words::<4>(data)?;

    Ok(QuoteReturn {
        amount_out,
        sqrt_price_x96_after,
        initialized_ticks_crossed: u32::try_from(ticks)
            .map_err(|_| malformed("initialized ticks do not fit in u32"))?,
        gas_estimate,
    })
}

/// Reads a single 32-byte word.
///
/// # Errors
///
/// [`Error::RpcMalformed`] for short data.
pub fn decode_u256(data: &[u8]) -> Result<U256> {
    let [value] = read_words::<1>(data)?;
    Ok(value)
}

fn read_words<const N: usize>(data: &[u8]) -> Result<[U256; N]> {
    if data.len() < N * 32 {
        return Err(malformed("return data is shorter than expected"));
    }

    let mut words = [U256::ZERO; N];
    for (index, word) in words.iter_mut().enumerate() {
        *word = U256::from_be_slice(&data[index * 32..(index + 1) * 32]);
    }

    Ok(words)
}

fn malformed(detail: &str) -> Error {
    Error::RpcMalformed {
        detail: ExternalText::new(detail),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{
        allowance, approve, decode_quote, decode_u256, exact_input_single, multicall_with_deadline,
        quote_exact_input_single, refund_eth, selector, unwrap_weth9, word_address, word_u256,
        QuoteReturn,
    };
    use uropay_core::Error;

    fn address() -> Address {
        "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"
            .parse()
            .expect("valid")
    }

    #[test]
    fn selectors_match_the_signature_hashes() {
        assert_eq!(
            selector("transfer(address,uint256)"),
            [0xa9, 0x05, 0x9c, 0xbb]
        );
        assert_eq!(
            selector("approve(address,uint256)"),
            [0x09, 0x5e, 0xa7, 0xb3]
        );
        assert_eq!(
            selector("allowance(address,address)"),
            [0xdd, 0x62, 0xed, 0x3e]
        );
        assert_eq!(selector("refundETH()"), [0x12, 0x21, 0x0e, 0x8a]);
        assert_eq!(
            selector("unwrapWETH9(uint256,address)"),
            [0x49, 0x40, 0x4b, 0x7c]
        );
        assert_eq!(
            super::quote_exact_input_single_selector(),
            [0xc6, 0xa5, 0x02, 0x6a],
            "matches the selector printed by the 3.4 probe"
        );
        assert_eq!(
            super::exact_input_single_selector(),
            [0x04, 0xe4, 0x5a, 0xaf],
            "SwapRouter02 shape without deadline"
        );
        assert_eq!(
            selector("multicall(uint256,bytes[])"),
            [0x5a, 0xe4, 0x01, 0xdc]
        );
    }

    #[test]
    fn a_word_left_pads_an_address_with_twelve_zero_bytes() {
        let word = word_address(address());
        assert_eq!(&word[..12], &[0u8; 12]);
        assert_eq!(&word[12..], address().as_slice());
    }

    #[test]
    fn quote_calldata_is_selector_and_five_words() {
        let data = quote_exact_input_single(
            address(),
            Address::ZERO,
            U256::from(5u8),
            10_000,
            U256::ZERO,
        );
        assert_eq!(&data[..4], &super::quote_exact_input_single_selector());
        assert_eq!(data.len(), 4 + 5 * 32);
        assert_eq!(&data[4..36], &word_address(address()), "tokenIn");
        assert_eq!(&data[36..68], &word_address(Address::ZERO), "tokenOut");
        assert_eq!(&data[68..100], &word_u256(U256::from(5u8)), "amountIn");
        assert_eq!(&data[100..132], &word_u256(U256::from(10_000u32)), "fee");
    }

    #[test]
    fn exact_input_single_calldata_is_selector_and_seven_words() {
        let data = exact_input_single(
            address(),
            Address::ZERO,
            500,
            address(),
            U256::from(1_000_000u64),
            U256::from(900_000u64),
            U256::ZERO,
        );
        assert_eq!(&data[..4], &super::exact_input_single_selector());
        assert_eq!(data.len(), 4 + 7 * 32);
        assert_eq!(&data[4..36], &word_address(address()), "tokenIn first");
        assert_eq!(&data[68..100], &word_u256(U256::from(500u32)), "fee");
        assert_eq!(&data[100..132], &word_address(address()), "recipient");
        assert_eq!(&data[132..164], &word_u256(U256::from(1_000_000u64)));
        assert_eq!(&data[164..196], &word_u256(U256::from(900_000u64)));
    }

    #[test]
    fn multicall_encodes_a_dynamic_array_of_calls() {
        let first = exact_input_single(
            address(),
            Address::ZERO,
            10_000,
            address(),
            U256::from(1u8),
            U256::from(1u8),
            U256::ZERO,
        );
        let second = unwrap_weth9(U256::from(7u8), address());
        let data = multicall_with_deadline(1_700_000_300, &[first.clone(), second.clone()]);

        assert_eq!(&data[..4], &selector("multicall(uint256,bytes[])"));
        assert_eq!(&data[4..36], &word_u256(U256::from(1_700_000_300u64)));
        assert_eq!(
            &data[36..68],
            &word_u256(U256::from(0x40u8)),
            "array offset"
        );
        assert_eq!(&data[68..100], &word_u256(U256::from(2u8)), "array length");

        let first_offset = U256::from_be_slice(&data[100..132]);
        let first_offset: usize = first_offset.try_into().expect("offset");
        let tail_start = 100;
        let first_len =
            U256::from_be_slice(&data[tail_start + first_offset..tail_start + first_offset + 32]);
        let first_len: usize = first_len.try_into().expect("length");
        assert_eq!(first_len, first.len());

        let first_start = tail_start + first_offset + 32;
        assert_eq!(
            &data[first_start..first_start + first.len()],
            first.as_slice()
        );
    }

    #[test]
    fn approve_and_allowance_calldata_shape() {
        let data = approve(address(), U256::from(1_500_000u64));
        assert_eq!(&data[..4], &selector("approve(address,uint256)"));
        assert_eq!(&data[4..36], &word_address(address()));
        assert_eq!(&data[36..68], &word_u256(U256::from(1_500_000u64)));

        let data = allowance(address(), Address::ZERO);
        assert_eq!(&data[..4], &selector("allowance(address,address)"));
        assert_eq!(&data[4..36], &word_address(address()));
        assert_eq!(&data[36..68], &word_address(Address::ZERO));
    }

    #[test]
    fn refund_eth_is_the_bare_selector() {
        assert_eq!(refund_eth(), vec![0x12, 0x21, 0x0e, 0x8a]);
    }

    #[test]
    fn a_real_quote_answer_is_decoded() {
        // Ответ QuoterV2 из прогона 3.4: 1 ETH → USDC, fee tier 10000.
        let amount_out = U256::from_str_radix("0ae6504657", 16).expect("value");
        let mut data = Vec::new();
        data.extend_from_slice(&word_u256(amount_out));
        data.extend_from_slice(&[0u8; 96]);

        let quote = decode_quote(&data).expect("decode");
        assert_eq!(
            quote,
            QuoteReturn {
                amount_out: U256::from_str_radix("0ae6504657", 16).expect("value"),
                sqrt_price_x96_after: U256::ZERO,
                initialized_ticks_crossed: 0,
                gas_estimate: U256::ZERO,
            }
        );
        assert_eq!(quote.amount_out, U256::from(46_813_693_527u64));
    }

    #[test]
    fn short_return_data_is_refused() {
        assert!(matches!(
            decode_quote(&[0u8; 64]),
            Err(Error::RpcMalformed { .. })
        ));
        assert!(matches!(decode_u256(&[]), Err(Error::RpcMalformed { .. })));
    }
}
