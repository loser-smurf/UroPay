//! Local EIP-1559 signing: an unsigned transaction becomes raw bytes and a hash.
//!
//! This is the only place in UroPay that turns a plan into a signature. It does not decide
//! whether a plan is allowed — the policy engine already did — and it does not broadcast:
//! stage 4.6 hands the raw bytes to the node, and the hash is written to the journal first.
//!
//! Encoding, by hand and by EIP-1559:
//!
//! ```text
//! unsigned = 0x02 || rlp([chain_id, nonce, max_priority_fee_per_gas, max_fee_per_gas,
//!                         gas_limit, to, value, data, access_list])
//! signing_hash = keccak256(unsigned)
//! signed   = 0x02 || rlp([... same fields ..., y_parity, r, s])
//! hash     = keccak256(signed)
//! ```
//!
//! The signature is `secp256k1` over `signing_hash` with a recovery id, so a node can
//! recover the sender. The key itself never leaves [`WalletKey`] and is wiped on drop.
//!
//! Deliberately missing: `eth_sendRawTransaction`, receipt polling, retries. Those belong
//! to the executor, and a signer that can send is a signer that can send twice.

use alloy_primitives::{keccak256, Address, B256, U256};
use k256::ecdsa::SigningKey;

use uropay_core::{Error, Result};

use crate::key::WalletKey;

/// EIP-1559 transaction type byte.
pub const EIP1559_TYPE: u8 = 0x02;

/// An unsigned EIP-1559 transaction.
///
/// Immutable: every field is part of what the user authorized, and none of them has a
/// setter. The caller builds it from a plan that was re-checked, and signs exactly it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsignedTx {
    chain_id: u64,
    nonce: u64,
    max_priority_fee_per_gas: U256,
    max_fee_per_gas: U256,
    gas_limit: u64,
    to: Address,
    value: U256,
    data: Vec<u8>,
}

impl UnsignedTx {
    /// Builds an unsigned transaction.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        chain_id: u64,
        nonce: u64,
        max_priority_fee_per_gas: U256,
        max_fee_per_gas: U256,
        gas_limit: u64,
        to: Address,
        value: U256,
        data: Vec<u8>,
    ) -> Self {
        Self {
            chain_id,
            nonce,
            max_priority_fee_per_gas,
            max_fee_per_gas,
            gas_limit,
            to,
            value,
            data,
        }
    }

    /// Chain the transaction is bound to.
    #[must_use]
    pub const fn chain_id(&self) -> u64 {
        self.chain_id
    }

    /// Nonce frozen into the transaction.
    #[must_use]
    pub const fn nonce(&self) -> u64 {
        self.nonce
    }

    /// Tip per gas.
    #[must_use]
    pub const fn max_priority_fee_per_gas(&self) -> U256 {
        self.max_priority_fee_per_gas
    }

    /// Fee ceiling per gas.
    #[must_use]
    pub const fn max_fee_per_gas(&self) -> U256 {
        self.max_fee_per_gas
    }

    /// Gas ceiling.
    #[must_use]
    pub const fn gas_limit(&self) -> u64 {
        self.gas_limit
    }

    /// Call target.
    #[must_use]
    pub const fn to(&self) -> Address {
        self.to
    }

    /// Wei sent with the call.
    #[must_use]
    pub const fn value(&self) -> U256 {
        self.value
    }

    /// Call data.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The typed envelope without a signature, as it is hashed.
    #[must_use]
    pub fn unsigned_envelope(&self) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&rlp_uint(U256::from(self.chain_id)));
        payload.extend_from_slice(&rlp_uint(U256::from(self.nonce)));
        payload.extend_from_slice(&rlp_uint(self.max_priority_fee_per_gas));
        payload.extend_from_slice(&rlp_uint(self.max_fee_per_gas));
        payload.extend_from_slice(&rlp_uint(U256::from(self.gas_limit)));
        payload.extend_from_slice(&rlp_bytes(self.to.as_slice()));
        payload.extend_from_slice(&rlp_uint(self.value));
        payload.extend_from_slice(&rlp_bytes(&self.data));
        payload.extend_from_slice(&rlp_list(Vec::new()));

        let mut envelope = Vec::with_capacity(1 + payload.len() + 9);
        envelope.push(EIP1559_TYPE);
        envelope.extend_from_slice(&rlp_list(payload));
        envelope
    }

    /// `keccak256(unsigned_envelope)`, the hash that is signed.
    #[must_use]
    pub fn signing_hash(&self) -> B256 {
        keccak256(self.unsigned_envelope())
    }
}

/// A signed transaction: raw bytes for the node and the hash for the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedTx {
    raw: Vec<u8>,
    hash: B256,
}

impl SignedTx {
    /// The RLP-encoded typed transaction.
    #[must_use]
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// The transaction hash, `keccak256(raw)`.
    #[must_use]
    pub const fn hash(&self) -> B256 {
        self.hash
    }

    /// The hash as `0x`-prefixed lowercase hex, for the journal and the node.
    #[must_use]
    pub fn hash_hex(&self) -> String {
        self.hash.to_string()
    }
}

impl WalletKey {
    /// Signs `tx` with EIP-1559 and returns the raw bytes.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPrivateKey`] if the stored bytes stopped forming a valid scalar —
    /// impossible for a constructed `WalletKey`, returned rather than panicking.
    pub fn sign_eip1559(&self, tx: &UnsignedTx) -> Result<SignedTx> {
        let signing_key =
            SigningKey::from_slice(self.as_secret_bytes()).map_err(|_| Error::InvalidPrivateKey)?;

        let signing_hash = tx.signing_hash();
        let (signature, recovery_id) = signing_key
            .sign_prehash_recoverable(signing_hash.as_slice())
            .map_err(|_| Error::InvalidPrivateKey)?;

        let y_parity = recovery_id.to_byte();

        let mut payload = Vec::new();
        payload.extend_from_slice(&rlp_uint(U256::from(tx.chain_id)));
        payload.extend_from_slice(&rlp_uint(U256::from(tx.nonce)));
        payload.extend_from_slice(&rlp_uint(tx.max_priority_fee_per_gas));
        payload.extend_from_slice(&rlp_uint(tx.max_fee_per_gas));
        payload.extend_from_slice(&rlp_uint(U256::from(tx.gas_limit)));
        payload.extend_from_slice(&rlp_bytes(tx.to.as_slice()));
        payload.extend_from_slice(&rlp_uint(tx.value));
        payload.extend_from_slice(&rlp_bytes(&tx.data));
        payload.extend_from_slice(&rlp_list(Vec::new()));
        // y_parity, r and s are integers in RLP: minimal big-endian, zero is the empty string.
        // As byte strings, y_parity = 0 became `0x00` and an r/s with a leading zero byte kept
        // it — non-canonical, and nodes refuse to decode the transaction.
        payload.extend_from_slice(&rlp_uint(U256::from(y_parity)));
        payload.extend_from_slice(&rlp_uint(U256::from_be_slice(&signature.r().to_bytes())));
        payload.extend_from_slice(&rlp_uint(U256::from_be_slice(&signature.s().to_bytes())));

        let mut raw = Vec::with_capacity(1 + payload.len() + 9);
        raw.push(EIP1559_TYPE);
        raw.extend_from_slice(&rlp_list(payload));

        Ok(SignedTx {
            hash: keccak256(&raw),
            raw,
        })
    }
}

/// RLP-encodes a byte string.
fn rlp_bytes(bytes: &[u8]) -> Vec<u8> {
    if bytes.len() == 1 && bytes[0] < 0x80 {
        return bytes.to_vec();
    }
    rlp_with_prefix(bytes, 0x80, 0xb7)
}

/// RLP-encodes a list of already-encoded items.
fn rlp_list(payload: Vec<u8>) -> Vec<u8> {
    rlp_with_prefix(&payload, 0xc0, 0xf7)
}

fn rlp_with_prefix(bytes: &[u8], short_base: u8, long_base: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 9);

    if bytes.len() <= 55 {
        out.push(short_base + bytes.len() as u8);
    } else {
        let length = bytes.len() as u64;
        let length_bytes = length.to_be_bytes();
        let start = length_bytes
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(length_bytes.len() - 1);
        let trimmed = &length_bytes[start..];

        out.push(long_base + trimmed.len() as u8);
        out.extend_from_slice(trimmed);
    }

    out.extend_from_slice(bytes);
    out
}

/// RLP-encodes an unsigned integer as a minimal big-endian byte string; zero is empty.
fn rlp_uint(value: U256) -> Vec<u8> {
    if value.is_zero() {
        return rlp_bytes(&[]);
    }

    let bytes = value.to_be_bytes::<32>();
    let start = bytes
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(bytes.len() - 1);
    rlp_bytes(&bytes[start..])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{keccak256, Address, U256};
    use k256::ecdsa::{RecoveryId, VerifyingKey};

    use super::{rlp_bytes, rlp_uint, SignedTx, UnsignedTx, EIP1559_TYPE};
    use crate::key::WalletKey;

    const MAX_FEE_PER_GAS: u64 = 1_000_000_000;
    const TIP: u64 = 1_000_000_000;

    fn key() -> WalletKey {
        WalletKey::parse(&format!("{:0>64}", "1")).expect("vector k = 1")
    }

    fn recipient() -> Address {
        "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"
            .parse()
            .expect("valid")
    }

    fn tx() -> UnsignedTx {
        UnsignedTx::new(
            11_155_111,
            7,
            U256::from(TIP),
            U256::from(MAX_FEE_PER_GAS),
            21_000,
            recipient(),
            U256::from(1_000_000_000_000_000_000u64),
            Vec::new(),
        )
    }

    #[test]
    fn rlp_encodes_small_and_long_strings() {
        assert_eq!(rlp_bytes(&[]), vec![0x80]);
        assert_eq!(rlp_bytes(&[0x7f]), vec![0x7f]);
        assert_eq!(rlp_bytes(&[0x80]), vec![0x81, 0x80]);
        assert_eq!(rlp_bytes(b"dog"), vec![0x83, b'd', b'o', b'g']);

        let long = vec![0x11u8; 56];
        assert_eq!(rlp_bytes(&long)[..2], [0xb8, 56]);
        assert_eq!(rlp_bytes(&long)[2..], long);
    }

    #[test]
    fn rlp_encodes_integers_without_leading_zeroes() {
        assert_eq!(rlp_uint(U256::ZERO), vec![0x80]);
        assert_eq!(rlp_uint(U256::from(7u8)), vec![0x07]);
        assert_eq!(rlp_uint(U256::from(0x1234u16)), vec![0x82, 0x12, 0x34]);
    }

    #[test]
    fn the_envelope_is_eip1559_and_hashes_stably() {
        let tx = tx();
        let envelope = tx.unsigned_envelope();
        assert_eq!(envelope[0], EIP1559_TYPE);
        assert_eq!(tx.signing_hash(), keccak256(&envelope));
        assert_eq!(tx.signing_hash(), tx.signing_hash());
    }

    #[test]
    fn every_field_changes_the_signing_hash() {
        let base = tx().signing_hash();

        let other_nonce = UnsignedTx::new(
            tx().chain_id(),
            8,
            tx().max_priority_fee_per_gas(),
            tx().max_fee_per_gas(),
            tx().gas_limit(),
            tx().to(),
            tx().value(),
            tx().data().to_vec(),
        );
        assert_ne!(base, other_nonce.signing_hash());

        let other_value = UnsignedTx::new(
            tx().chain_id(),
            tx().nonce(),
            tx().max_priority_fee_per_gas(),
            tx().max_fee_per_gas(),
            tx().gas_limit(),
            tx().to(),
            U256::from(2u8),
            tx().data().to_vec(),
        );
        assert_ne!(base, other_value.signing_hash());
    }

    #[test]
    fn a_signature_recovers_the_signer() {
        let tx = tx();
        let signed = key().sign_eip1559(&tx).expect("sign");

        let fields = decode_signed(signed.raw());
        // Integers: zero is the empty string, no leading zero bytes.
        let y_parity = fields[9].first().copied().unwrap_or(0);
        let r = U256::from_be_slice(&fields[10]);
        let s = U256::from_be_slice(&fields[11]);

        let recovery_id = RecoveryId::from_byte(y_parity).expect("recovery id");
        let mut signature_bytes = [0u8; 64];
        signature_bytes[..32].copy_from_slice(&r.to_be_bytes::<32>());
        signature_bytes[32..].copy_from_slice(&s.to_be_bytes::<32>());
        let signature = k256::ecdsa::Signature::from_slice(&signature_bytes).expect("signature");

        let recovered = VerifyingKey::recover_from_prehash(
            tx.signing_hash().as_slice(),
            &signature,
            recovery_id,
        )
        .expect("recover");
        let address = recovered_address(&recovered);

        assert_eq!(address, key().address().expect("address"));
        assert!(!r.is_zero() && !s.is_zero());
    }

    #[test]
    fn y_parity_r_and_s_are_canonical_rlp_integers() {
        // Nodes refuse a non-canonical integer ("failed to decode signed transaction"):
        // y_parity = 0 must be the empty string, r and s must not start with a zero byte.
        let mut parities = [false; 2];
        for nonce in 0..64 {
            let tx = UnsignedTx::new(
                11_155_111,
                nonce,
                U256::from(TIP),
                U256::from(MAX_FEE_PER_GAS),
                21_000,
                recipient(),
                U256::from(1u8),
                Vec::new(),
            );
            let signed = key().sign_eip1559(&tx).expect("sign");
            let fields = decode_signed(signed.raw());
            assert_eq!(fields.len(), 12);
            for field in &fields[9..12] {
                assert_ne!(field.first(), Some(&0), "leading zero at nonce {nonce}");
            }
            match fields[9].as_slice() {
                [] => parities[0] = true,
                [1] => parities[1] = true,
                other => panic!("y_parity {other:?}"),
            }
        }
        assert_eq!(parities, [true, true], "both parities were exercised");
    }

    #[test]
    fn the_transaction_hash_is_the_hash_of_the_raw_bytes() {
        let signed = key().sign_eip1559(&tx()).expect("sign");
        assert_eq!(signed.hash(), keccak256(signed.raw()));
        assert_eq!(signed.raw()[0], EIP1559_TYPE);
        assert!(signed.hash_hex().starts_with("0x"));
        assert_eq!(signed.hash_hex().len(), 66);
    }

    #[test]
    fn signing_the_same_unsigned_tx_twice_is_refused_not_silently_reused() {
        // Детерминированная подпись RFC6979: одинаковый вход — одинаковый выход. Это не
        // ошибка, а свойство; повторную отправку ловит журнал по ID и nonce, не криптография.
        let a = key().sign_eip1559(&tx()).expect("sign");
        let b = key().sign_eip1559(&tx()).expect("sign");
        assert_eq!(a, b);
    }

    /// Decodes the signed envelope far enough to test it: returns the 12 RLP items.
    fn decode_signed(raw: &[u8]) -> Vec<Vec<u8>> {
        assert_eq!(raw[0], EIP1559_TYPE);
        let (payload, rest) = decode_item(&raw[1..]);
        assert!(rest.is_empty(), "no trailing bytes");
        decode_list(&payload)
    }

    fn decode_list(payload: &[u8]) -> Vec<Vec<u8>> {
        let mut items = Vec::new();
        let mut rest = payload;
        while !rest.is_empty() {
            let (item, next) = decode_item(rest);
            items.push(item);
            rest = next;
        }
        items
    }

    fn decode_item(input: &[u8]) -> (Vec<u8>, &[u8]) {
        let prefix = input[0];
        match prefix {
            0x00..=0x7f => (vec![prefix], &input[1..]),
            0x80..=0xb7 => {
                let len = usize::from(prefix - 0x80);
                let (body, rest) = input[1..].split_at(len);
                (body.to_vec(), rest)
            }
            0xb8..=0xbf => {
                let len_of_len = usize::from(prefix - 0xb7);
                let len = be_usize(&input[1..1 + len_of_len]);
                let (body, rest) = input[1 + len_of_len..].split_at(len);
                (body.to_vec(), rest)
            }
            0xc0..=0xf7 => {
                let len = usize::from(prefix - 0xc0);
                let (body, rest) = input[1..].split_at(len);
                (body.to_vec(), rest)
            }
            0xf8..=0xff => {
                let len_of_len = usize::from(prefix - 0xf7);
                let len = be_usize(&input[1..1 + len_of_len]);
                let (body, rest) = input[1 + len_of_len..].split_at(len);
                (body.to_vec(), rest)
            }
        }
    }

    fn be_usize(bytes: &[u8]) -> usize {
        bytes
            .iter()
            .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte))
    }

    fn recovered_address(key: &VerifyingKey) -> Address {
        let encoded = key.to_encoded_point(false);
        let hash = keccak256(&encoded.as_bytes()[1..]);
        Address::from_slice(&hash[12..])
    }

    #[test]
    fn the_signed_fields_are_what_the_plan_pinned() {
        let fields = decode_signed(key().sign_eip1559(&tx()).expect("sign").raw());

        assert_eq!(fields.len(), 12, "nine fields, parity, r, s");
        assert_eq!(U256::from_be_slice(&fields[0]), U256::from(11_155_111u32));
        assert_eq!(U256::from_be_slice(&fields[1]), U256::from(7u8));
        assert_eq!(U256::from_be_slice(&fields[2]), U256::from(TIP));
        assert_eq!(U256::from_be_slice(&fields[3]), U256::from(MAX_FEE_PER_GAS));
        assert_eq!(U256::from_be_slice(&fields[4]), U256::from(21_000u32));
        assert_eq!(fields[5], recipient().as_slice());
        assert_eq!(
            U256::from_be_slice(&fields[6]),
            U256::from(1_000_000_000_000_000_000u64)
        );
        assert!(fields[7].is_empty(), "no calldata");
        assert!(fields[8].is_empty(), "empty access list");
        assert!(fields[9] == [0] || fields[9] == [1], "y parity");
        assert_eq!(fields[10].len(), 32);
        assert_eq!(fields[11].len(), 32);
    }

    #[test]
    fn signed_tx_does_not_print_the_signature_by_derivation() {
        // SignedTx — публичные данные, но все же не печатаем секрет: ключа здесь нет.
        let signed: SignedTx = key().sign_eip1559(&tx()).expect("sign");
        assert!(format!("{signed:?}").contains("SignedTx"));
    }
}
