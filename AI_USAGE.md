# AI_USAGE.md

Документ описывает, как AI-ассистент используется в разработке UroPay: для чего именно,
с какими ограничениями и что в результате считается работой человека.

Правило ведения документа: всё записывается **по факту**. Если пункт ещё не выполнялся —
он остаётся незаполненным или помечен `—`. Придумывать модель, файлы, тесты и решения
вклада нельзя.

## 1. Инструмент и модель

| Параметр | Значение |
|---|---|
| Инструмент | Claude Code (CLI-агент, запускается разработчиком локально) |
| Харнесс сессии | pi (агентная сессия free-pi); если задача выполнялась в Claude Code, разработчик указывает это явно |
| Модель | `не зафиксирована`: агент не может достоверно назвать себя, идентификатор фиксирует разработчик |
| Режим | интерактивный: агент выполняет задачи в репозитории по указанию разработчика |
| Прямой доступ к секретам | отсутствует |
| Право коммитить/пушить | только с явного разрешения разработчика |

Если в ходе работы использовались другие AI-инструменты (например, IDE-автодополнение),
они перечисляются в разделе 5.

## 2. Для чего используется AI

AI применяется в двух ролях. Границы ролей не смешиваются: код — это не проверка.

### 2.1. Написание кода

- каркас проекта: workspace, модули, типы, обвязка над библиотеками;
- реализация RPC-клиента, чтения балансов, nonce и EIP-1559;
- построение планов транзакций: переводы ERC-20 и ETH, свапы через Uniswap v3;
- интеграция с Keychain, `zeroize`, LocalAuthentication;
- работа с аудио через CPAL и с IPC-протоколом voice-listener;
- разбор JSON-ответов Gemini и валидация `Intent`;
- UI меню-бара и карточки операции (после готовности ядра).

Ограничения при написании кода:

- агент следует `AGENTS.md`: Sepolia-only, целочисленные деньги, изоляция `signer`,
  типизированные ошибки, никаких `unwrap` на путях исполнения транзакций;
- агент не обходит авторизацию, лимиты и проверку chain ID ни при каких обстоятельствах
  и не подменяет реальные транзакции имитацией;
- агент не помещает приватные ключи, API-ключи и персональные данные в код, конфиги,
  логи и документацию.

### 2.2. Написание тестов

- unit-тесты расчётов: котировки, `amountOutMinimum`, проскальзывание, decimals,
  конвертация центов и base units;
- тесты валидации `Intent`: неизвестные поля, недопустимые токены, переполнения,
  попытки prompt injection;
- негативные тесты политики: превышение лимита, неверная сеть, недостаток средств,
  отмена Touch ID, просроченный и изменённый план, повторная отправка, сбой RPC;
- тесты восстановления состояния: неизвестный статус отправки, восстановление nonce,
  повторный запуск с сохранёнными лимитами;
- сетевые интеграционные тесты Sepolia — отдельно от обязательного набора, запуск
  только явно, потому что они тратят тестовые средства.

Ограничения при написании тестов:

- тест считается существующим только после того, как он реально прогнан и результат
  приведён в `docs/DEVELOPMENT_LOG.md`;
- тесты не «подгоняются» под текущее поведение кода, если поведение ошибочно:
  сначала фиксируется ожидаемое, потом исправляется код;
- сетевые тесты не включаются в набор по умолчанию;
- агент не заявляет о пройденных проверках, которые не запускал.

## 3. Что AI не делает

- Не владеет приватным ключом и не видит его. Ключ хранится в Keychain, работа с ним —
  только в модуле `signer`.
- Не подписывает и не инициирует транзакции от имени пользователя.
- Не принимает решений о расходовании средств: лимиты и политика задаются человеком.
- Не коммитит и не пушит без явного разрешения.
- Не выдумывает результаты тестов, хеши транзакций, историю коммитов и вклад человека.
- Не отправляет разработчику задачи с секретами и персональными данными в промптах.

## 4. Ответственность разработчика

Разработчик — автор работы. AI — инструмент, который ускоряет её выполнение.

Разработчик:

- ставит задачи, задаёт ограничения и принимает архитектурные решения;
- проверяет каждый AI-файл до включения в этап;
- запускает проверки сам либо подтверждает фактический вывод команд;
- утверждает переход между этапами `ROADMAP.md`;
- проводит реальные транзакции и подтверждает их через Touch ID;
- отвечает за корректность документации и честность истории разработки.

## 5. Учёт использования

Одна строка — один **завершённый этап**. Строка добавляется после закрытия этапа по
критерию готовности в `ROADMAP.md`. Строки этапов 2 и 3 добавлены после закрытия всех
пунктов 2.1–2.9 и 3.1–3.11; следующая появится после закрытия этапа 4.

| Дата | Этап | Роль AI | Что сделано | Файлы/компоненты | Модель | Проверено |
|---|---|---|---|---|---|---|
| 2026-12-03 | 1 | код, тесты, документация | Этап 1 выполнен: workspace, общие типы, конфиг, ошибки и логирование, документация, границы MVP и модель угроз | `crates/uropay-core/src/**`, `apps/uropay/src/**`, `docs/**`, `README.md`, `Cargo.toml` | не зафиксирована | fmt, clippy, `cargo test` — 74 на момент закрытия этапа |
| 2026-12-03 | 2 | код, тесты, документация | Этап 2 выполнен: RPC-клиент Sepolia (chain ID, балансы ETH/USDC, nonce, EIP-1559), хранение ключа в Keychain за трейтом `KeychainStore`, публичный адрес и сверка, изоляция `signer`, `zeroize`, read-only CLI `check`/`balance`, совместимость `TokenAmount` с Alloy | `crates/uropay-chain/**`, `crates/uropay-signer/**`, `crates/uropay-core/src/{config,error,money}.rs`, `apps/uropay/src/**`, `docs/**`, `README.md` | не зафиксирована | fmt, clippy, `cargo test` — 139 (+1 `#[ignore]`) на момент закрытия; живые `check`/`balance` на публичном RPC Sepolia; mainnet отклонён с exit 3 |
| 2026-12-03 | 3 | код, тесты, документация | Этап 3 выполнен: планирование переводов USDC и ETH, проверки адреса, токена, decimals, баланса и газа; проверенная ликвидность WETH/USDC в Sepolia (3 fee tier); QuoterV2, `amountOutMinimum` 1%, calldata SwapRouter02 с точным approve и deadline 5 минут, ETH/WETH через `msg.value` и `unwrapWETH9`, симуляция `eth_call`/`eth_estimateGas` с честным `ApproveRequired`, неизменяемый план с ID и сроком, read-only CLI `plan`/`quote` | `crates/uropay-core/src/{error,lib,money,plan}.rs`, `crates/uropay-uniswap/**`, `crates/uropay-chain/src/client.rs`, `apps/uropay/src/**`, `docs/**`, `README.md` | не зафиксирована | fmt, clippy, `cargo test` — 183 (+6 `#[ignore]`) на момент закрытия; живые котировки всех fee tier, план и симуляция ETH→USDC (gas 287 425), USDC→ETH без allowance → `ApproveRequired`; `uropay plan`/`uropay quote` на публичном RPC Sepolia |
| 2026-12-03 | 5 | код, тесты, документация | Этап 5 выполнен: крейт `uropay-intent` со строгими `Intent`/`Action`-типами и ручным разбором JSON (обязательные поля, только ETH/USDC, десятичные строки, длины и диапазоны, отказ на неизвестное действие, лишнее поле, `null` и markdown); Gemini получает только аудио одной команды и фиксированную инструкцию, ключ в Keychain и не в логах, аудио и расшифровки не сохраняются; локальная книга `contacts.json` с `ContactAmbiguous`/`ContactNotFound` и без угадывания адреса; ENS `namehash` + `registry.resolver`/`resolver.addr` и перепроверка имени под lock перед подписью (`EnsChanged`); `uropay intent` отдаёт валидированное намерение в планировщик, `uropay contacts --add/--list`; негативные тесты RU/EN, распознавания, вредоносных ответов и prompt injection | `crates/uropay-intent/**`, `crates/uropay-chain/src/ens.rs`, `crates/uropay-core/src/{error,lib}.rs`, `apps/uropay/src/{intent,contacts,cli,flow,main}.rs`, `docs/**`, `README.md` | не зафиксирована | fmt, clippy, `cargo test` — 268 (+7 `#[ignore]`) на момент закрытия; CLI: план по контакту, отказ на неизвестный контакт/лишнее поле/два совпадения (exit 3); живое ENS Sepolia `vitalik.eth` → `0xd8dA…6045`; `contacts --list` |
| 2026-12-03 | 6 | код, тесты, документация | Этап 6 выполнен: Voice Engine отдельным процессом `apps/voice-listener` без ключа, Keychain, RPC и лимитов; явная активация по `start`, границы одной команды 3 с/0,8 с/15 с и 4 MiB PCM, целочисленный RMS-VAD без плавающей точки; IPC stdin — управление, stdout — кадры `URP1` (события + `i16`-аудио с `seq` и длиной), stderr — логи; выбор микрофона `--device`/`--list-devices`, понятные `VoiceDeviceNotFound`/`VoiceUnavailable`, обрыв потока — событие `error`; `uropay voice` собирает WAV в памяти и передаёт его в строгий Intent Engine; тесты тайм-аутов, тишины, предела, отмены, повторной активации и отсутствия записи без `start` | `crates/uropay-voice/**`, `apps/voice-listener/**`, `crates/uropay-core/src/error.rs`, `apps/uropay/src/{voice,cli,main,intent}.rs`, `docs/**`, `README.md` | не зафиксирована | fmt, clippy, `cargo test` — 283 (+7 `#[ignore]`) на момент закрытия; живые `voice --list-devices` (3 устройства); протокол `armed`→`start`→кадры→`quit`; живая запись и Vosk — P1/за разработчиком |
| 2026-12-03 | 7 | код, тесты, документация | Этап 7.1, 7.4–7.8: режимы `app`/`voice`/`settings` с одним механизмом авторизации (оболочка вызывает те же `flow::send_transfer`/`send_swap`, без `wallet::load`/`sign_eip1559` — тест по production-части); MVP-экран в терминале: «Слушаю…», запись одной команды, Ctrl-C → `cancel` в listener без аудио, понятные ошибки; карточка операции с сетью, активами, суммами, получателем (адрес/контакт/ENS), котировкой, проскальзыванием, комиссиями, approve/симуляцией и `Checks: policy passed` только после `Policy::evaluate`; Touch ID привязан к плану и держится под `wallet.lock` до receipt; `Confirmed` с блоком/хешем/explorer, `Pending` без повторов; `settings` для RPC/slippage/лимитов/locale, ключи только `exists`; `TokenAmount::to_decimal_string` с round-trip; i18n EN/RU | `apps/uropay/src/{app,settings,voice,cli,main,intent,flow}.rs`, `crates/uropay-core/src/{error,money}.rs`, `Cargo.toml`, `docs/**`, `README.md` | не зафиксирована | fmt, clippy, `cargo test` — 286 (+7 `#[ignore]`) на момент закрытия; живой `settings` с временным `$HOME` (лимиты/локаль сохранены, ключи `missing`), отказ на `fr` (exit 1), `app --help`; живая запись/подпись — за разработчиком (TCC + Gemini key + Touch ID); 7.2/7.3/7.9/7.10 — P1 открыты |
| 2026-12-03 | 8 | код, тесты, документация | Этап 8.3–8.8: отказ по лимиту до карточки и Touch ID (exit 2), отмена без подписи/журнала/резерва (exit 3), mock JSON-RPC тесты receipt — `Confirmed` с commit резерва, revert с release, `Unknown` с удержанием резерва и без успеха, мёртвый RPC (exit 4), повтор ID `PlanReplayed`; перезапуск лимитов и журнала; гигиена репозитория тестом по дереву (нет аудио/PEM/`config.json`/`wallet.json`/`limits.json`/`operations.json`, `.gitignore` закрывает аудио и состояние); измерения `scripts/measure_voice.sh` (старт 0.39 s, тишина 3.72 s, RSS 15 664 KiB, CPU 4.3 %); `app --response` для скриптованного прогона; `docs/DEMO.md` и чистые сценарии (exit 4/3/2, state не создан) | `apps/uropay/src/{flow,app,main}.rs`, `apps/uropay/tests/repo_hygiene.rs`, `scripts/measure_voice.sh`, `docs/DEMO.md`, `docs/demo/*.json`, `.gitignore`, `ROADMAP.md`, `README.md`, `docs/**` | не зафиксирована | fmt, clippy, `cargo test` — 294 (+7 `#[ignore]`) на момент закрытия; живые отказы 8.3/8.4/8.5 и чистая конфигурация; 8.1/8.2/8.9 — реальные транзакции и хеши за разработчиком (нет ключа/средств/Touch ID), отмечены открытыми |
| 2026-12-03 | 9 | код, тесты, документация | Этап 9 (P1 полностью, P2 частично): портфолио ETH/USDC с кешем на диске и фоновым обновлением, возраст/stale, ошибка не стирает последний баланс, голосовой `balance`; локальные контакты add/edit/rename/remove/list и opt-in импорт macOS Contacts через JXA (только имя и 0x-адрес, без перезаписи); EN/RU локализация интерфейса, карточек, ответов, ошибок и уведомлений; настройки микрофона, языка, голосовых ответов и лимитов в `config.json` 0600, пользовательские лимиты не обходят политику; пользовательские токены add/list/remove с проверкой `eth_getCode`/`symbol`/`name`/`decimals` и риском всегда `unverified`, без выдуманных адресов; BIP-39 импорт с явным derivation path на проверенных библиотеках, только производный ключ в Keychain, векторы проверены; ADR 0012 по ENS Agent Identity/Governed Smart Account — не интегрировано из-за черновиков и отсутствия Sepolia-адресов, Sepolia не менялась | `crates/uropay-portfolio/**`, `crates/uropay-chain/src/{erc20,client}.rs`, `crates/uropay-signer/src/{mnemonic,lib}.rs`, `crates/uropay-core/src/{custom,error,config}.rs`, `apps/uropay/src/{portfolio,tokens,wallet_cmd,macos_contacts,i18n,settings,contacts,voice,app,main,cli,flow}.rs`, `apps/uropay/tests/repo_hygiene.rs`, `.gitignore`, `docs/**`, `README.md`, `ROADMAP.md` | не зафиксирована | fmt, clippy, `cargo test` — 335 (+7 `#[ignore]`) на момент закрытия; живые `portfolio --refresh` на Sepolia, `tokens --list/add`, русские ошибки; живой импорт macOS Contacts и ввод BIP-39 — за разработчиком (TCC/Automation + Touch ID); 9.5/9.7/9.8 отмечены открытыми: exact output/multi-hop/стейблкоины, прямой CoreAudio HAL, графическое окно/анимации |
| 2026-12-04 | 7.2 (частично), 7.8 | код, тесты, документация | `uropay menubar`: значок в строке меню (tray-icon + winit, Accessory, один экземпляр) и окно настроек на eframe отдельным процессом — импорт кошелька (hex/сид-фраза) через `wallet::import`, ключ Gemini в Keychain, RPC/лимиты/язык через `Config::save`; секреты только на запись, `Zeroizing` и сброс состояния полей; ADR 0013 | `apps/uropay/src/menubar/**`, `apps/uropay/src/{main,cli}.rs`, `apps/uropay/Cargo.toml`, `Cargo.lock`, `docs/**`, `README.md`, `ROADMAP.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test` — 341 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 7 ignored; живой запуск значка и окна без ошибок, второй экземпляр отклонён; вид UI, Touch ID и реальный импорт — за разработчиком |
| 2026-12-04 | 7.4 (GUI, частично), 9.3 | код, тесты, документация | Окно настроек: выбор микрофона (список от `voice-listener`, сохранение в `voice_device`), тест микрофона (уровни пик/RMS целыми, без Gemini), распознавание команды (Gemini → строгий `Intent`, без плана и подписи), живой статус и отмена; `voice.rs` разложен на общие функции для CLI и окна; ADR 0014 | `apps/uropay/src/voice.rs`, `apps/uropay/src/menubar/{window,text}.rs`, `docs/**`, `README.md`, `ROADMAP.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 344 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; живые `voice --list-devices` и запуск окна; запись голоса, Gemini и Touch ID — за разработчиком |
| 2026-12-04 | 7.4 (GUI, частично) | код, тесты, документация | Расшифровка сказанного в окне: `Client::transcribe` — отдельный запрос Gemini со своей схемой, строгий разбор, очистка и `Transcript` со скрытым `Debug`; `voice::recognize` — один Touch ID, два параллельных запроса; окно показывает «Вы сказали» и «Понято как»; ADR 0015 | `crates/uropay-intent/src/{gemini,lib}.rs`, `apps/uropay/src/voice.rs`, `apps/uropay/src/menubar/{window,text}.rs`, `docs/**`, `README.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 347 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; живой Gemini — за разработчиком |
| 2026-12-04 | 4.4 (предпосылка), 7.9 (частично) | диагностика, код, тесты, документация | Диагностика -34018 (`errSecMissingEntitlement`, ad-hoc подпись); `MacKeychain` явно в data-protection keychain, понятная ошибка; `scripts/build_app.sh` — подписанный `UroPay.app` с профилем и entitlements; бандл без аргументов стартует меню; ADR 0016 | `crates/uropay-signer/src/macos.rs`, `apps/uropay/src/{main.rs,menubar/mod.rs}`, `scripts/build_app.sh`, `docs/**`, `README.md`, `ROADMAP.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 349 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; ad-hoc бандл стартует меню; подпись с профилем и Keychain — за разработчиком (нет macOS-профиля) |
| 2026-12-04 | 6.6, 7.2, 7.4 (частично) | замер, код, тесты, документация | Голосовой вызов «Уро»: замер Vosk (грамматика отвергнута из-за ложных срабатываний), `voice-listener --wake-model` за фичей `wake`, фоновый supervisor в значке с ограниченным перезапуском и пунктом меню, плашка `menubar --overlay` с карточкой через `flow::Confirm` и Touch ID на подписи, ключ Gemini без Touch ID, `fetch_vosk.sh` с SHA-256, `run.sh` одной командой; ADR 0017 | `crates/uropay-voice/src/{wake,ipc,lib}.rs`, `apps/voice-listener/**`, `apps/uropay/src/{flow,portfolio,voice,cli,main}.rs`, `apps/uropay/src/menubar/{overlay,wake,tray,text,window,mod}.rs`, `crates/uropay-signer/src/macos.rs`, `scripts/{fetch_vosk,build_app,run}.sh`, `docs/**`, `README.md`, `ROADMAP.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy (с `wake` и без); `cargo test --no-fail-fast` — 359 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; бандл подписан и запущен с wake-listener; живой голос, Gemini и Touch ID — за разработчиком |
| 2026-12-04 | 9.2, 7.8 (дополнение) | код, тесты, документация | Контакты: `Target` (адрес или ENS) в адресной книге, `Book::lookup`/`add_target`; ENS-получатель передаётся в `flow` именем и перепроверяется под lock (теперь и для ENS из команды в `uropay app` и плашке); импорт из «Контактов» macOS пакетным JXA — адрес или `.eth` из заметки/ссылки, уникальные имя/никнейм, пропуск неоднозначных; раздел «Контакты» в окне настроек | `crates/uropay-intent/src/{contacts,intent,lib}.rs`, `apps/uropay/src/{macos_contacts,contacts,intent,app}.rs`, `apps/uropay/src/menubar/{window,overlay,text}.rs`, `scripts/build_app.sh`, `docs/**`, `README.md`, `ROADMAP.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 362 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; живой импорт не проверен — JXA-запрос к «Контактам» завершился AppleEvent timeout (-1712), вероятно, ожидая разрешения |
| 2026-12-04 | 5.3, 9.2 (дополнение) | код, тесты, документация | Имена контактов в запросе к Gemini: `Client::understand_with_contacts`, отдельная часть с JSON-массивом имён (фильтр символов, ≤64 симв., ≤256, без дублей), инструкция выбирать имя из списка; все голосовые входы передают имена из `contacts.json`; адрес по-прежнему из локальной книги; ADR 0018 | `crates/uropay-intent/src/{gemini,lib}.rs`, `apps/uropay/src/{intent,voice,app}.rs`, `docs/**`, `README.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 365 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; живой Gemini — за разработчиком (нет ключа) |
| 2026-12-04 | 5.2, 7.4 (дополнение) | код, тесты, документация | Клиент Gemini: модель по умолчанию `gemini-3.5-flash-lite` и настройка `gemini_model` (окно, `settings`, `--model` важнее); типизированные ошибки 404/400-ключ/401/403/429 и причина блокировки ответа; повтор без JSON-режима с единственным послаблением — снятие одной обёртки markdown-блока; `understand_detailed` с JSON модели для плашки и окна; ключ Gemini, сохранённый с Touch ID, пересохраняется без него при первом чтении | `crates/uropay-intent/src/{gemini,lib}.rs`, `crates/uropay-core/src/{config,error}.rs`, `apps/uropay/src/{gemini_key,voice,intent,app,settings,cli,main,contacts,portfolio}.rs`, `apps/uropay/src/menubar/{window,overlay,text}.rs`, `docs/**`, `README.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 370 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; живой Gemini — за разработчиком |
| 2026-12-04 | 7.4 (дополнение) | код, тесты, документация | Новый вид голосовой плашки: модуль `theme` (палитра, шрифты, карточка с тенью, нарисованные значки), прозрачное окно вверху по центру с размером по этапу, капсула прослушивания, карточка с крупной суммой и строками `flow`, экраны Touch ID / «Готово» / ошибок / баланса / отмены; таймаут решения 60 с — отмена; логика подтверждения и отправки не изменена | `apps/uropay/src/menubar/{theme,overlay,text,mod}.rs`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 373 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; капсула проверена скриншотом, остальные экраны — за разработчиком |
| 2026-12-04 | 7.4 (дополнение) | код, документация | Плашка поверх всех окон и полноэкранных приложений на текущем Space без активации UroPay: `menubar/float.rs` на безопасных вызовах `objc2-app-kit` (окно из `NSApplication.windows`, без `unsafe`) | `apps/uropay/src/menubar/{float,overlay,mod}.rs`, `apps/uropay/Cargo.toml`, `Cargo.lock`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 373 passed, 3 failed в `uropay-voice` (падают и на чистом HEAD), 8 ignored; плашка над полноэкранным VS Code проверена скриншотом |
| 2026-12-04 | 5.2, 6.2 (дополнение) | код, тесты, документация | Точность распознавания: выравнивание звука перед отправкой (`uropay_voice::condition`, целые числа), пауза 1,2 с, контекст и имена контактов в расшифровке, словарь доллары/эфир/глаголы/числа словами в разборе; починены три расходившихся с кодом теста `uropay-voice` | `crates/uropay-voice/src/{condition,lib,recorder,frame}.rs`, `crates/uropay-intent/src/gemini.rs`, `apps/uropay/src/{voice}.rs`, `apps/uropay/src/menubar/overlay.rs`, `apps/voice-listener/src/main.rs`, `docs/**` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 384 passed, 0 failed, 8 ignored; живое качество — за разработчиком |
| 2026-12-04 | 5.2 (исправление) | код, тесты, документация | Ответ Gemini с пустыми (`null`/`""`) полями чужих действий больше не отклоняется как «неизвестное поле»; поле с содержимым — по-прежнему отказ; подсказка «только поля выбранного действия» | `crates/uropay-intent/src/{intent,gemini}.rs`, `docs/decisions/0009-intent-engine.md`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 385 passed, 0 failed, 8 ignored |
| 2026-12-04 | 6.2, 6.4 (дополнение) | код, тесты, документация | Захват звука: ограниченная очередь без блокировки callback со счётчиком отброшенного, запасной системный микрофон, формат `I32`, уровень записи в dBFS в событии `done` и логе, отправка команды в 16 кГц | `apps/voice-listener/src/main.rs`, `crates/uropay-voice/src/{condition,lib}.rs`, `apps/uropay/src/voice.rs`, `docs/**` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 389 passed, 0 failed, 8 ignored; бандл с `wake` собран; запасной микрофон проверен запуском с несуществующим устройством |
| 2026-12-04 | 5.2 (исправление) | код, тесты, документация | Схема ответа Gemini — `anyOf` по действиям (только свои поля), `0`/`false` в чужих полях — незаполненные; отклонённый ответ модели виден на плашке и в окне (очищенный, только для показа) | `crates/uropay-intent/src/{gemini,intent}.rs`, `apps/uropay/src/voice.rs`, `docs/**` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 390 passed, 0 failed, 8 ignored; живой ответ модели со схемой `anyOf` — за разработчиком |
| 2026-12-04 | 7.4 (дополнение) | код, документация | Плашка: «RPC не настроен» — экран настройки с подсказкой и кнопкой «Открыть настройки» вместо общей ошибки | `apps/uropay/src/menubar/{overlay,text}.rs`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; тесты `uropay` ok |
| 2026-12-04 | 4.1, 7.4 (дополнение) | код, тесты, документация | RPC Sepolia по умолчанию — публичный узел PublicNode (`config::DEFAULT_RPC_URL`, `Config::rpc_endpoint`); свой URL важнее; chain ID проверяется как прежде; `settings` и окно показывают «по умолчанию» | `crates/uropay-core/src/config.rs`, `apps/uropay/src/{main,flow,settings}.rs`, `apps/uropay/src/menubar/{window,text}.rs`, `README.md`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 391 passed, 0 failed, 8 ignored; `uropay check` без настроек — chain id 11155111 |
| 2026-12-04 | 5.2, 4.x (оптимизация) | замер, код, тесты, документация | Скорость команды: замеры микрофона и RPC; Gemini с минимальным рассуждением и повтором без него при отказе; параллельное чтение балансов, nonce и комиссий | `crates/uropay-intent/src/gemini.rs`, `crates/uropay-chain/{Cargo.toml,src/client.rs}`, `apps/uropay/src/flow.rs`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 392 passed, 0 failed, 8 ignored; `uropay check` 0,21–0,24 → 0,18–0,21 с; Gemini не замерен |
| 2026-12-04 | 5.2 (надёжность) | код, тесты, документация | Gemini HTTP 500/502/503/504 — два повтора с паузами 0,6 и 1,4 с, затем `Error::GeminiOverloaded` с русским сообщением; 4xx не повторяются; фича `time` у tokio | `crates/uropay-intent/{Cargo.toml,src/gemini.rs}`, `crates/uropay-core/src/error.rs`, `Cargo.toml`, `docs/**` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 393 passed, 0 failed, 8 ignored; живой 503 не воспроизводился |
| 2026-12-04 | 4.x (исправление) | код, тесты, документация | Подпись EIP-1559: `y_parity`, `r`, `s` кодируются как канонические RLP-целые (раньше `0x00` для чётности 0 и ведущие нули в r/s — узел отказывал «failed to decode»); тест подписи переписан, новый тест на канонический формат | `crates/uropay-signer/src/tx.rs`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 394 passed, 0 failed, 8 ignored; отклонённый хеш на Sepolia не найден |
| 2026-12-04 | 3.x, 4.x (политика) | код, тесты, документация | Отдельные лимиты обменов: `Config::swap_limits` ($50 / $200 по умолчанию, старые конфиги читаются), свой дневной учёт `swap_limits.json`, ошибки `SwapLimitExceeded[Daily]`, настройки в окне и CLI; ADR 0019 | `crates/uropay-core/src/{config,error}.rs`, `crates/uropay-policy/src/{policy,limits,lib}.rs`, `apps/uropay/src/{flow,intent,settings,cli,main,contacts,portfolio}.rs`, `apps/uropay/src/menubar/{window,text}.rs`, `docs/**`, `README.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 396 passed, 0 failed, 8 ignored; на Sepolia до карточки (ответ «no»): обмен 30 USDC проходит, 0,01 ETH — «above the per-swap limit», перевод 20 USDC — по-прежнему лимит платежа |
| 2026-12-05 | 5.2 (исправление) | код, тесты, документация | Неполная команда (`incomplete`, нет получателя/суммы) и непонятая (`unsupported`) — понятные ошибки с примерами вместо «unknown action»; вариант схемы и инструкция «не угадывать» | `crates/uropay-intent/src/{intent,gemini}.rs`, `crates/uropay-core/src/error.rs`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 397 passed, 0 failed, 8 ignored |
| 2026-12-05 | 5.2 (исправление) | код, тесты, документация | Инструкция Gemini: «переведи/конвертируй X в/на токен» — обмен, а не перевод; перевод требует человека, ENS или адрес | `crates/uropay-intent/src/gemini.rs`, `docs/DEVELOPMENT_LOG.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; тесты `uropay-intent` ok; живой ответ — за разработчиком |
| 2026-12-05 | 5.2 (качество) | замер, код, тесты, документация | Понимание команд: `uropay intent --understand-only`, `scripts/eval_intent.sh` + 33 фразы (TTS Milena → Gemini → строгий разбор), инструкция разбора переписана по шагам со словарём, числами и примерами спорных случаев; запрет подставлять неназванный контакт; сравнение flash-lite и flash | `crates/uropay-intent/src/gemini.rs`, `apps/uropay/src/{intent,cli,app,voice}.rs`, `scripts/{eval_intent.sh,eval/phrases.tsv}`, `docs/**`, `README.md` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 397 passed, 0 failed, 8 ignored; живой прогон на ключе разработчика: flash-lite 30/33 (было 19/20 на первых 20 и 4 реальные ошибки на расширенном наборе), flash 21/21 до лимита 429 |
| 2026-12-05 | 5.2 (качество, безопасность) | код, тесты, документация | «свапни/свап/конвертируй/бакс» в словаре распознавания и глаголах обмена; откат правила «токен с числом — token_in»; отказ от адреса, продиктованного голосом (`Error::SpokenAddressRejected`) | `crates/uropay-intent/src/gemini.rs`, `crates/uropay-core/src/error.rs`, `apps/uropay/src/intent.rs`, `scripts/eval/phrases.tsv`, `docs/**` | Claude Opus 5.5 (`claude-opus-5-5`) | fmt, clippy; `cargo test --no-fail-fast` — 398 passed, 0 failed; замер flash-lite 34/36 |

## 6. Промпты и артефакты

- Исходные задания разработчика сохраняются в `docs/prompts/` без секретов и личных
  данных; вырезанные фрагменты помечаются.
- Промпты не содержат: приватных ключей, API-ключей, seed-фраз, реальных адресов
  кошельков пользователя, персональных данных контактов, аудиозаписей.
- Сгенерированные аудио и расшифровки команд не сохраняются в репозитории и постоянных логах.
- Публичный репозиторий не должен содержать секретов — это проверяется перед подачей
  (см. `ROADMAP.md`, п. 8.7 и 10.10).

## 7. Как воспроизводится результат

Чтобы проверить честность этого документа:

1. `git log` — реальная история коммитов и даты.
2. `docs/DEVELOPMENT_LOG.md` — что делалось на каждом этапе и с какими результатами.
3. `docs/prompts/` — задания, из которых выросли изменения.
4. Команды проверки из `AGENTS.md`, раздел 6 — запускаются на чистой копии репозитория.
