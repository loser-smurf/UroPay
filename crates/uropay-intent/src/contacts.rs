//! The minimal local address book.
//!
//! A name is resolved **here**, on disk, after the model's answer is validated. The model
//! never sees the book and never learns an address from it (stage 5.3): it echoes the name
//! the user said, and this module maps that name to one address.
//!
//! Rules that keep a name from becoming a silent redirect:
//! - matching is case-insensitive on the trimmed name, and nothing else: no fuzzy match,
//!   no prefix match, no "closest" entry;
//! - a name present twice is [`Error::ContactAmbiguous`] with the number of matches, not a
//!   pick, and the CLI asks the user to choose;
//! - a name absent is [`Error::ContactNotFound`], never a guess;
//! - addresses are parsed on load, so a damaged file fails whole instead of half-resolving.
//!
//! The file lives next to the config (`contacts.json`, mode `0600`) and contains public
//! data only; the private key is still only in the Keychain.

use std::path::Path;

use serde::{Deserialize, Serialize};

use uropay_core::secure_fs::{ensure_private_dir, write_atomic_private};
use uropay_core::{Error, Recipient, Result};

use crate::intent::MAX_RECIPIENT_CHARS;

/// Current on-disk format version.
pub const VERSION: u32 = 1;
/// Longest accepted contact name, in characters.
pub const MAX_NAME_CHARS: usize = MAX_RECIPIENT_CHARS;
/// Upper bound on entries, so a damaged or hostile file cannot grow without limit.
pub const MAX_CONTACTS: usize = 256;

/// One named address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contact {
    /// The name the user says.
    pub name: String,
    /// The address, as a checksummed string on disk.
    pub address: String,
}

/// The address book, ready to resolve names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    contacts: Vec<Contact>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireBook {
    version: u32,
    contacts: Vec<Contact>,
}

impl Book {
    /// Loads the book. A missing file is an empty book, not an error.
    ///
    /// # Errors
    ///
    /// [`Error::ContactsRead`] / [`Error::ContactsParse`] for an unreadable or broken file,
    /// [`Error::UnsupportedConfigVersion`] for another version, [`Error::ContactsInvalid`]
    /// for an entry that cannot be used.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(source) => {
                return Err(Error::ContactsRead {
                    path: path.to_path_buf(),
                    source,
                })
            }
        };

        let wire: WireBook =
            serde_json::from_slice(&bytes).map_err(|source| Error::ContactsParse {
                path: path.to_path_buf(),
                source,
            })?;
        if wire.version != VERSION {
            return Err(Error::UnsupportedConfigVersion {
                found: wire.version,
                supported: VERSION,
            });
        }
        if wire.contacts.len() > MAX_CONTACTS {
            return Err(Error::ContactsInvalid {
                reason: "the address book has too many entries",
            });
        }

        let book = Self {
            contacts: wire.contacts,
        };
        book.validate()?;
        Ok(book)
    }

    /// Writes the book atomically, mode `0600`, refusing a non-private parent directory.
    ///
    /// # Errors
    ///
    /// [`Error::ContactsWrite`], [`Error::ConfigPermissions`] and
    /// [`Error::UnsupportedPlatform`] from the secure writer; [`Error::ContactsInvalid`] for
    /// an entry that cannot be used.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let Some(parent) = path.parent() else {
            return Err(Error::ConfigPathInvalid);
        };
        ensure_private_dir(parent).map_err(|source| Error::ContactsWrite {
            path: parent.to_path_buf(),
            source,
        })?;
        let wire = WireBook {
            version: VERSION,
            contacts: self.contacts.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&wire).map_err(|source| Error::ContactsParse {
            path: path.to_path_buf(),
            // Encoding cannot really fail for this shape; keep one broken-file contract.
            source,
        })?;
        write_atomic_private(path, &bytes).map_err(|source| Error::ContactsWrite {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Resolves a name to exactly one address.
    ///
    /// # Errors
    ///
    /// [`Error::ContactNotFound`] when nothing matches and [`Error::ContactAmbiguous`] when
    /// more than one entry has that name. Neither case returns an address.
    pub fn resolve(&self, name: &str) -> Result<Recipient> {
        let wanted = name.trim();
        let matches: Vec<&Contact> = self
            .contacts
            .iter()
            .filter(|contact| contact.name.trim().to_lowercase() == wanted.to_lowercase())
            .collect();

        match matches.as_slice() {
            [] => Err(Error::ContactNotFound),
            [contact] => Recipient::new(uropay_core::address::parse(&contact.address)?),
            many => Err(Error::ContactAmbiguous { count: many.len() }),
        }
    }

    /// All entries, for `contacts list`.
    #[must_use]
    pub fn contacts(&self) -> &[Contact] {
        &self.contacts
    }

    /// Adds an entry, refusing a name that would then be ambiguous.
    ///
    /// # Errors
    ///
    /// [`Error::ContactsInvalid`] for an unusable name or address and for a duplicate name,
    /// [`Error::ZeroRecipient`] for the zero address.
    pub fn add(&mut self, name: &str, address: &Recipient) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(Error::ContactsInvalid {
                reason: "the contact name is empty or too long",
            });
        }
        if name.chars().any(char::is_control)
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '\'' | '.'))
        {
            return Err(Error::ContactsInvalid {
                reason: "the contact name has unexpected characters",
            });
        }
        if self
            .contacts
            .iter()
            .any(|contact| contact.name.trim().to_lowercase() == name.to_lowercase())
        {
            return Err(Error::ContactsInvalid {
                reason: "a contact with that name already exists",
            });
        }
        if self.contacts.len() >= MAX_CONTACTS {
            return Err(Error::ContactsInvalid {
                reason: "the address book has too many entries",
            });
        }

        self.contacts.push(Contact {
            name: name.to_string(),
            address: address.to_string(),
        });
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        for contact in &self.contacts {
            if contact.name.trim().is_empty()
                || contact.name.chars().count() > MAX_NAME_CHARS
                || contact.name.chars().any(char::is_control)
            {
                return Err(Error::ContactsInvalid {
                    reason: "an entry has an unusable name",
                });
            }
            Recipient::new(uropay_core::address::parse(&contact.address)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{Book, MAX_CONTACTS};
    use uropay_core::{Error, ErrorKind, Recipient};

    const ADDRESS: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
    const OTHER: &str = "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf";

    fn address(text: &str) -> Recipient {
        Recipient::new(uropay_core::address::parse(text).expect("valid address")).expect("non-zero")
    }

    #[test]
    fn a_missing_file_is_an_empty_book() {
        let dir = tempfile::tempdir().expect("tempdir");
        let book = Book::load(&dir.path().join("contacts.json")).expect("empty");
        assert!(book.contacts().is_empty());
        assert_eq!(
            book.resolve("Мария").unwrap_err().kind(),
            ErrorKind::Security
        );
    }

    #[test]
    fn saves_loads_and_resolves_case_insensitively() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("contacts.json");

        let mut book = Book::default();
        book.add("Мария", &address(ADDRESS)).expect("add");
        book.add("Bob", &address(OTHER)).expect("add");
        book.save(&path).expect("save");

        let loaded = Book::load(&path).expect("load");
        assert_eq!(
            loaded.resolve("  мария ").expect("resolve"),
            address(ADDRESS)
        );
        assert_eq!(loaded.resolve("BOB").expect("resolve"), address(OTHER));
        assert!(matches!(
            loaded.resolve("Алиса").unwrap_err(),
            Error::ContactNotFound
        ));
    }

    #[test]
    fn two_entries_with_one_name_are_ambiguous_not_a_pick() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("contacts.json");
        std::fs::write(
            &path,
            format!(
                r#"{{"version":1,"contacts":[{{"name":"Мария","address":"{ADDRESS}"}},{{"name":"мария","address":"{OTHER}"}}]}}"#
            ),
        )
        .expect("write");

        let book = Book::load(&path).expect("load");
        assert!(matches!(
            book.resolve("Мария").unwrap_err(),
            Error::ContactAmbiguous { count: 2 }
        ));
    }

    #[test]
    fn add_refuses_a_duplicate_name() {
        let mut book = Book::default();
        book.add("Мария", &address(ADDRESS)).expect("add");
        assert_eq!(
            book.add("мария", &address(OTHER)).unwrap_err().kind(),
            ErrorKind::System
        );
        assert_eq!(book.contacts().len(), 1);
    }

    #[test]
    fn broken_files_fail_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        for body in [
            r#"{"version":1,"contacts":[{"name":"","address":"0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"}]}"#.to_owned(),
            format!(r#"{{"version":1,"contacts":[{{"name":"Мария","address":"{ADDRESS}","extra":1}}]}}"#),
            format!(r#"{{"version":2,"contacts":[{{"name":"Мария","address":"{ADDRESS}"}}]}}"#),
            r#"{"version":1,"contacts":[{"name":"Мария","address":"0x1234"}]}"#.to_owned(),
        ] {
            let path = dir.path().join(format!("{}.json", body.len()));
            std::fs::write(&path, body).expect("write");
            assert!(
                Book::load(&path).is_err(),
                "a broken book must not half-load"
            );
        }
    }

    #[test]
    fn too_many_entries_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("contacts.json");
        let entries: Vec<String> = (0..=MAX_CONTACTS)
            .map(|index| format!(r#"{{"name":"c{index}","address":"{ADDRESS}"}}"#))
            .collect();
        std::fs::write(
            &path,
            format!(r#"{{"version":1,"contacts":[{}]}}"#, entries.join(",")),
        )
        .expect("write");
        assert!(matches!(
            Book::load(&path).unwrap_err(),
            Error::ContactsInvalid {
                reason: "the address book has too many entries"
            }
        ));
    }
}
