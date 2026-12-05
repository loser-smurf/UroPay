//! Minimal Ethereum JSON-RPC client for Sepolia.
//!
//! Deliberately thin: plain JSON-RPC over HTTPS, no provider abstraction. What matters
//! here is not features but the two guarantees the rest of UroPay relies on:
//!
//! 1. **Sepolia or nothing.** [`ChainClient::connect`] asks the node for `eth_chainId` and
//!    refuses to build if the answer is not `11155111`. [`ChainClient::ensure_sepolia`]
//!    repeats that check before anything is signed (stage 4.5).
//! 2. **No secrets in errors.** Transport failures become [`Error::RpcUnavailable`] with no
//!    detail at all; node messages become [`Error::RpcRejected`] with the text scrubbed by
//!    `redact::ExternalText`. An endpoint with an API key in the path cannot leak through
//!    an error, a log or a `Debug` of this client.
//!
//! Reads only: balance, nonce, fees. Nothing here signs or sends a transaction.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alloy_primitives::{Address, U256};
use serde::Deserialize;
use serde_json::{json, Value};

use uropay_core::chain::ChainId;
use uropay_core::config::validate_rpc_url;
use uropay_core::redact::ExternalText;
use uropay_core::{Error, Result, Token, TokenAmount};

use crate::contracts::{self, BALANCE_OF_SELECTOR};

/// How long one RPC request may take before it counts as a transport failure.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Balances and nonce of one address, read in a single call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holdings {
    /// Native ETH balance.
    pub eth: TokenAmount,
    /// USDC balance.
    pub usdc: TokenAmount,
    /// Transaction count of the address, used as the next nonce.
    pub nonce: u64,
}

/// A mined transaction receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    /// `true` for a successful transaction, `false` for a revert.
    pub status: bool,
    /// Block the transaction was included in.
    pub block_number: u64,
}

/// EIP-1559 fee parameters for the next transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fees {
    /// Ceiling the user is willing to pay per gas.
    pub max_fee_per_gas: U256,
    /// Tip paid to the validator per gas.
    pub max_priority_fee_per_gas: U256,
    /// Base fee of the latest block, the part burned by the protocol.
    pub base_fee_per_gas: U256,
}

/// Read-only Sepolia client.
pub struct ChainClient {
    http: reqwest::Client,
    /// Endpoint, never printed: a keyed RPC URL is a secret.
    endpoint: String,
    chain: ChainId,
    next_id: AtomicU64,
}

impl fmt::Debug for ChainClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ChainClient({}, <endpoint>)", self.chain)
    }
}

impl ChainClient {
    /// Connects to `endpoint` and verifies the chain ID.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRpcUrl`] for a non-HTTPS endpoint or one with embedded credentials;
    /// - [`Error::RpcUnavailable`] if the node does not answer;
    /// - [`Error::RpcRejected`] if the node answers with an error;
    /// - [`Error::UnsupportedNetwork`] if the chain ID is not Sepolia.
    pub async fn connect(endpoint: &str) -> Result<Self> {
        validate_rpc_url(endpoint)?;

        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| Error::RpcUnavailable)?;

        let client = Self {
            http,
            endpoint: endpoint.trim().to_owned(),
            chain: ChainId::SEPOLIA,
            next_id: AtomicU64::new(1),
        };

        let chain = client.ensure_sepolia().await?;
        Ok(Self { chain, ..client })
    }

    /// Chain this client is bound to, always Sepolia.
    #[must_use]
    pub const fn chain(&self) -> ChainId {
        self.chain
    }

    /// Re-reads `eth_chainId` and refuses anything but Sepolia.
    ///
    /// Called again before signing: a node that was Sepolia at startup must still be
    /// Sepolia when a transaction is about to be authorized.
    ///
    /// # Errors
    ///
    /// [`Error::UnsupportedNetwork`] for any other chain, plus the transport errors of
    /// [`ChainClient::connect`].
    pub async fn ensure_sepolia(&self) -> Result<ChainId> {
        let value = self.call("eth_chainId", json!([])).await?;
        let raw = parse_quantity(text_of(&value)?)?;
        let chain_id: u64 = raw
            .try_into()
            .map_err(|_| malformed("chain id does not fit in u64"))?;
        ChainId::ensure(chain_id)
    }

    /// Native ETH balance.
    ///
    /// # Errors
    ///
    /// Transport and protocol errors; see [`ChainClient::connect`].
    pub async fn eth_balance(&self, owner: Address) -> Result<TokenAmount> {
        let value = self
            .call("eth_getBalance", json!([owner.to_string(), "latest"]))
            .await?;
        let wei = parse_quantity(text_of(&value)?)?;
        Ok(TokenAmount::from_base_units(Token::Eth, wei))
    }

    /// USDC balance, read with `balanceOf` on the Sepolia USDC contract.
    ///
    /// # Errors
    ///
    /// Transport and protocol errors; see [`ChainClient::connect`].
    pub async fn usdc_balance(&self, owner: Address) -> Result<TokenAmount> {
        let call = json!([
            {
                "to": contracts::USDC.to_string(),
                "data": balance_of_calldata(owner),
            },
            "latest"
        ]);
        let value = self.call("eth_call", call).await?;
        let amount = parse_quantity(text_of(&value)?)?;
        Ok(TokenAmount::from_base_units(Token::Usdc, amount))
    }

    /// Balance of any supported token.
    ///
    /// # Errors
    ///
    /// Same as [`ChainClient::eth_balance`] and [`ChainClient::usdc_balance`].
    pub async fn token_balance(&self, token: Token, owner: Address) -> Result<TokenAmount> {
        match token {
            Token::Eth => self.eth_balance(owner).await,
            Token::Usdc => self.usdc_balance(owner).await,
        }
    }

    /// Transaction count of `owner` at the `pending` block, which is the next nonce.
    ///
    /// # Errors
    ///
    /// Transport and protocol errors; see [`ChainClient::connect`].
    pub async fn nonce(&self, owner: Address) -> Result<u64> {
        let value = self
            .call(
                "eth_getTransactionCount",
                json!([owner.to_string(), "pending"]),
            )
            .await?;
        parse_quantity(text_of(&value)?)?
            .try_into()
            .map_err(|_| malformed("nonce does not fit in u64"))
    }

    /// EIP-1559 fee parameters.
    ///
    /// If the node does not support `eth_maxPriorityFeePerGas`, `eth_gasPrice` is used as
    /// the tip. That overpays rather than underpays, and the fallback is documented rather
    /// than silent.
    ///
    /// # Errors
    ///
    /// [`Error::Overflow`] if the computed ceiling does not fit in 256 bits, plus the
    /// transport errors of [`ChainClient::connect`].
    pub async fn fees(&self) -> Result<Fees> {
        // Independent reads: sent together, one round trip instead of two.
        let (base_fee_per_gas, max_priority_fee_per_gas) =
            tokio::try_join!(self.base_fee_per_gas(), self.max_priority_fee_per_gas())?;

        let max_fee_per_gas = base_fee_per_gas
            .checked_mul(U256::from(2))
            .and_then(|doubled| doubled.checked_add(max_priority_fee_per_gas))
            .ok_or(Error::Overflow)?;

        Ok(Fees {
            max_fee_per_gas,
            max_priority_fee_per_gas,
            base_fee_per_gas,
        })
    }

    /// Reads a contract with `eth_call` and returns the raw return data.
    ///
    /// `from` and `value` are included only when they are meaningful: a read-only call
    /// usually has neither, while a simulation of a swap needs both, because allowance
    /// and balance checks depend on the sender.
    ///
    /// # Errors
    ///
    /// [`Error::RpcRejected`] with scrubbed detail when the call reverts (the node returns
    /// an error for a reverted `eth_call`), plus the transport errors of
    /// [`ChainClient::connect`].
    /// `eth_getCode`, used to prove a token address is a contract.
    ///
    /// # Errors
    ///
    /// [`Error::RpcUnavailable`] / [`Error::RpcRejected`] / [`Error::RpcMalformed`].
    pub async fn code_at(&self, address: Address) -> Result<Vec<u8>> {
        let result = self
            .call("eth_getCode", json!([address.to_checksum(None), "latest"]))
            .await?;
        decode_hex_data(text_of(&result)?)
    }

    pub async fn eth_call(
        &self,
        from: Option<Address>,
        to: Address,
        value: U256,
        data: &[u8],
    ) -> Result<Vec<u8>> {
        let tx = tx_object(from, to, value, data);
        let result = self.call("eth_call", json!([tx, "latest"])).await?;
        decode_hex_data(text_of(&result)?)
    }

    /// `eth_estimateGas` for one call.
    ///
    /// # Errors
    ///
    /// Same as [`ChainClient::eth_call`]; a revert becomes [`Error::RpcRejected`].
    pub async fn eth_estimate_gas(
        &self,
        from: Address,
        to: Address,
        value: U256,
        data: &[u8],
    ) -> Result<u64> {
        let tx = tx_object(Some(from), to, value, data);
        let result = self.call("eth_estimateGas", json!([tx])).await?;
        parse_quantity(text_of(&result)?)?
            .try_into()
            .map_err(|_| malformed("gas estimate does not fit in u64"))
    }

    /// Broadcasts an already signed transaction and returns its hash.
    ///
    /// The client does not sign and does not build the transaction: raw bytes come from
    /// `uropay-signer`, and the executor writes the hash to the journal before calling this.
    ///
    /// # Errors
    ///
    /// [`Error::RpcRejected`] with scrubbed detail when the node refuses, plus transport
    /// errors. An ambiguous transport failure is the caller's problem to resolve by hash.
    pub async fn eth_send_raw_transaction(&self, raw: &[u8]) -> Result<String> {
        let result = self
            .call("eth_sendRawTransaction", json!([hex_data(raw)]))
            .await?;
        Ok(text_of(&result)?.to_owned())
    }

    /// The receipt of `hash`, or `None` while the transaction is unknown or pending.
    ///
    /// # Errors
    ///
    /// [`Error::RpcMalformed`] if the node answers with something that is not a receipt,
    /// plus transport errors.
    pub async fn transaction_receipt(&self, hash: &str) -> Result<Option<Receipt>> {
        let result = self
            .call("eth_getTransactionReceipt", json!([hash]))
            .await?;
        if result.is_null() {
            return Ok(None);
        }

        let status = result
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("receipt has no status"))?;
        let status = !parse_quantity(status)?.is_zero();

        let block_number = match result.get("blockNumber").and_then(Value::as_str) {
            Some(text) => parse_quantity(text)?
                .try_into()
                .map_err(|_| malformed("block number does not fit in u64"))?,
            None => return Err(malformed("receipt has no block number")),
        };

        Ok(Some(Receipt {
            status,
            block_number,
        }))
    }

    /// Whether the node knows `hash` at all, without needing a receipt.
    ///
    /// # Errors
    ///
    /// Transport errors only; a malformed envelope is [`Error::RpcMalformed`].
    pub async fn transaction_known(&self, hash: &str) -> Result<bool> {
        let result = self.call("eth_getTransactionByHash", json!([hash])).await?;
        Ok(!result.is_null())
    }

    /// Balances and nonce of one address.
    ///
    /// # Errors
    ///
    /// Transport and protocol errors; see [`ChainClient::connect`].
    pub async fn holdings(&self, owner: Address) -> Result<Holdings> {
        // Independent reads: sent together, one round trip instead of three. They were never
        // one atomic snapshot; every value is re-read after the confirmation anyway.
        let (eth, usdc, nonce) = tokio::try_join!(
            self.eth_balance(owner),
            self.usdc_balance(owner),
            self.nonce(owner)
        )?;
        Ok(Holdings { eth, usdc, nonce })
    }

    async fn base_fee_per_gas(&self) -> Result<U256> {
        let block = self
            .call("eth_getBlockByNumber", json!(["latest", false]))
            .await?;
        match block.get("baseFeePerGas").and_then(Value::as_str) {
            Some(text) => parse_quantity(text),
            // Pre-London block or a node without the field: no base fee to account for.
            None => Ok(U256::ZERO),
        }
    }

    async fn max_priority_fee_per_gas(&self) -> Result<U256> {
        match self.call("eth_maxPriorityFeePerGas", json!([])).await {
            Ok(value) => parse_quantity(text_of(&value)?),
            Err(Error::RpcRejected { .. } | Error::RpcMalformed { .. }) => {
                let value = self.call("eth_gasPrice", json!([])).await?;
                parse_quantity(text_of(&value)?)
            }
            Err(other) => Err(other),
        }
    }

    /// One JSON-RPC call: build, post, unwrap the envelope.
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = serde_json::to_vec(&Request {
            jsonrpc: "2.0",
            id,
            method,
            params,
        })
        .map_err(|_| malformed("request could not be serialized"))?;

        let response = self
            .http
            .post(&self.endpoint)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| Error::RpcUnavailable)?;

        let bytes = response.bytes().await.map_err(|_| Error::RpcUnavailable)?;
        // A web page (an explorer such as sepolia.etherscan.io) instead of a node: say so,
        // rather than showing its HTML.
        if bytes.trim_ascii_start().starts_with(b"<") {
            return Err(Error::RpcNotJsonRpc);
        }

        let parsed: Response = serde_json::from_slice(&bytes).map_err(|_| {
            malformed(&format!(
                "not a JSON-RPC envelope: {}",
                String::from_utf8_lossy(&bytes)
            ))
        })?;

        if let Some(error) = parsed.error {
            return Err(Error::RpcRejected {
                code: error.code,
                detail: ExternalText::new(&error.message),
            });
        }

        parsed
            .result
            .ok_or_else(|| malformed("response contains neither result nor error"))
    }
}

#[derive(serde::Serialize)]
struct Request<'a> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    params: Value,
}

#[derive(Deserialize)]
struct Response {
    result: Option<Value>,
    error: Option<RpcErrorPayload>,
}

#[derive(Deserialize)]
struct RpcErrorPayload {
    code: i64,
    message: String,
}

fn malformed(detail: &str) -> Error {
    Error::RpcMalformed {
        detail: ExternalText::new(detail),
    }
}

/// The `result` field as a string, as every read method above expects.
fn text_of(value: &Value) -> Result<&str> {
    value
        .as_str()
        .ok_or_else(|| malformed("result is not a string"))
}

/// Parses a `0x`-prefixed hex quantity into a 256-bit integer.
fn parse_quantity(text: &str) -> Result<U256> {
    let body = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| malformed("quantity is not 0x-prefixed"))?;

    if body.is_empty() || body.len() > 64 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(malformed("quantity is not valid hex"));
    }

    U256::from_str_radix(body, 16).map_err(|_| malformed("quantity does not fit in 256 bits"))
}

/// A JSON-RPC transaction object for `eth_call` / `eth_estimateGas`.
fn tx_object(from: Option<Address>, to: Address, value: U256, data: &[u8]) -> Value {
    let mut tx = json!({
        "to": to.to_string(),
        "data": hex_data(data),
    });

    if let Some(from) = from {
        tx["from"] = Value::String(from.to_string());
    }
    if !value.is_zero() {
        tx["value"] = Value::String(format!("0x{value:x}"));
    }

    tx
}

/// `0x`-prefixed lowercase hex of `bytes`.
fn hex_data(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(2 + 2 * bytes.len());
    out.push_str("0x");
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decodes `0x`-prefixed hex return data, including the empty `0x` answer.
fn decode_hex_data(text: &str) -> Result<Vec<u8>> {
    let body = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| malformed("return data is not 0x-prefixed"))?;

    if body.len() % 2 != 0 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(malformed("return data is not valid hex"));
    }

    let mut bytes = Vec::with_capacity(body.len() / 2);
    for chunk in body.as_bytes().chunks_exact(2) {
        let [high, low] = chunk else {
            return Err(malformed("return data is not valid hex"));
        };
        let high = (*high as char)
            .to_digit(16)
            .ok_or_else(|| malformed("return data is not valid hex"))?;
        let low = (*low as char)
            .to_digit(16)
            .ok_or_else(|| malformed("return data is not valid hex"))?;
        bytes.push(((high << 4) | low) as u8);
    }

    Ok(bytes)
}

/// ABI calldata for `balanceOf(address)`.
fn balance_of_calldata(owner: Address) -> String {
    let mut bytes = Vec::with_capacity(4 + 32);
    bytes.extend_from_slice(&BALANCE_OF_SELECTOR);
    bytes.extend_from_slice(&[0u8; 12]);
    bytes.extend_from_slice(owner.as_slice());

    use std::fmt::Write as _;
    let mut out = String::with_capacity(2 + 2 * bytes.len());
    out.push_str("0x");
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{balance_of_calldata, parse_quantity, ChainClient};
    use uropay_core::Error;

    #[test]
    fn parses_hex_quantities() {
        assert_eq!(parse_quantity("0x0").expect("zero"), U256::ZERO);
        assert_eq!(parse_quantity("0x1").expect("one"), U256::from(1));
        assert_eq!(
            parse_quantity("0xde0b6b3a7640000").expect("1 ETH in wei"),
            U256::from(1_000_000_000_000_000_000u64),
        );
        assert_eq!(
            parse_quantity("0x0000000000000000000000000000000000000000000000000000000000000001")
                .expect("32-byte ABI word with leading zeros"),
            U256::from(1),
        );
    }

    #[test]
    fn rejects_broken_quantities() {
        for bad in ["", "1", "0x", "0xzz", "0x1_0", "0x 1"] {
            assert!(
                matches!(parse_quantity(bad), Err(Error::RpcMalformed { .. })),
                "expected rejection of {bad:?}"
            );
        }
        assert!(matches!(
            parse_quantity(&format!("0x{}", "f".repeat(65))),
            Err(Error::RpcMalformed { .. })
        ));
    }

    #[test]
    fn balance_of_calldata_has_selector_and_padded_address() {
        let owner: Address = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"
            .parse()
            .expect("valid address");
        let calldata = balance_of_calldata(owner);

        assert_eq!(&calldata[..10], "0x70a08231", "selector");
        assert_eq!(calldata.len(), 2 + 72, "0x + 4 + 32 bytes");
        assert_eq!(&calldata[10..34], "0".repeat(24), "12-byte left padding");
        assert!(calldata.ends_with("d8da6bf26964af9d7eed9e03e53415d37aa96045"));
    }

    #[tokio::test]
    async fn a_dead_endpoint_is_a_transport_error_not_a_panic() {
        // Локальный порт, который никто не слушает: соединение отклоняется сразу, средства
        // не тратятся, внешняя сеть не нужна.
        let error = ChainClient::connect("https://127.0.0.1:1")
            .await
            .expect_err("dead endpoint must fail");
        assert!(matches!(error, Error::RpcUnavailable));
        assert_eq!(error.kind(), uropay_core::ErrorKind::Network);
        assert_eq!(error.exit_code(), 4);
        assert!(error.is_retryable());
    }

    #[tokio::test]
    async fn refuses_a_plain_http_endpoint_before_any_request() {
        let error = ChainClient::connect("http://rpc.example.org").await;
        assert!(matches!(error, Err(Error::InvalidRpcUrl)));
    }

    #[tokio::test]
    async fn refuses_an_endpoint_with_embedded_credentials() {
        let error = ChainClient::connect("https://user:key@rpc.example.org").await;
        assert!(matches!(error, Err(Error::InvalidRpcUrl)));
    }

    /// Network test: runs only explicitly.
    ///
    /// `cargo test -p uropay-chain -- --ignored --nocapture`; `SEPOLIA_RPC_URL` overrides the
    /// public default node.
    #[tokio::test]
    #[ignore = "трогает сеть; запускается только явно"]
    async fn reads_balances_and_nonce_from_sepolia() {
        let endpoint = std::env::var("SEPOLIA_RPC_URL")
            .unwrap_or_else(|_| uropay_core::config::DEFAULT_RPC_URL.to_owned());
        let client = ChainClient::connect(&endpoint).await.expect("connect");

        assert_eq!(client.chain().get(), uropay_core::SEPOLIA_CHAIN_ID);

        let holdings = client.holdings(Address::ZERO).await.expect("read holdings");
        println!("holdings of the zero address: {holdings:?}");

        let fees = client.fees().await.expect("read fees");
        println!("fees: {fees:?}");
        assert!(fees.max_fee_per_gas >= fees.base_fee_per_gas);
    }
}
