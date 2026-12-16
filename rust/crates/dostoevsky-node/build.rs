//! The addon calls functions that the Node process provides when it loads the library. On macOS the linker must
//! be told that they are found then; on Linux a shared library may name symbols it does not hold.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-cdylib-link-arg=-undefined");
        println!("cargo:rustc-cdylib-link-arg=dynamic_lookup");
    }
}
