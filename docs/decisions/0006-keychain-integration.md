# 0006 — Хранилище ключей: security-framework напрямую, а не keyring

- **Статус:** дополнено ADR 0017: `USER_PRESENCE` — только ключ кошелька; ключ Gemini — `AccessibleWhenUnlockedThisDeviceOnly` без Touch ID.
- **Исходный статус:** принято; открытый вопрос о неподписанном dev-бинаре закрыт в 0016 (-34018,
  нужен подписанный `UroPay.app`)
- **Дата:** 2026-12-03
- **Этап ROADMAP:** 2.1

## Контекст

Приватный ключ кошелька должен лежать в macOS Keychain и быть недоступен без
присутствия пользователя. Требования, из которых нельзя выйти:

1. Чтение ключа требует Touch ID (или пароля устройства) — сам Keychain, а не наша
   проверка в коде.
2. Второй, отдельный запрос авторизации для карточки операции недопустим: два
   системных промпта подряд — это UX-провал и путаница «что я сейчас подтвердил».
3. Ключ не синхронизируется в iCloud и не попадает в резервные копии.
4. Ошибки Keychain (`errSec*`) должны доходить до нашего `ErrorKind::Security`
   без потери кода: отмена пользователем — это отказ, а не сбой.

Проверялось не по документации, а компилятором: `spikes/keychain-api/` — отдельный
крейт, который собирается против `security-framework 3.7` и обращается к спорным API.
Он ничего не запускает и в реальный Keychain не пишет.

## Решение

Используем **`security-framework` 3.7 напрямую** (features: `passwords`, `OSX_10_15`),
без промежуточных обёрток.

Что подтверждено компиляцией пробы:

| Нужно | API, который существует |
|---|---|
| Политика доступа к item | `SecAccessControl::create_with_protection(Some(ProtectionMode::AccessibleWhenPasscodeSetThisDeviceOnly), AccessControlOptions::USER_PRESENCE.bits())` |
| Биометрия в политике | `AccessControlOptions::{USER_PRESENCE, BIOMETRY_ANY, BIOMETRY_CURRENT_SET, DEVICE_PASSCODE, OR, AND}` |
| Запись generic password с политикой | `PasswordOptions::new_generic_password(service, account)` + `set_access_control_options(..)`, `set_label(..)`, `set_access_synchronized(Some(false))` |
| Чтение с собственным `LAContext` | `ItemSearchOptions::local_authentication_context<T: TCFType>(Option<T>)` — в промпт попадает наш `localizedReason` |

Параметры хранения:

- класс `kSecClassGenericPassword`, service `com.uropay.wallet`, account `default`;
- данные — **32 сырых байта** ключа, не hex: меньше копий и никакого строкового парсинга;
- защита `AccessibleWhenPasscodeSetThisDeviceOnly` — не уезжает в iCloud, не попадает
  в бэкапы, требует установленного пароля на машине;
- флаги `USER_PRESENCE` (биометрия **или** пароль), а не `BIOMETRY_CURRENT_SET`. Причина:
  `BIOMETRY_CURRENT_SET` инвалидирует item при добавлении нового отпечатка, а на машине
  без Touch ID демо не запустится вообще. Строгий профиль — одно значение флага, решаем
  на этапе 4.4 по факту, а не сейчас.

Контракт модуля для 2.4 (в отдельном крейте `crates/uropay-signer`, чтобы `core` не знал
о Keychain):

```rust
pub struct KeychainStore { /* service: &'static str */ }

impl KeychainStore {
    /// Отказывает, если item уже существует: перезапись ключа только явной командой.
    pub fn store_wallet_key(&self, key: &WalletKey) -> Result<()>;
    /// Один системный промпт с localizedReason из карточки операции.
    pub fn load_wallet_key(&self, auth: Option<&AuthContext>) -> Result<WalletKey>;
    pub fn wallet_key_exists(&self) -> Result<bool>;
    /// Только по явной команде пользователя, никогда автоматически.
    pub fn delete_wallet_key(&self) -> Result<()>;
}
```

Отображение ошибок (2.4): `errSecItemNotFound` → `Ok(false)` в `exists`, `errSecUserCanceled`
и `errSecAuthFailed` → `Error::AuthCancelled` (Security, exit 3), `errSecInteractionNotAllowed`
→ `Error::AuthUnavailable` (System). Ключ после чтения сразу переезжает в
`WalletKey([u8; 32])` с `ZeroizeOnDrop`, `Vec<u8>` из Keychain дропается немедленно (2.7).

Отдельные item'ы, той же фабрикой: `com.uropay.gemini` / `api-key` (5.2) и
`com.uropay.rpc` / `endpoint` — RPC-URL с ключом в пути остаётся секретом, поэтому в
`config.json` ему не место (пробел, найденный на 1.3).

> Уточнение 2026-12-05: item `com.uropay.rpc` так и не был подключён — RPC-URL хранится в
> `config.json` с правами `0600` и обратно не печатается (ADR 0013). Неиспользуемые
> `Item::RPC_ENDPOINT` и `SERVICE_RPC` удалены, чтобы код не обещал того, чего не делает.

Не-секретное состояние (адрес, derivation path) хранится в файле с правами `0600`, а не
в Keychain: после чтения ключа адрес пересчитывается и сравнивается (2.5).

## Последствия

- Проще: один системный промпт на операцию, текст промпта можно привязать к плану.
- Проще: коды `errSec*` не теряются, значит отмена Touch ID — это не «неизвестная ошибка».
- Сложнее: `objc2`-обёртка для `LAContext` (этап 4.4), пока читаем с `None` и стандартным
  текстом промпта.
- Сложнее: ключ и адрес живут в двух местах, нужна сверка на 2.5 — но это ровно то, что
  ловит подмену ключа.
- Цена: `security-framework` тянет `core-foundation`, `objc2`, `security-framework-sys`;
  сборка чуть тяжелее, зато без своего FFI (`unsafe_code = forbid` у нас в силе).
- Гарантии на этом этапе: `cargo build` в `spikes/keychain-api` (наличие API). Поведение
  Keychain и Touch ID не проверялось — это 2.4.

## Альтернативы

| Вариант | Почему нет |
|---|---|
| **`keyring` 3.6 (`apple-native`)** | Не выставляет access control: item создаётся без `SecAccessControl`, то есть **читается без Touch ID** — прямое нарушение требования 1. Плюс скрывает `errSec*` коды и не даёт передать `LAContext`. Единый API на все платформы нам не нужен: цель — только macOS. (v4 требует rustc 1.88, у нас 1.85.) |
| `keyring` + форк/патч | Форк чужого крейта на 3-дневном сроке — риск без выигрыша. |
| Свой FFI к `Security.framework` | Дублировать уже написанные и протестированные биндинги, вернуть `unsafe` в наш код, за который мы отвечаем. |
| Шифровать ключ самим (AES-GCM), ключ шифрования в Keychain | Двойная криптография ради того, что Keychain даёт из коробки: больше кода, больше тестов, больше шансов на ошибку. Возможный P2, не MVP. |
| Ключ в файле с правами `0600`, без Keychain | Прямое нарушение требований. |

## Открытые вопросы (проверить на 2.4)

- Поведение access control у **неподписанного** dev-бинаря: Keychain привязывает доступ к
  подписи. Демо-сборку нужно подписывать одинаково, иначе возможны повторные промпты или
  отказ. Не проверялось.
- Машина без Touch ID: `USER_PRESENCE` должен откатиться на пароль устройства. Не проверялось.
- Точные коды отмены для `SecItemCopyMatching` под access control (`-128` против `-25293`)
  уточнить на реальном прогоне, а не по памяти.
