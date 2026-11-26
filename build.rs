//! On Windows, embed an application manifest: it declares support for
//! Windows 10 and 11 (needed for layered child windows, which the web panel
//! draws pages with), per-monitor DPI awareness and UTF-8 as the code page.
fn main() {
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        use embed_manifest::{embed_manifest, manifest::DpiAwareness, new_manifest};
        embed_manifest(new_manifest("bEd").dpi_awareness(DpiAwareness::PerMonitorV2))
            .expect("embed the Windows manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
