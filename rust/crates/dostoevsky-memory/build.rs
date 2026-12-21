fn main() {
    println!("cargo:rerun-if-changed=../../DOST_GIT_SHA");
    for (key, fallback) in [
        ("DOST_RELEASE_TAG", "v42.18".to_string()),
        (
            "DOST_GIT_SHA",
            std::fs::read_to_string("../../DOST_GIT_SHA").unwrap_or_else(|_| "unknown".into()),
        ),
    ] {
        println!("cargo:rerun-if-env-changed={key}");
        println!(
            "cargo:rustc-env={key}={}",
            std::env::var(&key).unwrap_or(fallback).trim()
        );
    }
    println!("cargo:rustc-env=DOST_TARGET={}", std::env::var("TARGET").unwrap());
}
