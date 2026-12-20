// Links the app icon (assets/icon.res, made by assets/make-icons.sh) into open-review.exe.
// The MSVC linker takes a compiled .res file as an input, so no resource compiler or crate is needed.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.res");
    let target = |key| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        let dir = target("CARGO_MANIFEST_DIR");
        println!("cargo:rustc-link-arg-bins={dir}/assets/icon.res");
    }
}
