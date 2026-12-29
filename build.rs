//! Provide configuration values as compile-time environment variables.
//!
//! Meson passes LOCI_VERSION, LOCI_GETTEXT_PACKAGE, LOCI_LOCALEDIR and
//! LOCI_PKGDATADIR into the cargo build environment. When building directly
//! with cargo (without Meson), fall back to sensible defaults so the crate
//! still compiles without generating files into the source tree.

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn main() {
    for name in [
        "LOCI_VERSION",
        "LOCI_GETTEXT_PACKAGE",
        "LOCI_LOCALEDIR",
        "LOCI_PKGDATADIR",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }

    let version = env_or("LOCI_VERSION", env!("CARGO_PKG_VERSION"));
    let gettext_package = env_or("LOCI_GETTEXT_PACKAGE", "loci");
    let localedir = env_or("LOCI_LOCALEDIR", "/usr/local/share/locale");
    let pkgdatadir = env_or("LOCI_PKGDATADIR", "/usr/local/share/loci");

    println!("cargo:rustc-env=LOCI_VERSION={version}");
    println!("cargo:rustc-env=LOCI_GETTEXT_PACKAGE={gettext_package}");
    println!("cargo:rustc-env=LOCI_LOCALEDIR={localedir}");
    println!("cargo:rustc-env=LOCI_PKGDATADIR={pkgdatadir}");
}
