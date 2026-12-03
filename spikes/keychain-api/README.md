# spikes/keychain-api

Компиляционная проба, не приложение.

## Зачем

Перед этапом 2.1 нужно было убедиться, что `security-framework` действительно даёт то,
на чём держится дизайн хранилища: `SecAccessControl` с `USER_PRESENCE`, `ProtectionMode`
и возможность передать собственный `LAContext` в запрос чтения. Документация — не
доказательство; компилятор — доказательство.

## Что делает

`cargo build` — и всё. **Не запускать:** бинарь ничего не пишет в Keychain и не читает
из него. Все вызовы либо конструируют объекты без обращения к хранилищу, либо находятся
в функции, которая никогда не вызывается.

## Что подтверждено

- `SecAccessControl::create_with_protection(Some(ProtectionMode::AccessibleWhenPasscodeSetThisDeviceOnly), AccessControlOptions::USER_PRESENCE.bits())`
- `PasswordOptions::{new_generic_password, set_access_control_options, set_label, set_access_synchronized}`
- `ItemSearchOptions::{new, class, load_data, local_authentication_context::<T: TCFType>}`

Вывод и обоснование: `docs/decisions/0006-keychain-integration.md`.

## Статус

Отдельный workspace (`[workspace]` в `Cargo.toml`), исключён из корневого через
`exclude = ["spikes/*"]`. В общий `cargo test --workspace` не входит и в релиз не собирается.
Удалить, когда `crates/uropay-signer` начнёт использовать те же API в бою.
