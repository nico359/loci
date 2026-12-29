// Compile-time configuration supplied by build.rs (from Meson in packaged
// builds, or defaults for plain cargo builds).
pub static VERSION: &str = env!("LOCI_VERSION");
pub static GETTEXT_PACKAGE: &str = env!("LOCI_GETTEXT_PACKAGE");
pub static LOCALEDIR: &str = env!("LOCI_LOCALEDIR");
pub static PKGDATADIR: &str = env!("LOCI_PKGDATADIR");
