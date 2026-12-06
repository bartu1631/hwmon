// Release builds run elevated: PawnIO (CPU temperature) refuses non-admin callers with E_ACCESSDENIED.
// Debug builds stay asInvoker so `cargo test` can run its test binary without a UAC prompt.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator'");
    }
}
