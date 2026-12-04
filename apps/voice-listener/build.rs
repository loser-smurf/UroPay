//! Links libvosk for the `wake` feature; does nothing otherwise.
//!
//! `VOSK_LIB_DIR` names the folder with `libvosk.dylib` (`scripts/fetch_vosk.sh` prepares it
//! with the install name `@rpath/libvosk.dylib`). The binary looks for it next to itself and
//! in `../Frameworks`, which is where `scripts/build_app.sh` puts it inside UroPay.app.

fn main() {
    println!("cargo:rerun-if-env-changed=VOSK_LIB_DIR");
    if std::env::var_os("CARGO_FEATURE_WAKE").is_none() {
        return;
    }
    let Some(dir) = std::env::var_os("VOSK_LIB_DIR") else {
        eprintln!(
            "voice-listener: the `wake` feature needs VOSK_LIB_DIR (run scripts/fetch_vosk.sh)"
        );
        std::process::exit(1);
    };
    let dir = std::path::PathBuf::from(dir);
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
    println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path");
}
