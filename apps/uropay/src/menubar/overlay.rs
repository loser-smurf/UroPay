//! `uropay menubar --overlay`: the «Слушаю» panel the wake word opens (ADR 0017).
//!
//! One call, one short-lived process:
//!
//! 1. record one command through the usual listener path (`voice::recognize`: 3 s to start,
//!    1.2 s of silence, 15 s cap) — a capsule at the top of the screen;
//! 2. a transfer or a swap goes through the **same** `flow::send_*` door as `uropay app`
//!    (ADR 0011); only the confirmation differs: the card is shown here and the user clicks
//!    "Confirm" — there is no default, the 60 s decision timeout answers **no**, and closing
//!    the panel is a cancel;
//! 3. after the click `flow` takes the lock, re-checks, reserves and reads the wallet key —
//!    that read is the Touch ID prompt. The Gemini key is read without a prompt (ADR 0017);
//! 4. the result is a hash with a block number, or an honest `Pending`.
//!
//! While a confirmed operation is being signed and sent, the panel refuses to close: killing
//! the process mid-broadcast would leave the journal to sort out what the user can see here.
//!
//! The look (transparent window, rounded card with a shadow, drawn badges) lives in
//! [`super::theme`]; the panel sits at the top center so it never covers the Touch ID dialog.

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, CornerRadius, Layout, Margin, Rect, RichText, Sense};

use uropay_core::{config, Config, Error, Locale, Result};
use uropay_intent::{Intent, RecipientRef};

use super::float;
use super::text::{labels, Labels};
use super::theme::{self, Palette};
use crate::flow::{self, Outcome};
use crate::{intent, portfolio, voice};

/// The capsule while listening and thinking.
const PILL_SIZE: [f32; 2] = [292.0, 66.0];
/// The card with an operation to confirm (the trusted card lines need room).
const CARD_SIZE: [f32; 2] = [420.0, 460.0];
/// Messages: needs setup, failed, balance, cancelled.
const INFO_SIZE: [f32; 2] = [392.0, 300.0];
/// After Touch ID: a small capsule while the transaction is signed, sent and confirmed.
const SUBMIT_SIZE: [f32; 2] = [236.0, 56.0];
/// The result.
const DONE_SIZE: [f32; 2] = [340.0, 276.0];
/// Distance from the top of the screen: below the menu bar, above the Touch ID dialog.
const TOP_OFFSET: f32 = 80.0;

/// No answer on the card for this long is a **cancel**, never a yes.
const DECISION_TIMEOUT: Duration = Duration::from_secs(60);
const SHOW_MISSED: Duration = Duration::from_millis(2500);
const SHOW_CANCELLED: Duration = Duration::from_secs(2);
const SHOW_FAILED: Duration = Duration::from_secs(12);
const SHOW_DONE: Duration = Duration::from_secs(20);
const SHOW_BALANCE: Duration = Duration::from_secs(15);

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
            .with_inner_size(PILL_SIZE)
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop)
            // Do not take the focus from what the user is doing: the panel is clicked.
            .with_active(false),
        // No Dock icon, and opening the panel does not bring UroPay to the front.
        event_loop_builder: float::event_loop_hook(),
        ..Default::default()
    };
    eframe::run_native(
        "UroPay overlay",
        options,
        Box::new(move |creation| {
            // Above full-screen apps, on the current Space, without taking the focus.
            float::float_over_everything();
            theme::install_fonts(&creation.egui_ctx);
            Ok(Box::new(Overlay::start(&creation.egui_ctx, config)))
        }),
    )
    .map_err(|error| format!("overlay: {error}"))
}

/// What the operation is, in the big type of the card.
#[derive(Clone)]
struct Summary {
    /// «Перевод» / «Обмен · Uniswap».
    kind: &'static str,
    /// «10 USDC».
    amount: String,
    /// The recipient's name, or «→ WETH» for a swap.
    name: String,
    /// ENS name or a shortened address; empty for a swap.
    chip: String,
}

/// What the worker tells the panel.
enum Msg {
    Progress(String),
    Heard {
        said: Option<String>,
        json: Option<String>,
    },
    Summary(Summary),
    Card(Vec<String>),
    Sending,
    /// Touch ID passed: the transaction is being signed, sent and awaited.
    Submitting,
    Done(Done),
}

/// How the call ended.
enum Done {
    Confirmed {
        hash: String,
        block: u64,
    },
    Pending {
        hash: String,
    },
    Balance(Vec<String>),
    Cancelled,
    NoSpeech,
    /// Something must be set in Settings first: title and detail.
    NeedsSetup(&'static str, String),
    Failed(String),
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

    fn authorized(&self) {
        let _ = self.to_panel.send(Msg::Submitting);
        self.repaint.request_repaint();
    }
}

enum Stage {
    Listening,
    Working,
    Ready,
    Sending,
    /// Touch ID passed; the transaction is on its way. Shown as a small capsule.
    Submitting,
    Missed,
    NeedsSetup(&'static str, String),
    Failed(String),
    Balance(Vec<String>),
    Done {
        hash: String,
        block: Option<u64>,
    },
    Cancelled,
}

struct Overlay {
    labels: &'static Labels,
    stage: Stage,
    /// When the current stage began (timers, animations).
    since: Instant,
    opened: Instant,
    progress: Option<String>,
    said: Option<String>,
    json: Option<String>,
    show_json: bool,
    summary: Option<Summary>,
    card: Vec<String>,
    placed: Option<[f32; 2]>,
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
                Ok(runtime) => runtime.block_on(call(&config, &to_panel, &repaint, &confirm)),
                Err(_) => Done::Failed(labels.runtime_failed.to_owned()),
            };
            let _ = to_panel.send(Msg::Done(done));
            repaint.request_repaint();
        });
        Self {
            labels,
            stage: Stage::Listening,
            since: Instant::now(),
            opened: Instant::now(),
            progress: None,
            said: None,
            json: None,
            show_json: false,
            summary: None,
            card: Vec::new(),
            placed: None,
            from_worker,
            decisions: Some(decide),
        }
    }

    fn go(&mut self, stage: Stage) {
        self.stage = stage;
        self.since = Instant::now();
    }

    fn poll(&mut self) {
        while let Ok(message) = self.from_worker.try_recv() {
            match message {
                Msg::Progress(name) => {
                    if (name == voice::UNDERSTANDING || name == "checking")
                        && matches!(self.stage, Stage::Listening)
                    {
                        self.go(Stage::Working);
                    }
                    self.progress = Some(name);
                }
                Msg::Heard { said, json } => {
                    self.said = said;
                    self.json = json;
                }
                Msg::Summary(summary) => self.summary = Some(summary),
                Msg::Card(lines) => {
                    self.card = lines;
                    self.go(Stage::Ready);
                }
                Msg::Sending => self.go(Stage::Sending),
                Msg::Submitting => self.go(Stage::Submitting),
                Msg::Done(done) => {
                    // A local cancel already shows «Отменено»; the worker's echo changes nothing.
                    if matches!(self.stage, Stage::Cancelled) {
                        continue;
                    }
                    let stage = match done {
                        Done::Confirmed { hash, block } => Stage::Done {
                            hash,
                            block: Some(block),
                        },
                        Done::Pending { hash } => Stage::Done { hash, block: None },
                        Done::Balance(lines) => Stage::Balance(lines),
                        Done::Cancelled => Stage::Cancelled,
                        Done::NoSpeech => Stage::Missed,
                        Done::NeedsSetup(title, detail) => Stage::NeedsSetup(title, detail),
                        Done::Failed(detail) => Stage::Failed(detail),
                    };
                    self.go(stage);
                }
            }
        }
    }

    fn decide(&mut self, yes: bool) {
        if let Some(decide) = self.decisions.take() {
            let _ = decide.send(yes);
        }
    }

    fn cancel(&mut self) {
        self.decide(false);
        self.go(Stage::Cancelled);
    }

    /// Closing is a cancel, except while a confirmed operation is being signed and sent.
    fn close(&mut self, ctx: &egui::Context) {
        if matches!(self.stage, Stage::Sending | Stage::Submitting) {
            return;
        }
        if matches!(self.stage, Stage::Listening) {
            voice::cancel_current();
        }
        self.decide(false);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn is_pill(&self) -> bool {
        matches!(
            self.stage,
            Stage::Listening | Stage::Working | Stage::Missed | Stage::Submitting
        )
    }

    fn size(&self) -> [f32; 2] {
        match self.stage {
            Stage::Listening | Stage::Working | Stage::Missed => PILL_SIZE,
            Stage::Ready | Stage::Sending => CARD_SIZE,
            Stage::Submitting => SUBMIT_SIZE,
            Stage::Done { .. } => DONE_SIZE,
            Stage::NeedsSetup(..) | Stage::Failed(_) | Stage::Balance(_) | Stage::Cancelled => {
                INFO_SIZE
            }
        }
    }

    /// Stages that end the call close by themselves; the card cancels after a minute.
    fn timers(&mut self, ctx: &egui::Context) {
        let elapsed = self.since.elapsed();
        let close = match self.stage {
            Stage::Missed => elapsed >= SHOW_MISSED,
            Stage::Cancelled => elapsed >= SHOW_CANCELLED,
            Stage::Failed(_) | Stage::NeedsSetup(..) => elapsed >= SHOW_FAILED,
            Stage::Balance(_) => elapsed >= SHOW_BALANCE,
            Stage::Done { .. } => elapsed >= SHOW_DONE,
            _ => false,
        };
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if matches!(self.stage, Stage::Ready) && elapsed >= DECISION_TIMEOUT {
            self.cancel();
        }
        let animating = matches!(
            self.stage,
            Stage::Listening | Stage::Working | Stage::Sending | Stage::Submitting
        ) || (matches!(self.stage, Stage::Done { .. })
            && elapsed < Duration::from_millis(400));
        ctx.request_repaint_after(Duration::from_millis(if animating { 33 } else { 250 }));
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if matches!(self.stage, Stage::Ready) {
                self.cancel();
            } else {
                self.close(ctx);
            }
        }
        if matches!(self.stage, Stage::Ready)
            && ctx.input(|input| input.key_pressed(egui::Key::Enter))
        {
            // Enter is the same explicit act as the click: the card is on screen.
            self.decide(true);
            self.go(Stage::Sending);
        }
    }

    /// «Слушаю…» / «Понимаю команду…» / «Не услышал команду»: icon and text centered, × on
    /// the right.
    fn pill(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.labels;
        let rect = ui.max_rect();
        let painter = ui.painter().clone();
        let (text, color) = match self.stage {
            Stage::Missed => (l.ov_missed, p.secondary),
            Stage::Working => (pill_text(l, self.progress.as_deref()), p.text),
            Stage::Submitting => (l.ov_submitting, p.text),
            _ => (l.ov_listening, p.text),
        };
        // While the transaction is on its way there is nothing to close: no ×, text centered.
        let closable = !matches!(self.stage, Stage::Submitting);
        let size = if closable { 14.0 } else { 13.0 };
        let galley = painter.layout_no_wrap(text.to_owned(), theme::semibold(size), color);
        let icon_w = 18.0;
        let gap = 9.0;
        let content_right = if closable {
            rect.right() - 24.0
        } else {
            rect.right()
        };
        let total = icon_w + gap + galley.size().x;
        let left = (rect.left() + content_right) / 2.0 - total / 2.0;
        let icon = Rect::from_center_size(
            egui::pos2(left + icon_w / 2.0, rect.center().y),
            egui::vec2(icon_w, 15.0),
        );
        let t = self.opened.elapsed().as_secs_f32();
        match self.stage {
            Stage::Missed => theme::alert_badge(&painter, icon.center(), 8.0, p.orange),
            Stage::Working => theme::activity(&painter, icon.center(), 8.0, t, p.secondary),
            Stage::Submitting => theme::activity(&painter, icon.center(), 8.0, t, p.blue),
            _ => theme::voice_bars(&painter, icon, t, p.blue),
        }
        painter.galley(
            egui::pos2(left + icon_w + gap, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if !closable {
            return;
        }
        let close = Rect::from_center_size(
            egui::pos2(rect.right() - 6.0, rect.center().y),
            egui::vec2(22.0, 22.0),
        );
        let mut clicked = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(close), |ui| {
            clicked = theme::close_button(ui, p);
        });
        if clicked {
            self.close(ui.ctx());
        }
    }

    /// The card: «UroPay» and × on top, then the stage.
    fn card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let sending = matches!(self.stage, Stage::Sending);
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("UroPay · Sepolia")
                    .font(theme::semibold(11.0))
                    .color(p.tertiary),
            );
            // No close while the operation is being signed and sent.
            if !sending {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = theme::close_button(ui, p);
                });
            }
        });
        if close {
            if matches!(self.stage, Stage::Ready) {
                self.decide(false);
            }
            self.close(ui.ctx());
            return;
        }
        self.stage_ui(ui, p);
    }

    fn stage_ui(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.labels;
        let ctx = ui.ctx().clone();
        match &self.stage {
            Stage::Listening | Stage::Working | Stage::Missed | Stage::Submitting => {}
            Stage::NeedsSetup(title, detail) => {
                let (title, detail) = (*title, detail.clone());
                ui.add_space(8.0);
                badge(ui, 18.0, |pt, c| theme::alert_badge(pt, c, 18.0, p.orange));
                ui.add_space(6.0);
                theme::centered(ui, title, theme::semibold(16.0), p.text);
                ui.add_space(2.0);
                theme::centered(ui, detail, theme::regular(12.5), p.secondary);
                let (close, open) = theme::button_pair(ui, p, l.ov_close, l.ov_open_settings);
                if open {
                    open_settings();
                }
                if close || open {
                    self.close(&ctx);
                }
            }
            Stage::Failed(detail) => {
                let detail = detail.clone();
                ui.add_space(6.0);
                badge(ui, 18.0, |pt, c| theme::alert_badge(pt, c, 18.0, p.red));
                ui.add_space(6.0);
                theme::centered(ui, l.ov_failed, theme::semibold(16.0), p.text);
                ui.add_space(2.0);
                theme::centered(ui, detail, theme::regular(12.5), p.secondary);
                ui.add_space(6.0);
                self.heard(ui, p);
                if theme::bottom_button(ui, p, l.ov_close) {
                    self.close(&ctx);
                }
            }
            Stage::Balance(lines) => {
                let lines = lines.clone();
                ui.add_space(4.0);
                theme::centered(ui, l.ov_balance, theme::semibold(17.0), p.text);
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(p.chip)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(150.0)
                            .show(ui, |ui| {
                                for line in &lines {
                                    ui.label(
                                        RichText::new(line)
                                            .font(theme::regular(12.5))
                                            .color(p.text),
                                    );
                                }
                            });
                    });
                if theme::bottom_primary(ui, p, l.ov_ok) {
                    self.close(&ctx);
                }
            }
            Stage::Ready => {
                self.summary_ui(ui, p);
                ui.add_space(4.0);
                self.heard(ui, p);
                ui.add_space(4.0);
                self.card_lines(ui, p);
                let (cancel, ok) = theme::button_pair(ui, p, l.ov_cancel, l.ov_confirm);
                if cancel {
                    self.cancel();
                } else if ok {
                    self.decide(true);
                    self.go(Stage::Sending);
                }
            }
            Stage::Sending => {
                self.summary_ui(ui, p);
                ui.add_space(20.0);
                badge(ui, 20.0, |pt, c| theme::touch_id_badge(pt, c, 20.0, p.red));
                ui.add_space(6.0);
                theme::centered(ui, l.ov_touch, theme::semibold(14.5), p.text);
                theme::centered(ui, l.ov_touch_id, theme::regular(12.0), p.secondary);
                ui.add_space(10.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), Sense::hover());
                let t = self.opened.elapsed().as_secs_f32();
                theme::activity(ui.painter(), rect.center(), 8.0, t, p.blue);
            }
            Stage::Done { hash, block } => {
                let (hash, block) = (hash.clone(), *block);
                ui.add_space(4.0);
                if let Some(block) = block {
                    // The check «pops»: grows with a small overshoot during the first 0.35 s.
                    let k = pop(self.since.elapsed().as_secs_f32() / 0.35);
                    badge(ui, 20.0, |pt, c| {
                        theme::check_badge(pt, c, 20.0 * k, p.green)
                    });
                    ui.add_space(4.0);
                    theme::centered(ui, l.ov_done, theme::semibold(18.0), p.text);
                    if let Some(summary) = &self.summary {
                        theme::centered(ui, done_line(summary), theme::regular(13.0), p.secondary);
                    }
                    ui.add_space(6.0);
                    theme::centered(
                        ui,
                        format!("{} {block}", l.ov_confirmed),
                        theme::regular(11.5),
                        p.tertiary,
                    );
                } else {
                    badge(ui, 20.0, |pt, c| theme::alert_badge(pt, c, 20.0, p.orange));
                    ui.add_space(4.0);
                    theme::centered(ui, l.ov_sent, theme::semibold(18.0), p.text);
                    theme::centered(ui, l.ov_pending, theme::regular(12.0), p.secondary);
                }
                ui.add_space(4.0);
                theme::centered(ui, short(&hash), egui::FontId::monospace(11.0), p.tertiary);
                ui.add_space(2.0);
                ui.vertical_centered(|ui| {
                    let link = ui.add(
                        egui::Label::new(
                            RichText::new(l.ov_explorer)
                                .font(theme::regular(12.0))
                                .color(p.blue),
                        )
                        .sense(Sense::click()),
                    );
                    if link
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        let url = format!("https://sepolia.etherscan.io/tx/{hash}");
                        let _ = Command::new("/usr/bin/open").arg(url).spawn();
                    }
                });
                if theme::bottom_primary(ui, p, l.ov_ok) {
                    self.close(&ctx);
                }
            }
            Stage::Cancelled => {
                ui.add_space(48.0);
                badge(ui, 18.0, |pt, c| {
                    theme::alert_badge(pt, c, 18.0, p.tertiary)
                });
                ui.add_space(6.0);
                theme::centered(ui, l.ov_cancelled_short, theme::semibold(17.0), p.secondary);
                theme::centered(ui, l.ov_cancelled, theme::regular(12.5), p.tertiary);
            }
        }
    }

    /// Big amount, recipient and its chip.
    fn summary_ui(&self, ui: &mut egui::Ui, p: &Palette) {
        let Some(summary) = &self.summary else {
            theme::centered(ui, self.labels.ov_card_title, theme::semibold(16.0), p.text);
            return;
        };
        theme::centered(ui, summary.kind, theme::regular(12.0), p.secondary);
        theme::centered(ui, summary.amount.as_str(), theme::semibold(28.0), p.text);
        theme::centered(ui, summary.name.as_str(), theme::regular(15.0), p.text);
        if !summary.chip.is_empty() {
            ui.add_space(2.0);
            theme::chip(ui, p, &summary.chip, egui::FontId::monospace(11.0));
        }
    }

    /// The card lines `flow` produced: what will actually be signed (limits, fee, network),
    /// as a two-column table. Every value is shown whole: an address is never shortened here.
    fn card_lines(&self, ui: &mut egui::Ui, p: &Palette) {
        egui::Frame::new()
            .fill(p.chip)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .max_height(176.0)
                    .show(ui, |ui| {
                        egui::Grid::new("card-lines")
                            .num_columns(2)
                            .spacing([10.0, 3.0])
                            .show(ui, |ui| {
                                for line in &self.card {
                                    let (label, value) = card_row(line);
                                    ui.label(
                                        RichText::new(label)
                                            .font(theme::regular(11.5))
                                            .color(p.tertiary),
                                    );
                                    let font = if value.starts_with("0x") {
                                        egui::FontId::monospace(10.5)
                                    } else {
                                        theme::regular(11.5)
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(value).font(font).color(p.text),
                                        )
                                        .wrap(),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            });
    }

    /// «…what was said…» and the Gemini JSON behind a toggle.
    fn heard(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.labels;
        if let Some(said) = self.said.as_deref().filter(|s| !s.trim().is_empty()) {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(format!("«{said}"))
                        .font(theme::regular(12.0))
                        .color(p.tertiary)
                        .italics(),
                );
            });
        }
        let Some(json) = self.json.clone() else {
            return;
        };
        ui.vertical_centered(|ui| {
            let text = if self.show_json {
                l.ov_hide_json
            } else {
                l.ov_show_json
            };
            let link = ui.add(
                egui::Label::new(RichText::new(text).font(theme::regular(11.5)).color(p.blue))
                    .sense(Sense::click()),
            );
            if link
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.show_json = !self.show_json;
            }
        });
        if self.show_json {
            egui::Frame::new()
                .fill(p.chip)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("json")
                        .max_height(60.0)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(json)
                                    .monospace()
                                    .size(11.0)
                                    .color(p.secondary),
                            );
                        });
                });
        }
    }
}

impl eframe::App for Overlay {
    /// Transparent window: only the rounded card (and its shadow) is visible.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        if ctx.input(|input| input.viewport().close_requested())
            && matches!(self.stage, Stage::Sending | Stage::Submitting)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.keys(ctx);
        self.timers(ctx);
        place_top_center(ctx, self.size(), &mut self.placed);

        let p = theme::palette(ctx.style().visuals.dark_mode);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                if self.is_pill() {
                    let radius = (self.size()[1] - 2.0 * f32::from(theme::SHADOW_ROOM)) / 2.0;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let radius = radius as u8;
                    theme::card(&p, radius, Margin::symmetric(16, 0)).show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.pill(ui, &p);
                    });
                } else {
                    theme::card(&p, 18, Margin::symmetric(18, 14)).show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.card(ui, &p);
                    });
                }
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Whatever is still waiting for a decision gets a cancel.
        self.decide(false);
        voice::cancel_current();
    }
}

/// Space for a centered drawn badge.
fn badge(ui: &mut egui::Ui, r: f32, draw: impl FnOnce(&egui::Painter, egui::Pos2)) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), r * 2.0 + 6.0),
        Sense::hover(),
    );
    draw(ui.painter(), rect.center());
}

/// Ease-out with a small overshoot: 0 → 1.08 → 1 over `x` in 0..=1.
fn pop(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let c = 1.7;
    let y = x - 1.0;
    (1.0 + (c + 1.0) * y * y * y + c * y * y).max(0.05)
}

/// «Label:   value» → («Label», «value»); a line without a colon is all value.
fn card_row(line: &str) -> (&str, &str) {
    match line.split_once(':') {
        Some((label, value)) if label.chars().count() <= 24 => (label.trim(), value.trim()),
        _ => ("", line.trim()),
    }
}

/// «10 USDC → Виталик».
fn done_line(summary: &Summary) -> String {
    format!(
        "{} → {}",
        summary.amount,
        summary.name.trim_start_matches("→ ")
    )
}

/// `0x1234…cdef` for an address or a hash.
fn short(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 14 {
        return text.to_owned();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

/// Resizes the window to `size` and moves it to the top center of the screen (once per size),
/// so it never covers the system Touch ID dialog in the middle.
fn place_top_center(ctx: &egui::Context, size: [f32; 2], placed: &mut Option<[f32; 2]>) {
    if *placed == Some(size) {
        return;
    }
    let Some(monitor) = ctx.input(|input| input.viewport().monitor_size) else {
        return;
    };
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
        size[0], size[1],
    )));
    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
        ((monitor.x - size[0]) / 2.0).max(0.0),
        TOP_OFFSET,
    )));
    *placed = Some(size);
}

/// Opens the settings window, where the Gemini key is stored.
fn open_settings() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe)
            .args(["menubar", "--window"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
    }
}

/// The capsule text while working.
fn pill_text(l: &Labels, event: Option<&str>) -> &'static str {
    match event {
        Some("checking") => l.ov_checking,
        _ => l.ov_understanding,
    }
}

/// The whole call, from the microphone to the result.
async fn call(
    config: &Config,
    to_panel: &Sender<Msg>,
    repaint: &egui::Context,
    confirm: &PanelConfirm,
) -> Done {
    let l = labels(config.locale == Locale::Ru);
    let progress = |name: &str| {
        let _ = to_panel.send(Msg::Progress(name.to_owned()));
        repaint.request_repaint();
    };
    match operate(config, to_panel, repaint, &progress, confirm).await {
        Ok(done) => done,
        Err(Error::AuthCancelled | Error::VoiceCancelled) => Done::Cancelled,
        Err(Error::VoiceNoSpeech) => Done::NoSpeech,
        Err(error @ (Error::GeminiNotConfigured | Error::GeminiKeyInvalid)) => {
            Done::NeedsSetup(l.ov_needs_setup, error.localized(config.locale))
        }
        Err(Error::RpcNotConfigured) => Done::NeedsSetup(l.ov_needs_rpc, l.ov_rpc_hint.to_owned()),
        Err(error) => Done::Failed(error.localized(config.locale)),
    }
}

async fn operate(
    config: &Config,
    to_panel: &Sender<Msg>,
    repaint: &egui::Context,
    progress: &dyn Fn(&str),
    confirm: &PanelConfirm,
) -> Result<Done> {
    let l = labels(config.locale == Locale::Ru);
    let recognition = voice::recognize(config, config.voice_device.as_deref(), &mut |name| {
        progress(name);
    })
    .await?;

    // Who heard it, after the text: tells a live misrecognition by Apple from one by Vosk.
    let said = recognition
        .transcript
        .as_ref()
        .ok()
        .map(|said| format!("{said}» · {}", recognition.heard_by));
    let _ = to_panel.send(Msg::Heard {
        said,
        json: recognition.json.clone(),
    });
    repaint.request_repaint();
    let intent = recognition.intent?;
    progress("checking");

    let send_summary = |summary: Summary| {
        let _ = to_panel.send(Msg::Summary(summary));
        repaint.request_repaint();
    };

    let outcome = match intent {
        Intent::Balance => {
            return Ok(Done::Balance(portfolio::balance_lines(config).await?));
        }
        Intent::Transfer(transfer) => {
            let network = uropay_chain::ChainClient::connect(crate::rpc_url(config)?).await?;
            let book = config::default_data_dir()?.join("contacts.json");
            let resolved = intent::resolve_recipient(&network, &book, &transfer.recipient).await?;
            let address = resolved.address.to_string();
            let name = match &transfer.recipient {
                RecipientRef::Contact(name) | RecipientRef::Ens(name) => name.clone(),
                RecipientRef::Address(_) => short(&address),
            };
            send_summary(Summary {
                kind: l.ov_payment,
                amount: format!(
                    "{} {}",
                    transfer.amount.to_decimal_string(),
                    transfer.token.symbol()
                ),
                name,
                chip: resolved.ens.clone().map_or_else(
                    || short(&address),
                    |ens| format!("{ens} · {}", short(&address)),
                ),
            });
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
            send_summary(Summary {
                kind: l.ov_swap,
                amount: format!(
                    "{} {}",
                    swap.amount_in.to_decimal_string(),
                    swap.token_in.symbol()
                ),
                name: format!("→ {}", swap.token_out.symbol()),
                chip: String::new(),
            });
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
        Outcome::Confirmed { hash, block_number } => Done::Confirmed {
            hash,
            block: block_number,
        },
        Outcome::Pending { hash } => Done::Pending { hash },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::sync::mpsc;
    use std::sync::Mutex;

    use uropay_core::{Error, Locale};

    use super::{card_row, pop, short, Msg, PanelConfirm};
    use crate::flow::Confirm;

    #[test]
    fn card_lines_split_into_label_and_whole_value() {
        let address = "0x3f5CE5FBFe3E9af3971dD833D26bA9b5C936f0bE";
        assert_eq!(
            card_row(&format!("От:        {address}")),
            ("От", address),
            "the address is shown whole"
        );
        assert_eq!(card_row("Operation: transfer"), ("Operation", "transfer"));
        assert_eq!(
            card_row("Fee cap:   0.0001 ETH (gas limit 65000)"),
            ("Fee cap", "0.0001 ETH (gas limit 65000)")
        );
        // No colon, or a colon deep inside a sentence: the whole line is the value.
        assert_eq!(card_row("plain line"), ("", "plain line"));
        let long = "A sentence that is far too long to be a label: tail";
        assert_eq!(card_row(long), ("", long));
    }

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
    fn after_touch_id_the_panel_is_told_to_shrink_to_the_progress_pill() {
        let (to_panel, from_worker) = mpsc::channel();
        let (_decide, decisions) = mpsc::channel::<bool>();
        let confirm = PanelConfirm {
            to_panel,
            decisions: Mutex::new(decisions),
            repaint: eframe::egui::Context::default(),
        };
        confirm.authorized();
        drop(confirm);
        assert!(matches!(
            from_worker.iter().collect::<Vec<_>>().as_slice(),
            [Msg::Submitting]
        ));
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

    #[test]
    fn the_decision_timeout_is_a_cancel() {
        let source = include_str!("overlay.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        let timer = production
            .split("elapsed >= DECISION_TIMEOUT")
            .nth(1)
            .unwrap();
        let body = timer.split('}').next().unwrap();
        assert!(body.contains("self.cancel()"));
        assert!(!body.contains("decide(true)"));
    }

    #[test]
    fn the_check_pops_and_settles_at_full_size() {
        assert!(pop(0.0) > 0.0);
        assert!((pop(1.0) - 1.0).abs() < 1e-6);
        assert!((0..=20).any(|i| pop(i as f32 / 20.0) > 1.0));
    }

    #[test]
    fn long_hashes_are_shortened_short_text_is_kept() {
        assert_eq!(short("0x1234567890abcdef1234"), "0x1234…1234");
        assert_eq!(short("vitalik.eth"), "vitalik.eth");
    }
}
