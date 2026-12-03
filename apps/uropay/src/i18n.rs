//! Interface strings in English and Russian.
//!
//! Kept as one table rather than scattered literals: adding a string means adding a field
//! here, and a missing translation is a compile error, not a fallback to English in the
//! middle of a Russian confirmation. Technical details from the outside world (node text,
//! file system errors) stay in their original language; they are scrubbed separately.

use uropay_core::{Config, Locale};

/// Prints one of two prepared messages in the configured language.
pub fn say(config: &Config, en: &str, ru: &str) {
    if config.locale == Locale::Ru {
        println!("{ru}");
    } else {
        println!("{en}");
    }
}

/// Labels of the operation card, confirmation and result.
pub struct Labels {
    /// Transfer card heading.
    pub operation_transfer: &'static str,
    /// Swap card heading.
    pub operation_swap: &'static str,
    pub from: &'static str,
    pub to: &'static str,
    pub amount: &'static str,
    pub sell: &'static str,
    pub buy: &'static str,
    pub minimum: &'static str,
    pub value: &'static str,
    pub fee_cap: &'static str,
    pub pool: &'static str,
    pub router: &'static str,
    pub nonce: &'static str,
    pub plan_id: &'static str,
    pub expires: &'static str,
    pub network: &'static str,
    pub checks_passed: &'static str,
    pub simulation_ok: &'static str,
    pub simulation_approve: &'static str,
    pub confirm_prompt: &'static str,
    pub confirmed: &'static str,
    pub pending: &'static str,
    pub explorer: &'static str,
    pub hash: &'static str,
    pub not_signed: &'static str,
}

const EN: Labels = Labels {
    operation_transfer: "Operation: transfer",
    operation_swap: "Operation: swap",
    from: "From:      ",
    to: "To:        ",
    amount: "Amount:    ",
    sell: "Sell:      ",
    buy: "For:       ",
    minimum: "Minimum:   ",
    value: "Value:     ",
    fee_cap: "Fee cap:   ",
    pool: "Pool:      ",
    router: "Router:    ",
    nonce: "Nonce:     ",
    plan_id: "Plan ID:   ",
    expires: "Expires:   ",
    network: "Network:   ",
    checks_passed: "Checks:    policy passed (network, limits, balances, gas)",
    simulation_ok: "Simulation: ok, gas estimate ",
    simulation_approve: "Simulation: approve required first (allowance ",
    confirm_prompt: "Type \"yes\" to authorize; anything else cancels: ",
    confirmed: "Confirmed in block ",
    pending: "Pending: the node did not return a receipt in time.",
    explorer: "Explorer: https://sepolia.etherscan.io/tx/",
    hash: "Hash: ",
    not_signed: "Not signed and not sent: authorization and sending are stage 4.",
};

const RU: Labels = Labels {
    operation_transfer: "Операция: перевод",
    operation_swap: "Операция: обмен",
    from: "От:        ",
    to: "Кому:      ",
    amount: "Сумма:     ",
    sell: "Продаю:    ",
    buy: "Получаю:   ",
    minimum: "Минимум:   ",
    value: "Стоимость: ",
    fee_cap: "Комиссия:  ",
    pool: "Пул:       ",
    router: "Роутер:    ",
    nonce: "Nonce:     ",
    plan_id: "ID плана:  ",
    expires: "Действует:",
    network: "Сеть:      ",
    checks_passed: "Проверки:  политика пройдена (сеть, лимиты, балансы, газ)",
    simulation_ok: "Симуляция: ok, оценка газа ",
    simulation_approve: "Симуляция: сначала нужен approve (allowance ",
    confirm_prompt: "Введите \"yes\" для авторизации; любой другой ответ отменяет: ",
    confirmed: "Подтверждено в блоке ",
    pending: "Ожидание: узел не вернул receipt вовремя.",
    explorer: "Обозреватель: https://sepolia.etherscan.io/tx/",
    hash: "Хеш: ",
    not_signed: "Не подписано и не отправлено: авторизация и отправка — этап 4.",
};

/// The labels for `locale`.
#[must_use]
pub const fn labels(locale: Locale) -> &'static Labels {
    match locale {
        Locale::En => &EN,
        Locale::Ru => &RU,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{labels, EN, RU};
    use uropay_core::Locale;

    #[test]
    fn both_languages_have_every_card_label() {
        for label in [
            EN.operation_transfer,
            EN.operation_swap,
            EN.checks_passed,
            EN.confirm_prompt,
            EN.not_signed,
        ] {
            assert!(!label.trim().is_empty());
        }
        for label in [
            RU.operation_transfer,
            RU.operation_swap,
            RU.checks_passed,
            RU.confirm_prompt,
            RU.not_signed,
        ] {
            assert!(!label.trim().is_empty());
        }
        assert_eq!(labels(Locale::En).confirmed, "Confirmed in block ");
        assert_eq!(labels(Locale::Ru).confirmed, "Подтверждено в блоке ");
    }

    #[test]
    fn no_russian_label_leaks_an_english_sentence() {
        // A short technical word like `nonce` or `approve` may stay; a sentence may not.
        for label in [
            RU.operation_transfer,
            RU.operation_swap,
            RU.checks_passed,
            RU.confirm_prompt,
            RU.not_signed,
            RU.pending,
        ] {
            assert!(
                !label.contains("the ")
                    && !label.contains(" and ")
                    && !label.contains("to authorize"),
                "{label}"
            );
        }
    }
}
