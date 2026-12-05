//! «Голос»: command language, microphone, sound, recognition test and the Gemini model.

use super::*;

impl SettingsWindow {
    pub(super) fn load_devices(&mut self, ctx: &egui::Context) {
        self.devices_requested = true;
        let locale = self.locale();
        self.start_job(ctx, Job::Devices, move |_| {
            Msg::Devices(voice::list_devices().map_err(|error| error.localized(locale)))
        });
    }

    /// Records one command through the listener and reports levels. No Gemini, no key.
    pub(super) fn test_microphone(&mut self, ctx: &egui::Context) {
        self.voice_notice = None;
        let device = self.voice_device.clone();
        let labels = self.labels;
        let locale = self.locale();
        self.start_job(ctx, Job::MicTest, move |report| {
            let result = voice::record(device.as_deref(), &mut |name| report(name));
            Msg::Text(
                result
                    .map(|recording| describe_recording(labels, &recording))
                    .map_err(|error| error.localized(locale)),
            )
        });
    }

    /// Records one command and recognizes it through Gemini, as `uropay voice` does, but
    /// stops at the validated intent: no plan, no signature.
    pub(super) fn recognize(&mut self, ctx: &egui::Context) {
        self.voice_notice = None;
        let device = self.voice_device.clone();
        let labels = self.labels;
        let locale = self.locale();
        let config = self.config.clone().unwrap_or_default();
        self.start_job(ctx, Job::Recognize, move |report| {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return Msg::Text(Err(labels.runtime_failed.to_owned()));
            };
            let result =
                runtime.block_on(voice::recognize(&config, device.as_deref(), &mut |name| {
                    report(name)
                }));
            Msg::Text(
                result
                    .map(|recognition| describe_recognition(labels, locale, &recognition))
                    .map_err(|error| error.localized(locale)),
            )
        });
    }

    /// The model in use: the saved one, or the built-in default.
    pub(super) fn current_model(&self) -> &str {
        self.config
            .as_ref()
            .and_then(|config| config.gemini_model.as_deref())
            .unwrap_or(uropay_intent::DEFAULT_MODEL)
    }

    /// Saves only the Gemini model, right away; the default is stored as «not set».
    pub(super) fn save_model(&mut self, model: &str) {
        let labels = self.labels;
        let Some(current) = &self.config else {
            self.model_notice = Notice::error(labels.settings_unreadable);
            return;
        };
        let mut next = current.clone();
        next.gemini_model = stored_model(model);
        let locale = self.locale();
        match next.save(&self.path) {
            Ok(()) => {
                self.config = Some(next);
                self.model_notice = Notice::ok(format!("{}: {}", labels.model_saved, model.trim()));
            }
            Err(error) => self.model_notice = Notice::error(error.localized(locale)),
        }
    }

    /// Model choice: the presets, or «Other…» with a free name (checked by `Config::save`).
    pub(super) fn model_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let current = self.current_model().to_owned();
        let mut chosen: Option<String> = None;
        let mut open_custom = false;
        ui.horizontal(|ui| {
            ui.weak(l.gemini_model);
            let shown = if self.model_custom {
                l.model_other.to_owned()
            } else {
                model_title(l, &current)
            };
            egui::ComboBox::from_id_salt("uropay.gemini-model")
                .selected_text(shown)
                .width(260.0)
                .show_ui(ui, |ui| {
                    for preset in MODEL_PRESETS {
                        let selected = !self.model_custom && current == preset;
                        if ui
                            .selectable_label(selected, model_title(l, preset))
                            .clicked()
                        {
                            chosen = Some(preset.to_owned());
                        }
                    }
                    if ui
                        .selectable_label(self.model_custom, l.model_other)
                        .clicked()
                    {
                        open_custom = true;
                    }
                });
        });
        if let Some(model) = chosen {
            self.model_custom = false;
            if model != current {
                self.save_model(&model);
            }
        } else if open_custom && !self.model_custom {
            self.model_custom = true;
            self.gemini_model = if MODEL_PRESETS.contains(&current.as_str()) {
                String::new()
            } else {
                current.clone()
            };
        }
        if self.model_custom {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.gemini_model)
                        .hint_text("gemini-…")
                        .font(egui::TextStyle::Monospace)
                        .desired_width(220.0),
                );
                let model = self.gemini_model.trim().to_owned();
                let ready = !model.is_empty() && model != current && !self.busy();
                if ui
                    .add_enabled(ready, theme::primary(&pal(ui), l.model_apply))
                    .clicked()
                {
                    self.save_model(&model);
                }
            });
        }
        ui.small(l.model_note);
    }

    /// One voice setting (microphone, spoken statuses, ducking), right away.
    pub(super) fn save_voice(&mut self, edit: impl FnOnce(&mut Config)) {
        let labels = self.labels;
        self.voice_notice = match self.save_now(edit) {
            Ok(()) => Notice::ok(labels.saved),
            Err(error) => Notice::error(error),
        };
    }

    /// The Gemini model that understands commands, saved at once.
    pub(super) fn model_section_ui(&mut self, ui: &mut egui::Ui) {
        self.model_ui(ui);
        notice_ui(ui, self.model_notice.as_ref());
    }

    /// Microphone choice, microphone test and command recognition. Stays interactive while
    /// a recording runs, so it can be cancelled.
    /// The saved command language.
    pub(super) fn speech_language(&self) -> SpeechLanguage {
        self.config
            .as_ref()
            .map_or(SpeechLanguage::Auto, |config| config.speech_language)
    }

    /// Saves only the command language, right away; the next command uses its model.
    pub(super) fn save_speech_language(&mut self, language: SpeechLanguage) {
        let labels = self.labels;
        let Some(current) = &self.config else {
            self.voice_notice = Notice::error(labels.settings_unreadable);
            return;
        };
        let mut next = current.clone();
        next.speech_language = language;
        let locale = self.locale();
        match next.save(&self.path) {
            Ok(()) => {
                self.config = Some(next);
                self.voice_notice = Notice::ok(labels.speech_saved);
            }
            Err(error) => self.voice_notice = Notice::error(error.localized(locale)),
        }
    }

    /// Command language and the speech model it uses.
    pub(super) fn speech_language_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let current = self.speech_language();
        let mut chosen = current;
        ui.horizontal(|ui| {
            ui.label(l.speech_language);
            egui::ComboBox::from_id_salt("uropay.speech-language")
                .selected_text(speech_language_title(l, current))
                .width(260.0)
                .show_ui(ui, |ui| {
                    for language in [SpeechLanguage::Auto, SpeechLanguage::Ru, SpeechLanguage::En] {
                        ui.selectable_value(
                            &mut chosen,
                            language,
                            speech_language_title(l, language),
                        );
                    }
                });
        });
        if chosen != current {
            self.save_speech_language(chosen);
        }
        let present = wake::speech_model_dirs_for(chosen);
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!("{}:", l.speech_model));
            for name in wake::speech_model_names(chosen) {
                ui.monospace(*name);
                if !present.iter().any(|dir| dir.ends_with(name)) {
                    ui.colored_label(pal(ui).orange, l.speech_model_missing);
                }
            }
        });
        ui.small(l.speech_note);
    }

    pub(super) fn voice_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let busy = self.busy();
        let running = self.running();

        group(ui, l.recognition_group);
        ui.add_enabled_ui(!busy, |ui| self.speech_language_ui(ui));

        group(ui, l.microphone);
        ui.add_enabled_ui(!busy, |ui| {
            let before = self.voice_device.clone();
            ui.horizontal(|ui| {
                let selected = self
                    .voice_device
                    .clone()
                    .unwrap_or_else(|| l.default_mic.to_owned());
                let devices = &self.devices;
                let choice = &mut self.voice_device;
                egui::ComboBox::from_id_salt("uropay.microphone")
                    .selected_text(selected)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(choice, None, l.default_mic);
                        for name in devices {
                            ui.selectable_value(choice, Some(name.clone()), name);
                        }
                    });
                if ui.button(l.refresh_devices).clicked() {
                    self.load_devices(ui.ctx());
                }
            });
            if self.voice_device != before {
                let device = self.voice_device.clone();
                if device
                    .as_deref()
                    .is_some_and(|name| !device_name_is_acceptable(name))
                {
                    self.voice_notice = Notice::error(l.bad_device);
                    self.voice_device = before;
                } else {
                    self.save_voice(|next| next.voice_device = device);
                }
            }
            ui.small(l.mic_save_hint);
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                if ui.button(l.test_mic).clicked() {
                    self.test_microphone(ui.ctx());
                }
                if ui
                    .add_enabled(self.status.gemini, egui::Button::new(l.recognize))
                    .clicked()
                {
                    self.recognize(ui.ctx());
                }
            });
            if !self.status.gemini {
                ui.small(l.needs_gemini);
            }
        });

        group(ui, l.sound_group);
        ui.add_enabled_ui(!busy, |ui| {
            if ui
                .checkbox(&mut self.voice_responses, l.voice_responses)
                .changed()
            {
                let on = self.voice_responses;
                self.save_voice(|next| next.voice_responses = on);
            }
            if ui
                .checkbox(&mut self.sound_ducking, l.sound_ducking)
                .changed()
            {
                let on = self.sound_ducking;
                self.save_voice(|next| next.sound_ducking = on);
            }
        });

        if let Some(job) = running.filter(|job| job.uses_microphone()) {
            let understanding = self.voice_progress.as_deref() == Some(voice::UNDERSTANDING);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(progress_label(l, self.voice_progress.as_deref()));
                // Once the audio is with Gemini there is nothing left to cancel locally.
                if !understanding && ui.button(l.cancel).clicked() {
                    voice::cancel_current();
                }
            });
            if job == Job::Recognize && understanding {
                ui.small(l.audio_sent);
            }
        }
        notice_ui(ui, self.voice_notice.as_ref());
    }
}

/// Status line for the listener event last seen.
pub(super) fn progress_label(l: &Labels, event: Option<&str>) -> &'static str {
    match event {
        Some("recording") => l.say_command,
        Some("speech") => l.hearing,
        Some("silence" | "truncated" | "recorded" | "done") => l.recorded,
        Some("timeout") => l.no_speech_yet,
        Some(name) if name == voice::UNDERSTANDING => l.understanding,
        _ => l.starting_mic,
    }
}

/// Microphone test result: length and integer levels. The audio itself is dropped.
pub(super) fn describe_recording(l: &Labels, recording: &voice::Recording) -> String {
    let levels = recording.levels();
    let mut text = format!(
        "{}: {} ms, {} {} %, {} {} %",
        l.mic_ok,
        recording.duration_ms(),
        l.peak,
        levels.peak_percent,
        l.average,
        levels.rms_percent
    );
    if recording.truncated {
        text.push_str(&format!(" ({})", l.truncated));
    }
    if levels.peak_percent < 10 {
        text.push('\n');
        text.push_str(l.mic_quiet);
    }
    text.push('\n');
    text.push_str(l.audio_not_kept);
    text
}

/// «Understood as: …» (or why not) and the reminder that nothing ran. The words heard are
/// not shown (ADR 0036); only a failed recognition is.
pub(super) fn describe_recognition(
    l: &Labels,
    locale: Locale,
    recognition: &voice::Recognition,
) -> String {
    let said = match &recognition.transcript {
        Ok(_) => String::new(),
        Err(error) => format!("{}: {}\n", l.transcript_failed, error.localized(locale)),
    };
    let meant = match &recognition.intent {
        Ok(intent) => format!("{}: {}", l.understood_as, describe_intent(l, intent)),
        Err(error) => format!("{}: {}", l.not_understood, error.localized(locale)),
    };
    let json = recognition
        .json
        .as_deref()
        .map(|json| format!("\n{}:\n{json}", l.gemini_json))
        .unwrap_or_default();
    format!("{said}{meant}{json}\n{}", l.intent_note)
}

/// What is written to `config.json`: the default model is stored as «not set», so a later
/// change of the default reaches this user too.
/// How a command language is named in the window.
pub(super) fn speech_language_title(l: &Labels, language: SpeechLanguage) -> &'static str {
    match language {
        SpeechLanguage::Auto => l.speech_auto,
        SpeechLanguage::Ru => "Русский",
        SpeechLanguage::En => "English",
    }
}

pub(super) fn stored_model(model: &str) -> Option<String> {
    let model = model.trim();
    (!model.is_empty() && model != uropay_intent::DEFAULT_MODEL).then(|| model.to_owned())
}

/// «gemini-3.1-flash-lite — fast (default)» for a preset, the bare name otherwise.
pub(super) fn model_title(l: &Labels, model: &str) -> String {
    let note = match model {
        uropay_intent::DEFAULT_MODEL => l.model_lite,
        uropay_intent::FALLBACK_MODEL => l.model_reserve,
        "gemini-3.5-flash" => l.model_flash,
        _ => return model.to_owned(),
    };
    format!("{model} — {note}")
}

/// Same rule as `uropay settings --voice-device`.
pub(super) fn device_name_is_acceptable(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}
