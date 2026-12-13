//! An extension module is not linked to an interpreter: its Python symbols are found in the process that loads it.
//! macOS wants to be told so when the library is linked; elsewhere this adds nothing.
fn main() {
    pyo3_build_config::add_extension_module_link_args();
    // A library on macOS carries a name of its own, and the linker's default is the path it was built at: the
    // directory of whoever built it, in a file that is given to others, and other bytes for each place it is built
    // in. Python loads the module by its path and never reads this name, so it is the module's file name.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/dostoevsky_engine.abi3.so");
        // The linker also lists, for a debugger, the object files it read, by their paths in the build directory.
        // `-S` leaves that list out; the library has no debug information for it to lead to.
        println!("cargo:rustc-cdylib-link-arg=-Wl,-S");
    }
}
