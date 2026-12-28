use portwyn_core::{decode_manifest_public_key, encode_manifest_public_key};
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH");
    println!("cargo:rerun-if-env-changed=PORTWYN_RUNTIME_MANIFEST_KEY_ID");
    println!("cargo:rerun-if-env-changed=PORTWYN_RELEASE_BUILD");
    let output = PathBuf::from(env::var("OUT_DIR").expect("Cargo did not set OUT_DIR"))
        .join("runtime_manifest_trust.rs");
    let trust = manifest_trust();
    fs::write(
        output,
        format!("pub const RUNTIME_MANIFEST_TRUST: Option<(&str, &str)> = {trust:?};\n"),
    )
    .expect("could not write runtime-manifest trust source");
}

fn manifest_trust() -> Option<(String, String)> {
    let public_key_path = env::var("PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH");
    let key_id = env::var("PORTWYN_RUNTIME_MANIFEST_KEY_ID");
    let release = env::var("PROFILE").as_deref() == Ok("release")
        || env::var("PORTWYN_RELEASE_BUILD").as_deref() == Ok("1");
    if !release
        && public_key_path == Err(env::VarError::NotPresent)
        && key_id == Err(env::VarError::NotPresent)
    {
        return None;
    }
    let public_key_path = public_key_path.expect(
        "PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH must name the trusted runtime-manifest public key; use scripts/build/guest/build-guest-control",
    );
    println!("cargo:rerun-if-changed={public_key_path}");
    let public_key = fs::read_to_string(&public_key_path)
        .expect("could not read PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH");
    // Fail the guest-control build rather than putting malformed or
    // non-canonical trust material into a probe that can only report the
    // problem after boot. The signing private key is never an input here.
    let public_key = encode_manifest_public_key(
        &decode_manifest_public_key(&public_key)
            .expect("runtime-manifest public key must be base64-encoded Ed25519 data"),
    );
    let key_id = key_id
        .expect("PORTWYN_RUNTIME_MANIFEST_KEY_ID must identify the trusted runtime-manifest key");
    assert!(
        !key_id.trim().is_empty(),
        "runtime-manifest key ID cannot be empty"
    );
    Some((key_id, public_key))
}
