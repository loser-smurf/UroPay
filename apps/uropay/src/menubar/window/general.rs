//! «Основные»: state, interface language and the Sepolia RPC.

use super::*;

impl SettingsWindow {
    /// The RPC endpoint from its field, or none (`clear`): the public default is used.
    pub(super) fn save_rpc(&mut self, ctx: &egui::Context, clear: bool) {
        let labels = self.labels;
        let url = self.rpc_input.trim().to_owned();
        if !clear && url.is_empty() {
            return;
        }
        // sepolia.etherscan.io and the like answer with a web page, never JSON-RPC.
        if !clear && uropay_core::config::rpc_url_is_explorer(&url) {
            self.network_notice =
                Notice::error(uropay_core::Error::RpcNotJsonRpc.localized(self.locale()));
            return;
        }
        let saved = self.save_now(|next| {
            next.rpc_url = (!clear).then_some(url);
        });
        self.network_notice = match saved {
            Ok(()) => {
                self.rpc_input.zeroize();
                forget_field(ctx, rpc_field());
                Notice::ok(labels.rpc_saved)
            }
            Err(error) => Notice::error(error),
        };
    }

    /// The interface language, right away: the window switches to it.
    pub(super) fn save_locale(&mut self, ctx: &egui::Context, locale: Locale) {
        match self.save_now(|next| next.locale = locale) {
            Ok(()) => {
                self.locale = locale;
                self.labels = labels_for(locale);
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                    self.labels.window_title.to_owned(),
                ));
                self.interface_notice = Notice::ok(self.labels.saved);
            }
            Err(error) => self.interface_notice = Notice::error(error),
        }
    }

    pub(super) fn status_ui(&self, ui: &mut egui::Ui) {
        let l = self.labels;
        egui::Grid::new("status")
            .num_columns(2)
            .spacing([18.0, 8.0])
            .show(ui, |ui| {
                ui.weak(l.network);
                ui.label("Ethereum Sepolia · 11155111");
                ui.end_row();

                ui.weak(l.wallet);
                match &self.status.address {
                    Some(address) => {
                        ui.monospace(short_target(address)).on_hover_text(address);
                    }
                    None => presence(ui, false, "", l.not_imported),
                }
                ui.end_row();

                ui.weak(l.gemini_key);
                presence(ui, self.status.gemini, l.present, l.missing);
                ui.end_row();

                ui.weak(l.rpc);
                let rpc = self
                    .config
                    .as_ref()
                    .is_some_and(|config| config.rpc_url.is_some());
                // Without the user's endpoint the public default is used: still a working RPC.
                presence(
                    ui,
                    true,
                    if rpc { l.configured } else { l.rpc_default },
                    l.not_configured,
                );
                ui.end_row();
            });
        ui.add_space(2.0);
        ui.small(l.network_note);
    }

    /// The Sepolia RPC endpoint: masked while typed, never shown back.
    pub(super) fn network_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let rpc_configured = self
            .config
            .as_ref()
            .is_some_and(|config| config.rpc_url.is_some());
        ui.weak(l.rpc_url);
        ui.add(
            egui::TextEdit::singleline(&mut *self.rpc_input)
                .id(rpc_field())
                .password(true)
                .hint_text(if rpc_configured {
                    l.rpc_hint_replace
                } else {
                    l.rpc_hint_new
                })
                .desired_width(f32::INFINITY),
        );
        ui.horizontal(|ui| {
            let ready = self.config.is_some() && !self.rpc_input.trim().is_empty();
            if ui
                .add_enabled(ready, theme::primary(&pal(ui), l.save_rpc))
                .clicked()
            {
                self.save_rpc(ui.ctx(), false);
            }
            if rpc_configured && ui.button(l.clear_rpc).clicked() {
                self.save_rpc(ui.ctx(), true);
            }
        });
        ui.small(l.rpc_note);
        notice_ui(ui, self.network_notice.as_ref());
    }

    /// The interface language, saved at once.
    pub(super) fn interface_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let mut chosen = self.locale;
        ui.horizontal(|ui| {
            ui.weak(l.language);
            ui.selectable_value(&mut chosen, Locale::En, "English");
            ui.selectable_value(&mut chosen, Locale::Ru, "Русский");
        });
        if chosen != self.locale {
            self.save_locale(ui.ctx(), chosen);
        }
        notice_ui(ui, self.interface_notice.as_ref());
    }
}
