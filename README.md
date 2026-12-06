# UroPay

**English** · [Русский](README.ru.md)

**A local voice DeFi agent for macOS, written in Rust.** You say “Uro, send Vitalik 10
dollars”. UroPay understands the command, builds a transaction plan and shows a card. After
Touch ID it signs with a local key and sends the transaction to **Ethereum Sepolia**.
Supported: ETH/USDC transfers and Uniswap v3 swaps.

> Gemini understands the command, Rust checks and plans it, a person confirms, the wallet
> signs. No server, no open ports, keys only in the Keychain. Sepolia only (chain ID
> `11155111`), test funds only.

## Contents

- [Features](#features)
- [What it looks like](#what-it-looks-like)
- [Architecture](#architecture)
- [Uniswap integration](#uniswap-integration)
- [Security](#security)
- [Install and run](#install-and-run)
- [CLI commands](#cli-commands)
- [Settings](#settings)
- [Real transactions](#real-transactions-sepolia)
- [Tests and measurements](#tests-and-measurements)
- [Limitations](#limitations)
- [Documentation](#documentation)
- [Built during the hackathon / Third-party](#built-during-the-hackathon--third-party)
- [AI usage](#ai-usage)

## Features

| Feature | How |
|---|---|
| Voice activation | The wake word «Уро» (“Uro”) is recognized locally by Vosk; sound before it never leaves the Mac |
| Speech recognition | On the Mac: Apple Speech on-device, with Vosk as an independent second reading; Russian and English |
| Understanding | Gemini receives the text, the second reading and the recording of the command, and answers strict JSON against a schema |
| Transfers | ETH and USDC to an address, an ENS name or a contact from the local address book |
| Swaps | ETH ↔ USDC through Uniswap v3: QuoterV2 quote, SwapRouter02, slippage, approve |
| Balance | “Show my balance”: portfolio from the cache, refreshed in the background |
| Limits | In dollars, per operation and per day, separately for transfers and swaps; reserved before confirmation |
| Confirmation | A card with the real parameters, then Touch ID for every signature |
| Interface | Menu bar icon, a panel above all windows, a tabbed settings window; English and Russian |

## What it looks like

1. **“Uro”**: a “Listening” panel appears at the top of the screen.
2. **“Send Vitalik ten dollars”**: the recording ends after 2 s of silence.
3. The panel shows a card: network, token, amount, recipient with address, fee, limits. A
   swap also shows the quote and the minimum received after slippage.
4. **“Confirm”** (or Enter) → **Touch ID** → sent → hash and an Etherscan link. Esc or
   “Cancel” sends nothing.

The command starts with the word “Uro”. The same path runs in a terminal: `uropay app` (card →
`yes` → Touch ID).

## Architecture

### Components and trust boundaries

```mermaid
flowchart LR
    subgraph mic["voice-listener (separate process, no keys)"]
        WAKE["“Uro” — Vosk"]
        REC["Command recording<br/>3 s / 2 s silence / 15 s"]
        VOSK["Vosk: second reading"]
    end

    subgraph app["uropay (main process)"]
        APPLE["Apple Speech on-device<br/>(uropay-speech helper)"]
        READ["voice::reading<br/>command text"]
        ASK["voice::ask<br/>Gemini request"]
        INTENT["uropay-intent<br/>strict JSON parsing"]
        RESOLVE["Recipient: address,<br/>contact or ENS"]
        PLAN["Planner<br/>transfer / Uniswap"]
        POLICY["uropay-policy<br/>limits, reserves, journal"]
        CARD["Card and<br/>confirmation"]
        SIGNER["uropay-signer<br/>Keychain key + Touch ID"]
    end

    GEMINI[("Gemini API")]
    RPC[("Sepolia RPC")]

    WAKE --> REC --> VOSK
    REC -- "WAV over stdout (URP1)" --> APPLE
    VOSK -- "text" --> READ
    APPLE --> READ --> ASK
    ASK -- "text + recording + contact names" --> GEMINI
    GEMINI -- "JSON" --> INTENT --> RESOLVE --> PLAN --> POLICY --> CARD --> SIGNER
    PLAN <--> RPC
    SIGNER -- "signed transaction" --> RPC
```

- **The microphone is a separate process**, `voice-listener`. It has no key, no Keychain, no
  RPC and no signer. If compromised, it can produce sound, but it cannot sign anything.
- **Gemini sees** the command text, the recording of the command and the contact names. It
  **does not see** keys, addresses, balances or the RPC URL. The model never builds calldata
  and never signs.
- **Only `uropay-signer` sees the key.** It is read from the Keychain through Touch ID, only
  to sign a specific plan, and is wiped from memory afterwards (`zeroize`).

### One command, end to end

```mermaid
sequenceDiagram
    actor U as User
    participant L as voice-listener
    participant A as uropay
    participant G as Gemini
    participant C as Sepolia
    participant K as Keychain

    U->>L: “Uro” … “send Vitalik 10 dollars”
    L->>A: WAV recording + Vosk text
    A->>A: Apple Speech → text, checked against Vosk
    A->>G: text, second reading, recording, contact names
    G-->>A: {"action":"transfer","recipient":"Vitalik","token":"USDC","amount":"10"}
    A->>A: strict parsing, amount-token check
    A->>C: balance, nonce, fees (ENS when needed)
    A->>A: plan and limits, reserve
    A->>U: card
    U->>A: “Confirm”
    A->>A: re-check under lock
    A->>K: key (Touch ID)
    A->>C: eth_sendRawTransaction
    C-->>A: receipt status = 1
    A->>U: “Done”, hash and Etherscan link
```

### Crates

```mermaid
flowchart TD
    APP["apps/uropay"] --> SIGNER["uropay-signer"]
    APP --> INTENT["uropay-intent"]
    APP --> VOICE["uropay-voice"]
    APP --> UNI["uropay-uniswap"]
    APP --> POL["uropay-policy"]
    APP --> PORT["uropay-portfolio"]
    APP --> CHAIN["uropay-chain"]
    LIS["apps/voice-listener"] --> VOICE
    UNI --> CHAIN
    POL --> CHAIN
    PORT --> CHAIN
    CHAIN --> CORE["uropay-core"]
    SIGNER --> CORE
    INTENT --> CORE
    UNI --> CORE
    POL --> CORE
    PORT --> CORE
    LIS --> CORE
```

| Crate | Responsibility |
|---|---|
| `uropay-core` | Types and money as integers (cents, base units), the Sepolia network, config, errors with exit codes, scrubbing of external text, safe file writes (`0600`, atomic). No network, keys or UI |
| `uropay-signer` | The only place with the private key: import (hex or BIP-39), Keychain with `USER_PRESENCE`, EIP-1559 signing |
| `uropay-chain` | Sepolia JSON-RPC with a chain ID check, balances, nonce, fees, ERC-20, ENS, receipts |
| `uropay-uniswap` | Route, QuoterV2 quote, SwapRouter02 swap plan, approve, simulation |
| `uropay-policy` | Dollar limits and reserves (`limits.json`, `swap_limits.json`), operation journal (`operations.json`) |
| `uropay-intent` | Gemini request, strict answer parsing, address book, normalization of numbers and words (“izer” → ether) |
| `uropay-voice` | One-command recording (integer VAD), `URP1` IPC frames, WAV, Vosk vocabulary, the “Uro” wake word |
| `uropay-portfolio` | ETH/USDC portfolio cache with its age and a background refresh |
| `apps/uropay` | CLI, operation flow (`flow`), voice path (`voice/`), menu bar, panel and settings window (`menubar/`) |
| `apps/voice-listener` | Microphone (CPAL), Vosk, the “Uro” wake word; a separate process with no access to the key |
| `apps/uropay-speech` | Swift helper: Apple Speech on-device, WAV over stdin, JSON with alternatives |

Dependencies point from the edges to the core. `uropay-intent` does not depend on `signer`,
`chain`, `uniswap` or `policy`, and `uropay-voice` does not depend on `signer`. Tests check
this against the manifests.

### The app's voice module (`apps/uropay/src/voice/`)

| File | What it does |
|---|---|
| `mod.rs` | Starts the listener, sends `start`/`cancel`, collects frames; the `voice` and `intent` commands |
| `reading.rs` | Command text on the Mac: Apple Speech starts right after the recording, the reading confirmed by Vosk is chosen, names and an “ether” Apple lost are restored |
| `ask.rs` | One Gemini request with the text, the second reading and the recording; a text-only fallback; model choice |
| `checks.rs` | Local checks of the answer: an amount tied to the other token; a purchase with no payment named |

## Uniswap integration

Swaps go through Uniswap v3 on Sepolia. We call the contracts directly, without an SDK;
the Rust code encodes the ABI by hand.

| Contract (Sepolia) | Address | Used in |
|---|---|---|
| SwapRouter02 | [`0x3bFA…e48E`](https://sepolia.etherscan.io/address/0x3bFA4769FB09eefC5a80d6E87c3B9C650f7Ae48E) | [contracts.rs:31](crates/uropay-chain/src/contracts.rs#L31) |
| QuoterV2 | [`0xEd1f…2FB3`](https://sepolia.etherscan.io/address/0xEd1f6473345F45b75F8179591dd5bA1888CF2FB3) | [contracts.rs:36](crates/uropay-chain/src/contracts.rs#L36) |
| UniswapV3Factory | [`0x0227…aC1c`](https://sepolia.etherscan.io/address/0x0227628f3F023bb0B980b67D528571c95c6DaC1c) | [contracts.rs:45](crates/uropay-chain/src/contracts.rs#L45) |
| WETH9 | [`0xfFf9…6B14`](https://sepolia.etherscan.io/address/0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14) | [contracts.rs:26](crates/uropay-chain/src/contracts.rs#L26) |

| Step | Code |
|---|---|
| Pool lookup per fee tier (`getPool`) | [quote.rs:207](crates/uropay-uniswap/src/quote.rs#L207) |
| Quote (`quoteExactInputSingle`) | [quote.rs:150](crates/uropay-uniswap/src/quote.rs#L150) |
| Best of the 4 fee tiers (100 / 500 / 3000 / 10000), quoted in parallel | [route.rs:72](crates/uropay-uniswap/src/route.rs#L72) |
| `amountOutMinimum` from slippage, rounded down | [quote.rs:243](crates/uropay-uniswap/src/quote.rs#L243) |
| Calldata: `exactInputSingle`, `multicall(deadline)`, `unwrapWETH9`, `approve` | [abi.rs:79-156](crates/uropay-uniswap/src/abi.rs#L79-L156) |
| Swap plan: exact input, 5-minute deadline, `ADDRESS_THIS` for ETH out | [plan.rs:122-216](crates/uropay-uniswap/src/plan.rs#L122-L216) |
| Simulation (`eth_call`, `eth_estimateGas`), approve only when the allowance is short | [simulate.rs:48](crates/uropay-uniswap/src/simulate.rs#L48) |
| Full swap flow: quote → plan → limits → card → Touch ID → approve → swap → receipt | [flow.rs:614](apps/uropay/src/flow.rs#L614) |
| Re-quote before signing: stop if the pool now pays below the floor | [flow.rs:897](apps/uropay/src/flow.rs#L897) |

The swap transactions are listed under [Real transactions](#real-transactions-sepolia).
Developer feedback for Uniswap is in [FEEDBACK.md](FEEDBACK.md).

## Security

Five rules that matter more than speed:

1. **Sepolia only.** The chain ID is checked on every connection. Another network is refused,
   never “fixed”.
2. **Keys only in the macOS Keychain.** Never in the config, logs, CLI arguments, prompts or
   `Debug` output.
3. **No plan, no signature.** Touch ID is required for every transfer and swap. Cancelling
   Touch ID signs nothing and spends no limit.
4. **Money is integers only**: dollars in cents, tokens in base units. No `f32`/`f64`.
5. **Success means a receipt with `status = 1`.** No answer means `Pending`. A known hash is
   checked first, so a payment is never created twice.

Checked before signing:
- contract allowlist: USDC, WETH9, SwapRouter02, QuoterV2;
- token balance and ETH for gas, nonce, fee cap;
- per-operation and daily limits (with reserves);
- the plan’s lifetime (5 minutes) and replay protection for its ID;
- an ENS name is re-resolved under a lock; if the address changed, a new confirmation is
  needed.

More: [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) and the [ADRs](docs/decisions/README.md).

## Install and run

**Requirements:**
- macOS;
- Rust stable with `rustfmt` and `clippy` (installed from
  [`rust-toolchain.toml`](rust-toolchain.toml));
- Xcode Command Line Tools;
- for the keys, an Apple development provisioning profile for `com.uropay.app`
  ([ADR 0016](docs/decisions/)).

```bash
./scripts/run.sh              # build, sign, download Vosk on first run, menu bar icon
NO_BUILD=1 ./scripts/run.sh   # restart without rebuilding
NO_WAKE=1 ./scripts/run.sh    # without Vosk and the “Uro” wake word
```

First run:
1. The “U” icon in the menu bar → **“Settings and keys…”**.
2. **Keys:** paste the private key of a test wallet or a seed phrase, then a Gemini API key.
3. **General:** check the network and RPC. Without your own URL the public PublicNode node is
   used.
4. Say **“Uro”** and a command.

Why a signed bundle is needed: macOS gives Keychain items protected by Touch ID only to a
signed app. A binary from `cargo build` is signed ad hoc and gets error `-34018`. The CLI
with the same Keychain access is `target/UroPay.app/Contents/MacOS/uropay <command>`.

Checks before every checkpoint:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
VOSK_LIB_DIR=$PWD/target/vosk/lib cargo clippy -p voice-listener --features wake --all-targets -- -D warnings
cargo test --workspace
```

## CLI commands

```bash
uropay check                         # connect to the RPC and check the chain ID
uropay balance                       # ETH/USDC balances and nonce
uropay portfolio [--refresh]         # portfolio cache; background refresh
uropay quote --amount 1              # quote 1 ETH → USDC (QuoterV2)

uropay send --to 0x… --amount 10     # USDC transfer: card → yes → Touch ID
uropay send --ens vitalik.eth --amount 10
uropay swap --amount 0.01            # ETH → USDC: card → yes → Touch ID

uropay app                           # voice → card → yes → Touch ID → receipt
uropay app --response docs/demo/transfer-usdc.json   # the same without a microphone or Gemini
uropay voice                         # one voice command → checked plan, no signature
uropay voice --record-only           # test the recording without Gemini
uropay voice --list-devices          # microphones
uropay intent --audio cmd.wav        # understand a recording: Mac + Gemini, no plan
uropay intent --audio cmd.wav --local-only   # recognition on the Mac only
uropay intent --text "send vitalik 10 dollars"
uropay intent --response answer.json # offline check of the strict parser

uropay contacts --add Vitalik --address vitalik.eth
uropay contacts --list | --import-macos
uropay tokens --list | --add 0x<contract>
uropay wallet --import-mnemonic      # phrase from stdin, echo off
uropay settings                      # show and change settings
uropay menubar [--window]            # menu bar icon / settings window
```

Exit codes:
- `1` — system (config, files, platform);
- `2` — financial (amounts, limits, slippage);
- `3` — security (foreign network, address, key, plan);
- `4` — network (RPC, Gemini).

Messages never repeat the input and never contain keys. External text is scrubbed: URLs, long
hex and `key=` values are cut out.

## Settings

**The settings window** has tabs:

| Tab | Contents |
|---|---|
| General | Status (network, wallet, Gemini key, RPC), interface language, Sepolia RPC (block explorers such as etherscan are refused) |
| Keys | Import or replace the wallet (the key is written, never read back), Gemini key |
| Voice | Command language (Auto / RU / EN), microphone, microphone test, “Recognize a command”, sound, Gemini model |
| Contacts | Address book: a `0x` address or ENS, import from macOS Contacts |
| Limits | Transfers and swaps: per operation and per day, slippage |

Toggles save at once, input fields with their own button.

**The file** `~/Library/Application Support/UroPay/config.json` (directory `0700`, file
`0600`, no secrets):

| Field | Default | Rules |
|---|---|---|
| `chain_id` | `11155111` | any other value is refused |
| `locale` | `en` | `en` / `ru` |
| `speech_language` | `auto` | `auto` / `ru` / `en` |
| `slippage_bps` | `100` (1 %) | `1..=500` |
| `limits` | $15 per payment / $50 per day | per payment ≤ per day |
| `swap_limits` | $50 per swap / $200 per day | per swap ≤ per day |
| `rpc_url` | none → PublicNode | `https://` or loopback only, no credentials |
| `gemini_model` | `gemini-3.1-flash-lite` | fallback on 429/5xx/404: `gemini-3.5-flash-lite` |

Keys in the Keychain:
- wallet — `com.uropay.wallet`, with Touch ID;
- Gemini API — `com.uropay.gemini`, without Touch ID.

## Real transactions (Sepolia)

Sent by this app with a card and Touch ID. Each one was checked on Sepolia:
`eth_getTransactionReceipt` returned `status = 1`.

| Operation | Block | Transaction |
|---|---|---|
| Transfer | 12268464 | [0x6e8d…5921](https://sepolia.etherscan.io/tx/0x6e8d4275a8a7aa762703727d90232a6ff2950e87db0a6a9ee312d06493c65921) |
| Transfer | 12272404 | [0xfc0e…d4cf](https://sepolia.etherscan.io/tx/0xfc0eb3d8ee730f13242feff936974a88bc261e9ad99ee91e089506616042d4cf) |
| Swap | 12273157 | [0x4e0d…1cd2](https://sepolia.etherscan.io/tx/0x4e0d411cfbcfaa62768672ceb79982fa2556dfb12d7c1eb8e38e5c4210481cd2) |
| Swap | 12273196 | [0x335b…1d29](https://sepolia.etherscan.io/tx/0x335b35c3b08ee79b18966675303c89ba2204058e6bd9343da7f2bfc6d5561d29) |
| Transfer | 12273197 | [0xf318…55c4](https://sepolia.etherscan.io/tx/0xf3181163884634c498184a5dc6b91c6e699590c5e9d25427f870023b175c55c4) |
| Swap | 12273405 | [0x3448…e48e](https://sepolia.etherscan.io/tx/0x344883c4415c33f7ad501082f8482a38ceca6bbed34110db2f80a737e336f48e) |
| Swap | 12273406 | [0xb1e8…f99a](https://sepolia.etherscan.io/tx/0xb1e877825c267af236f47f82dcd49231092ed0dbbe404440893fb5791772f99a) |
| Swap | 12273491 | [0x8989…9717](https://sepolia.etherscan.io/tx/0x8989f81bbb851e5f60e17836b3705c1e94dc80d24c48294af171334529899717) |
| Swap | 12273492 | [0x5355…1ee9](https://sepolia.etherscan.io/tx/0x5355ed3fd0601c47a9d8f207a6a349a493a7071cb5049d7fff85661b5e161ee9) |

Swap transactions include the USDC approve where one was needed. The operation journal also
holds one failed attempt: a swap that `reverted`. Unconfirmed attempts are not listed here.

## Tests and measurements

- `cargo test --workspace`: **434 tests** pass, 8 more are `#[ignore]`. The tests run without
  a network, the Keychain or a microphone; they spend no funds and show no system prompts.
  Live checks (Keychain with Touch ID, Sepolia) run only on request: `-- --ignored`.
- **Recognition without Gemini.** Phrases are spoken by macOS voices; the amount and the
  recipient are checked:

  ```bash
  ./scripts/eval_local.sh scripts/eval/money_ru.tsv
  VOICE=Daniel ./scripts/eval_local.sh scripts/eval/money_en.tsv
  ```

- **The full path with Gemini**, without a plan or signature:

  ```bash
  VOICE=Samantha PHRASES=scripts/eval/money_en.tsv ./scripts/eval_intent.sh
  ```

  Last full run with one request carrying the recording:
  - English: 40/42 (Samantha), 40/42 (Daniel);
  - Russian: 47/47 (Milena).

  Every error was a refusal; no wrong amount or swap direction
  ([ADR 0037](docs/decisions/0037-gemini-decides-with-recording.md)).

## Limitations

- Sepolia and test funds only.
- Only ETH and USDC can be sent or swapped. Swaps use one Uniswap v3 route with exact input.
  Tokens added by the user are display-only.
- Voice commands use Gemini quota: without a key, or once the quota runs out, a command is
  not understood. Typed text and `--response` work without a microphone.
- Tested with synthesized speech (`say`). Live microphone quality depends on the microphone
  and the room.
- Partner integrations (ENSIP-25/26, ERC-8004, a governed smart account) were reviewed but not
  connected ([ADR 0012](docs/decisions/0012-partner-integrations.md)).

## Documentation

Project documents are in Russian.

| File | About |
|---|---|
| [AGENTS.md](AGENTS.md) | Rules, stack, boundaries, prohibitions — the source of truth |
| [ROADMAP.md](ROADMAP.md) | P0/P1/P2 stages and done criteria |
| [docs/decisions/](docs/decisions/README.md) | ADRs: why each decision was made, with measurements and rejected options |
| [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) | Threat model and MVP boundaries |
| [docs/DEMO.md](docs/DEMO.md) | Demo script and negative checks |
| [docs/prompts/](docs/prompts/README.md) | The developer’s tasks behind the changes |
| [AI_USAGE.md](AI_USAGE.md) | Which parts were written with Claude Code and how they were checked |
| [FEEDBACK.md](FEEDBACK.md) | Developer feedback for Uniswap |

## Built during the hackathon / Third-party

### Built during the hackathon

UroPay was designed and developed from scratch during the hackathon by a solo developer, with AI-assisted implementation (commits from 2026-12-03 to 2026-12-05; see the [commit history](https://github.com/loser-smurf/UroPay/commits/main)).

All project-specific code, tests, scripts and documentation were created during the event, including:

- The Rust workspace in `crates/` and `apps/`.
- Custom ABI encoding for Uniswap v3.
- EIP-1559 transaction signing with a custom RLP implementation.
- Transaction policies, spending limits and confirmation mechanisms.
- The voice-processing pipeline and the `URP1` IPC protocol.
- The Swift speech recognition helper in `apps/uropay-speech`.
- The macOS menu bar application, interaction panel and settings window.
- Build scripts, tests and technical documentation.

### Developer contribution

As the sole developer of UroPay, I defined the product concept, designed its architecture, established its security model and managed the implementation throughout the hackathon.

My personal contribution included:

- **Product design:** defining the concept of a native macOS voice-controlled crypto wallet, its functionality, user experience and MVP scope.
- **System architecture:** defining the responsibilities of individual components, process isolation, communication between services and the transaction lifecycle.
- **Security architecture:** establishing the trust boundaries between speech recognition, AI intent interpretation, transaction planning and signing. Defining Keychain-based key storage, Touch ID confirmation, spending limits and network restrictions.
- **Technical decisions:** selecting Rust and Swift, choosing dependencies, defining integration requirements and evaluating architectural alternatives.
- **Development planning:** creating the development roadmap, breaking the implementation into stages and preparing detailed technical requirements for each stage.
- **Implementation supervision:** reviewing generated changes, evaluating implementation results and approving each development stage before proceeding.
- **Integration decisions:** defining how Gemini, Uniswap v3, Ethereum RPC and native macOS services interact with the application.
- **Manual testing and validation:** performing live voice tests, importing the wallet, configuring macOS permissions, signing the application and personally confirming real Sepolia transactions with Touch ID.

The development requirements, architectural decisions and implementation process are documented in:

- [AGENTS.md](AGENTS.md) — technical requirements and security rules.
- [ROADMAP.md](ROADMAP.md) — development plan and milestones.
- [docs/prompts/](docs/prompts/README.md) — implementation tasks and instructions.
- [docs/decisions/](docs/decisions/README.md) — architectural decisions and their reasoning.
- [AI_USAGE.md](AI_USAGE.md) — AI-assisted development records.
- [Git history](https://github.com/loser-smurf/UroPay/commits/main) — chronological development history.

### Third-party components

The following third-party libraries, frameworks and services were used without modifying their original source code.

| Component | Purpose |
|---|---|
| [alloy-primitives](https://crates.io/crates/alloy-primitives), [alloy-signer-local](https://crates.io/crates/alloy-signer-local) | Ethereum types, Keccak hashing and BIP-39/BIP-32 key derivation |
| [k256](https://crates.io/crates/k256), [zeroize](https://crates.io/crates/zeroize) | secp256k1 signatures and sensitive memory cleanup |
| [security-framework](https://crates.io/crates/security-framework) | macOS Keychain integration with user presence authentication |
| [reqwest](https://crates.io/crates/reqwest), [tokio](https://crates.io/crates/tokio) | HTTP communication, JSON-RPC, Gemini API and asynchronous execution |
| [cpal](https://crates.io/crates/cpal), [vosk](https://crates.io/crates/vosk), [Vosk models](https://alphacephei.com/vosk/models) | Microphone capture, offline speech recognition and wake-word detection |
| Apple Speech framework | On-device speech recognition in the Swift helper |
| [eframe/egui](https://crates.io/crates/eframe), [winit](https://crates.io/crates/winit), [tray-icon](https://crates.io/crates/tray-icon), [objc2](https://crates.io/crates/objc2), [objc2-app-kit](https://crates.io/crates/objc2-app-kit) | Native application interface, settings window, interaction panel and menu bar integration |
| [serde](https://crates.io/crates/serde), [serde_json](https://crates.io/crates/serde_json), [clap](https://crates.io/crates/clap), [thiserror](https://crates.io/crates/thiserror), [tracing](https://crates.io/crates/tracing), [fs2](https://crates.io/crates/fs2), [ctrlc](https://crates.io/crates/ctrlc), [tempfile](https://crates.io/crates/tempfile) | Serialization, configuration, CLI, error handling, logging, file locking and testing |
| Uniswap v3, USDC, WETH9 and ENS registry | Existing smart contracts on Sepolia; not deployed by the developer |
| Google Gemini API, PublicNode Sepolia RPC | External runtime services |

Exact dependency versions are available in [Cargo.lock](Cargo.lock).

## AI usage

### Development tools

[Claude Code](https://claude.com/claude-code), using the Claude Opus 5.5 model (`claude-opus-5-5`), was used as an AI coding assistant under my direction throughout the hackathon.

Claude Code generated most of the Rust and Swift implementation, tests, scripts and technical documentation based on the requirements, development tasks and architectural constraints I provided.

No other AI coding tools were used. Google Gemini is a runtime component of UroPay, responsible for interpreting voice commands, rather than a development tool.

### Development workflow

The project followed a developer-directed, AI-assisted workflow:

1. I defined the requirements and architectural constraints for each development stage.
2. I prepared implementation tasks and technical instructions for Claude Code.
3. Claude Code generated implementation changes within those requirements.
4. I reviewed the results against the intended functionality, security model and project scope.
5. I directed corrections and approved the stage before proceeding with further development.
6. I performed manual testing and validation of functionality requiring interaction with macOS, the wallet and the Sepolia network.

Architectural decisions and changes to project scope remained under my control.

AI-assisted development activities are documented in [AI_USAGE.md](AI_USAGE.md), including dates, affected files and verification activities. Implementation instructions are available in [docs/prompts/](docs/prompts/README.md).

### Security boundaries

Private keys, seed phrases and Gemini API credentials were not provided to the AI coding assistant.

The application's architecture separates AI-based intent interpretation from transaction authorization and signing.

Gemini interprets user requests into structured intents. Transaction planning, policy enforcement, spending limits and signing are handled by dedicated application components.

Real transactions performed during development were personally authorized by me using Touch ID.

The AI coding assistant was not authorized to independently sign or broadcast transactions.

### Responsibility

AI was used to accelerate implementation, testing and documentation. I remained responsible for the product direction, architectural decisions, security requirements, development priorities, implementation approval and manual validation.

UroPay is a developer-directed, AI-assisted project built by a solo participant during the hackathon.

## License

MIT.
