//! «Контакты»: the local address book and the import from macOS Contacts.

use super::*;

impl SettingsWindow {
    pub(super) fn with_contacts(mut self) -> Self {
        self.reload_contacts();
        self
    }

    pub(super) fn contacts_path() -> Result<PathBuf, Error> {
        Ok(config::default_data_dir()?.join("contacts.json"))
    }

    pub(super) fn reload_contacts(&mut self) {
        match Self::contacts_path().and_then(|path| Book::load(&path)) {
            Ok(book) => self.contacts = book.contacts().to_vec(),
            Err(error) => {
                self.contacts.clear();
                self.contacts_notice = Notice::error(error.localized(self.locale()));
            }
        }
    }

    pub(super) fn add_contact(&mut self) {
        let locale = self.locale();
        let result = Target::parse(&self.contact_target).and_then(|target| {
            let path = Self::contacts_path()?;
            let mut book = Book::load(&path)?;
            book.add_target(&self.contact_name, &target)?;
            book.save(&path)
        });
        match result {
            Ok(()) => {
                self.contacts_notice = Notice::ok(format!(
                    "{}: {}",
                    self.labels.contact_added,
                    self.contact_name.trim()
                ));
                self.contact_name.clear();
                self.contact_target.clear();
            }
            Err(error) => self.contacts_notice = Notice::error(error.localized(locale)),
        }
        self.reload_contacts();
    }

    pub(super) fn remove_contact(&mut self, name: &str) {
        let locale = self.locale();
        let result = Self::contacts_path().and_then(|path| {
            let mut book = Book::load(&path)?;
            book.remove(name)?;
            book.save(&path)
        });
        self.contacts_notice = match result {
            Ok(()) => Notice::ok(format!("{}: {name}", self.labels.contact_removed)),
            Err(error) => Notice::error(error.localized(locale)),
        };
        self.confirm_remove = None;
        self.reload_contacts();
    }

    /// Reads macOS Contacts on a worker thread: the first run waits for the permission prompt.
    pub(super) fn import_contacts(&mut self, ctx: &egui::Context) {
        self.contacts_notice = None;
        let labels = self.labels;
        let locale = self.locale();
        self.start_job(ctx, Job::ImportContacts, move |_| {
            let result = Self::contacts_path().and_then(|path| macos_contacts::import_into(&path));
            Msg::Text(
                result
                    .map(|report| {
                        format!(
                            "{}: {} · {}: {} · {}: {}",
                            labels.contacts_imported,
                            report.added,
                            labels.import_skipped,
                            report.skipped,
                            labels.import_ambiguous,
                            report.ambiguous
                        )
                    })
                    .map_err(|error| error.localized(locale)),
            )
        });
    }

    pub(super) fn contacts_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        if self.contacts.is_empty() {
            ui.weak(l.contacts_empty);
        } else {
            let mut remove: Option<String> = None;
            egui::Grid::new("uropay.contacts")
                .num_columns(3)
                .spacing([12.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    for contact in &self.contacts {
                        ui.label(&contact.name);
                        ui.label(egui::RichText::new(short_target(&contact.address)).monospace())
                            .on_hover_text(&contact.address);
                        if self.confirm_remove.as_deref() == Some(contact.name.as_str()) {
                            ui.horizontal(|ui| {
                                if ui.button(l.confirm_delete).clicked() {
                                    remove = Some(contact.name.clone());
                                }
                                if ui.button("×").clicked() {
                                    self.confirm_remove = None;
                                }
                            });
                        } else if ui.button(l.delete).clicked() {
                            self.confirm_remove = Some(contact.name.clone());
                        }
                        ui.end_row();
                    }
                });
            if let Some(name) = remove {
                self.remove_contact(&name);
            }
        }
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.contact_name)
                    .hint_text(l.contact_name_hint)
                    .desired_width(130.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.contact_target)
                    .hint_text(l.contact_target_hint)
                    .desired_width(230.0),
            );
        });
        ui.horizontal(|ui| {
            let ready =
                !self.contact_name.trim().is_empty() && !self.contact_target.trim().is_empty();
            if ui
                .add_enabled(ready, theme::primary(&pal(ui), l.add_contact))
                .clicked()
            {
                self.add_contact();
            }
            if ui.button(l.import_contacts).clicked() {
                self.import_contacts(ui.ctx());
            }
        });
        ui.small(l.contacts_note);
        notice_ui(ui, self.contacts_notice.as_ref());
    }
}
