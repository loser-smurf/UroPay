//! `uropay contacts`: the local address book.
//!
//! Adding is explicit and local: a name and an address the user typed. The same checks as
//! loading apply, and a duplicate name is refused instead of shadowing an older entry.
//! Nothing here talks to the network or to Gemini.

use uropay_core::{Config, Error, Recipient, Result};
use uropay_intent::Book;

use crate::cli::ContactsArgs;

/// Runs `uropay contacts`.
///
/// # Errors
///
/// [`Error::ConfirmationRequired`] when neither `--add` nor `--list` was asked for,
/// [`Error::ContactsInvalid`] for an unusable entry, and the read/write errors of [`Book`].
pub fn run(config: &Config, args: &ContactsArgs) -> Result<()> {
    let data_dir = uropay_core::config::default_data_dir()?;
    let path = data_dir.join("contacts.json");

    if args.list {
        let book = Book::load(&path)?;
        for contact in book.contacts() {
            println!("{}\t{}", contact.name, contact.address);
        }
        return Ok(());
    }

    let name = args.add.as_deref().ok_or(Error::ConfirmationRequired)?;
    let address = args.address.as_deref().ok_or(Error::ConfirmationRequired)?;
    let address: Recipient = address.parse()?;

    let mut book = Book::load(&path)?;
    book.add(name, &address)?;
    book.save(&path)?;

    if config.locale == uropay_core::Locale::Ru {
        println!("Контакт добавлен: {name}");
    } else {
        println!("Contact added: {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use uropay_core::{ErrorKind, Locale};

    fn config() -> Config {
        Config {
            chain: uropay_core::ChainId::SEPOLIA,
            locale: Locale::En,
            slippage_bps: 100,
            limits: uropay_core::Limits::default(),
            rpc_url: Some("https://127.0.0.1:1".to_owned()),
        }
    }

    #[test]
    fn no_action_is_a_confirmation_error() {
        let args = ContactsArgs {
            add: None,
            address: None,
            list: false,
        };
        assert_eq!(
            run(&config(), &args).unwrap_err().kind(),
            ErrorKind::Security
        );
    }
}
