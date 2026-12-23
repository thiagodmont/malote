//! On macOS, compiles touchid/touchid.swift into malote. The Swift compiler comes with the same Apple
//! tools that Rust needs to link. Other systems have no Touch ID, so nothing happens there.

use std::process::Command;

fn output(program: &str, args: &[&str]) -> String {
    let o = Command::new(program).args(args).output().unwrap_or_else(|e| panic!("cannot run {program}: {e}"));
    assert!(o.status.success(), "{program} {args:?}\n{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=touchid/touchid.swift");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "macos" {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        _ => "x86_64",
    };
    let oldest = std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or("11.0".into());
    let out = std::env::var("OUT_DIR").unwrap();
    let sdk = output("xcrun", &["--sdk", "macosx", "--show-sdk-path"]);
    output("xcrun", &["--sdk", "macosx", "swiftc", "-O", "-warnings-as-errors", "-parse-as-library", "-emit-library", "-static",
        "-module-name", "MaloteTouchID", "-target", &format!("{arch}-apple-macos{oldest}"), "-sdk", &sdk,
        "-o", &format!("{out}/libmalote_touchid.a"), "touchid/touchid.swift"]);
    // The Swift libraries are part of macOS. The linker finds their names in the SDK and the compiler's folder.
    let swiftc = output("xcrun", &["--find", "swiftc"]);
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo:rustc-link-search=native={}/lib/swift/macosx", swiftc.trim_end_matches("/bin/swiftc"));
    println!("cargo:rustc-link-lib=static=malote_touchid");
}
