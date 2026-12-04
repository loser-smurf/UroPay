//! `uropay menubar --overlay`: the «Слушаю» panel the wake word opens (ADR 0017).
//!
//! One call, one short-lived process:
//!
//! 1. record one command through the usual listener path (`voice::recognize`: 3 s to start,
//!    0.8 s of silence, 15 s cap) and show what was said and how it was understood;
//! 2. a transfer or a swap goes through the **same** `flow::send_*` door as `uropay app`
//!    (ADR 0011); only the confirmation differs: the card is shown here and the user clicks
//!    "Confirm" — there is no default, no timeout that answers yes, and closing the panel is
//!    a cancel;
//! 3. after the click `flow` takes the lock, re-checks, reserves and reads the wallet key —
//!    that read is the Touch ID prompt. The Gemini key is read without a prompt (ADR 0017);
//! 4. the result is a hash with a block number, or an honest `Pending`.
//!
//! While a confirmed operation is being signed and sent, the panel refuses to close: killing
//! the process mid-broadcast would leave the journal to sort out what the user can see here.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use eframe::egui;
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};

use uropay_core::{config, Config, Error, Locale, Result};
use uropay_intent::Intent;

use super::text::{labels, Labels};
use crate::flow::{self, Outcome};
use crate::{intent, portfolio, voice};

/// Panel size in points.
const SIZE: [f32; 2] = [440.0, 260.0];
/// Gap between the top of the screen and the panel.
const TOP_GAP: f32 = 36.0;
/// A call that ended without an operation (no speech, not understood) closes by itself.
const AUTO_CLOSE: Duration = Duration::from_secs(6);

/// Runs the panel until it is closed.
///
/// # Errors
///
/// A message when the window cannot start.
pub fn run() -> std::result::Result<(), String> {
    let config = Config::load_or_default(&config::default_path().map_err(|e| e.to_string())?)
        .unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("UroPay")
            .with_inner_size(SIZE)
            .with_resizable(false)
            .with_decorations(false)
            .with_always_on_top()
            .with_active(true),
        // No Dock icon for a panel that lives a few seconds.
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_activation_policy(ActivationPolicy::Accessory);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "UroPay overlay",
        options,
        Box::new(move |creation| Ok(Box::new(Overlay::start(&creation.egui_ctx, config)))),
    )
    .map_err(|error| format!("overlay: {error}"))
}

/// What the worker tells the panel.
enum Msg {
    Progress(String),
    Heard { said: String, meant: String },
    Card(Vec<String>),
    Sending,
    Done(Done),
}

/// How the call ended.
enum Done {
    /// Something happened on chain, or the balance was shown.
    Result {
        lines: Vec<String>,
        hash: Option<String>,
    },
    /// Nothing happened: cancelled, not heard, not understood, refused by a check.
    Nothing(String),
}

/// The card confirmation: shows the card on the panel and waits for a click.
struct PanelConfirm {
    to_panel: Sender<Msg>,
    decisions: Mutex<Receiver<bool>>,
    repaint: egui::Context,
}

impl flow::Confirm for PanelConfirm {
    fn confirm(&self, card: &[String], _locale: Locale) -> Result<()> {
        let _ = self.to_panel.send(Msg::Card(card.to_vec()));
        self.repaint.request_repaint();
        let decision = self
            .decisions
            .lock()
            .map_err(|_| Error::AuthCancelled)?
            .recv();
        // A closed panel drops the sender: that is a cancel, never a yes.
        if decision == Ok(true) {
            let _ = self.to_panel.send(Msg::Sending);
            self.repaint.request_repaint();
            Ok(())
        } else {
            Err(Error::AuthCancelled)
        }
    }
}

#[derive(PartialEq, Eq)]
enum Stage {
    Listening,
    Working,
    Card,
    Sending,
    Done,
}

struct Overlay {
    labels: &'static Labels,
    stage: Stage,
    progress: Option<String>,
    heard: Option<(String, String)>,
    card: Vec<String>,
    done: Option<Done>,
    done_at: Option<Instant>,
    placed: bool,
    from_worker: Receiver<Msg>,
    decisions: Option<Sender<bool>>,
}

impl Overlay {
    fn start(ctx: &egui::Context, config: Config) -> Self {
        let labels = labels(config.locale == Locale::Ru);
        let (to_panel, from_worker) = mpsc::channel();
        let (decide, decisions) = mpsc::channel();
        let confirm = PanelConfirm {
            to_panel: to_panel.clone(),
            decisions: Mutex::new(decisions),
            repaint: ctx.clone(),
        };
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let done = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    runtime.block_on(call(&config, labels, &to_panel, &repaint, &confirm))
                }
                Err(_) => Done::Nothing(labels.runtime_failed.to_owned()),
            };
            let _ = to_panel.send(Msg::Done(done));
            repaint.request_repaint();
        });
        Self {
            labels,
            stage: Stage::Listening,
            progress: None,
            heard: None,
            card: Vec::new(),
            done: None,
            done_at: None,
            placed: false,
            from_worker,
            decisions: Some(decide),
        }
    }

    fn poll(&mut self) {
        while let Ok(message) = self.from_worker.try_recv() {
            match message {
                Msg::Progress(name) => {
                    if name == voice::UNDERSTANDING || name == "checking" {
                        self.stage = Stage::Working;
                    }
                    self.progress = Some(name);
                }
                Msg::Heard { said, meant } => self.heard = Some((said, meant)),
                Msg::Card(lines) => {
                    self.card = lines;
                    self.stage = Stage::Card;
                }
                Msg::Sending => self.stage = Stage::Sending,
                Msg::Done(done) => {
                    self.done = Some(done);
                    self.stage = Stage::Done;
                    self.done_at = Some(Instant::now());
                }
            }
        }
    }

    fn decide(&mut self, yes: bool) {
        if let Some(decide) = self.decisions.take() {
            let _ = decide.send(yes);
        }
        if yes {
            self.stage = Stage::Sending;
        }
    }

    /// Closing is a cancel, except while a confirmed operation is being signed and sent.
    fn close(&mut self, ctx: &egui::Context) {
        if self.stage == Stage::Sending {
            return;
        }
        if self.stage == Stage::Listening {
            voice::cancel_current();
        }
        self.decide(false);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn place(&mut self, ctx: &egui::Context) {
        if self.placed {
            return;
        }
        if let Some(monitor) = ctx.input(|input| input.viewport().monitor_size) {
            let x = ((monitor.x - SIZE[0]) / 2.0).max(0.0);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, TOP_GAP)));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.placed = true;
        }
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        let l = self.labels;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("UroPay · Sepolia").small().weak());
        });
        ui.add_space(4.0);

        if let Some((said, meant)) = &self.heard {
            ui.label(said);
            ui.label(egui::RichText::new(meant).strong());
            ui.add_space(6.0);
        }

        match self.stage {
            Stage::Listening => {
                ui.heading(format!("🎙 {}", l.ov_listening));
                ui.label(progress_text(l, self.progress.as_deref()));
                ui.add_space(8.0);
                if ui.button(l.ov_cancel).clicked() {
                    self.close(ui.ctx());
                }
            }
            Stage::Working => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(progress_text(l, self.progress.as_deref()));
                });
                if ui.button(l.ov_cancel).clicked() {
                    self.close(ui.ctx());
                }
            }
            Stage::Card => {
                ui.label(egui::RichText::new(l.ov_card_title).strong());
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for line in &self.card {
                            ui.label(egui::RichText::new(line).monospace().small());
                        }
                    });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(egui::RichText::new(l.ov_confirm).strong())
                        .clicked()
                    {
                        self.decide(true);
                    }
                    if ui.button(l.ov_cancel).clicked() {
                        self.decide(false);
                    }
                });
            }
            Stage::Sending => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(l.ov_touch_id);
                });
            }
            Stage::Done => {
                match &self.done {
                    Some(Done::Result { lines, hash }) => {
                        for line in lines {
                            ui.label(line);
                        }
                        if let Some(hash) = hash {
                            ui.hyperlink_to(
                                l.ov_explorer,
                                format!("https://sepolia.etherscan.io/tx/{hash}"),
                            );
                        }
                    }
                    Some(Done::Nothing(text)) => {
                        ui.label(text);
                    }
                    None => {}
                }
                ui.add_space(6.0);
                if ui.button(l.ov_close).clicked() {
                    self.close(ui.ctx());
                }
            }
        }
    }
}

impl eframe::App for Overlay {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.place(ctx);
        self.poll();

        if ctx.input(|input| input.viewport().close_requested()) && self.stage == Stage::Sending {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if self.stage == Stage::Card {
                self.decide(false);
            } else {
                self.close(ctx);
            }
        }
        if self.stage == Stage::Card && ctx.input(|input| input.key_pressed(egui::Key::Enter)) {
            // Enter is the same explicit act as the click: the card is on screen.
            self.decide(true);
        }
        if let (Some(Done::Nothing(_)), Some(at)) = (&self.done, self.done_at) {
            if at.elapsed() >= AUTO_CLOSE {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::window(&ctx.style())
                    .inner_margin(egui::Margin::same(14))
                    .corner_radius(egui::CornerRadius::same(12)),
            )
            .show(ctx, |ui| self.body(ui));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Whatever is still waiting for a decision gets a cancel.
        self.decide(false);
        voice::cancel_current();
    }
}

/// The status line for the last listener or worker event.
fn progress_text(l: &Labels, event: Option<&str>) -> &'static str {
    match event {
        Some("speech") => l.hearing,
        Some("silence" | "truncated" | "done") => l.recorded,
        Some("timeout") => l.no_speech_yet,
        Some("checking") => l.ov_checking,
        Some(name) if name == voice::UNDERSTANDING => l.understanding,
        Some("recording") => l.say_command,
        _ => l.starting_mic,
    }
}

/// The whole call, from the microphone to the result.
async fn call(
    config: &Config,
    l: &'static Labels,
    to_panel: &Sender<Msg>,
    repaint: &egui::Context,
    confirm: &PanelConfirm,
) -> Done {
    let progress = |name: &str| {
        let _ = to_panel.send(Msg::Progress(name.to_owned()));
        repaint.request_repaint();
    };
    match operate(config, l, to_panel, repaint, &progress, confirm).await {
        Ok(done) => done,
        Err(Error::AuthCancelled | Error::VoiceCancelled) => {
            Done::Nothing(l.ov_cancelled.to_owned())
        }
        Err(error) => Done::Nothing(error.localized(config.locale)),
    }
}

async fn operate(
    config: &Config,
    l: &'static Labels,
    to_panel: &Sender<Msg>,
    repaint: &egui::Context,
    progress: &dyn Fn(&str),
    confirm: &PanelConfirm,
) -> Result<Done> {
    let recognition = voice::recognize(config, config.voice_device.as_deref(), &mut |name| {
        progress(name);
    })
    .await?;

    let said = match &recognition.transcript {
        Ok(transcript) if !transcript.is_empty() => format!("{}: «{transcript}»", l.you_said),
        _ => format!("{}: —", l.you_said),
    };
    let intent = recognition.intent?;
    let meant = format!(
        "{}: {}",
        l.understood_as,
        super::window::describe_intent(l, &intent)
    );
    let _ = to_panel.send(Msg::Heard { said, meant });
    repaint.request_repaint();
    progress("checking");

    let outcome = match intent {
        Intent::Balance => {
            let mut lines = vec![l.ov_balance.to_owned()];
            lines.extend(portfolio::balance_lines(config).await?);
            return Ok(Done::Result { lines, hash: None });
        }
        Intent::Transfer(transfer) => {
            let network = uropay_chain::ChainClient::connect(crate::rpc_url(config)?).await?;
            let book = config::default_data_dir()?.join("contacts.json");
            let resolved = intent::resolve_recipient(&network, &book, &transfer.recipient).await?;
            let (to, ens) = resolved.flow_target();
            flow::send_transfer_confirmed_by(
                config,
                to.as_deref(),
                ens.as_deref(),
                &transfer.amount.to_decimal_string(),
                transfer.token.symbol(),
                confirm,
            )
            .await?
        }
        Intent::Swap(swap) => {
            flow::send_swap_confirmed_by(
                config,
                &swap.amount_in.to_decimal_string(),
                swap.token_in.symbol(),
                swap.token_out.symbol(),
                confirm,
            )
            .await?
        }
    };

    Ok(match outcome {
        Outcome::Confirmed { hash, block_number } => Done::Result {
            lines: vec![
                format!("✅ {} {block_number}", l.ov_confirmed),
                hash.clone(),
            ],
            hash: Some(hash),
        },
        Outcome::Pending { hash } => Done::Result {
            lines: vec![l.ov_pending.to_owned(), hash.clone()],
            hash: Some(hash),
        },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::sync::mpsc;
    use std::sync::Mutex;

    use uropay_core::{Error, Locale};

    use super::{Msg, PanelConfirm};
    use crate::flow::Confirm;

    fn confirm_with(decision: Option<bool>) -> (Result<(), Error>, Vec<&'static str>) {
        let (to_panel, from_worker) = mpsc::channel();
        let (decide, decisions) = mpsc::channel();
        if let Some(yes) = decision {
            decide.send(yes).unwrap();
        } else {
            drop(decide); // the panel was closed
        }
        let confirm = PanelConfirm {
            to_panel,
            decisions: Mutex::new(decisions),
            repaint: eframe::egui::Context::default(),
        };
        let result = confirm.confirm(&["card".to_owned()], Locale::Ru);
        drop(confirm);
        let seen = from_worker
            .iter()
            .map(|message| match message {
                Msg::Card(_) => "card",
                Msg::Sending => "sending",
                _ => "other",
            })
            .collect();
        (result, seen)
    }

    #[test]
    fn only_a_click_on_confirm_lets_the_operation_continue() {
        let (result, seen) = confirm_with(Some(true));
        assert!(result.is_ok());
        assert_eq!(seen, ["card", "sending"]);
    }

    #[test]
    fn cancel_and_a_closed_panel_are_both_a_cancel() {
        for decision in [Some(false), None] {
            let (result, seen) = confirm_with(decision);
            assert!(matches!(result, Err(Error::AuthCancelled)));
            assert_eq!(seen, ["card"]);
        }
    }

    #[test]
    fn the_panel_goes_through_the_one_door() {
        let source = include_str!("overlay.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(production.contains("flow::send_transfer_confirmed_by"));
        assert!(production.contains("flow::send_swap_confirmed_by"));
        for forbidden in ["wallet::load", "sign_eip1559", "uropay_signer"] {
            assert!(!production.contains(forbidden), "{forbidden}");
        }
    }
}
