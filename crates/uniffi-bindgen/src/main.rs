//! `cargo run -p uniffi-bindgen -- generate --library <libanvil_mobile.a>
//! --language swift --out-dir <folder>`: the Swift side of anvil-mobile.
//! A crate of its own, so that running it doesn't build llama.cpp.

fn main() {
    uniffi::uniffi_bindgen_main();
}
