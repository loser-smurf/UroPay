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

mod contacts;
mod general;
mod keys;
mod limits;
mod voice_tab;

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

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::keys::gemini_key_is_plausible;
    use super::voice_tab::{device_name_is_acceptable, model_title, progress_label, stored_model};
    use super::MODEL_PRESETS;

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
        use super::voice_tab::describe_recognition;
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
        use super::keys::derive_key;
        use super::WalletInput;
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
        let source = [
            include_str!("mod.rs"),
            include_str!("general.rs"),
            include_str!("keys.rs"),
            include_str!("voice_tab.rs"),
            include_str!("contacts.rs"),
            include_str!("limits.rs"),
        ]
        .concat();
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
