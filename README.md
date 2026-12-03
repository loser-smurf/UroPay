# UroPay

Локальный голосовой DeFi-агент для macOS на Rust. Нажатие `⌃⌥U` → команда голосом
(«переведи десять USDC…») → карточка операции с реальными параметрами → подтверждение
Touch ID → подпись локальным кошельком → транзакция в Ethereum Sepolia.

**Принцип:** Gemini понимает команду, Rust проверяет и планирует, пользователь подтверждает,
кошелёк подписывает. Ни сервера, ни открытых портов, ни ключей на диске в открытом виде.
Только Sepolia и только тестовые средства.

## Статус

3-дневный хакатон, активная разработка. Честно на сейчас:

| Готово | В работе | Не начато |
|---|---|---|
| Фундамент (типы, конфиг, ошибки, логирование, документация); импорт ключа в Keychain; публичный адрес и сверка; изоляция `signer`; `zeroize`; RPC-клиент Sepolia с проверкой chain ID, балансами, nonce и EIP-1559; планирование переводов USDC/ETH; котировки ETH/USDC через QuoterV2, план свапа SwapRouter02 и симуляция; Policy Engine, лимиты и резервы, журнал, EIP-1559-подпись, отправка и receipt; строгий Intent Engine, локальная адресная книга, ENS | Живой прогон Touch ID и реальных транзакций (4.4/4.11) | Голос, UI |

Бинарник читает конфигурацию, умеет read-only команды (`check`, `balance`, `plan`, `quote`)
и проводит реальные переводы и свапы через `send`/`swap` — только после карточки с
параметрами, ввода `yes` и Touch ID. Ключ лежит только в Keychain и читается только
системным промптом; отмена промпта не подписывает и не тратит лимит.
Реальный перевод и свап в Sepolia (4.11) ещё не выполнялись: это делает разработчик
на своей машине с тестовым ключом. Хеши появятся в журнале после первого прогона.
Живой статус — [ROADMAP.md](ROADMAP.md), история — [docs/DEVELOPMENT_LOG.md](docs/DEVELOPMENT_LOG.md).

## Требования

- macOS (проект только под неё), Rust 1.85+ с `rustfmt` и `clippy` — их подтянет
  `rustup` по [`rust-toolchain.toml`](rust-toolchain.toml).
- Xcode Command Line Tools (`xcode-select --install`) — для системных фреймворков.

## Сборка и запуск

```bash
cargo build --workspace      # собрать
cargo run -q                 # напечатать конфигурацию и выйти
cargo run -q -- --version    # uropay 0.1.0

cargo run -q -- check        # подключиться к RPC и перечитать chain ID
cargo run -q -- balance      # ETH/USDC балансы и nonce сохранённого адреса
cargo run -q -- quote --amount 1   # котировка 1 ETH → USDC через QuoterV2

cargo run -q -- send --to 0x… --amount 10          # перевод USDC: карточка → yes → Touch ID
cargo run -q -- send --ens vitalik.eth --amount 10 # то же по ENS-имени, сверка перед подписью
cargo run -q -- swap --amount 0.01                 # ETH → USDC: карточка → yes → Touch ID

cargo run -q -- contacts --add Мария --address 0x…   # локальная адресная книга
cargo run -q -- contacts --list
cargo run -q -- intent --response answer.json        # офлайн: валидация ответа модели → план
cargo run -q -- intent --audio command.wav           # Gemini видит только аудио одной команды

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace       # 268 тестов, без сети и без Keychain
cargo test -p uropay-signer --test keychain_live -- --ignored   # явно: реальный Keychain + Touch ID
```

Текущий вывод `cargo run` (без файла конфигурации):

```
UroPay 0.1.0 — bootstrap build.
Network: Ethereum Sepolia (chain id 11155111)
Slippage: 100 bps
Limits: per payment $15.00 / per day $50.00
RPC: not configured
Read-only: `uropay check` verifies the endpoint, `uropay balance` reads balances.
Wallet, voice and transactions are not wired up yet.
```

Логи: `RUST_LOG` (по умолчанию `info`), вывод в **stderr**, чтобы stdout оставался чистым
каналом для CLI и будущего IPC.

## Конфигурация

`~/Library/Application Support/UroPay/config.json`: каталог `0700`, файл `0600`. Права шире —
сужаются при загрузке; сузить не удалось — загрузка падает.

```json
{
  "version": 1,
  "chain_id": 11155111,
  "locale": "en",
  "slippage_bps": 100,
  "limits": { "per_payment_cents": 1500, "daily_cents": 5000 },
  "rpc_url": null
}
```

| Поле | По умолчанию | Ограничения |
|---|---|---|
| `version` | `1` | другая версия — отказ |
| `chain_id` | `11155111` | другое значение — отказ, не «исправление» |
| `locale` | `"en"` | `"en"` или `"ru"` |
| `slippage_bps` | `100` (1%) | `1..=500`; `0` отклоняется — такой свап ревертится |
| `limits.per_payment_cents` | `1500` ($15) | `> 0` и `<= daily_cents` |
| `limits.daily_cents` | `5000` ($50) | `>= per_payment_cents` |
| `rpc_url` | `null` | только `https://` или loopback; креденшелы в URL отклоняются |

Файла нет — нормальный первый запуск: дефолты, файл не создаётся. Дефолты $15/$50 согласованы
с демо-переводом $10: демонстрация обязана проходить на чистой конфигурации. **Секретов в конфиге
нет:** ключ и Gemini API key — в Keychain, RPC-URL с ключом в пути — тоже.

## Импорт ключа (вручную)

Ключ кладётся в Keychain только кодом `uropay_signer::wallet::import` — он создаёт item
`com.uropay.wallet` / `default` с `SecAccessControl::USER_PRESENCE` и
`AccessibleWhenPasscodeSetThisDeviceOnly`, проверяет адрес и пишет `wallet.json`:

```rust
let store = uropay_signer::macos::MacKeychain::new();
let state = uropay_signer::StateFile::default_path()?;
let key = uropay_signer::WalletKey::parse(&key_hex)?;   // ввод скрытый, не из argv/env/файла
uropay_signer::wallet::import(&store, &state, &key)?;   // ключ стирается при дропе
```

`security add-generic-password` не подходит: без `SecAccessControl` macOS отдаст ключ без
Touch ID, и пункт 4.4 не будет выполнен по-настоящему. Ключ никогда не попадает в аргументы
CLI, переменные окружения, файлы и логи; в чат его присылать не нужно.

## Голос в план

`uropay intent` — единственный вход от модели. Поток односторонний:

1. читается **одна** аудиокоманда (wav/mp3/m4a/ogg/webm, ≤ 8 MiB);
2. в Gemini уходит только это аудио и фиксированная инструкция: ни ключей, ни адресов,
   ни балансов, ни контактов, ни RPC-URL. Audio и расшифровка никуда не пишутся;
3. ответ разбирает `uropay_intent::Intent::from_model_json` — вручную, без доверия:
   только `transfer`/`swap`, только известные поля, только строковые десятичные суммы,
   только ETH/USDC, известные длины и диапазоны; неизвестное действие, лишнее поле,
   `null`, число вместо строки, markdown вокруг JSON и битый адрес отклоняются;
4. получатель разрешается **локально**: адрес из команды (с EIP-55), запись в
   `contacts.json` (совпадение без учёта регистра) или ENS в Sepolia. Несколько
   совпадений → выбор, ни одного → отказ: адрес не угадывается;
5. валидированное намерение идёт в тот же планировщик: `plan_transfer` или
   `quote` + `plan_swap`. Модель не формирует calldata, не запускает shell и не вызывает
   signer — у крейта `uropay-intent` нет зависимостей на `signer`, `chain`, `uniswap`
   и `policy`, это проверяется тестом.

Перед подписью ENS-имя перепроверяется под lock: смена адреса — `EnsChanged` и новое
подтверждение, а не тихая переадресация. Простое разрешение ENS не считается выполнением
условий ENS-номинации.

```bash
uropay intent --audio command.wav            # ключ Gemini читается из Keychain (Touch ID)
uropay intent --response answer.json         # без сети и без ключа: проверка строгого разбора
```

Ключ Gemini: item `com.uropay.gemini` / `api-key` в Keychain, в аргументах, env, файлах и
логах его нет. Без аудио и без сохранённого ответа команда отказывает, а не догадывается.

## Коды выхода

| Категория | Когда | Код |
|---|---|---|
| `security` | чужая сеть, неверный адрес или ключ, испорченный ID плана | 3 |
| `financial` | суммы, токены, проскальзывание, лимиты | 2 |
| `network` | RPC недоступен или отверг запрос | 4 |
| `system` | конфиг, файлы, права, платформа | 1 |

Сообщения не повторяют ввод и не содержат адресов, сумм и ключей. Внешний текст (ответ узла,
ОС) проходит скраббинг: URL → `<endpoint>`, hex ≥32 символов → `<redacted>`, `key=`/`apikey=`/
`token=`/`secret=` → `<redacted>`. Подробно — [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md).

## Ограничения

- **Только Sepolia** (`11155111`), только тестовые средства. Другая сеть невыразима в типе.
- **`rpc_url` с ключом в пути не отбивается** валидацией (`https://…/v2/<KEY>` пройдёт).
  Такой URL должен жить в Keychain — этап 2.4.
- **Ключ — hex 32 байта secp256k1, BIP-39 нет.** Ключ хранится в Keychain
  (`com.uropay.wallet`, `USER_PRESENCE`), читается только для подписи и стирается из памяти.
- **Подпись и отправка только через `send`/`swap`:** ключ читается исключительно в этом
  пути, после карточки и Touch ID. Реальный прогон 4.11 ещё не выполнялся — это делает
  разработчик с тестовым ключом; без него хешей транзакций нет.
- **4.4 проверено на фейке:** системное ограничение Keychain (`USER_PRESENCE`, `errSec*`)
  реализовано и покрыто unit-тестами, но проверка на живом Keychain и железе — за
  разработчиком: `cargo test -p uropay-signer --test keychain_live -- --ignored`.
- **Один маршрут Uniswap** (прямой пул ETH/USDC, 1% проскальзывания). Exact output, многоэтапные
  свапы и WETH-маршруты — P2.
- **Голос, UI, menu bar, wake word не реализованы.** Горячая клавиша — P0, menu bar и wake word — P1.
- Mock-режим допустим только для UI-тестов и обязан быть явно помечен; реальные транзакции им
  не подменяются.

## Путь исполнения

Одна операция — один неизменяемый план и один явный ответ пользователя:

1. план: сеть, отправитель, получатель, токены, суммы, контракты, calldata, потолок
   комиссии, nonce, ID, срок жизни (5 минут);
2. политика: Sepolia, allowlist контрактов (USDC, WETH9, SwapRouter02, QuoterV2), баланс,
   ETH на газ, лимит на платёж и дневной лимит с резервами;
3. карточка и ввод `yes` — всё остальное считается отменой;
4. блокировка кошелька, повторная проверка (сеть, nonce, балансы, комиссии, срок, котировка,
   повтор ID) и резерв на диске;
5. чтение ключа: здесь macOS показывает Touch ID. Отмена — ошибка, подписи нет, резерв
   освобождён;
6. журнал (`operations.json`): ID, nonce, хеш и статус пишутся до и во время отправки;
7. успех — только receipt со `status = 1`. Нет ответа — `Pending`: известный хеш проверяется
   первым, новый платёж не создаётся.

Лимиты и резервы — в `limits.json` (`0600`), оценка USD: USDC = $1, ETH — по котировке
QuoterV2 того же пула, граница суток — UTC-полночь. Подробно — ADR
[0008](docs/decisions/0008-policy-and-limits.md).

## Транзакции

Заполняется по факту, когда появятся реальные отправки (этапы 4.11, 8.9): хеши, ссылки на Sepolia
explorer, суммы — только проверенные, из `docs/DEVELOPMENT_LOG.md`.

| Операция | Хеш | Explorer |
|---|---|---|
| — | — | — |

Выдуманных ссылок здесь не будет: репозиторий не должен выглядеть готовее, чем он есть.

## Структура

```
Cargo.toml             # workspace: общие зависимости и lints
crates/uropay-core/    # типы, деньги, конфиг, ошибки, скраббинг — без сети, ключей и UI
crates/uropay-signer/  # единственное место, видящее приватный ключ (WalletKey)
apps/uropay/           # бинарник: аргументы, логирование, отчёт об ошибке
spikes/keychain-api/   # компиляционная проба API Keychain (отдельный workspace)
docs/                  # ADR, журнал разработки, модель угроз, исходные задания
```

Направление зависимостей — от входа к ядру: UI и голос знают про ядро, ядро не знает ни про них,
ни про `signer`.

## Документация

| Файл | О чём |
|---|---|
| [ROADMAP.md](ROADMAP.md) | этапы P0/P1/P2, критерии готовности, 72 часа |
| [AGENTS.md](AGENTS.md) | правила работы, стек, границы, запреты — источник истины |
| [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) | границы MVP, модель угроз, расхождения |
| [docs/decisions/](docs/decisions/README.md) | ADR: почему решение такое и что отвергнуто |
| [docs/DEVELOPMENT_LOG.md](docs/DEVELOPMENT_LOG.md) | фактическая история: прогоны, дефекты, коммиты |
| [AI_USAGE.md](AI_USAGE.md) | роль ИИ по этапам и что проверено |
| [docs/prompts/](docs/prompts/README.md) | исходные задания разработчика |

## Тестирование

`cargo test --workspace` — 233 теста, все без сети и без Keychain: не тратят средства и не
показывают системных промптов. Покрыто: адреса (EIP-55, нулевой получатель), деньги (парсинг по
цифрам, переполнение 256 бит, запрет сложения разных токенов, границы `U256` и ABI-слово),
операции (валидация, потолок проскальзывания, срок), сеть (mainnet отклоняется, hex-количества,
calldata `balanceOf`), конфиг (round-trip, права `0700`/`0600`, чужая сеть, неизвестные поля),
ключ (векторы `k = 1` и `k = 2`, отказ на `0`, `n`, `n + 1`, `zeroize`, `Debug` → `<redacted>`),
хранилище (in-memory фейк с инъекцией сбоев, staging, удаление), состояние (атомарная запись,
`0600`, нет ключа в файле), изоляция по манифестам, планирование (calldata `transfer`,
комиссия-потолок, ETH на газ, баланс, decimals), ошибки (категории, коды, скраббинг).
Сетевые тесты Sepolia и реальный Keychain запускаются только явно: `-- --ignored`.

## Лицензия

MIT.
