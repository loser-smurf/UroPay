//! `uropay contacts`: the local address book and the optional macOS import.
//!
//! Actions are explicit and exactly one per invocation: `--add`, `--edit`, `--rename`,
//! `--remove`, `--list`, `--import-macos`. A duplicate name is refused instead of
//! shadowing an older entry. The macOS import is opt-in, keeps only names and Ethereum
//! addresses, and never overwrites a local contact.

use uropay_core::{config, Config, Error, Locale, Recipient, Result};
use uropay_intent::Book;

use crate::cli::ContactsArgs;
use crate::macos_contacts;

fn say(config: &Config, en: &str, ru: &str) {
    if config.locale == Locale::Ru {
        println!("{ru}");
    } else {
        println!("{en}");
    }
}

/// Runs `uropay contacts`.
///
/// # Errors
///
/// [`Error::ConfirmationRequired`] when no action or more than one action was asked for,
/// [`Error::ContactsInvalid`] for an unusable entry, and the read/write errors of [`Book`].
pub fn run(config: &Config, args: &ContactsArgs) -> Result<()> {
    let data_dir = config::default_data_dir()?;
    let path = data_dir.join("contacts.json");

    let actions = [
        args.add.is_some(),
        args.edit.is_some(),
        args.rename.is_some(),
        args.remove.is_some(),
        args.list,
        args.import_macos,
    ]
    .into_iter()
    .filter(|chosen| *chosen)
    .count();
    if actions != 1 {
        return Err(Error::ConfirmationRequired);
    }

    if args.list {
        let book = Book::load(&path)?;
        for contact in book.contacts() {
            println!("{}\t{}", contact.name, contact.address);
        }
        return Ok(());
    }

    if args.import_macos {
        return import_macos(config, &path);
    }

    let mut book = Book::load(&path)?;

    if let Some(name) = &args.add {
        let address = args.address.as_deref().ok_or(Error::ConfirmationRequired)?;
        let address: Recipient = address.parse()?;
        book.add(name, &address)?;
        book.save(&path)?;
        say(
            config,
            &format!("Contact added: {name}"),
            &format!("Контакт добавлен: {name}"),
        );
        return Ok(());
    }

    if let Some(name) = &args.edit {
        let address = args.address.as_deref().ok_or(Error::ConfirmationRequired)?;
        let address: Recipient = address.parse()?;
        book.set_address(name, &address)?;
        book.save(&path)?;
        say(
            config,
            &format!("Contact updated: {name}"),
            &format!("Контакт обновлён: {name}"),
        );
        return Ok(());
    }

    if let Some(name) = &args.rename {
        let new_name = args.to.as_deref().ok_or(Error::ConfirmationRequired)?;
        book.rename(name, new_name)?;
        book.save(&path)?;
        say(
            config,
            &format!("Contact renamed: {name} → {new_name}"),
            &format!("Контакт переименован: {name} → {new_name}"),
        );
        return Ok(());
    }

    if let Some(name) = &args.remove {
        let removed = book.remove(name)?;
        book.save(&path)?;
        say(
            config,
            &format!("Contact removed: {}", removed.name),
            &format!("Контакт удалён: {}", removed.name),
        );
        return Ok(());
    }

    Ok(())
}

/// Imports names and Ethereum addresses from macOS Contacts, never overwriting local data.
fn import_macos(config: &Config, path: &std::path::Path) -> Result<()> {
    let imported = macos_contacts::import()?;
    let mut book = Book::load(path)?;
    let mut added = 0usize;
    let mut skipped = 0usize;

    for (name, address) in imported {
        if book
            .contacts()
            .iter()
            .any(|contact| contact.name.trim().to_lowercase() == name.trim().to_lowercase())
        {
            skipped += 1;
            continue;
        }
        match book.add(&name, &address) {
            Ok(()) => added += 1,
            Err(_) => skipped += 1,
        }
    }
    book.save(path)?;

    say(
        config,
        &format!("Imported {added} contacts; skipped {skipped} (existing or unusable)."),
        &format!("Импортировано {added}; пропущено {skipped} (уже есть или непригодны)."),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use uropay_core::{ChainId, ErrorKind, Limits};

    fn config() -> Config {
        Config {
            chain: ChainId::SEPOLIA,
            locale: Locale::En,
            slippage_bps: 100,
            limits: Limits::default(),
            rpc_url: None,
            voice_device: None,
            voice_responses: true,
            sound_ducking: true,
        }
    }

    fn no_action() -> ContactsArgs {
        ContactsArgs {
            add: None,
            address: None,
            list: false,
            edit: None,
            rename: None,
            to: None,
            remove: None,
            import_macos: false,
        }
    }

    #[test]
    fn no_action_is_a_confirmation_error() {
        assert_eq!(
            run(&config(), &no_action()).unwrap_err().kind(),
            ErrorKind::Security
        );
    }

    #[test]
    fn two_actions_are_refused_instead_of_guessed() {
        let args = ContactsArgs {
            list: true,
            remove: Some("Мария".to_owned()),
            ..no_action()
        };
        assert_eq!(
            run(&config(), &args).unwrap_err().kind(),
            ErrorKind::Security
        );
    }

    #[test]
    fn rename_requires_a_new_name() {
        let args = ContactsArgs {
            rename: Some("Мария".to_owned()),
            ..no_action()
        };
        assert_eq!(
            run(&config(), &args).unwrap_err().kind(),
            ErrorKind::Security
        );
    }
}
