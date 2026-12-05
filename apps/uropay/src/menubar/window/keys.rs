//! «Ключи»: the wallet key and the Gemini key. Keys are written and checked, never read back.

use super::*;

impl SettingsWindow {
    pub(super) fn import_wallet(&mut self, ctx: &egui::Context) {
        // Move the buffer out (no copy) and leave an empty one behind.
        let secret = Zeroizing::new(std::mem::take(&mut *self.wallet_secret));
        forget_field(ctx, wallet_field());
        let input = self.wallet_input;
        let path = self.derivation_path.trim().to_owned();
        let done = self.labels.imported;
        let locale = self.locale();

        self.start_job(ctx, Job::ImportWallet, move |_| {
            let imported = (|| -> Result<String, Error> {
                let key = derive_key(input, &secret, &path)?;
                drop(secret);
                let state = StateFile::default_path()?;
                let address = wallet::import(&MacKeychain::new(), &state, &key)?;
                Ok(format!("{done}: {address}"))
            })();
            Msg::Text(imported.map_err(|error| error.localized(locale)))
        });
    }

    /// Derives the key from the typed secret on this thread (no Keychain, no prompt) and
    /// shows the address it belongs to. Nothing is stored.
    pub(super) fn preview_replacement(&mut self) {
        let locale = self.locale();
        match derive_key(
            self.wallet_input,
            &self.wallet_secret,
            &self.derivation_path,
        )
        .and_then(|key| key.address())
        {
            Ok(address) => {
                self.replace_preview = Some(address.to_string());
                self.wallet_notice = None;
            }
            Err(error) => {
                self.replace_preview = None;
                self.wallet_notice = Notice::error(error.localized(locale));
            }
        }
    }

    /// Replaces the wallet through staging; the new key must derive the address the user was
    /// shown. Nothing is read from the Keychain, so there is no Touch ID prompt.
    pub(super) fn replace_wallet(&mut self, ctx: &egui::Context) {
        let Some(shown) = self.replace_preview.take() else {
            return;
        };
        let secret = Zeroizing::new(std::mem::take(&mut *self.wallet_secret));
        forget_field(ctx, wallet_field());
        let input = self.wallet_input;
        let path = self.derivation_path.trim().to_owned();
        let done = self.labels.wallet_replaced;
        let locale = self.locale();

        self.start_job(ctx, Job::ReplaceWallet, move |_| {
            let replaced = (|| -> Result<String, Error> {
                let key = derive_key(input, &secret, &path)?;
                drop(secret);
                let new_address = key.address()?;
                if new_address.to_string() != shown {
                    return Err(Error::ConfirmationRequired);
                }
                let state = StateFile::default_path()?;
                let store = MacKeychain::new();
                let old_address = wallet::address(&state)?;
                let confirmation = ReplaceConfirmation::new(old_address, new_address);
                let address = wallet::replace(&store, &state, &key, confirmation)?;
                Ok(format!("{done}: {address}"))
            })();
            Msg::Text(replaced.map_err(|error| error.localized(locale)))
        });
    }

    pub(super) fn store_gemini(&mut self, ctx: &egui::Context) {
        let mut secret = Zeroizing::new(std::mem::take(&mut *self.gemini_secret));
        forget_field(ctx, gemini_field());
        if !gemini_key_is_plausible(&secret) {
            secret.zeroize();
            self.gemini_notice = Notice::error(self.labels.gemini_invalid);
            return;
        }
        let done = self.labels.gemini_saved;
        let locale = self.locale();
        self.start_job(ctx, Job::StoreGemini, move |_| {
            Msg::Text(
                crate::gemini_key::store(secret.trim().as_bytes())
                    .map(|()| done.to_owned())
                    .map_err(|error| error.localized(locale)),
            )
        });
    }

    pub(super) fn delete_gemini(&mut self, ctx: &egui::Context) {
        self.confirm_gemini_delete = false;
        let done = self.labels.gemini_deleted;
        let locale = self.locale();
        self.start_job(ctx, Job::DeleteGemini, move |_| {
            Msg::Text(
                MacKeychain::new()
                    .delete(Item::GEMINI_KEY)
                    .map(|()| done.to_owned())
                    .map_err(|error| error.localized(locale)),
            )
        });
    }

    pub(super) fn wallet_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let replacing = self.status.has_wallet();
        if replacing {
            ui.label(l.wallet_present_note);
            if !self.replacing
                && ui
                    .add_enabled(!self.busy(), egui::Button::new(l.replace_wallet))
                    .clicked()
            {
                self.replacing = true;
                self.replace_preview = None;
            }
        }
        if !replacing || self.replacing {
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut self.wallet_input,
                    WalletInput::PrivateKey,
                    l.private_key,
                );
                ui.selectable_value(&mut self.wallet_input, WalletInput::Mnemonic, l.mnemonic);
            });
            let hint = match self.wallet_input {
                WalletInput::PrivateKey => l.private_key_hint,
                WalletInput::Mnemonic => l.mnemonic_hint,
            };
            let mut edited = ui
                .add(
                    egui::TextEdit::singleline(&mut *self.wallet_secret)
                        .id(wallet_field())
                        .password(true)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                )
                .changed();
            if self.wallet_input == WalletInput::Mnemonic {
                ui.horizontal(|ui| {
                    ui.label(l.derivation_path);
                    edited |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.derivation_path)
                                .font(egui::TextStyle::Monospace),
                        )
                        .changed();
                });
            }
            let ready = !self.wallet_secret.trim().is_empty() && !self.busy();
            if replacing {
                // Any edit after the preview invalidates it: the user confirms what they saw.
                if edited {
                    self.replace_preview = None;
                }
                if let Some(address) = &self.replace_preview {
                    ui.horizontal(|ui| {
                        ui.label(l.replace_new_address);
                        ui.monospace(address);
                    });
                    ui.colored_label(pal(ui).orange, l.replace_note);
                }
                ui.horizontal(|ui| {
                    if self.replace_preview.is_none() {
                        if ui
                            .add_enabled(ready, egui::Button::new(l.replace_check))
                            .clicked()
                        {
                            self.preview_replacement();
                        }
                    } else if ui
                        .add_enabled(ready, theme::primary(&pal(ui), l.replace_confirm))
                        .clicked()
                    {
                        self.replace_wallet(ui.ctx());
                    }
                    if ui.button(l.cancel).clicked() {
                        self.replacing = false;
                        self.replace_preview = None;
                        self.wallet_secret.zeroize();
                        forget_field(ui.ctx(), wallet_field());
                    }
                });
            } else if ui
                .add_enabled(ready, theme::primary(&pal(ui), l.import))
                .clicked()
            {
                self.import_wallet(ui.ctx());
            }
            ui.small(l.wallet_note);
        }
        if matches!(self.running(), Some(Job::ImportWallet | Job::ReplaceWallet)) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(l.saving_key);
            });
        }
        notice_ui(ui, self.wallet_notice.as_ref());
    }

    pub(super) fn gemini_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        if self.status.gemini {
            ui.label(l.gemini_present_note);
        }
        ui.add(
            egui::TextEdit::singleline(&mut *self.gemini_secret)
                .id(gemini_field())
                .password(true)
                .hint_text(if self.status.gemini {
                    l.gemini_replace_hint
                } else {
                    l.gemini_hint
                })
                .desired_width(f32::INFINITY),
        );
        let ready = !self.gemini_secret.trim().is_empty() && !self.busy();
        ui.horizontal(|ui| {
            let save = if self.status.gemini {
                l.replace_key
            } else {
                l.save_to_keychain
            };
            if ui
                .add_enabled(ready, theme::primary(&pal(ui), save))
                .clicked()
            {
                self.store_gemini(ui.ctx());
            }
            if self.status.gemini {
                if self.confirm_gemini_delete {
                    if ui.button(l.confirm_delete).clicked() {
                        self.delete_gemini(ui.ctx());
                    }
                    if ui.button("×").clicked() {
                        self.confirm_gemini_delete = false;
                    }
                } else if ui.button(l.delete).clicked() {
                    self.confirm_gemini_delete = true;
                }
            }
        });
        notice_ui(ui, self.gemini_notice.as_ref());
    }
}

/// A Gemini key is one token of printable ASCII; anything else is a paste accident.
/// The key the user typed: a hex private key or a phrase with a derivation path.
pub(super) fn derive_key(
    input: WalletInput,
    secret: &Zeroizing<String>,
    path: &str,
) -> Result<WalletKey, Error> {
    match input {
        WalletInput::PrivateKey => WalletKey::parse(secret),
        WalletInput::Mnemonic => mnemonic::derive(secret, path.trim()),
    }
}

pub(super) fn gemini_key_is_plausible(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty() && key.len() <= MAX_GEMINI_KEY_LEN && key.bytes().all(|b| b.is_ascii_graphic())
}
