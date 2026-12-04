//! WAV encoding and the listener's stdout framing.
//!
//! Audio is 16-bit PCM mono. The encoder shares the integer-sample rule of the signal
//! path: no floats, no silent conversion through `f32`.
//!
//! Framing is explicit and versioned, because stdout carries two kinds of data:
//!
//! ```text
//! "URP1" | kind: u8 ('E' event, 'A' audio) | length: u32 BE | payload
//! event payload: UTF-8 JSON
//! audio payload: seq: u32 BE | samples: i16 BE...
//! ```
//!
//! A reader that sees another magic, an unknown kind or a length above the cap must stop
//! instead of guessing: this is the only channel between the listener and the app.

use std::io::{self, Read, Write};

use serde_json::Value;

/// Framing magic, version included.
pub const MAGIC: [u8; 4] = *b"URP1";
/// Event frame kind.
pub const KIND_EVENT: u8 = b'E';
/// Audio frame kind.
pub const KIND_AUDIO: u8 = b'A';
/// Largest accepted frame payload, in bytes.
pub const MAX_FRAME_BYTES: u32 = 1 << 20;

/// One frame to write.
#[derive(Debug)]
pub enum Frame<'a> {
    /// A JSON event.
    Event(&'a Value),
    /// A chunk of mono `i16` samples.
    Audio {
        /// Monotonic chunk number, starting at zero.
        seq: u32,
        /// Samples of this chunk.
        samples: &'a [i16],
    },
}

/// One frame read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedFrame {
    /// A JSON event.
    Event(Value),
    /// A chunk of mono `i16` samples.
    Audio {
        /// Monotonic chunk number.
        seq: u32,
        /// Samples of this chunk.
        samples: Vec<i16>,
    },
}

/// Writes one frame.
///
/// # Errors
///
/// [`io::Error`] from the writer; an audio chunk beyond [`MAX_FRAME_BYTES`] is refused
/// before anything is written.
pub fn write_frame(mut out: impl Write, frame: &Frame<'_>) -> io::Result<()> {
    match frame {
        Frame::Event(value) => {
            let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
            write_payload(&mut out, KIND_EVENT, &payload)
        }
        Frame::Audio { seq, samples } => {
            let payload_len = 4usize + samples.len() * 2;
            if payload_len > MAX_FRAME_BYTES as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "audio frame is too large",
                ));
            }
            out.write_all(&MAGIC)?;
            out.write_all(&[KIND_AUDIO])?;
            out.write_all(&(payload_len as u32).to_be_bytes())?;
            out.write_all(&seq.to_be_bytes())?;
            for sample in samples.iter() {
                out.write_all(&sample.to_be_bytes())?;
            }
            out.flush()
        }
    }
}

fn write_payload(mut out: impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame is too large",
        ));
    }
    out.write_all(&MAGIC)?;
    out.write_all(&[kind])?;
    out.write_all(&(payload.len() as u32).to_be_bytes())?;
    out.write_all(payload)?;
    out.flush()
}

/// Reads one frame.
///
/// Returns `Ok(None)` on a clean end of stream.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidData`] for a foreign magic, an unknown kind or an oversized
/// length; [`io::Error`] from the reader.
pub fn read_frame(mut input: impl Read) -> io::Result<Option<OwnedFrame>> {
    let mut header = [0u8; 9];
    match input.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }

    if header[..4] != MAGIC {
        return Err(invalid("foreign framing"));
    }
    let kind = header[4];
    let length = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
    if length > MAX_FRAME_BYTES {
        return Err(invalid("frame is too large"));
    }

    let mut payload = vec![0u8; length as usize];
    input.read_exact(&mut payload)?;

    match kind {
        KIND_EVENT => {
            let value: Value =
                serde_json::from_slice(&payload).map_err(|_| invalid("event is not JSON"))?;
            Ok(Some(OwnedFrame::Event(value)))
        }
        KIND_AUDIO => {
            if payload.len() < 4 {
                return Err(invalid("audio frame has no sequence"));
            }
            let seq = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            if (payload.len() - 4) % 2 != 0 {
                return Err(invalid("audio frame has a half sample"));
            }
            let samples = payload[4..]
                .chunks_exact(2)
                .map(|pair| i16::from_be_bytes([pair[0], pair[1]]))
                .collect();
            Ok(Some(OwnedFrame::Audio { seq, samples }))
        }
        _ => Err(invalid("unknown frame kind")),
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// A 16-bit mono PCM WAV file from integer samples.
#[must_use]
pub fn wav_16k_mono(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");

    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample

    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }

    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{read_frame, wav_16k_mono, write_frame, Frame, OwnedFrame, KIND_AUDIO, MAGIC};
    use serde_json::json;

    #[test]
    fn wav_header_is_exact() {
        let wav = wav_16k_mono(&[1, -1, 256], 16_000);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!(u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]), 42);
        assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 6);
        assert_eq!(&wav[44..46], &1i16.to_le_bytes());
        assert_eq!(&wav[46..48], &(-1i16).to_le_bytes());
        assert_eq!(&wav[48..50], &256i16.to_le_bytes());
    }

    #[test]
    fn events_and_audio_round_trip() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &Frame::Event(&json!({"event": "speech"}))).expect("event");
        write_frame(
            &mut bytes,
            &Frame::Audio {
                seq: 7,
                samples: &[1, -2, 300],
            },
        )
        .expect("audio");

        let mut cursor = std::io::Cursor::new(bytes);
        assert_eq!(
            read_frame(&mut cursor).expect("read").expect("frame"),
            OwnedFrame::Event(json!({"event": "speech"}))
        );
        assert_eq!(
            read_frame(&mut cursor).expect("read").expect("frame"),
            OwnedFrame::Audio {
                seq: 7,
                samples: vec![1, -2, 300]
            }
        );
        assert_eq!(read_frame(&mut cursor).expect("eof"), None);
    }

    #[test]
    fn foreign_framing_is_refused() {
        let mut bytes = Vec::from(*b"XXXX");
        bytes.extend_from_slice(&[KIND_AUDIO, 0, 0, 0, 0]);
        assert_eq!(
            read_frame(std::io::Cursor::new(bytes)).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(MAGIC, *b"URP1");
    }

    #[test]
    fn oversized_lengths_and_half_samples_are_refused() {
        let mut bytes = Vec::from(MAGIC);
        bytes.push(KIND_AUDIO);
        bytes.extend_from_slice(&(super::MAX_FRAME_BYTES + 1).to_be_bytes());
        assert!(read_frame(std::io::Cursor::new(bytes)).is_err());

        let mut bytes = Vec::from(MAGIC);
        bytes.push(KIND_AUDIO);
        bytes.extend_from_slice(&3u32.to_be_bytes());
        bytes.extend_from_slice(&[0, 1, 2]);
        assert!(read_frame(std::io::Cursor::new(bytes)).is_err());
    }
}
