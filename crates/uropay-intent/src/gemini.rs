//! The Gemini boundary: one audio clip in, one validated intent out.
//!
//! Privacy is a property of the request body and is enforced by construction (stage 5.3):
//! the body carries the audio of the single command, a fixed instruction and a response
//! schema. Nothing else. In particular it never carries an address, a balance, a contact,
//! the wallet key, the Gemini key (which travels in a header) or the RPC endpoint.
//!
//! Nothing is persisted: the audio is read by the caller, base64-encoded into one request
//! body, dropped after the response; the model's transcript is parsed into [`Intent`] and
//! dropped. There is no write, no log line with audio, transcript or key, and no API that
//! would return the raw transcript.
//!
//! The API key is caller-supplied bytes: this crate does not depend on the Keychain or on
//! the signer, and it wraps the key in [`Zeroizing`] so it does not linger.

use std::fmt;
use std::sync::OnceLock;

use reqwest::header::{HeaderName, HeaderValue, CONTENT_TYPE};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use uropay_core::redact::ExternalText;
use uropay_core::{Error, Result};

use crate::intent::Intent;

/// Largest accepted audio command, in bytes.
pub const MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;
/// Model used unless the CLI says otherwise.
pub const DEFAULT_MODEL: &str = "gemini-2.5-flash";
/// Longest accepted MIME type, so a hostile name cannot bloat the request.
const MAX_MIME_BYTES: usize = 64;
/// How long one command may take.
const TIMEOUT_SECS: u64 = 30;
/// Longest model answer accepted before the strict parser sees it.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

const PROMPT: &str = "You turn one spoken command into one JSON object. \
The speaker may use Russian or English. Transcribe only that single command. \
If the speaker says a recipient name, echo the name exactly; never invent, resolve or \
complete an address, and never output anything but JSON. \
Actions are exactly: transfer, swap, balance. For transfer output action, recipient, token, amount. \
For balance output only action. \
For swap output action, token_in, token_out, amount_in and optionally slippage_bps. \
Tokens are ETH or USDC. Amounts are decimal strings like \"10\" or \"0.05\". \
If the command is unclear, unsupported or mentions anything else, output \
{\"action\":\"unsupported\"}.";

/// Speaks to the Gemini API for one command.
pub struct Client {
    api_key: Zeroizing<String>,
    model: String,
    endpoint: String,
    http: reqwest::Client,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the key, never the endpoint with a key in its path.
        f.debug_struct("Client")
            .field("api_key", &"<redacted>")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Builds a client from key bytes read out of the Keychain.
    ///
    /// # Errors
    ///
    /// [`Error::GeminiNotConfigured`] for empty or non-UTF-8 key bytes and
    /// [`Error::IntentInvalid`] for an invalid model name.
    pub fn new(api_key: Zeroizing<Vec<u8>>, model: &str) -> Result<Self> {
        let key = std::str::from_utf8(&api_key)
            .map_err(|_| Error::GeminiNotConfigured)?
            .trim();
        if key.is_empty() {
            return Err(Error::GeminiNotConfigured);
        }
        if !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
            || model.is_empty()
            || model.len() > 64
        {
            return Err(Error::IntentInvalid {
                reason: "invalid model name",
            });
        }

        let endpoint = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        );
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
            .build()
            .map_err(|_| Error::GeminiUnavailable)?;

        Ok(Self {
            api_key: Zeroizing::new(key.to_string()),
            model: model.to_string(),
            endpoint,
            http,
        })
    }

    /// Points the client at another endpoint. Only for tests and local probes.
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }

    /// The model name, for the card; never the key.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Sends one command and validates the answer.
    ///
    /// # Errors
    ///
    /// [`Error::AudioTooLarge`] before any request, [`Error::IntentInvalid`] for an
    /// unsupported audio type, [`Error::GeminiUnavailable`] / [`Error::GeminiRejected`] /
    /// [`Error::GeminiMalformed`] from the API, and anything [`Intent::from_model_json`]
    /// returns for the answer itself.
    pub async fn understand(&self, audio: &[u8], mime_type: &str) -> Result<Intent> {
        if audio.is_empty() {
            return Err(Error::AudioTooLarge { max_bytes: 0 });
        }
        if audio.len() > MAX_AUDIO_BYTES {
            return Err(Error::AudioTooLarge {
                max_bytes: MAX_AUDIO_BYTES,
            });
        }
        if !is_supported_audio(mime_type) {
            return Err(Error::IntentInvalid {
                reason: "unsupported audio type",
            });
        }

        let body = Zeroizing::new(self.request_body(audio, mime_type)?);
        let response = self
            .http
            .post(&self.endpoint)
            .header(
                api_key_header(),
                HeaderValue::from_str(&self.api_key).map_err(|_| Error::IntentInvalid {
                    reason: "the API key is not a valid header value",
                })?,
            )
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_vec())
            .send()
            .await
            .map_err(|_| Error::GeminiUnavailable)?;

        let status = response.status();
        if !status.is_success() {
            let detail = response.text().await.unwrap_or_default();
            return Err(Error::GeminiRejected {
                code: status.as_u16(),
                detail: ExternalText::new(&detail),
            });
        }

        let bytes = response
            .bytes()
            .await
            .map_err(|_| Error::GeminiUnavailable)?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(Error::GeminiMalformed {
                detail: ExternalText::new("the answer is too long"),
            });
        }
        let text = answer_text(&bytes)?;
        Intent::from_model_json(&text)
    }

    /// The exact JSON body sent to the model. Public for the privacy test, nothing else.
    ///
    /// # Errors
    ///
    /// [`Error::IntentInvalid`] if the audio type is not accepted.
    pub fn request_body(&self, audio: &[u8], mime_type: &str) -> Result<Vec<u8>> {
        if audio.len() > MAX_AUDIO_BYTES {
            return Err(Error::AudioTooLarge {
                max_bytes: MAX_AUDIO_BYTES,
            });
        }
        if !is_supported_audio(mime_type) {
            return Err(Error::IntentInvalid {
                reason: "unsupported audio type",
            });
        }

        let body = json!({
            "contents": [{
                "role": "user",
                "parts": [
                    {"text": PROMPT},
                    {"inline_data": {"mime_type": mime_type, "data": base64_encode(audio)}}
                ]
            }],
            "generationConfig": {
                "temperature": 0,
                "responseMimeType": "application/json",
                "responseSchema": schema(),
                "maxOutputTokens": 512
            }
        });

        serde_json::to_vec(&body).map_err(|_| Error::IntentInvalid {
            reason: "cannot encode the request",
        })
    }
}

/// Reads the first text part of the first candidate.
fn answer_text(bytes: &[u8]) -> Result<String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| Error::GeminiMalformed {
        detail: ExternalText::new("the answer is not JSON"),
    })?;

    let parts = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .ok_or_else(|| Error::GeminiMalformed {
            detail: ExternalText::new("the answer has no candidate text"),
        })?;

    let mut text = String::new();
    for part in parts {
        if let Some(chunk) = part.get("text").and_then(Value::as_str) {
            text.push_str(chunk);
        }
    }
    if text.trim().is_empty() {
        return Err(Error::GeminiMalformed {
            detail: ExternalText::new("the answer has no text"),
        });
    }
    Ok(text)
}

/// The structured-output schema. Kept in one place so the prompt and the parser agree.
fn schema() -> Value {
    json!({
        "type": "OBJECT",
        "properties": {
            "action": {"type": "STRING", "enum": ["transfer", "swap", "balance", "unsupported"]},
            "recipient": {"type": "STRING"},
            "token": {"type": "STRING", "enum": ["ETH", "USDC", "eth", "usdc"]},
            "amount": {"type": "STRING"},
            "token_in": {"type": "STRING", "enum": ["ETH", "USDC", "eth", "usdc"]},
            "token_out": {"type": "STRING", "enum": ["ETH", "USDC", "eth", "usdc"]},
            "amount_in": {"type": "STRING"},
            "slippage_bps": {"type": "INTEGER"}
        },
        "required": ["action"]
    })
}

fn is_supported_audio(mime_type: &str) -> bool {
    if mime_type.is_empty() || mime_type.len() > MAX_MIME_BYTES {
        return false;
    }
    matches!(
        mime_type,
        "audio/wav"
            | "audio/x-wav"
            | "audio/mpeg"
            | "audio/mp3"
            | "audio/mp4"
            | "audio/m4a"
            | "audio/x-m4a"
            | "audio/ogg"
            | "audio/webm"
    )
}

fn api_key_header() -> HeaderName {
    static HEADER: OnceLock<HeaderName> = OnceLock::new();
    HEADER
        .get_or_init(|| HeaderName::from_static("x-goog-api-key"))
        .clone()
}

/// Standard base64 with padding, without pulling in a dependency for twenty lines.
fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);

    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        out.push(ALPHABET[(b0 >> 2) as usize] as char);
        out.push(ALPHABET[(((b0 & 0b11) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(((b1 & 0b1111) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(b2 & 0b11_1111) as usize] as char);
        } else {
            out.push('=');
        }
    }

    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use serde_json::Value;

    use super::{base64_encode, is_supported_audio, Client, DEFAULT_MODEL, MAX_AUDIO_BYTES};
    use zeroize::Zeroizing;

    fn client() -> Client {
        Client::new(Zeroizing::new(b"test-key".to_vec()), DEFAULT_MODEL).expect("client")
    }

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn the_request_carries_only_the_audio_and_a_fixed_prompt() {
        let body = client()
            .request_body(b"RIFF-fake-wav", "audio/wav")
            .expect("body");
        let value: Value = serde_json::from_slice(&body).expect("json");

        // The only parts are the instruction and the inline audio.
        let parts = value["contents"][0]["parts"].as_array().expect("parts");
        assert_eq!(parts.len(), 2);
        assert!(parts[0]["text"]
            .as_str()
            .expect("prompt")
            .contains("transfer"));
        assert_eq!(parts[1]["inline_data"]["mime_type"], "audio/wav");
        assert_eq!(
            parts[1]["inline_data"]["data"],
            base64_encode(b"RIFF-fake-wav")
        );

        // No privacy leak and no extra field anywhere.
        let text = String::from_utf8(body).expect("utf8");
        for forbidden in [
            "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045",
            "Мария",
            "balance:",
            "nonce",
            "com.uropay",
            "https://ethereum-sepolia",
            "private",
        ] {
            assert!(
                !text.contains(forbidden),
                "request must not contain {forbidden}"
            );
        }
    }

    #[test]
    fn the_response_must_be_a_candidate_with_text() {
        let answer = br#"{"candidates":[{"content":{"parts":[{"text":"{\"action\":\"transfer\",\"recipient\":\"\u041c\u0430\u0440\u0438\u044f\",\"token\":\"USDC\",\"amount\":\"1\"}"}]}}]}"#;
        let text = super::answer_text(answer).expect("text");
        assert!(text.contains("transfer"));

        for broken in [
            &b"not json"[..],
            &b"{}"[..],
            &br#"{"candidates":[]}"#[..],
            &br#"{"candidates":[{"content":{"parts":[]}}]}"#[..],
        ] {
            assert_eq!(
                super::answer_text(broken).unwrap_err().kind(),
                uropay_core::ErrorKind::Network
            );
        }
    }

    #[test]
    fn audio_limits_and_types_are_checked_before_a_request() {
        assert!(!is_supported_audio("text/plain"));
        assert!(!is_supported_audio(""));
        assert!(is_supported_audio("audio/wav"));
        assert!(is_supported_audio("audio/m4a"));

        let error = client()
            .request_body(&vec![0u8; MAX_AUDIO_BYTES + 1], "audio/wav")
            .expect_err("too large");
        assert_eq!(error.kind(), uropay_core::ErrorKind::Security);
    }

    #[test]
    fn a_missing_or_broken_key_is_not_accepted() {
        for key in [b"".to_vec(), b"   ".to_vec(), vec![0xff, 0xfe]] {
            assert_eq!(
                Client::new(Zeroizing::new(key), DEFAULT_MODEL)
                    .expect_err("bad key")
                    .kind(),
                uropay_core::ErrorKind::System
            );
        }
    }

    #[test]
    fn a_hostile_model_name_is_refused() {
        for model in ["", "gemini/../x", "model:with:colons", &"a".repeat(65)] {
            assert_eq!(
                Client::new(Zeroizing::new(b"k".to_vec()), model)
                    .expect_err("bad model")
                    .kind(),
                uropay_core::ErrorKind::Security
            );
        }
    }

    #[test]
    fn the_debug_impl_hides_the_key() {
        let text = format!("{:?}", client());
        assert!(text.contains("<redacted>"));
        assert!(!text.contains("test-key"));
    }
}
