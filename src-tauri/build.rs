fn main() {
    // The exe also runs with administrator rights, as the plugin helper (src/elevation.rs), from a
    // folder other programs can write to. Look for the DLLs it links to only in System32.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    tauri_build::build()
}
