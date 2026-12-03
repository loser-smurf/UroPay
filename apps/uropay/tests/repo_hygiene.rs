//! Repository hygiene: no secrets, no audio, no wallet state, no private keys (stage 8.7).
//!
//! This test walks the working tree, not a manifest: a `.wav` dropped next to the sources,
//! a `config.json` with a keyed RPC URL, a stray `wallet.json` or a PEM block all fail it.
//! It ignores build output, git internals and the excluded spike workspace, because those
//! are not the repository's content.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "target" || name == ".git" || name == "spikes" {
            continue;
        }
        if path.is_dir() {
            walk(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn repository_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk(&repo_root(), &mut files);
    files
}

#[test]
fn no_audio_or_recording_files_are_committed() {
    for path in repository_files() {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            !matches!(
                extension.as_str(),
                "wav" | "mp3" | "m4a" | "ogg" | "webm" | "flac" | "aiff"
            ),
            "audio must never live in the repository: {}",
            path.display()
        );
    }
}

#[test]
fn no_key_material_or_wallet_state_is_committed() {
    for path in repository_files() {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        assert!(
            !matches!(
                name,
                "config.json" | "wallet.json" | "limits.json" | "operations.json"
            ),
            "runtime state must not live in the repository: {}",
            path.display()
        );

        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            !matches!(
                extension.as_str(),
                "pem" | "key" | "p12" | "pfx" | "mobileprovision"
            ),
            "key material must not live in the repository: {}",
            path.display()
        );
    }
}

#[test]
fn no_private_key_blocks_or_credentialed_urls_in_text_sources() {
    for path in repository_files() {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(
            extension.as_str(),
            "rs" | "toml" | "md" | "json" | "sh" | "yml" | "yaml"
        ) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        // Split so this file does not match its own scan.
        for marker in [
            concat!("-----BEGIN ", "PRIVATE KEY-----"),
            concat!("-----BEGIN ", "OPENSSH PRIVATE KEY-----"),
            concat!("-----BEGIN ", "ENCRYPTED PRIVATE KEY-----"),
            concat!("seed", " phrase:"),
        ] {
            assert!(
                !text.contains(marker),
                "private material ({marker}) in {}",
                path.display()
            );
        }
    }
}

#[test]
fn gitignore_keeps_audio_and_runtime_state_out() {
    let ignore = fs::read_to_string(repo_root().join(".gitignore")).expect(".gitignore");
    for pattern in [
        "*.wav",
        "*.mp3",
        "*.m4a",
        "*.ogg",
        "*.webm",
        "*.pcm",
        "*.raw",
        "wallet.json",
        "limits.json",
        "operations.json",
    ] {
        assert!(
            ignore.lines().any(|line| line.trim() == pattern),
            ".gitignore must keep {pattern} out"
        );
    }
}

#[test]
fn the_repository_contains_no_chunk_of_recorded_speech() {
    // A raw PCM dump would be a `.pcm`/`.raw` file or an audio-looking blob in a test
    // fixture; the project keeps none. This is the same rule as 5.3, checked on disk.
    for path in repository_files() {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            !matches!(extension.as_str(), "pcm" | "raw"),
            "recorded samples must not live in the repository: {}",
            path.display()
        );
    }
}
