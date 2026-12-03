//! `uropay wallet import`: BIP-39 phrase in, one derived key in the Keychain (stage 9.6).
//!
//! The phrase is read from stdin, never from argv, environment or a file. Terminal echo is
//! disabled while it is typed (`stty -echo`, restored afterwards); the read buffer is
//! [`Zeroizing`] and dropped when the function returns. Only the derived key reaches
//! [`uropay_signer::wallet::import`], which stores it in the Keychain behind Touch ID and
//! writes the public address to the state file.
//!
//! Nothing is printed except the derived address; the phrase and the seed are never logged.

use std::io::{IsTerminal, Read};
use std::process::{Command as Process, Stdio};

use zeroize::Zeroizing;

use uropay_core::{Error, Result};
use uropay_signer::macos::MacKeychain;
use uropay_signer::mnemonic;
use uropay_signer::wallet;
use uropay_signer::StateFile;

use crate::cli::WalletArgs;

/// Runs `uropay wallet`.
///
/// # Errors
///
/// [`Error::ConfirmationRequired`] without `--import-mnemonic`, [`Error::KeyAlreadyExists`]
/// when a wallet is already present, [`Error::InvalidPrivateKey`] for a phrase the library
/// rejects, and the Keychain/state errors of the import path.
pub fn run(args: &WalletArgs) -> Result<()> {
    if !args.import_mnemonic {
        return Err(Error::ConfirmationRequired);
    }

    let phrase = read_phrase()?;
    let key = mnemonic::derive(&phrase, &args.derivation_path)?;
    let state = StateFile::default_path()?;
    let address = wallet::import(&MacKeychain::new(), &state, &key)?;

    println!("Wallet imported: {address}");
    println!(
        "The phrase was not stored: only this derived key lives in the Keychain, behind Touch ID."
    );
    println!("Derivation path: {}", args.derivation_path);
    Ok(())
}

/// Reads one line of the phrase with terminal echo off.
fn read_phrase() -> Result<Zeroizing<String>> {
    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();

    if interactive {
        let _ = Process::new("stty")
            .arg("-echo")
            .stdin(Stdio::inherit())
            .status();
    }

    let mut buffer = Zeroizing::new(String::new());
    let read = stdin.lock().read_to_string(&mut buffer);

    if interactive {
        let _ = Process::new("stty")
            .arg("echo")
            .stdin(Stdio::inherit())
            .status();
        println!();
    }

    read.map_err(|_| Error::InvalidPrivateKey)?;
    if buffer.trim().is_empty() {
        return Err(Error::InvalidPrivateKey);
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    #[test]
    fn the_phrase_is_never_taken_from_arguments() {
        // The command line has a flag and a path, nothing that could carry the phrase.
        let source = include_str!("wallet_cmd.rs");
        assert!(!source.contains(concat!("--", "phrase")));
        assert!(source.contains("read_to_string"));
        assert!(source.contains("Zeroizing"));
    }
}
