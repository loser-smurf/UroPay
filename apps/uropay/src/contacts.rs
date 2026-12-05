//! `uropay contacts`: the local address book and the optional macOS import.
//!
//! Actions are explicit and at most one per invocation: `--add`, `--edit`, `--rename`,
//! `--remove`, `--list`, `--import-macos`; without one the book is listed. A duplicate name is refused instead of
//! shadowing an older entry. The macOS import is opt-in, keeps only names and Ethereum
//! addresses, and never overwrites a local contact.

use uropay_core::{config, Config, Error, Locale, Recipient, Result};
use uropay_intent::{Book, Target};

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
/// [`Error::SettingInvalid`] when more than one action was asked for (none lists the book),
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
    if actions > 1 {
        return Err(Error::SettingInvalid {
            reason:
                "choose one action: --add, --edit, --rename, --remove, --list or --import-macos",
        });
    }

    // No action prints the book: the harmless, expected default.
    if args.list || actions == 0 {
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
        let target = args.address.as_deref().ok_or(Error::ConfirmationRequired)?;
        book.add_target(name, &Target::parse(target)?)?;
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

/// Imports names with an address or an ENS name from macOS Contacts, never overwriting.
fn import_macos(config: &Config, path: &std::path::Path) -> Result<()> {
    let report = macos_contacts::import_into(path)?;
    say(
        config,
        &format!(
            "Imported {}; skipped {} (existing or unusable), {} with several wallets.",
            report.added, report.skipped, report.ambiguous
        ),
        &format!(
            "Импортировано {}; пропущено {} (уже есть или непригодны), {} с несколькими кошельками.",
            report.added, report.skipped, report.ambiguous
        ),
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
            swap_limits: Limits::swap_default(),
            rpc_url: None,
            voice_device: None,
            voice_responses: true,
            sound_ducking: true,
            gemini_model: None,
            speech_language: uropay_core::SpeechLanguage::Auto,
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
    fn two_actions_are_refused_instead_of_guessed() {
        let args = ContactsArgs {
            list: true,
            remove: Some("Мария".to_owned()),
            ..no_action()
        };
        // Refused before the book is touched: nothing is read or written.
        assert!(matches!(
            run(&config(), &args),
            Err(Error::SettingInvalid { .. })
        ));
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
