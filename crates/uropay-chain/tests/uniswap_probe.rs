//! Throwaway probe: does the Sepolia WETH/USDC pool have liquidity, and what does QuoterV2 say?
//!
//! Explicit run only: `cargo test -p uropay-chain --test uniswap_probe -- --ignored --nocapture`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use alloy_primitives::{keccak256, Address, U256};

const RPC: &str = "https://ethereum-sepolia-rpc.publicnode.com";
const USDC: &str = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238";
const WETH: &str = "0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14";
const FACTORY: &str = "0x0227628f3F023bb0B980b67D528571c95c6DaC1c";
const QUOTER: &str = "0xEd1f6473345F45b75F8179591dd5bA1888CF2FB3";

fn selector(sig: &str) -> [u8; 4] {
    let d = keccak256(sig.as_bytes());
    [d[0], d[1], d[2], d[3]]
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn word_addr(a: Address) -> String {
    format!("{:0>64}", hex(a.as_slice()))
}

fn word_u256(v: U256) -> String {
    format!("{v:0>64x}")
}

async fn call(http: &reqwest::Client, to: &str, data: String) -> serde_json::Value {
    let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_call","params":[{"to":to,"data":data},"latest"]});
    http.post(RPC)
        .json(&body)
        .send()
        .await
        .expect("send")
        .json::<serde_json::Value>()
        .await
        .expect("json")
}

fn q(v: &serde_json::Value) -> String {
    v["result"].as_str().unwrap_or("ERR").to_string()
}

#[tokio::test]
#[ignore = "network probe of Sepolia liquidity; run explicitly"]
async fn probe_weth_usdc_pools_and_quoter() {
    let http = reqwest::Client::new();
    let usdc: Address = USDC.parse().expect("usdc");
    let weth: Address = WETH.parse().expect("weth");

    let get_pool = selector("getPool(address,address,uint24)");
    println!("getPool selector: 0x{}", hex(&get_pool));
    println!("slot0 selector:   0x{}", hex(&selector("slot0()")));
    println!("liquidity:        0x{}", hex(&selector("liquidity()")));
    println!("token0:           0x{}", hex(&selector("token0()")));
    println!(
        "quoteEIS:         0x{}",
        hex(&selector(
            "quoteExactInputSingle((address,address,uint256,uint24,uint160))"
        ))
    );

    for fee in [500u64, 3000, 10000] {
        let data = format!(
            "0x{}{}{}{}",
            hex(&get_pool),
            word_addr(usdc),
            word_addr(weth),
            word_u256(U256::from(fee))
        );
        let pool = q(&call(&http, FACTORY, data).await);
        println!("fee {fee}: pool {pool}");
        if pool == "0x0000000000000000000000000000000000000000000000000000000000000000"
            || pool.len() < 42
        {
            continue;
        }
        let pool_addr = format!("0x{}", &pool[26..]);
        let slot0 = q(&call(
            &http,
            &pool_addr,
            format!("0x{}", hex(&selector("slot0()"))),
        )
        .await);
        let liq = q(&call(
            &http,
            &pool_addr,
            format!("0x{}", hex(&selector("liquidity()"))),
        )
        .await);
        let t0 = q(&call(
            &http,
            &pool_addr,
            format!("0x{}", hex(&selector("token0()"))),
        )
        .await);
        let t1 = q(&call(
            &http,
            &pool_addr,
            format!("0x{}", hex(&selector("token1()"))),
        )
        .await);
        println!("  token0 {t0}");
        println!("  token1 {t1}");
        println!("  slot0  {slot0}");
        println!("  liquidity {liq}");

        let quote_sig = selector("quoteExactInputSingle((address,address,uint256,uint24,uint160))");
        let data = format!(
            "0x{}{}{}{}{}{}",
            hex(&quote_sig),
            word_addr(weth),
            word_addr(usdc),
            word_u256(U256::from(1_000_000_000_000_000_000u64)),
            word_u256(U256::from(fee)),
            word_u256(U256::ZERO)
        );
        let out = q(&call(&http, QUOTER, data).await);
        println!("  1 ETH -> USDC quote: {out}");
    }
}
