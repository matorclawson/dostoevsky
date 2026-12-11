//! An extension module is not linked to an interpreter: its Python symbols are found in the process that loads it.
//! macOS wants to be told so when the library is linked; elsewhere this adds nothing.
fn main() {
    pyo3_build_config::add_extension_module_link_args();
}
