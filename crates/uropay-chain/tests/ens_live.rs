//! Live ENS probe: does the Sepolia registry answer, and do known names resolve?
//!
//! Explicit run only: `cargo test -p uropay-chain --test ens_live -- --ignored --nocapture`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use alloy_primitives::U256;
use uropay_chain::contracts;
use uropay_chain::ens;
use uropay_chain::ChainClient;

const RPC: &str = "https://ethereum-sepolia-rpc.publicnode.com";

#[tokio::test]
#[ignore = "network: needs a live Sepolia node"]
async fn the_sepolia_registry_answers_and_names_resolve_or_are_absent() {
    let client = ChainClient::connect(RPC).await.expect("connect");

    // The registry must answer for the `.eth` TLD node; a zero resolver is allowed but a
    // malformed answer is not.
    let mut call = Vec::with_capacity(36);
    call.extend_from_slice(&ens::RESOLVER_SELECTOR);
    call.extend_from_slice(ens::namehash("eth").expect("namehash").as_slice());
    let word = client
        .eth_call(None, contracts::ENS_REGISTRY, U256::ZERO, &call)
        .await
        .expect("registry answers");
    assert_eq!(word.len(), 32, "registry returns one word");
    println!("resolver(eth) = 0x{}", hex(&word));

    for name in ["vitalik.eth", "ens.eth", "uropay.eth"] {
        match ens::resolve(&client, name).await {
            Ok(Some(recipient)) => println!("{name} → {}", recipient),
            Ok(None) => println!("{name} → no address on Sepolia"),
            Err(error) => panic!("{name}: {error}"),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
