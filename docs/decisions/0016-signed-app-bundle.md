# 0016 — Подписанный UroPay.app для Keychain с Touch ID

- **Статус:** принято
- **Дата:** 2026-12-04
- **Этап ROADMAP:** 4.4 (предпосылка), 7.9 (сборка и подпись, частично)
- **Закрывает:** открытый вопрос ADR 0006 о неподписанном dev-бинаре

## Контекст

Первая реальная запись ключа (Gemini, из окна настроек) завершилась
`keychain operation failed: security framework status -34018` — `errSecMissingEntitlement`.
Бинарь `cargo build` подписан ad-hoc линкером (`Signature=adhoc`, `TeamIdentifier=not set`),
без entitlements. Items с `SecAccessControl` (`USER_PRESENCE`, ADR 0006) macOS размещает в
data-protection keychain, а он доступен только бинарю, подписанному командой с
`application-identifier` / `keychain-access-groups`, разрешёнными профилем подготовки.
ADR 0006 записал это как открытый вопрос; теперь он подтверждён на практике.

Варианты обсуждены с разработчиком; выбран подписанный бандл, а не ослабление защиты.

## Решение

1. **Все операции `MacKeychain` явно идут в data-protection keychain**
   (`use_protected_keychain` для store/load/delete, `ignore_legacy_keychains` для exists),
   чтобы запись и чтение не разъехались между хранилищами. `-34018` отображается в понятную
   ошибку с указанием на `scripts/build_app.sh`.
2. **`scripts/build_app.sh`** собирает `target/UroPay.app`: release-бинари `uropay` и
   `voice-listener` в `Contents/MacOS`, `Info.plist` (`LSUIElement` — без Dock-иконки,
   `NSMicrophoneUsageDescription`), `embedded.provisionprofile`. Entitlements берутся только
   из того, что разрешает профиль: `application-identifier`, `team-identifier`,
   `keychain-access-groups` (если есть в профиле). Подпись — сертификатом Apple Development
   разработчика; `codesign --verify --deep --strict`. Профиль ищется сам (macOS, этот Mac в
   `ProvisionedDevices`, App ID `TEAM.com.uropay.app` или `TEAM.*`) или передаётся `PROFILE=`.
3. **Запуск бандла без аргументов = строка меню.** `uropay` из `*.app/Contents/MacOS/`
   без команды стартует `menubar`; из терминала без команды — по-прежнему печатает
   конфигурацию.
4. Hardened runtime и нотаризация не включены: это dev-подпись для своей машины, не
   распространение.

## Последствия

- Touch ID для ключа кошелька остаётся системным ограничением, как требуют ADR 0006 и 4.4.
- Ключи в Keychain доступны **только подписанному бандлу**. `cargo run -- send …` из
  терминала их не увидит (тот же -34018, теперь с подсказкой); CLI с доступом к ключам —
  `target/UroPay.app/Contents/MacOS/uropay <команда>`.
- Разработчику один раз нужен macOS development provisioning profile (Xcode делает его сам).
- Тест `MacKeychain` на реальном Keychain по-прежнему ручной (`keychain_live`, `--ignored`);
  под `cargo test` он упадёт с -34018 — запускать из подписанной сборки.
- Проверки: `macos::tests::a_missing_entitlement_says_how_to_fix_it`,
  `menubar::tests::only_a_bundle_executable_starts_the_menu_bar_by_itself`; ad-hoc сборка
  бандла: из `.app` без аргументов стартует меню.

## Альтернативы

| Вариант | Почему нет |
|---|---|
| Ключ Gemini в обычном login keychain без биометрии, кошелёк — в .app | Работает сразу для Gemini, но всё равно требует .app для кошелька; разработчик выбрал единый путь. |
| Обычный keychain + Touch ID через LocalAuthentication в нашем коде | Ограничение держит приложение, а не ОС — нарушает ADR 0006 и критерий 4.4. |
| Подпись голого бинаря с `keychain-access-groups` без бандла | Ограниченные entitlements без встроенного профиля macOS не запускает (AMFI). |
| Hardened runtime + нотаризация | Нужны для распространения, не для локального демо; добавят entitlement микрофона и шаг нотаризации. |
