//! Command line surface of `uropay`.
//!
//! Only the bootstrap command exists so far. Run modes (`app`, `voice`,
//! `settings`) arrive with the macOS shell and must all go through the same
//! Touch ID authorization path.

use clap::Parser;

/// UroPay command line.
#[derive(Debug, Parser)]
#[command(
    name = "uropay",
    version,
    about = "Local voice DeFi agent. Ethereum Sepolia only.",
    long_about = "UroPay turns one spoken command into one reviewed transaction on Ethereum Sepolia.\n\
                  You speak, Gemini produces an intent, Rust validates it, you confirm with Touch ID."
)]
pub struct Cli {}
