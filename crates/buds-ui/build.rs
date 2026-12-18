fn main() {
    println!("cargo::rerun-if-changed=app.manifest");

    #[cfg(windows)]
    {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            // Stage self-contained Windows App Runtime alongside the executable for unpackaged deployment.
            windows_reactor_setup::as_self_contained();
            if let Ok(manifest) = std::path::Path::new("app.manifest").canonicalize() {
                println!(
                    "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
                    manifest.display()
                );
            }
        } else {
            println!(
                "cargo::warning=windows-reactor-setup self-contained staging requires the MSVC target (detected '{target_env}'); falling back to framework-dependent mode (requires installed Windows App Runtime 2.6.4) or build with `--target x86_64-pc-windows-msvc`."
            );
        }
    }
}
