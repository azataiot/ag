#![cfg(target_os = "macos")]
// The check that a macOS build has its one stable signature. The keychain
// trusts that signature, so a build without it must never pass.
use std::path::Path;
use std::process::Command;

#[test]
fn a_plain_build_has_no_stable_signature() {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/scripts/check-signature.sh");
    let out = Command::new(script)
        .args([env!("CARGO_BIN_EXE_ag"), "ag-cli", "ABCDE12345"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("FAIL"), "{said}");
}
