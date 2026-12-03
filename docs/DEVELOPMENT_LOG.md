# DEVELOPMENT_LOG.md

Фактическая история разработки UroPay: что сделано, какие проверки прогнаны и с каким
результатом, что нашлось по ходу.

Правила ведения:

- запись делается **по факту**, а не заранее;
- приводятся реальные числа и реальный вывод, не «примерно так»;
- ошибки и найденные дефекты фиксируются, а не затираются;
- если пункт не проверялся, так и написано;
- хеши транзакций Sepolia появятся здесь, когда появятся транзакции (этап 4.11).

Авторство коммитов: `loser-smurf <loser-smurf@users.noreply.github.com>`, задано локально
в этом репозитории. Приватный email в историю не попадает; сменить автора до отправки —
`git commit --amend --reset-author` после `git config user.name/user.email`.

---

## 2026-12-03 — Этап 1.1. Инициализация проекта

**Сделано**

- Cargo workspace: `crates/uropay-core` (lib) + `apps/uropay` (bin).
- Зависимости: `thiserror`, `clap`, `tracing`, `tracing-subscriber`. Тяжёлые
  (Alloy, CPAL, Vosk, Gemini) намеренно не подключены.
- `.gitignore`: `target`, `.env`, ключи, аудио, расшифровки, локальное состояние.
- `rust-toolchain.toml` (stable + rustfmt + clippy), `rustfmt.toml`, lints в
  `[workspace.lints.*]` (`unsafe_code = forbid`, `unwrap_used = deny`, `panic = deny`, …).
- Бинарь печатает версию, сеть и честное «bootstrap build».

**Решения**

- Человек: 3 дня, приоритет вертикального среза, только Rust.
- ИИ: workspace из двух крейтов вместо одного; линты в манифесте, а не в CI-скрипте.

**Проверки**

| Команда | Результат |
|---|---|
| `cargo fmt --all -- --check` | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok, 0 предупреждений |
| `cargo test --workspace` | 2 passed |
| `cargo run -- --version` | `uropay 0.1.0` |

**Найдено**

- Опечатка в константе сети: `111_551_111` вместо `11_155_111` (на цифру больше).
  Поймал тест `sepolia_chain_id_is_pinned`. Константа исправлена.
- `zeroize` была добавлена «на будущее» и висела неиспользуемой — удалена, вернётся
  на этапе 2.7 вместе с кодом, который её использует.

**Коммит:** `0bf3294` — feat(core): общие типы, конфигурация и система ошибок (этап 1).

---

## 2026-12-03 — Этап 1.2. Общие типы данных

**Сделано**

- `address.rs`: `parse()` с проверкой EIP-55 (смешанный регистр с битым checksum
  отклоняется), `Recipient` — нулевой адрес невозможен.
- `chain.rs`: `ChainId`, единственное значение — Sepolia; см. ADR 0002.
- `token.rs`: закрытый enum `Token` — ETH (18), USDC (6).
- `money.rs`: `UsdCents` (центы) и `TokenAmount` (base units), парсинг по цифрам,
  checked-арифметика, `TokenMismatch` при сложении разных токенов; см. ADR 0003.
- `op.rs`: `OperationId` (128 бит, hex), `TransferAction`, `SwapAction`,
  `MAX_SLIPPAGE_BPS = 500`.

**Проверки**

| Команда | Результат |
|---|---|
| `cargo fmt --all -- --check` | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| `cargo test --workspace` | 45 passed |

**Найдено**

- `Error` не был `PartialEq`, тесты не компилировались. На этапе 1.2 добавлен derive.
- `clippy::expect_used = deny` конфликтует с `expect` в тестах. Решено точечным
  `#![allow(clippy::expect_used, …)]` внутри `mod tests`, боевой код правило сохраняет.

**Коммит:** `0bf3294` — feat(core): общие типы, конфигурация и система ошибок (этап 1).

---

## 2026-12-03 — Этап 1.3. Конфигурация

**Сделано**

- `config::Config`: сеть, язык (`Locale::En`/`Ru`), проскальзывание, лимиты, `Option<String>` RPC.
- Загрузка/сохранение: `load`, `load_or_default` (отсутствие файла — дефолты, файл не
  создаётся), `save` (валидация до записи).
- Wire-формат с `version` и `deny_unknown_fields`; неизвестная версия и другая сеть — отказ.
- Атомарная запись и права `0700`/`0600`; слишком широкий режим сужается при загрузке,
  при неудаче загрузка падает. См. ADR 0004.

**Проверки**

| Команда | Результат |
|---|---|
| `cargo fmt --all -- --check` | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| `cargo test --workspace` | 61 passed |
| `cargo run` без конфига | загружены дефолты, exit 0 |
| `cargo run` с `{"chain_id":1}` | `kind="security"`, текст про 11155111, exit 3 |

Файл, созданный для ручной проверки в `~/Library/Application Support/UroPay/`, после
проверки удалён.

**Найдено**

- Проскальзывание `0` bps проходило проверку «≤ максимум», хотя такой свап гарантированно
  ревертится. Добавлен `Error::SlippageZero`.
- Чтобы сохранить `#[source]` у I/O и JSON-ошибок, `Error` пришлось лишить `PartialEq`;
  около 10 assert'ов переписаны на `.expect()`/`matches!`. Сделано намеренно, до появления
  RPC-ошибок.
- **Незакрытый пробел:** валидация RPC-URL отбивает `user:key@host`, но пропускает ключ в
  пути (`https://…/v2/<KEY>`). Такой URL должен уходить в Keychain (этап 2.4).

**Коммит:** `0bf3294` — feat(core): общие типы, конфигурация и система ошибок (этап 1).

---

## 2026-12-03 — Этап 1.4. Обработка ошибок

**Сделано**

- `ErrorKind::{Security, Financial, Network, System}` + `Error::kind()` (исчерпывающий
  `match`, новый вариант без категории не компилируется), `is_retryable()`, `exit_code()`.
- Новые сетевые варианты: `RpcUnavailable` (retryable) и `RpcRejected { code, detail }`.
- `redact::scrub` + `ExternalText`: URL, hex-прогоны ≥32 символов, `key=`/`apikey=`/
  `token=`/`secret=`, управляющие символы, обрезка до 200 символов. См. ADR 0005.
- `apps/uropay/src/logging.rs`: `RUST_LOG` с безопасным фильтром по умолчанию, вывод в
  stderr, письменные правила «что можно / что нельзя писать в лог».
- `main` загружает конфиг, логирует поля поимённо (не `{:?}` на всей структуре) и
  печатает ошибку с категорией и стабильным кодом выхода.

**Проверки**

| Команда | Результат |
|---|---|
| `cargo fmt --all -- --check` | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| `cargo test --workspace` | 74 passed |
| `cargo run` без конфига | `configuration loaded chain=Ethereum Sepolia (11155111) …`, exit 0 |
| `cargo run` с `{"version":1,"chain_id":1}` | `kind="security"`, exit 3 |

**Найдено**

- Тест `caps_the_length` падал: в качестве «длинного текста» был взят `"a".repeat(1000)`,
  а `a` — hex-цифра, поэтому строка схлопывалась в `<redacted>` (10 символов). Функция
  права, тест был неверный: филлер заменён на `z`, добавлен отдельный тест
  `a_long_hex_run_collapses_to_one_marker`.

**Коммит:** `0bf3294` — feat(core): общие типы, конфигурация и система ошибок (этап 1).

---

## 2026-12-03 — Этап 1.5. Документация

**Сделано**

- `CLAUDE.md` — тонкая точка входа, источник истины остаётся `AGENTS.md`.
- `AGENTS.md` дополнен ссылками на `docs/decisions/` и порядок чтения.
- `ROADMAP.md` — этапы 1.1–1.5 отмечены по факту, нумерация приведена к задачам разработчика.
- `AI_USAGE.md` — три роли ИИ и честная пометка о том, что модель фиксирует разработчик.
- `docs/prompts/` — правила ведения + `001-roadmap.md` (происхождение роадмапа) и
  `002-stage-1.md` (дословные задания этапа 1).
- `docs/decisions/` — шаблон, индекс и ADR 0001–0005 по фактически принятым решениям.
- `docs/DEVELOPMENT_LOG.md` — этот файл.

**Проверки**

| Команда | Результат |
|---|---|
| `cargo fmt --all -- --check` | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| `cargo test --workspace` | 74 passed |

**Не проверялось**

- Рендер `ROADMAP.md` (mermaid-диаграмма) — рендерера в проекте нет.
- Ссылки в документации открыты глазами, не линкчекером.

**Коммит:** `0bf3294` — feat(core): общие типы, конфигурация и система ошибок (этап 1).
