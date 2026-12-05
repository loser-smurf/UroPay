//! «Лимиты»: transfer and swap limits and slippage.

use super::*;

impl SettingsWindow {
    /// Spending limits and slippage, from their fields.
    pub(super) fn save_limits(&mut self) {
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

    /// Limits for transfers and swaps, and the swap slippage.
    pub(super) fn limits_ui(&mut self, ui: &mut egui::Ui) {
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
}
