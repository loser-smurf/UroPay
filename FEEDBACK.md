# Uniswap Developer Feedback — UroPay

UroPay is a local voice DeFi agent for macOS, written in Rust. A spoken command such as
“swap 0.01 ether to USDC” becomes a Uniswap v3 swap on **Ethereum Sepolia**. The user sees a
card and confirms with Touch ID. We integrated Uniswap **directly at the contract level**
(QuoterV2, SwapRouter02, the v3 factory), without an SDK: the app is pure Rust, and we
encode the ABI calldata by hand. Below is what helped, what cost us time, and what we would
like to see.

## What we used

| Part | How | Code |
|---|---|---|
| v3 Factory `getPool` | Find the pool for each fee tier | [quote.rs `pool_address`](crates/uropay-uniswap/src/quote.rs#L207) |
| QuoterV2 `quoteExactInputSingle` | Quote all four fee tiers in parallel and pick the best | [route.rs `best_quote`](crates/uropay-uniswap/src/route.rs#L72) |
| SwapRouter02 `exactInputSingle` | Exact-input swap with `amountOutMinimum` from slippage | [plan.rs `swap_calldata`](crates/uropay-uniswap/src/plan.rs#L127) |
| SwapRouter02 `multicall(deadline, bytes[])` | 5-minute deadline | [abi.rs `multicall_with_deadline`](crates/uropay-uniswap/src/abi.rs#L105) |
| SwapRouter02 `unwrapWETH9` | Swaps that pay out native ETH | [abi.rs `unwrap_weth9`](crates/uropay-uniswap/src/abi.rs#L138) |
| `eth_call` / `eth_estimateGas` on the router | Simulate before signing | [simulate.rs](crates/uropay-uniswap/src/simulate.rs#L48) |

Contract addresses with their sources: [contracts.rs](crates/uropay-chain/src/contracts.rs#L21-L45).

## What worked well

- **The deployments page.** The Sepolia addresses for SwapRouter02, QuoterV2, the factory
  and WETH9 were all on one page and correct. We link each constant in the code back to it.
- **QuoterV2 is easy to use from a non-JS stack.** One `eth_call` returns the amount out and
  the gas estimate, with no off-chain state. Quoting all fee tiers in parallel adds about one
  RPC round-trip.
- **`multicall(uint256 deadline, bytes[])`.** It wraps the swap, the deadline and
  `unwrapWETH9` into one transaction, so a swap that pays out ETH is atomic.
- **Pools on Sepolia had liquidity.** The ETH/USDC pools gave usable quotes for real test swaps.

## Where we lost time

1. **The recipient for swaps that pay out ETH.** Our first USDC → ETH swap reverted with
   `Insufficient WETH9`. We set `exactInputSingle.recipient` to the user, so the WETH went to
   the user, and `unwrapWETH9` in the same multicall then found the router empty. The fix is
   `recipient = ADDRESS_THIS` (`address(2)`), then `unwrapWETH9(min, user)`. This
   convention matters, but it is easy to miss in the docs unless you start from the SDK.
   Fix and comment: [plan.rs `ROUTER_SELF`](crates/uropay-uniswap/src/plan.rs#L122).
2. **SwapRouter02 has no `deadline` in `ExactInputSingleParams`.** That differs from the
   original SwapRouter, whose struct appears in many examples, so the two are easy to mix
   up. The deadline has to move into `multicall(uint256,bytes[])`. A short side-by-side
   table of “SwapRouter vs SwapRouter02 params” would make this obvious.
3. **Approve gas for Sepolia USDC.** USDC is a proxy, and an approve from a zero allowance
   measured about 140k gas. Our fixed 60k limit ran out of gas, and the swap never happened.
   We now use the node's estimate plus 25 %. Not a Uniswap bug, but a note on gas for the
   approve to the router on testnets would help.
4. **Testnet pool prices drift between fee tiers.** On 2026-12-05, 0.01 ETH → USDC quoted
   470.39 USDC on the 0.05 % pool and 468.36 on the 1 % pool. A tier hard-coded from an
   earlier liquidity check became the worst one. We now quote every tier each time.
5. **Hand-encoding `multicall(bytes[])`.** Without an SDK, the dynamic `bytes[]` offsets are
   the error-prone part. A canonical calldata example (hex) for a full
   `multicall(deadline, [exactInputSingle, unwrapWETH9])` in the docs would let non-JS
   integrators check their encoder against it.

## What we would like to see

- A **“contract-level integration” guide** for non-JS stacks (Rust, Go, Swift). It should
  cover the exact ABI of SwapRouter02 vs SwapRouter, the `ADDRESS_THIS`/`MSG_SENDER`
  constants, and a native-ETH-out example with real calldata.
- **A Sepolia status note**: which pools have liquidity and which fee tiers to expect, so a
  team can check in minutes before building on a dead pool.
- **Official Rust bindings** or an ABI JSON bundle per contract version, with a version
  table.

## Result

The app sent the swaps, from a voice command or from the CLI, each after a card and Touch ID. Each was checked
on Sepolia: `eth_getTransactionReceipt` returned `status = 1`.
See [README → Real transactions](README.md#real-transactions-sepolia).
