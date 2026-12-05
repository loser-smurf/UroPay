# Демо: одна голосовая команда → одна транзакция Sepolia

Критерий: голос → Gemini → Rust → проверки → карточка → Touch ID → реальная транзакция →
receipt и хеш. Работают перевод и свап; негативный сценарий показывает отказ.

## Что должно быть готово

| Что | Как | Где живёт |
|---|---|---|
| RPC Sepolia | `cargo run -q -- settings --rpc-url https://ethereum-sepolia-rpc.publicnode.com` | `config.json`, `0600` |
| Кошелёк | импорт через `uropay_signer::wallet::import` (без Touch ID; Touch ID — при подписи) | ключ — только Keychain |
| Gemini-ключ | item `com.uropay.gemini` / `api-key` в Keychain | не в argv/env/файлах/логах |
| Контакт | `cargo run -q -- contacts --add Мария --address 0x…` | `contacts.json`, `0600` |
| Средства | тестовые ETH + USDC на Sepolia | — |

Проверка без записи: `cargo run -q -- check`, `balance`, `plan --to 0x… --amount 10`,
`quote --amount 0.01`, `voice --list-devices`, `voice --record-only`.

## Живой прогон (8.1, 8.2)

```bash
cargo run -q -- app          # «Слушаю…» → скажите одну команду
```

- **8.1 перевод:** «переведи десять USDC Марии». В карточке: сеть, токен, сумма, получатель
  (контакт → адрес), комиссии, nonce, план ID, срок. Введите `yes`, подтвердите Touch ID.
  Ожидаемый результат: `Confirmed in block …`, хеш, `https://sepolia.etherscan.io/tx/<hash>`.
- **8.2 свап:** «обменяй 0.01 ETH на USDC». Карточка: котировка QuoterV2, минимум с
  проскальзыванием 1%, approve USDC (если вход USDC), две транзакции approve → swap при
  необходимости. Результат — два хеша или один, затем `Confirmed`.
- Хеши и номера блоков вписать в `docs/DEVELOPMENT_LOG.md`, отметить 8.1, 8.2, 8.9 в
  `ROADMAP.md`.

## Скриптованное демо без микрофона и Gemini (8.9)

`app --response` проходит тот же строгий разбор и ту же карточку, но без записи и без
сети к модели. Полезно, когда микрофон занят или ключа Gemini нет:

```bash
cargo run -q -- app --response docs/demo/transfer-usdc.json
cargo run -q -- app --response docs/demo/swap-eth-usdc.json
cargo run -q -- voice                       # план без отправки
cargo run -q -- voice --record-only         # только запись, без Gemini
```

## Негативные сценарии (8.3–8.5)

```bash
# 8.3 лимит: отказ до карточки и до Touch ID, exit 2
cargo run -q -- send --to 0x… --amount 100

# 8.4 отмена: `no` вместо `yes` — ни подписи, ни журнала, ни резерва, exit 3
cargo run -q -- send --to 0x… --amount 10   # и введите no

# 8.5 неизвестный статус: RPC не отвечает — exit 4, ничего не подписано
cargo run -q -- settings --rpc-url https://127.0.0.1:1
cargo run -q -- send --to 0x… --amount 10
cargo run -q -- settings --rpc-url https://ethereum-sepolia-rpc.publicnode.com
```

Повторный план с тем же ID отклоняется (`PlanReplayed`); `Pending` не считается успехом и
не повторяется автоматически — проверяется по известному хешу.

## Измерения (8.8)

Прогон на Apple Silicon, debug-сборка, `scripts/measure_voice.sh`:

| Метрика | Значение |
|---|---|
| старт `voice-listener --list-devices` | 0.39 s |
| путь «одна команда, тишина» | 3.72 s (бюджет 3 s + запуск) |
| пик RSS listener | 15 664 KiB |
| пик CPU listener | 4.3 % |
| задержка распознавания Gemini | не измерена: нужен ключ |
| задержка выполнения в Sepolia | не измерена: нужен кошелёк и Touch ID |

## Известные ограничения

- Только Sepolia; mainnet невыразим в типе `ChainId`.
- Лимиты: $15 за платёж, $50 в сутки по умолчанию; сутки UTC.
- ENS: только ASCII-имена, `registry.resolver` + `resolver.addr`, без wildcard/CCIP.
- Vosk wake word и системные macOS Contacts — P1, не подключены.
- Графическое окно, menu bar, `⌃⌥U`, installer — P1; MVP-экран — терминал.
- `Pending` — честный неизвестный статус: проверять по хешу, не повторять.
