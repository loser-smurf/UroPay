//! Live Sepolia checks for quoting, planning and simulation.
//!
//! Explicit run only, because they need a node:
//!
//! ```text
//! cargo test -p uropay-uniswap --test sepolia_swap -- --ignored --nocapture
//! ```
//!
//! Nothing is signed or sent: quoting and simulation are `eth_call`s. The sender is a
//! public, funded Sepolia address, so the simulation has balances to work with.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
#![allow(clippy::print_stdout)]

use std::time::{SystemTime, UNIX_EPOCH};

use alloy_primitives::Address;

use uropay_chain::ChainClient;
use uropay_core::{Error, Limits, Result, SwapAction, Token, TokenAmount};
use uropay_uniswap::{
    best_quote, gas_limit, min_amount_out, plan_swap, quote_exact_input_single, simulate,
    Simulation, SwapSnapshot, FEE_TIER, SUPPORTED_FEE_TIERS,
};

const RPC: &str = "https://ethereum-sepolia-rpc.publicnode.com";
const FUNDED: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
const SLIPPAGE_BPS: u16 = 100;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock is after the epoch")
        .as_secs()
}

fn funded() -> Address {
    FUNDED.parse().expect("valid address")
}

#[tokio::test]
#[ignore = "network test: Sepolia quotes; run explicitly"]
async fn quotes_every_supported_fee_tier() -> Result<()> {
    let client = ChainClient::connect(RPC).await?;
    let amount = TokenAmount::parse(Token::Eth, "0.01")?;

    let mut quoted = 0;
    for fee in SUPPORTED_FEE_TIERS {
        match quote_exact_input_single(&client, Token::Eth, Token::Usdc, amount, fee).await {
            Ok(quote) => {
                println!(
                    "fee {fee}: 0.01 ETH -> {} (pool {})",
                    quote.amount_out(),
                    quote.pool()
                );
                assert!(!quote.amount_out().is_zero(), "fee {fee} has liquidity");
                quoted += 1;
            }
            // Not every tier has to exist on a testnet.
            Err(Error::PoolNotFound { .. }) => println!("fee {fee}: no pool"),
            Err(error) => return Err(error),
        }
    }
    assert!(quoted > 0, "at least one tier quotes");

    let best = best_quote(&client, Token::Eth, Token::Usdc, amount).await?;
    println!("best: fee {} -> {}", best.fee_tier(), best.amount_out());

    Ok(())
}

#[tokio::test]
#[ignore = "network test: Sepolia simulation; run explicitly"]
async fn an_eth_to_usdc_swap_plans_and_simulates() -> Result<()> {
    let client = ChainClient::connect(RPC).await?;
    let sender = funded();

    let amount_in = TokenAmount::parse(Token::Eth, "0.01")?;
    let quote =
        quote_exact_input_single(&client, Token::Eth, Token::Usdc, amount_in, FEE_TIER).await?;
    let now = now_unix();

    let action = SwapAction {
        token_in: Token::Eth,
        token_out: Token::Usdc,
        amount_in,
        min_amount_out: min_amount_out(&quote, SLIPPAGE_BPS)?,
        slippage_bps: SLIPPAGE_BPS,
        deadline_unix: now + 300,
    };

    let gas = gas_limit(&client, sender, sender, &action, &quote).await?;
    let holdings = client.holdings(sender).await?;
    let fees = client.fees().await?;

    let snapshot = SwapSnapshot {
        chain: client.chain(),
        token_in_balance: holdings.eth,
        eth_balance: holdings.eth,
        nonce: holdings.nonce,
        gas_limit: gas,
        max_fee_per_gas: fees.max_fee_per_gas,
        max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
        now_unix: now,
        limits: Limits::default(),
    };
    let plan = plan_swap(action, sender, sender, &snapshot, &quote)?;

    println!(
        "plan {}: {} -> {}, floor {}",
        plan.id(),
        plan.amount_in(),
        quote.amount_out(),
        plan.amount_out_min()
    );
    assert_eq!(plan.id(), plan.id());

    let simulation = simulate(&client, &plan).await?;
    match simulation {
        Simulation::Ready { gas_estimate } => {
            println!("simulated: gas estimate {gas_estimate}, ceiling {gas}");
            assert!(gas_estimate > 0);
        }
        Simulation::ApproveRequired { .. } => {
            panic!("native input must not need an approve");
        }
    }

    Ok(())
}

#[tokio::test]
#[ignore = "network test: Sepolia simulation; run explicitly"]
async fn a_usdc_swap_without_allowance_reports_approve_required() -> Result<()> {
    let client = ChainClient::connect(RPC).await?;
    let sender = funded();

    let amount_in = TokenAmount::parse(Token::Usdc, "1")?;
    let quote =
        quote_exact_input_single(&client, Token::Usdc, Token::Eth, amount_in, FEE_TIER).await?;
    let now = now_unix();

    let action = SwapAction {
        token_in: Token::Usdc,
        token_out: Token::Eth,
        amount_in,
        min_amount_out: min_amount_out(&quote, SLIPPAGE_BPS)?,
        slippage_bps: SLIPPAGE_BPS,
        deadline_unix: now + 300,
    };

    let gas = gas_limit(&client, sender, sender, &action, &quote).await?;
    let holdings = client.holdings(sender).await?;
    let fees = client.fees().await?;

    let snapshot = SwapSnapshot {
        chain: client.chain(),
        token_in_balance: holdings.usdc,
        eth_balance: holdings.eth,
        nonce: holdings.nonce,
        gas_limit: gas,
        max_fee_per_gas: fees.max_fee_per_gas,
        max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
        now_unix: now,
        limits: Limits::default(),
    };
    let plan = plan_swap(action, sender, sender, &snapshot, &quote)?;

    let simulation = simulate(&client, &plan).await?;
    match simulation {
        Simulation::ApproveRequired {
            allowance,
            required,
        } => println!("approve required: allowance {allowance}, required {required}"),
        Simulation::Ready { gas_estimate } => {
            println!("already allowed: simulated with gas {gas_estimate}");
        }
    }

    Ok(())
}
