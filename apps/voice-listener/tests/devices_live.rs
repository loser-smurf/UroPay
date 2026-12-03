//! Live device probe: does the host enumerate input devices and answer the protocol?
//!
//! Explicit run only: `cargo test -p voice-listener --test devices_live -- --ignored --nocapture`.
//! Enumeration alone does not record; macOS may still ask for microphone permission once
//! the process opens a stream, so this test stays ignored like every hardware test.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::process::{Command, Stdio};

use serde_json::Value;
use uropay_voice::frame::{read_frame, OwnedFrame};

#[test]
#[ignore = "hardware: needs a microphone-capable host"]
fn the_listener_lists_devices_as_a_devices_event() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_voice-listener"))
        .arg("--list-devices")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn listener");

    let frame = read_frame(child.stdout.take().expect("stdout"))
        .expect("read frame")
        .expect("one frame");
    let value = match frame {
        OwnedFrame::Event(value) => value,
        OwnedFrame::Audio { .. } => panic!("expected a devices event"),
    };
    assert_eq!(value.get("event").and_then(Value::as_str), Some("devices"));
    let names = value.get("names").and_then(Value::as_array).expect("names");
    println!("devices: {names:?}");

    let status = child.wait().expect("wait");
    assert!(status.success());
}
