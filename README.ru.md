# UroPay

[English](README.md) · **Русский**

**Голосовой DeFi-агент для macOS на Rust со вспомогательным модулем распознавания речи на Swift.**

UroPay превращает голосовые команды в транзакции Ethereum, не передавая языковой модели управление кошельком. Скажите «Уро, переведи Виталику 10 долларов», проверьте параметры предложенного платежа и подтвердите его через Touch ID.

Приложение поддерживает переводы ETH и USDC и обмены через Uniswap v3 в **Ethereum Sepolia** (chain ID `11155111`). Оно работает локально, без собственного сервера и открытых входящих портов. Поддерживаются только тестовые средства.

> Gemini интерпретирует запрос. Rust проверяет и формирует план транзакции. Пользователь подтверждает операцию. Модуль подписи исполняет её.

## Хакатон и личный вклад разработчика

Я разработал UroPay в качестве единственного участника проекта на хакатоне, используя ИИ для реализации. Цель проекта — сделать взаимодействие с DeFi удобнее с помощью голосового интерфейса, сохранив авторизацию финансовых операций за пределами языковой модели.

Мой вклад заключается в определении концепции продукта, проектировании архитектуры и требований безопасности, постановке задач, контроле реализации и проверке приложения на macOS и в Sepolia. Claude Code сгенерировал большую часть реализации; его роль подробно раскрыта в разделе [Использование ИИ](#использование-ии).

| Направление | Мой вклад | Подтверждение |
|---|---|---|
| Продукт | Определил концепцию голосовых платежей, поддерживаемые операции и границы MVP | [ROADMAP.md](ROADMAP.md) |
| Архитектура | Определил ответственность компонентов, границы доверия и разделение интерпретации команд и подписи | [AGENTS.md](AGENTS.md), [ADR](docs/decisions/README.md) |
| Безопасность | Установил требования: только Sepolia, Keychain, явное подтверждение, целочисленные суммы и лимиты операций | [AGENTS.md](AGENTS.md), [модель угроз](docs/THREAT_MODEL.md) |
| Управление реализацией | Подготовил задания для этапов, проверял изменения и утверждал результаты на контрольных точках | [Промпты](docs/prompts/README.md), [AI_USAGE.ru.md](AI_USAGE.ru.md) |
| Инженерные решения | Выбрал один запрос к Gemini с записью команды и отказался от интеграций без развёртывания в Sepolia | [ADR](docs/decisions/README.md) |
| Практическая проверка | Выполнил подпись приложения Apple, импорт кошелька, живые голосовые проверки и подтверждение тестовых транзакций через Touch ID | [Реальные транзакции](#реальные-транзакции-sepolia) |

[История коммитов](https://github.com/loser-smurf/UroPay/commits/main) отражает разработку с 3 по 5 декабря 2026 года. Сгенерированный ИИ код не выдаётся за написанный мной вручную.

## Содержание

- [Хакатон и личный вклад разработчика](#хакатон-и-личный-вклад-разработчика)

- [Что умеет](#что-умеет)
- [Как это выглядит](#как-это-выглядит)
- [Архитектура](#архитектура)
- [Интеграция с Uniswap](#интеграция-с-uniswap)
- [Безопасность](#безопасность)
- [Установка и запуск](#установка-и-запуск)
- [Команды CLI](#команды-cli)
- [Настройки](#настройки)
- [Реальные транзакции](#реальные-транзакции-sepolia)
- [Тесты и замеры](#тесты-и-замеры)
- [Ограничения](#ограничения)
- [Документация](#документация)
- [Что сделано на хакатоне, что стороннее](#что-сделано-на-хакатоне-что-стороннее)
- [Использование ИИ](#использование-ии)

## Что умеет

UroPay сочетает голосовой ввод с обязательным просмотром параметров и явным подтверждением транзакции.

| Возможность | Как |
|---|---|
| Голосовой вызов | Слово «Уро» распознаётся локально (Vosk), звук до него не покидает Mac |
| Распознавание речи | На Mac: Apple Speech на устройстве и Vosk как независимое второе прочтение; русский и английский |
| Понимание команды | Gemini получает текст, второе прочтение и запись команды и отвечает строгим JSON по схеме |
| Переводы | ETH и USDC по адресу, ENS-имени или контакту из локальной адресной книги |
| Обмены | ETH ↔ USDC через Uniswap v3: котировка QuoterV2, SwapRouter02, проскальзывание, approve |
| Баланс | «Покажи баланс»: портфель из кеша, обновляется в фоне |
| Лимиты | В долларах, за платёж и в сутки, отдельно для переводов и обменов; резервы до подтверждения |
| Подтверждение | Карточка с реальными параметрами, затем Touch ID на каждую подпись |
| Интерфейс | Значок в строке меню, плашка поверх окон, окно настроек с вкладками; EN и RU |

## Как это выглядит

1. **«Уро»** — сверху появляется плашка «Слушаю».
2. **«Переведи Виталику десять долларов»** — запись заканчивается после 2 с тишины.
3. Плашка показывает карточку: сеть, токен, сумма, получатель с адресом, комиссия,
   лимиты. Для обмена ещё котировка и минимум с учётом проскальзывания.
4. **«Подтвердить»** (или Enter) → **Touch ID** → отправка → хеш и ссылка на Etherscan.
   Esc или «Отмена» — ничего не уходит.

Команду запускает слово «Уро». Тот же путь есть в терминале: `uropay app` (карточка →
`yes` → Touch ID).

## Архитектура

### Компоненты и границы доверия

Архитектура разделяет захват звука, интерпретацию намерения, детерминированное планирование и авторизацию транзакций. Ответ модели рассматривается как входные данные для проверки, а не как разрешение на платёж.

```mermaid
flowchart LR
    subgraph mic["voice-listener (отдельный процесс, без ключей)"]
        WAKE["«Уро» — Vosk"]
        REC["Запись команды<br/>3 с / 2 с тишины / 15 с"]
        VOSK["Vosk: второе прочтение"]
    end

    subgraph app["uropay (основной процесс)"]
        APPLE["Apple Speech на устройстве<br/>(хелпер uropay-speech)"]
        READ["voice::reading<br/>текст команды"]
        ASK["voice::ask<br/>запрос к Gemini"]
        INTENT["uropay-intent<br/>строгий разбор JSON"]
        RESOLVE["Получатель: адрес,<br/>контакт или ENS"]
        PLAN["Планировщик<br/>перевод / Uniswap"]
        POLICY["uropay-policy<br/>лимиты, резервы, журнал"]
        CARD["Карточка и<br/>подтверждение"]
        SIGNER["uropay-signer<br/>ключ из Keychain + Touch ID"]
    end

    GEMINI[("Gemini API")]
    RPC[("Sepolia RPC")]

    WAKE --> REC --> VOSK
    REC -- "WAV по stdout (URP1)" --> APPLE
    VOSK -- "текст" --> READ
    APPLE --> READ --> ASK
    ASK -- "текст + запись + имена контактов" --> GEMINI
    GEMINI -- "JSON" --> INTENT --> RESOLVE --> PLAN --> POLICY --> CARD --> SIGNER
    PLAN <--> RPC
    SIGNER -- "подписанная транзакция" --> RPC
```

- **Микрофон — отдельный процесс** `voice-listener`. У него нет ключа, Keychain, RPC и
  signer. Даже если его скомпрометировать, он может выдать только звук, а подписать ничего
  не может.
- **Gemini видит** текст команды, запись команды и имена контактов. Он **не видит** ключи,
  адреса, балансы и RPC-URL. Calldata модель не строит, транзакции не подписывает.
- **Ключ виден только `uropay-signer`.** Он читается из Keychain через Touch ID, только
  чтобы подписать конкретный план, и стирается из памяти (`zeroize`).

### Путь одной команды

```mermaid
sequenceDiagram
    actor U as Пользователь
    participant L as voice-listener
    participant A as uropay
    participant G as Gemini
    participant C as Sepolia
    participant K as Keychain

    U->>L: «Уро» … «переведи Виталику 10 долларов»
    L->>A: запись WAV + текст Vosk
    A->>A: Apple Speech → текст, сверка с Vosk
    A->>G: текст, второе прочтение, запись, имена контактов
    G-->>A: {"action":"transfer","recipient":"Vitalik","token":"USDC","amount":"10"}
    A->>A: строгий разбор, проверка токена суммы
    A->>C: баланс, nonce, комиссии (ENS — при необходимости)
    A->>A: план и лимиты, резерв
    A->>U: карточка
    U->>A: «Подтвердить»
    A->>A: повторная проверка под lock
    A->>K: ключ (Touch ID)
    A->>C: eth_sendRawTransaction
    C-->>A: receipt status = 1
    A->>U: «Готово», хеш и ссылка на Etherscan
```

### Крейты

```mermaid
flowchart TD
    APP["apps/uropay"] --> SIGNER["uropay-signer"]
    APP --> INTENT["uropay-intent"]
    APP --> VOICE["uropay-voice"]
    APP --> UNI["uropay-uniswap"]
    APP --> POL["uropay-policy"]
    APP --> PORT["uropay-portfolio"]
    APP --> CHAIN["uropay-chain"]
    LIS["apps/voice-listener"] --> VOICE
    UNI --> CHAIN
    POL --> CHAIN
    PORT --> CHAIN
    CHAIN --> CORE["uropay-core"]
    SIGNER --> CORE
    INTENT --> CORE
    UNI --> CORE
    POL --> CORE
    PORT --> CORE
    LIS --> CORE
```

| Крейт | Ответственность |
|---|---|
| `uropay-core` | Типы и деньги в целых числах (центы, base units), сеть Sepolia, конфиг, ошибки с кодами выхода, скраббинг внешнего текста, безопасная запись файлов (`0600`, атомарно). Без сети, ключей и UI |
| `uropay-signer` | Единственное место с приватным ключом: импорт (hex или BIP-39), Keychain с `USER_PRESENCE`, подпись EIP-1559 |
| `uropay-chain` | JSON-RPC Sepolia с проверкой chain ID, балансы, nonce, комиссии, ERC-20, ENS, receipt |
| `uropay-uniswap` | Маршрут, котировка QuoterV2, план свапа SwapRouter02, approve, симуляция |
| `uropay-policy` | Лимиты в долларах и резервы (`limits.json`, `swap_limits.json`), журнал операций (`operations.json`) |
| `uropay-intent` | Запрос к Gemini, строгий разбор ответа, адресная книга, нормализация чисел и слов («изер» → эфир) |
| `uropay-voice` | Запись одной команды (VAD на целых числах), кадры IPC `URP1`, WAV, словарь для Vosk, слово «Уро» |
| `uropay-portfolio` | Кеш портфеля ETH/USDC с возрастом и фоновым обновлением |
| `apps/uropay` | CLI, поток операции (`flow`), голосовой путь (`voice/`), меню-бар, плашка и окно настроек (`menubar/`) |
| `apps/voice-listener` | Микрофон (CPAL), Vosk, слово «Уро»; отдельный процесс без доступа к ключу |
| `apps/uropay-speech` | Swift-хелпер: Apple Speech на устройстве, WAV через stdin, JSON с вариантами |

Направление зависимостей — от входа к ядру. `uropay-intent` не зависит от `signer`,
`chain`, `uniswap` и `policy`, `uropay-voice` — от `signer`. Это проверяется тестами по
манифестам.

### Голосовой модуль приложения (`apps/uropay/src/voice/`)

| Файл | Что делает |
|---|---|
| `mod.rs` | Запускает listener, отправляет `start`/`cancel`, собирает кадры, команды `voice` и `intent` |
| `reading.rs` | Текст команды на Mac: Apple Speech стартует сразу после записи, вариант, подтверждённый Vosk, восстановление имён и «эфира», потерянного Apple |
| `ask.rs` | Один запрос к Gemini с текстом, вторым прочтением и записью; запасной запрос только с текстом; выбор модели |
| `checks.rs` | Локальные проверки ответа: сумма, привязанная к другому токену; покупка без оплаты |

## Интеграция с Uniswap

Обмены идут через Uniswap v3 в Sepolia. Контракты вызываются напрямую, без SDK: используется собственная реализация ABI-кодирования на Rust.

| Контракт (Sepolia) | Адрес | Где в коде |
|---|---|---|
| SwapRouter02 | [`0x3bFA…e48E`](https://sepolia.etherscan.io/address/0x3bFA4769FB09eefC5a80d6E87c3B9C650f7Ae48E) | [contracts.rs:31](crates/uropay-chain/src/contracts.rs#L31) |
| QuoterV2 | [`0xEd1f…2FB3`](https://sepolia.etherscan.io/address/0xEd1f6473345F45b75F8179591dd5bA1888CF2FB3) | [contracts.rs:36](crates/uropay-chain/src/contracts.rs#L36) |
| UniswapV3Factory | [`0x0227…aC1c`](https://sepolia.etherscan.io/address/0x0227628f3F023bb0B980b67D528571c95c6DaC1c) | [contracts.rs:45](crates/uropay-chain/src/contracts.rs#L45) |
| WETH9 | [`0xfFf9…6B14`](https://sepolia.etherscan.io/address/0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14) | [contracts.rs:26](crates/uropay-chain/src/contracts.rs#L26) |

| Шаг | Код |
|---|---|
| Поиск пула по уровню комиссии (`getPool`) | [quote.rs:207](crates/uropay-uniswap/src/quote.rs#L207) |
| Котировка (`quoteExactInputSingle`) | [quote.rs:150](crates/uropay-uniswap/src/quote.rs#L150) |
| Лучший из 4 уровней комиссии (100 / 500 / 3000 / 10000), параллельно | [route.rs:72](crates/uropay-uniswap/src/route.rs#L72) |
| `amountOutMinimum` по проскальзыванию, с округлением вниз | [quote.rs:243](crates/uropay-uniswap/src/quote.rs#L243) |
| Calldata: `exactInputSingle`, `multicall(deadline)`, `unwrapWETH9`, `approve` | [abi.rs:79-156](crates/uropay-uniswap/src/abi.rs#L79-L156) |
| План обмена: exact input, срок 5 минут, `ADDRESS_THIS` при выводе в ETH | [plan.rs:122-216](crates/uropay-uniswap/src/plan.rs#L122-L216) |
| Симуляция (`eth_call`, `eth_estimateGas`), approve только при нехватке разрешения | [simulate.rs:48](crates/uropay-uniswap/src/simulate.rs#L48) |
| Весь обмен: котировка → план → лимиты → карточка → Touch ID → approve → swap → receipt | [flow.rs:614](apps/uropay/src/flow.rs#L614) |
| Повторная котировка перед подписью: стоп, если пул теперь платит меньше минимума | [flow.rs:897](apps/uropay/src/flow.rs#L897) |

Транзакции обменов — в разделе [Реальные транзакции](#реальные-транзакции-sepolia).
Отзыв для Uniswap — [FEEDBACK.md](FEEDBACK.md), на английском.

## Безопасность

Пять правил важнее скорости:

1. **Только Sepolia.** Chain ID проверяется при каждом подключении. Другая сеть — отказ,
   а не «исправление».
2. **Ключи только в macOS Keychain.** Ни в конфиге, ни в логах, ни в аргументах CLI, ни в
   промптах, ни в `Debug`-выводе.
3. **Нет плана — нет подписи.** Touch ID обязателен на каждый перевод и обмен. Отмена Touch ID
   не подписывает и не тратит лимит.
4. **Деньги только целыми числами**: доллары в центах, токены в base units. `f32`/`f64` нет.
5. **Успех — только receipt со `status = 1`.** Если ответа нет, это `Pending`. Известный хеш
   проверяется первым, повторный платёж не создаётся.

Что проверяется перед подписью:
- allowlist контрактов: USDC, WETH9, SwapRouter02, QuoterV2;
- баланс токена и ETH на газ, nonce, потолок комиссии;
- лимит за платёж и суточный лимит (с резервами);
- срок жизни плана (5 минут) и защита от повтора его ID;
- ENS-имя перепроверяется под lock: если адрес сменился, нужно новое подтверждение.

Подробнее — [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) и
[ADR](docs/decisions/README.md).

## Установка и запуск

**Требования:**
- macOS;
- Rust stable с `rustfmt` и `clippy` (подтянется по [`rust-toolchain.toml`](rust-toolchain.toml));
- Xcode Command Line Tools;
- для работы с ключами — development provisioning profile Apple для `com.uropay.app`
  ([ADR 0016](docs/decisions/)).

```bash
./scripts/run.sh              # сборка, подпись, загрузка Vosk при первом запуске, значок в строке меню
NO_BUILD=1 ./scripts/run.sh   # перезапуск без пересборки
NO_WAKE=1 ./scripts/run.sh    # без Vosk и слова «Уро»
```

Первый запуск:
1. Значок «U» в строке меню → **«Настройки и ключи…»**.
2. **Ключи:** вставить приватный ключ тестового кошелька или сид-фразу; затем ключ Gemini API.
3. **Основные:** проверить сеть и RPC. Без своего адреса используется публичный узел
   PublicNode.
4. Сказать **«Уро»** и команду.

Почему нужен подписанный бандл: macOS пускает к элементам Keychain с Touch ID только
подписанное приложение. Бинарник из `cargo build` подписан ad-hoc и получает ошибку `-34018`.
CLI с тем же доступом к Keychain — `target/UroPay.app/Contents/MacOS/uropay <команда>`.

Проверки перед каждой контрольной точкой:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
VOSK_LIB_DIR=$PWD/target/vosk/lib cargo clippy -p voice-listener --features wake --all-targets -- -D warnings
cargo test --workspace
```

## Команды CLI

```bash
uropay check                         # подключиться к RPC и проверить chain ID
uropay balance                       # балансы ETH/USDC и nonce
uropay portfolio [--refresh]         # кеш портфеля; обновление в фоне
uropay quote --amount 1              # котировка 1 ETH → USDC (QuoterV2)

uropay send --to 0x… --amount 10     # перевод USDC: карточка → yes → Touch ID
uropay send --ens vitalik.eth --amount 10
uropay swap --amount 0.01            # ETH → USDC: карточка → yes → Touch ID

uropay app                           # голос → карточка → yes → Touch ID → receipt
uropay app --response docs/demo/transfer-usdc.json   # то же без микрофона и Gemini
uropay voice                         # одна голосовая команда → проверенный план, без подписи
uropay voice --record-only           # проверить запись без Gemini
uropay voice --list-devices          # микрофоны
uropay intent --audio cmd.wav        # понимание записи: Mac + Gemini, без плана
uropay intent --audio cmd.wav --local-only   # только распознавание на Mac
uropay intent --text "переведи виталику 10 долларов"
uropay intent --response answer.json # офлайн-проверка строгого разбора

uropay contacts --add Виталик --address vitalik.eth
uropay contacts --list | --import-macos
uropay tokens --list | --add 0x<contract>
uropay wallet --import-mnemonic      # фраза из stdin, эхо выключено
uropay settings                      # показать и изменить настройки
uropay menubar [--window]            # значок в строке меню / окно настроек
```

Коды выхода: `1` — система (конфиг, файлы, платформа); `2` — финансы (суммы, лимиты,
проскальзывание); `3` — безопасность (чужая сеть, адрес, ключ, план); `4` — сеть (RPC,
Gemini). Сообщения не повторяют ввод и не содержат ключей. Внешний текст скраббится: URL,
длинный hex и `key=` вырезаются.

## Настройки

**Окно настроек** разбито на вкладки:

| Вкладка | Что там |
|---|---|
| Основные | Состояние (сеть, кошелёк, ключ Gemini, RPC), язык интерфейса, RPC Sepolia (обозреватели вроде etherscan не принимаются) |
| Ключи | Импорт или замена кошелька (ключ записывается, но не читается обратно), ключ Gemini |
| Голос | Язык команд (Авто / RU / EN), микрофон, проверка микрофона, «Распознать команду», звук, модель Gemini |
| Контакты | Адресная книга: `0x`-адрес или ENS, импорт из «Контактов» macOS |
| Лимиты | Переводы и обмены: за операцию и в сутки, проскальзывание |

Переключатели сохраняются сразу, поля ввода — своей кнопкой.

**Файл** `~/Library/Application Support/UroPay/config.json` (каталог `0700`, файл `0600`,
секретов нет):

| Поле | По умолчанию | Ограничения |
|---|---|---|
| `chain_id` | `11155111` | другое значение — отказ |
| `locale` | `en` | `en` / `ru` |
| `speech_language` | `auto` | `auto` / `ru` / `en` |
| `slippage_bps` | `100` (1 %) | `1..=500` |
| `limits` | $15 за платёж / $50 в сутки | за платёж ≤ в сутки |
| `swap_limits` | $50 за обмен / $200 в сутки | за обмен ≤ в сутки |
| `rpc_url` | нет → PublicNode | только `https://` или loopback, без учётных данных |
| `gemini_model` | `gemini-3.1-flash-lite` | запасная при 429/5xx/404 — `gemini-3.5-flash-lite` |

Ключи в Keychain:
- кошелёк — `com.uropay.wallet`, с Touch ID;
- Gemini API — `com.uropay.gemini`, без Touch ID.

## Реальные транзакции (Sepolia)

Отправлены этим приложением с карточкой и Touch ID. Каждая сверена в Sepolia:
`eth_getTransactionReceipt` вернул `status = 1`.

| Операция | Блок | Транзакция |
|---|---|---|
| Перевод | 12268464 | [0x6e8d…5921](https://sepolia.etherscan.io/tx/0x6e8d4275a8a7aa762703727d90232a6ff2950e87db0a6a9ee312d06493c65921) |
| Перевод | 12272404 | [0xfc0e…d4cf](https://sepolia.etherscan.io/tx/0xfc0eb3d8ee730f13242feff936974a88bc261e9ad99ee91e089506616042d4cf) |
| Обмен | 12273157 | [0x4e0d…1cd2](https://sepolia.etherscan.io/tx/0x4e0d411cfbcfaa62768672ceb79982fa2556dfb12d7c1eb8e38e5c4210481cd2) |
| Обмен | 12273196 | [0x335b…1d29](https://sepolia.etherscan.io/tx/0x335b35c3b08ee79b18966675303c89ba2204058e6bd9343da7f2bfc6d5561d29) |
| Перевод | 12273197 | [0xf318…55c4](https://sepolia.etherscan.io/tx/0xf3181163884634c498184a5dc6b91c6e699590c5e9d25427f870023b175c55c4) |
| Обмен | 12273405 | [0x3448…e48e](https://sepolia.etherscan.io/tx/0x344883c4415c33f7ad501082f8482a38ceca6bbed34110db2f80a737e336f48e) |
| Обмен | 12273406 | [0xb1e8…f99a](https://sepolia.etherscan.io/tx/0xb1e877825c267af236f47f82dcd49231092ed0dbbe404440893fb5791772f99a) |
| Обмен | 12273491 | [0x8989…9717](https://sepolia.etherscan.io/tx/0x8989f81bbb851e5f60e17836b3705c1e94dc80d24c48294af171334529899717) |
| Обмен | 12273492 | [0x5355…1ee9](https://sepolia.etherscan.io/tx/0x5355ed3fd0601c47a9d8f207a6a349a493a7071cb5049d7fff85661b5e161ee9) |

Транзакции обмена включают и approve USDC, где он был нужен. В журнале операций есть ещё
неудачная попытка: один обмен со статусом `reverted`. Без подтверждения такие попытки сюда
не включены.

## Тесты и замеры

- `cargo test --workspace`: **434 теста**, все проходят, ещё 8 помечены `#[ignore]`. Тесты
  работают без сети, без Keychain и без микрофона, не тратят средства и не показывают
  системных промптов. Живые проверки (Keychain с Touch ID, Sepolia) запускаются явно:
  `-- --ignored`.
- **Распознавание без Gemini** — фразы озвучиваются голосами macOS, проверяются сумма и
  получатель:

  ```bash
  ./scripts/eval_local.sh scripts/eval/money_ru.tsv
  VOICE=Daniel ./scripts/eval_local.sh scripts/eval/money_en.tsv
  ```

- **Весь путь с Gemini** — без плана и подписи:

  ```bash
  VOICE=Samantha PHRASES=scripts/eval/money_en.tsv ./scripts/eval_intent.sh
  ```

  Последний полный прогон с одним запросом с записью: английский — 40/42 (Samantha) и
  40/42 (Daniel), русский — 47/47 (Milena). Ошибки — отказы, неверных сумм и направлений
  обмена нет ([ADR 0037](docs/decisions/0037-gemini-decides-with-recording.md)).

## Ограничения

- Только Sepolia и тестовые средства.
- Токены для операций — только ETH и USDC. Обмен — один маршрут Uniswap v3 с exact input.
  Добавленные пользователем токены только отображаются.
- Голосовые команды тратят квоту Gemini: без ключа или после исчерпания квоты команда не
  понимается. Набранный текст и `--response` работают и без микрофона.
- Проверено синтезированной речью (`say`). Качество живого микрофона зависит от
  микрофона и окружения.
- Партнёрские интеграции (ENSIP-25/26, ERC-8004, governed smart account) рассмотрены, но
  не подключены ([ADR 0012](docs/decisions/0012-partner-integrations.md)).

## Документация

| Файл | О чём |
|---|---|
| [AGENTS.md](AGENTS.md) | Правила, стек, границы, запреты — источник истины |
| [ROADMAP.md](ROADMAP.md) | Этапы P0/P1/P2 и критерии готовности |
| [docs/decisions/](docs/decisions/README.md) | ADR: почему решение такое, с замерами и отвергнутыми вариантами |
| [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) | Модель угроз и границы MVP |
| [docs/DEMO.md](docs/DEMO.md) | Сценарий демо и негативные проверки |
| [docs/prompts/](docs/prompts/README.md) | Задания разработчика, из которых выросли изменения |
| [AI_USAGE.ru.md](AI_USAGE.ru.md) | Какие части написаны с Claude Code и как это проверялось |
| [FEEDBACK.md](FEEDBACK.md) | Отзыв разработчика для Uniswap (на английском) |

## Что сделано на хакатоне, что стороннее

**Сделано на хакатоне** (коммиты с 2026-12-03 по 2026-12-05, см.
[историю](https://github.com/loser-smurf/UroPay/commits/main)). Весь код, тесты, скрипты и
документация проекта:
- Rust-workspace в `crates/` и `apps/`, включая собственную реализацию ABI-кодирования для Uniswap v3,
  подпись EIP-1559 с собственной реализацией RLP, политику и лимиты, голосовой путь и IPC-протокол `URP1`;
- Swift-хелпер `apps/uropay-speech`;
- приложение в строке меню, плашка и окно настроек;
- скрипты в `scripts/` и всё в `docs/`.

**Стороннее** — используется как есть, без изменений:

| Что | Для чего |
|---|---|
| [alloy-primitives](https://crates.io/crates/alloy-primitives), [alloy-signer-local](https://crates.io/crates/alloy-signer-local) | типы Ethereum и keccak; вывод ключа BIP-39/BIP-32 из сид-фразы |
| [k256](https://crates.io/crates/k256), [zeroize](https://crates.io/crates/zeroize) | подписи secp256k1; стирание ключей из памяти |
| [security-framework](https://crates.io/crates/security-framework) | Keychain macOS с Touch ID (`USER_PRESENCE`) |
| [reqwest](https://crates.io/crates/reqwest), [tokio](https://crates.io/crates/tokio) | HTTP для JSON-RPC и Gemini API; асинхронный рантайм |
| [cpal](https://crates.io/crates/cpal), [vosk](https://crates.io/crates/vosk) + [модели Vosk](https://alphacephei.com/vosk/models) | запись с микрофона; офлайн-распознавание и слово «Уро» |
| Apple Speech framework | распознавание речи на устройстве в Swift-хелпере |
| [eframe/egui](https://crates.io/crates/eframe), [winit](https://crates.io/crates/winit), [tray-icon](https://crates.io/crates/tray-icon), [objc2](https://crates.io/crates/objc2), [objc2-app-kit](https://crates.io/crates/objc2-app-kit) | окно настроек и плашка; значок в строке меню; безопасные вызовы AppKit |
| [serde](https://crates.io/crates/serde), [serde_json](https://crates.io/crates/serde_json), [clap](https://crates.io/crates/clap), [thiserror](https://crates.io/crates/thiserror), [tracing](https://crates.io/crates/tracing), [fs2](https://crates.io/crates/fs2), [ctrlc](https://crates.io/crates/ctrlc), [tempfile](https://crates.io/crates/tempfile) | конфиг и JSON, CLI, ошибки, логи, блокировки файлов, Ctrl-C, файлы в тестах |
| Контракты Uniswap v3 в Sepolia (SwapRouter02, QuoterV2, Factory), USDC, WETH9, реестр ENS | вызываются в сети; развёрнуты не мной |
| Google Gemini API, PublicNode Sepolia RPC | внешние сервисы во время работы |

Точные версии — в [Cargo.lock](Cargo.lock).

## Использование ИИ

### Инструменты и объём использования

Я использовал [Claude Code](https://claude.com/claude-code) как локально запускаемый ИИ-агент для разработки. Модель Claude Opus 5.5 (`claude-opus-5-5`) зафиксирована для каждого этапа начиная с 4 декабря 2026 года. Модель, использованная на первых этапах 3 декабря, не зафиксирована; сессия агента описана в [AI_USAGE.ru.md, §1](AI_USAGE.ru.md).

Claude Code сгенерировал большую часть кода на Rust и Swift, тестов, скриптов и технической документации, включая ADR и README, во всех крейтах. Использование ИИ было существенным и раскрывается здесь открыто.

### Процесс разработки под моим руководством

Я определил требования и ограничения безопасности в [AGENTS.md](AGENTS.md), разбил реализацию на этапы в [ROADMAP.md](ROADMAP.md) и подготовил задания в [docs/prompts/](docs/prompts/README.md). Claude Code реализовывал изменения по этим заданиям. На каждой контрольной точке я проверял и утверждал результат перед переходом к следующему этапу.

Архитектурные решения и отвергнутые альтернативы зафиксированы в [docs/decisions/](docs/decisions/README.md). Среди них — один запрос к Gemini с записью команды, ограничение работы сетью Sepolia и отказ от партнёрских протоколов без развёртывания в этой сети.

Я лично выполнил подпись приложения Apple, импорт кошелька, живые голосовые проверки и авторизацию реальных транзакций в Sepolia через Touch ID. В [AI_USAGE.ru.md](AI_USAGE.ru.md) по этапам записаны даты, изменённые файлы и выполненные проверки.

### ИИ во время работы приложения и авторизация

Google Gemini — компонент продукта, а не инструмент написания кода. Он интерпретирует команды и возвращает структурированные намерения. Планирование транзакций, проверка политик и подпись выполняются отдельными компонентами приложения.

Приватные ключи, сид-фразы и ключ Gemini API не предоставлялись ИИ-агенту разработки. Учётные данные хранятся в macOS Keychain. Агент разработки не был уполномочен самостоятельно подписывать или отправлять транзакции.

## Лицензия

MIT.
