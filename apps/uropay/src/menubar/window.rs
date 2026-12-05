//! The settings window: status, wallet key, Gemini key, RPC and limits.
//!
//! What this window may do, and nothing more (ADR 0013):
//!
//! - **write** secrets into the Keychain through the library calls the CLI uses:
//!   `wallet::import` for the wallet (USER_PRESENCE item, address check, `wallet.json`),
//!   `wallet::replace` to change it (both addresses must match what the user was shown; no
//!   key is read, so no Touch ID — that is only for a payment or a swap),
//!   `gemini_key::store` (replaces) / `delete` for the Gemini key;
//! - **check** that items exist with `exists`, which reads no secret and raises no prompt;
//! - **save** non-secret settings and the RPC URL with `Config::save` (validated, `0600`,
//!   atomic) — the same as `uropay settings`.
//!
//! - **voice** (ADR 0014): pick the microphone, test it through `voice-listener` (levels
//!   only, no Gemini), and recognize one command through the same `voice` path as
//!   `uropay voice` — that path reads the Gemini key (no Touch ID, ADR 0017). The result is shown as text;
//!   no plan is built, nothing is signed.
//!
//! - **contacts**: the local address book (`contacts.json`) — list, add a name with a `0x`
//!   address or an ENS name, remove, and import from macOS Contacts the people whose note or
//!   URL holds an address or a `.eth` name (`macos_contacts`, never overwriting).
//!
//! It never reads the wallet key, never shows a key, never prints the RPC URL, never signs and
//! never sends. Secret fields are password fields over `Zeroizing<String>`; after use the buffer is
//! wiped and egui's per-field state (its undo history holds copies of the text) is dropped.
//! Keychain work runs on a worker thread so the window stays responsive. Nothing here asks for
//! Touch ID: it is asked only to sign a payment or a swap.
//!
//! The look is the voice panel's (`theme`): the same palette, rounded section cards, drawn
//! status dots and one blue primary button per section.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;
use zeroize::{Zeroize, Zeroizing};

use uropay_core::{config, Config, Error, Locale, SpeechLanguage, UsdCents};
use uropay_intent::{Book, Contact, Intent, Target};
use uropay_signer::macos::MacKeychain;
use uropay_signer::{
    mnemonic, wallet, Item, KeychainStore, ReplaceConfirmation, StateFile, WalletKey,
};

use super::text::{labels, Labels};
use super::theme::{self, Palette};
use super::usd;
use super::wake;
use crate::{macos_contacts, voice};

/// Models offered in the list; any other valid name can be typed under «Other…».
const MODEL_PRESETS: [&str; 3] = [
    uropay_intent::DEFAULT_MODEL,
    uropay_intent::FALLBACK_MODEL,
    "gemini-3.5-flash",
];

/// Longest Gemini key accepted; real keys are about 40 characters.
const MAX_GEMINI_KEY_LEN: usize = 256;

/// Opens the window and blocks until it is closed.
///
/// # Errors
///
/// A message when the configuration path is unknown or the window cannot be created.
pub fn run() -> Result<(), String> {
    let path = config::default_path().map_err(|error| error.to_string())?;
    let loaded = Config::load_or_default(&path).ok();
    let ru = loaded
        .as_ref()
        .is_some_and(|config| config.locale == Locale::Ru);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(labels(ru).window_title)
            .with_inner_size([520.0, 760.0])
            .with_min_inner_size([440.0, 480.0])
            .with_active(true),
        ..Default::default()
    };

    eframe::run_native(
        "UroPay",
        options,
        Box::new(move |creation| {
            theme::install_fonts(&creation.egui_ctx);
            theme::install_style(&creation.egui_ctx);
            Ok(Box::new(SettingsWindow::new(path, loaded)))
        }),
    )
    .map_err(|error| format!("window: {error}"))
}

/// The tabs of the settings window, in their order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    /// Status, interface language, network.
    General,
    /// Wallet key and Gemini key.
    Keys,
    /// Command language, Gemini model, microphone, sound.
    Voice,
    Contacts,
    /// Transfer and swap limits, slippage.
    Limits,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalletInput {
    PrivateKey,
    Mnemonic,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    ImportWallet,
    ReplaceWallet,
    StoreGemini,
    DeleteGemini,
    Devices,
    MicTest,
    Recognize,
    ImportContacts,
}

impl Job {
    const fn uses_microphone(self) -> bool {
        matches!(self, Self::MicTest | Self::Recognize)
    }
}

/// What a worker thread sends back.
enum Msg {
    /// A listener event name (or `voice::UNDERSTANDING`), for the live status line.
    Progress(String),
    /// Final result of a job that ends in a message.
    Text(Result<String, String>),
    /// Final result of listing microphones.
    Devices(Result<Vec<String>, String>),
}

struct Notice {
    ok: bool,
    text: String,
}

impl Notice {
    fn ok(text: impl Into<String>) -> Option<Self> {
        Some(Self {
            ok: true,
            text: text.into(),
        })
    }

    fn error(text: impl Into<String>) -> Option<Self> {
        Some(Self {
            ok: false,
            text: text.into(),
        })
    }
}

/// What is stored, without reading any secret.
struct Status {
    address: Option<String>,
    wallet_in_keychain: bool,
    gemini: bool,
}

impl Status {
    fn read() -> Self {
        let keychain = MacKeychain::new();
        Self {
            address: StateFile::default_path()
                .and_then(|state| wallet::address(&state))
                .ok()
                .map(|address| address.to_string()),
            // Never prompts: an item behind Touch ID is skipped by `exists`, so the
            // imported address above is what tells that a wallet is there.
            wallet_in_keychain: keychain.exists(Item::WALLET).unwrap_or(false),
            gemini: keychain.exists(Item::GEMINI_KEY).unwrap_or(false),
        }
    }

    fn has_wallet(&self) -> bool {
        self.address.is_some() || self.wallet_in_keychain
    }
}

struct SettingsWindow {
    labels: &'static Labels,
    path: PathBuf,
    /// `None` when `config.json` exists but cannot be read: then it is not overwritten.
    config: Option<Config>,
    status: Status,

    wallet_input: WalletInput,
    wallet_secret: Zeroizing<String>,
    derivation_path: String,
    /// The replace form is open.
    replacing: bool,
    /// The new address shown to the user; the replacement must derive exactly this one.
    replace_preview: Option<String>,
    gemini_secret: Zeroizing<String>,
    confirm_gemini_delete: bool,
    rpc_input: Zeroizing<String>,

    slippage: String,
    per_payment: String,
    swap_per: String,
    swap_daily: String,
    daily: String,
    locale: Locale,
    voice_responses: bool,
    sound_ducking: bool,
    voice_device: Option<String>,
    /// Gemini model typed under «Other…»; the list choice is saved at once.
    gemini_model: String,
    /// The «Other…» field is open.
    model_custom: bool,
    devices: Vec<String>,
    devices_requested: bool,
    voice_progress: Option<String>,

    wallet_notice: Option<Notice>,
    gemini_notice: Option<Notice>,
    limits_notice: Option<Notice>,
    network_notice: Option<Notice>,
    model_notice: Option<Notice>,
    tab: Tab,
    interface_notice: Option<Notice>,
    voice_notice: Option<Notice>,

    contacts: Vec<Contact>,
    contact_name: String,
    contact_target: String,
    confirm_remove: Option<String>,
    contacts_notice: Option<Notice>,

    job: Option<(Job, Receiver<Msg>)>,
    focused: bool,
}

/// egui ids of the secret fields, so their state can be dropped after use.
fn wallet_field() -> egui::Id {
    egui::Id::new("uropay.wallet-secret")
}

fn gemini_field() -> egui::Id {
    egui::Id::new("uropay.gemini-secret")
}

fn rpc_field() -> egui::Id {
    egui::Id::new("uropay.rpc-url")
}

/// Drops egui's state for a field: cursor and the undo history, which holds copies of the text.
fn forget_field(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(id));
}

impl SettingsWindow {
    fn new(path: PathBuf, config: Option<Config>) -> Self {
        let shown = config.clone().unwrap_or_default();
        let ru = shown.locale == Locale::Ru;
        let labels = labels(ru);
        Self {
            labels,
            interface_notice: if config.is_none() {
                Notice::error(labels.settings_unreadable)
            } else {
                None
            },
            limits_notice: None,
            network_notice: None,
            model_notice: None,
            tab: Tab::General,
            path,
            config,
            status: Status::read(),
            wallet_input: WalletInput::PrivateKey,
            wallet_secret: Zeroizing::new(String::new()),
            derivation_path: mnemonic::ETH_DERIVATION_PATH.to_owned(),
            replacing: false,
            replace_preview: None,
            gemini_secret: Zeroizing::new(String::new()),
            confirm_gemini_delete: false,
            rpc_input: Zeroizing::new(String::new()),
            slippage: shown.slippage_bps.to_string(),
            per_payment: usd::format_cents(shown.limits.per_payment.as_cents()),
            daily: usd::format_cents(shown.limits.daily.as_cents()),
            swap_per: usd::format_cents(shown.swap_limits.per_payment.as_cents()),
            swap_daily: usd::format_cents(shown.swap_limits.daily.as_cents()),
            locale: shown.locale,
            voice_responses: shown.voice_responses,
            sound_ducking: shown.sound_ducking,
            voice_device: shown.voice_device.clone(),
            gemini_model: shown.gemini_model.clone().unwrap_or_default(),
            model_custom: shown
                .gemini_model
                .as_deref()
                .is_some_and(|model| !MODEL_PRESETS.contains(&model)),
            devices: Vec::new(),
            devices_requested: false,
            voice_progress: None,
            wallet_notice: None,
            gemini_notice: None,
            voice_notice: None,
            contacts: Vec::new(),
            contact_name: String::new(),
            contact_target: String::new(),
            confirm_remove: None,
            contacts_notice: None,
            job: None,
            focused: false,
        }
        .with_contacts()
    }

    fn with_contacts(mut self) -> Self {
        self.reload_contacts();
        self
    }

    fn contacts_path() -> Result<PathBuf, Error> {
        Ok(config::default_data_dir()?.join("contacts.json"))
    }

    fn reload_contacts(&mut self) {
        match Self::contacts_path().and_then(|path| Book::load(&path)) {
            Ok(book) => self.contacts = book.contacts().to_vec(),
            Err(error) => {
                self.contacts.clear();
                self.contacts_notice = Notice::error(error.localized(self.locale()));
            }
        }
    }

    fn add_contact(&mut self) {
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

    fn remove_contact(&mut self, name: &str) {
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
    fn import_contacts(&mut self, ctx: &egui::Context) {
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

    fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn running(&self) -> Option<Job> {
        self.job.as_ref().map(|(job, _)| *job)
    }

    /// Language of error messages: the saved one, so it matches the rest of UroPay.
    fn locale(&self) -> Locale {
        self.config
            .as_ref()
            .map_or(self.locale, |config| config.locale)
    }

    /// Runs Keychain and microphone work off the UI thread; `poll_job` collects the result.
    /// `work` gets a reporter for live progress.
    fn start_job(
        &mut self,
        ctx: &egui::Context,
        job: Job,
        work: impl FnOnce(&dyn Fn(&str)) -> Msg + Send + 'static,
    ) {
        let (sender, receiver) = mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            // The window may already be closed; then nobody needs the answer.
            let report = |name: &str| {
                let _ = sender.send(Msg::Progress(name.to_owned()));
                repaint.request_repaint();
            };
            let outcome = work(&report);
            let _ = sender.send(outcome);
            repaint.request_repaint();
        });
        self.voice_progress = None;
        self.job = Some((job, receiver));
    }

    fn poll_job(&mut self) {
        loop {
            let Some((job, receiver)) = &self.job else {
                return;
            };
            let job = *job;
            let message = match receiver.try_recv() {
                Ok(message) => message,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Msg::Text(Err("worker stopped".to_owned())),
            };
            match message {
                Msg::Progress(name) => {
                    self.voice_progress = Some(name);
                    continue;
                }
                Msg::Devices(result) => {
                    self.finish_job();
                    match result {
                        Ok(devices) => self.devices = devices,
                        Err(text) => self.voice_notice = Notice::error(text),
                    }
                }
                Msg::Text(result) => {
                    self.finish_job();
                    let notice = match result {
                        Ok(text) => Notice::ok(text),
                        Err(text) => Notice::error(text),
                    };
                    match job {
                        Job::ImportWallet => self.wallet_notice = notice,
                        Job::ReplaceWallet => {
                            if notice.as_ref().is_some_and(|notice| notice.ok) {
                                self.replacing = false;
                            }
                            self.replace_preview = None;
                            self.wallet_notice = notice;
                        }
                        Job::StoreGemini | Job::DeleteGemini => self.gemini_notice = notice,
                        Job::Devices | Job::MicTest | Job::Recognize => self.voice_notice = notice,
                        Job::ImportContacts => {
                            self.contacts_notice = notice;
                            self.reload_contacts();
                        }
                    }
                }
            }
            return;
        }
    }

    fn finish_job(&mut self) {
        self.job = None;
        self.voice_progress = None;
        self.status = Status::read();
    }

    fn load_devices(&mut self, ctx: &egui::Context) {
        self.devices_requested = true;
        let locale = self.locale();
        self.start_job(ctx, Job::Devices, move |_| {
            Msg::Devices(voice::list_devices().map_err(|error| error.localized(locale)))
        });
    }

    /// Records one command through the listener and reports levels. No Gemini, no key.
    fn test_microphone(&mut self, ctx: &egui::Context) {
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
    fn recognize(&mut self, ctx: &egui::Context) {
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

    fn import_wallet(&mut self, ctx: &egui::Context) {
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
    fn preview_replacement(&mut self) {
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
    fn replace_wallet(&mut self, ctx: &egui::Context) {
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

    fn store_gemini(&mut self, ctx: &egui::Context) {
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

    fn delete_gemini(&mut self, ctx: &egui::Context) {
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

    /// The model in use: the saved one, or the built-in default.
    fn current_model(&self) -> &str {
        self.config
            .as_ref()
            .and_then(|config| config.gemini_model.as_deref())
            .unwrap_or(uropay_intent::DEFAULT_MODEL)
    }

    /// Saves only the Gemini model, right away; the default is stored as «not set».
    fn save_model(&mut self, model: &str) {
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
    fn model_ui(&mut self, ui: &mut egui::Ui) {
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

    /// Saves one change to the configuration right away. `Config::save` validates first
    /// (slippage range, limits order, HTTPS-only RPC) and writes atomically with mode 0600; its
    /// error messages never echo a URL. A `config.json` that cannot be read is not overwritten.
    fn save_now(&mut self, edit: impl FnOnce(&mut Config)) -> Result<(), String> {
        let Some(current) = &self.config else {
            return Err(self.labels.settings_unreadable.to_owned());
        };
        let mut next = current.clone();
        edit(&mut next);
        let locale = self.locale();
        next.save(&self.path)
            .map_err(|error| error.localized(locale))?;
        self.config = Some(next);
        Ok(())
    }

    /// Spending limits and slippage, from their fields.
    fn save_limits(&mut self) {
        let labels = self.labels;
        let Ok(slippage) = self.slippage.trim().parse::<u16>() else {
            self.limits_notice = Notice::error(labels.bad_slippage);
            return;
        };
        let (Some(per_payment), Some(daily), Some(swap_per), Some(swap_daily)) = (
            usd::parse_cents(&self.per_payment),
            usd::parse_cents(&self.daily),
            usd::parse_cents(&self.swap_per),
            usd::parse_cents(&self.swap_daily),
        ) else {
            self.limits_notice = Notice::error(labels.bad_amount);
            return;
        };
        self.limits_notice = match self.save_now(|next| {
            next.slippage_bps = slippage;
            next.limits.per_payment = UsdCents::from_cents(per_payment);
            next.limits.daily = UsdCents::from_cents(daily);
            next.swap_limits.per_payment = UsdCents::from_cents(swap_per);
            next.swap_limits.daily = UsdCents::from_cents(swap_daily);
        }) {
            Ok(()) => Notice::ok(labels.limits_saved),
            Err(error) => Notice::error(error),
        };
    }

    /// The RPC endpoint from its field, or none (`clear`): the public default is used.
    fn save_rpc(&mut self, ctx: &egui::Context, clear: bool) {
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
    fn save_locale(&mut self, ctx: &egui::Context, locale: Locale) {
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

    /// One voice setting (microphone, spoken statuses, ducking), right away.
    fn save_voice(&mut self, edit: impl FnOnce(&mut Config)) {
        let labels = self.labels;
        self.voice_notice = match self.save_now(edit) {
            Ok(()) => Notice::ok(labels.saved),
            Err(error) => Notice::error(error),
        };
    }

    fn status_ui(&self, ui: &mut egui::Ui) {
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

    fn wallet_ui(&mut self, ui: &mut egui::Ui) {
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

    fn gemini_ui(&mut self, ui: &mut egui::Ui) {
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

    /// The Gemini model that understands commands, saved at once.
    fn model_section_ui(&mut self, ui: &mut egui::Ui) {
        self.model_ui(ui);
        notice_ui(ui, self.model_notice.as_ref());
    }

    /// The tab bar: one button per tab, the open one highlighted.
    fn tabs_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (tab, title) in [
                (Tab::General, l.tab_general),
                (Tab::Keys, l.tab_keys),
                (Tab::Voice, l.tab_voice),
                (Tab::Contacts, l.contacts_section),
                (Tab::Limits, l.limits_section),
            ] {
                let text = egui::RichText::new(title).font(theme::semibold(13.0));
                if ui.selectable_label(self.tab == tab, text).clicked() {
                    self.tab = tab;
                }
            }
        });
        ui.add_space(2.0);
        ui.separator();
    }

    /// Limits for transfers and swaps, and the swap slippage.
    fn limits_ui(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        let field = |ui: &mut egui::Ui, label: &str, value: &mut String| {
            ui.weak(label);
            ui.add(egui::TextEdit::singleline(value).desired_width(90.0));
            ui.end_row();
        };
        group(ui, l.transfers_group);
        egui::Grid::new("uropay.limits.transfers")
            .num_columns(2)
            .spacing([18.0, 8.0])
            .min_col_width(150.0)
            .show(ui, |ui| {
                field(ui, l.per_payment, &mut self.per_payment);
                field(ui, l.daily, &mut self.daily);
            });
        group(ui, l.swaps_group);
        egui::Grid::new("uropay.limits.swaps")
            .num_columns(2)
            .spacing([18.0, 8.0])
            .min_col_width(150.0)
            .show(ui, |ui| {
                field(ui, l.swap_per, &mut self.swap_per);
                field(ui, l.swap_daily, &mut self.swap_daily);
                field(ui, l.slippage, &mut self.slippage);
            });
        ui.add_space(6.0);
        if ui
            .add_enabled(
                self.config.is_some(),
                theme::primary(&pal(ui), l.save_limits),
            )
            .clicked()
        {
            self.save_limits();
        }
        ui.small(l.limits_note);
        notice_ui(ui, self.limits_notice.as_ref());
    }

    /// The Sepolia RPC endpoint: masked while typed, never shown back.
    fn network_ui(&mut self, ui: &mut egui::Ui) {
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
    fn interface_ui(&mut self, ui: &mut egui::Ui) {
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

    fn contacts_ui(&mut self, ui: &mut egui::Ui) {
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

    /// Microphone choice, microphone test and command recognition. Stays interactive while
    /// a recording runs, so it can be cancelled.
    /// The saved command language.
    fn speech_language(&self) -> SpeechLanguage {
        self.config
            .as_ref()
            .map_or(SpeechLanguage::Auto, |config| config.speech_language)
    }

    /// Saves only the command language, right away; the next command uses its model.
    fn save_speech_language(&mut self, language: SpeechLanguage) {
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
    fn speech_language_ui(&mut self, ui: &mut egui::Ui) {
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

    fn voice_ui(&mut self, ui: &mut egui::Ui) {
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

impl eframe::App for SettingsWindow {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.focused {
            // Started from the menu-bar process, the window must come to the front itself.
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.focused = true;
        }
        self.poll_job();
        if !self.devices_requested && !self.busy() {
            self.load_devices(ctx);
        }

        let busy = self.busy();
        let running = self.running();
        let fill = theme::palette(ctx.style().visuals.dark_mode).window;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(fill)
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(ctx, |ui| {
                self.tabs_ui(ui);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let l = self.labels;
                    match self.tab {
                        Tab::General => {
                            section(ui, l.status, |ui| self.status_ui(ui));
                            ui.add_enabled_ui(!busy, |ui| {
                                section(ui, l.interface_section, |ui| self.interface_ui(ui));
                                section(ui, l.network, |ui| self.network_ui(ui));
                            });
                        }
                        Tab::Keys => {
                            ui.add_enabled_ui(!busy, |ui| {
                                section(ui, l.wallet_section, |ui| self.wallet_ui(ui));
                                section(ui, l.gemini_section, |ui| self.gemini_ui(ui));
                            });
                        }
                        Tab::Voice => {
                            section(ui, l.voice_section, |ui| self.voice_ui(ui));
                            ui.add_enabled_ui(!busy, |ui| {
                                section(ui, l.model_section, |ui| self.model_section_ui(ui));
                            });
                        }
                        Tab::Contacts => {
                            ui.add_enabled_ui(!busy, |ui| {
                                section(ui, l.contacts_section, |ui| self.contacts_ui(ui));
                            });
                        }
                        Tab::Limits => {
                            ui.add_enabled_ui(!busy, |ui| {
                                section(ui, l.limits_section, |ui| self.limits_ui(ui));
                            });
                        }
                    }
                    let shown_elsewhere = matches!(
                        running,
                        Some(Job::ImportWallet | Job::MicTest | Job::Recognize)
                    );
                    if busy && !shown_elsewhere {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(l.busy);
                        });
                    }
                });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.wallet_secret.zeroize();
        self.gemini_secret.zeroize();
        self.rpc_input.zeroize();
    }
}

/// `0x1234…abcd` for an address; an ENS name as is.
fn short_target(target: &str) -> String {
    if target.len() == 42 && target.starts_with("0x") {
        format!("{}…{}", &target[..6], &target[38..])
    } else {
        target.to_owned()
    }
}

fn labels_for(locale: Locale) -> &'static Labels {
    labels(locale == Locale::Ru)
}

/// The voice panel's palette for the appearance this window is drawn in.
fn pal(ui: &egui::Ui) -> Palette {
    theme::palette(ui.visuals().dark_mode)
}

/// A section: a small header above a rounded card, as on the voice panel.
fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let p = pal(ui);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(title)
                .font(theme::semibold(13.0))
                .color(p.secondary),
        );
    });
    ui.add_space(2.0);
    theme::section_card(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

/// A drawn dot and a word: green when present, orange when missing.
/// A small group heading inside a section card («Переводы», «Микрофон»).
fn group(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(title)
            .font(theme::semibold(12.0))
            .color(pal(ui).secondary),
    );
    ui.add_space(2.0);
}

fn presence(ui: &mut egui::Ui, present: bool, yes: &str, no: &str) {
    let p = pal(ui);
    if present {
        theme::status_dot(ui, p.green, yes);
    } else {
        theme::status_dot(ui, p.orange, no);
    }
}

/// The result of the last action of a section, in a tinted strip.
fn notice_ui(ui: &mut egui::Ui, notice: Option<&Notice>) {
    if let Some(notice) = notice {
        let p = pal(ui);
        let color = if notice.ok { p.green } else { p.red };
        ui.add_space(2.0);
        egui::Frame::new()
            .fill(color.gamma_multiply(0.12))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.colored_label(color, &notice.text);
            });
    }
}

/// Status line for the listener event last seen.
fn progress_label(l: &Labels, event: Option<&str>) -> &'static str {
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
fn describe_recording(l: &Labels, recording: &voice::Recording) -> String {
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
fn describe_recognition(l: &Labels, locale: Locale, recognition: &voice::Recognition) -> String {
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

/// The validated intent as one line.
pub(super) fn describe_intent(l: &Labels, intent: &Intent) -> String {
    let line = match intent {
        Intent::Transfer(transfer) => format!(
            "{}: {} {} → {}",
            l.intent_transfer,
            transfer.amount.to_decimal_string(),
            transfer.token,
            transfer.recipient
        ),
        Intent::Swap(swap) => format!(
            "{}: {} {} → {}, {} {} bps",
            l.intent_swap,
            swap.amount_in.to_decimal_string(),
            swap.token_in,
            swap.token_out,
            l.slippage_word,
            swap.slippage_bps
        ),
        Intent::Balance => l.intent_balance.to_owned(),
    };
    line
}

/// What is written to `config.json`: the default model is stored as «not set», so a later
/// change of the default reaches this user too.
/// How a command language is named in the window.
fn speech_language_title(l: &Labels, language: SpeechLanguage) -> &'static str {
    match language {
        SpeechLanguage::Auto => l.speech_auto,
        SpeechLanguage::Ru => "Русский",
        SpeechLanguage::En => "English",
    }
}

fn stored_model(model: &str) -> Option<String> {
    let model = model.trim();
    (!model.is_empty() && model != uropay_intent::DEFAULT_MODEL).then(|| model.to_owned())
}

/// «gemini-3.1-flash-lite — fast (default)» for a preset, the bare name otherwise.
fn model_title(l: &Labels, model: &str) -> String {
    let note = match model {
        uropay_intent::DEFAULT_MODEL => l.model_lite,
        uropay_intent::FALLBACK_MODEL => l.model_reserve,
        "gemini-3.5-flash" => l.model_flash,
        _ => return model.to_owned(),
    };
    format!("{model} — {note}")
}

/// Same rule as `uropay settings --voice-device`.
fn device_name_is_acceptable(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

/// A Gemini key is one token of printable ASCII; anything else is a paste accident.
/// The key the user typed: a hex private key or a phrase with a derivation path.
fn derive_key(
    input: WalletInput,
    secret: &Zeroizing<String>,
    path: &str,
) -> Result<WalletKey, Error> {
    match input {
        WalletInput::PrivateKey => WalletKey::parse(secret),
        WalletInput::Mnemonic => mnemonic::derive(secret, path.trim()),
    }
}

fn gemini_key_is_plausible(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty() && key.len() <= MAX_GEMINI_KEY_LEN && key.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{
        device_name_is_acceptable, gemini_key_is_plausible, model_title, progress_label,
        stored_model, MODEL_PRESETS,
    };

    #[test]
    fn the_default_model_is_stored_as_not_set() {
        assert_eq!(stored_model(uropay_intent::DEFAULT_MODEL), None);
        assert_eq!(stored_model("  "), None);
        assert_eq!(
            stored_model(" gemini-3.5-flash "),
            Some("gemini-3.5-flash".to_owned())
        );
    }

    #[test]
    fn every_preset_is_a_valid_model_name_with_a_title() {
        let l = labels(true);
        for preset in MODEL_PRESETS {
            uropay_core::config::validate_model_name(preset).expect(preset);
            assert!(model_title(l, preset).starts_with(preset));
            assert_ne!(
                model_title(l, preset),
                preset,
                "{preset} has no description"
            );
        }
        assert_eq!(model_title(l, "gemini-x"), "gemini-x");
    }
    use crate::menubar::text::labels;
    use crate::voice::UNDERSTANDING;

    #[test]
    fn recognition_shows_what_it_means_not_what_was_said() {
        use super::describe_recognition;
        use crate::voice::Recognition;
        use uropay_core::{Error, Locale};
        use uropay_intent::{Intent, Transcript};

        let l = labels(true);
        let said = Recognition {
            transcript: Ok(Transcript::from_untrusted("переведи виталику 10 долларов")),
            intent: Intent::from_model_json(
                r#"{"action":"transfer","recipient":"Виталик","token":"USDC","amount":"10"}"#,
            ),
            json: Some("{\"action\": \"transfer\"}".to_owned()),
        };
        let text = describe_recognition(l, Locale::Ru, &said);
        assert!(!text.contains("переведи виталику"), "{text}");
        assert!(!text.contains("Вы сказали"), "{text}");
        assert!(
            text.contains("Понято как: Перевод: 10 USDC → contact Виталик"),
            "{text}"
        );
        assert!(text.contains(l.intent_note));
        assert!(text.contains("\"action\": \"transfer\""), "{text}");

        // A failed transcript does not hide the intent, and the other way round.
        let half = Recognition {
            transcript: Err(Error::GeminiUnavailable),
            intent: Err(Error::IntentInvalid {
                reason: "unsupported action",
            }),
            json: None,
        };
        let text = describe_recognition(l, Locale::Ru, &half);
        assert!(text.contains(l.transcript_failed), "{text}");
        assert!(text.contains(l.not_understood), "{text}");
    }

    #[test]
    fn device_names_follow_the_cli_rule() {
        assert!(device_name_is_acceptable("MacBook Pro Microphone"));
        assert!(device_name_is_acceptable("Микрофон AirPods"));
        for bad in ["", "   ", "line\nbreak", "bell\u{7}"] {
            assert!(!device_name_is_acceptable(bad), "{bad:?}");
        }
        assert!(!device_name_is_acceptable(&"m".repeat(129)));
    }

    #[test]
    fn every_listener_event_has_a_status_line() {
        let l = labels(true);
        assert_eq!(progress_label(l, None), l.starting_mic);
        assert_eq!(progress_label(l, Some("recording")), l.say_command);
        assert_eq!(progress_label(l, Some("speech")), l.hearing);
        assert_eq!(progress_label(l, Some("silence")), l.recorded);
        assert_eq!(progress_label(l, Some("timeout")), l.no_speech_yet);
        assert_eq!(progress_label(l, Some(UNDERSTANDING)), l.understanding);
        assert_eq!(progress_label(l, Some("unknown")), l.starting_mic);
    }

    #[test]
    fn the_replacement_preview_derives_the_address_of_the_typed_key() {
        use super::{derive_key, WalletInput};
        use zeroize::Zeroizing;

        // Well-known public test vectors (Hardhat account 0 and its phrase).
        let key = Zeroizing::new(
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80".to_owned(),
        );
        let phrase = Zeroizing::new(
            "test test test test test test test test test test test junk".to_owned(),
        );
        let expected = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
        let from_key = derive_key(WalletInput::PrivateKey, &key, "")
            .and_then(|key| key.address())
            .expect("key");
        let from_phrase = derive_key(
            WalletInput::Mnemonic,
            &phrase,
            uropay_signer::ETH_DERIVATION_PATH,
        )
        .and_then(|key| key.address())
        .expect("phrase");
        assert_eq!(from_key.to_string(), expected);
        assert_eq!(from_phrase.to_string(), expected);
        assert!(derive_key(WalletInput::PrivateKey, &Zeroizing::new("nope".into()), "").is_err());
    }

    #[test]
    fn gemini_key_shape_is_checked_before_the_keychain() {
        assert!(gemini_key_is_plausible("AIzaSyA-example_key-0123456789"));
        assert!(gemini_key_is_plausible("  AIzaSyA-example  \n"));
        for bad in ["", "   ", "two words", "ключ", "tab\tinside"] {
            assert!(!gemini_key_is_plausible(bad), "{bad:?}");
        }
        assert!(!gemini_key_is_plausible(&"a".repeat(257)));
    }

    #[test]
    fn the_window_never_reads_a_key_back_or_signs() {
        // One door (ADR 0011/0013/0014): this window writes secrets, checks existence and
        // recognizes commands; it never reads the wallet key, plans, signs or sends. The
        // Gemini key is read only inside `voice::understand`, not here.
        let source = include_str!("window.rs");
        for forbidden in [
            concat!("wallet::", "load"),
            concat!(".load(", "Item::"),
            concat!("sign_", "eip1559"),
            concat!("persist", "ence"),
            concat!("flow", "::"),
            concat!("plan_", "transfer"),
            concat!("plan_", "swap"),
            concat!("run_", "intent"),
        ] {
            assert!(!source.contains(forbidden), "{forbidden}");
        }
    }
}
