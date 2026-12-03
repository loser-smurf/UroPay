//! Architecture test: the crate that sees the key is reachable from the app and nowhere else.
//!
//! The rule from `AGENTS.md` §5 and `ROADMAP.md` 2.6 is about the dependency graph, not about
//! discipline: `intent` and `voice` must not be able to call the signer, so they must not
//! depend on it, and the signer itself must not reach out to the network.
//!
//! The test reads the workspace manifests as text. When `intent` or `voice` appear, they are
//! picked up automatically: no list of "crates to check" is maintained here on purpose.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/uropay-signer has a workspace root")
        .to_path_buf()
}

/// Every member manifest: `crates/*/Cargo.toml` and `apps/*/Cargo.toml`.
fn member_manifests() -> Vec<(String, String)> {
    let root = workspace_root();
    let mut manifests = Vec::new();

    for group in ["crates", "apps"] {
        let dir = root.join(group);
        let entries = fs::read_dir(&dir).expect("member directory is readable");
        for entry in entries {
            let manifest = entry.expect("entry").path().join("Cargo.toml");
            if manifest.is_file() {
                let text = fs::read_to_string(&manifest).expect("manifest is readable");
                let name = manifest
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    .expect("member has a name")
                    .to_owned();
                manifests.push((format!("{group}/{name}"), text));
            }
        }
    }

    assert!(
        manifests.len() >= 4,
        "expected all workspace members, found {}",
        manifests.len()
    );
    manifests
}

/// Whether the manifest lists `crate_name` as a dependency.
///
/// Matches `uropay-signer.workspace = true` and `uropay-signer = { ... }`, which are the
/// only two forms the workspace uses.
fn depends_on(manifest: &str, crate_name: &str) -> bool {
    manifest.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with(&format!("{crate_name}.")) || line.starts_with(&format!("{crate_name} ="))
    })
}

fn manifest_of<'a>(manifests: &'a [(String, String)], member: &str) -> &'a str {
    manifests
        .iter()
        .find(|(name, _)| name == member)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("{member} is a workspace member"))
}

#[test]
fn only_the_app_depends_on_the_signer() {
    for (member, manifest) in member_manifests() {
        if member == "apps/uropay" {
            assert!(
                depends_on(&manifest, "uropay-signer"),
                "the app is the one place that may drive the signer"
            );
            continue;
        }

        assert!(
            !depends_on(&manifest, "uropay-signer"),
            "{member} must not depend on uropay-signer: intent and voice cannot call it"
        );
    }
}

#[test]
fn the_signer_does_not_reach_out() {
    let manifests = member_manifests();
    let signer = manifest_of(&manifests, "crates/uropay-signer");

    for forbidden in ["uropay-chain", "reqwest", "tokio"] {
        assert!(
            !depends_on(signer, forbidden),
            "uropay-signer must not depend on {forbidden}: the key crate neither talks to \
             the network nor runs async tasks"
        );
    }
}

#[test]
fn the_key_crate_is_not_pulled_in_through_the_core() {
    let manifests = member_manifests();
    for member in ["crates/uropay-core", "crates/uropay-chain"] {
        assert!(
            !depends_on(manifest_of(&manifests, member), "uropay-signer"),
            "{member} must stay independent of the key crate"
        );
    }
}
