fn main() {
    println!("cargo::rerun-if-changed=app.rc");
    println!("cargo::rerun-if-changed=app.manifest");
    println!("cargo::rerun-if-changed=assets/app.svg");

    #[cfg(windows)]
    {
        let out_dir =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
        render_icons(&out_dir);

        embed_resource::compile("app.rc", embed_resource::ParamsIncludeDirs(&[&out_dir]))
            .manifest_optional()
            .unwrap();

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

#[cfg(windows)]
fn render_icons(out_dir: &std::path::Path) {
    const ICO_SIZES: [u16; 6] = [16, 24, 32, 48, 64, 256];
    const TITLEBAR_SIZE: u16 = 48;

    let svg_bytes = std::fs::read("assets/app.svg").expect("failed to read assets/app.svg");
    let tree = resvg::usvg::Tree::from_data(
        &svg_bytes,
        &resvg::usvg::Options::default(),
        &resvg::usvg::Resolvers::default(),
    )
    .expect("failed to parse assets/app.svg");
    let svg_size = tree.size();

    let mut png_entries: Vec<(u16, Vec<u8>)> = Vec::with_capacity(ICO_SIZES.len());
    for size in ICO_SIZES {
        let px = u32::from(size);
        let mut pixmap =
            resvg::tiny_skia::Pixmap::new(px, px).expect("failed to allocate icon pixmap");
        let size_f = f32::from(size);
        let transform = resvg::tiny_skia::Transform::from_scale(
            size_f / svg_size.width(),
            size_f / svg_size.height(),
        );
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let png = pixmap
            .encode_png()
            .expect("failed to encode rendered icon PNG");
        if size == TITLEBAR_SIZE {
            std::fs::write(out_dir.join("titlebar_icon.png"), &png)
                .expect("failed to write titlebar_icon.png");
        }
        png_entries.push((size, png));
    }

    let ico = build_ico(&png_entries);
    std::fs::write(out_dir.join("app.ico"), ico).expect("failed to write app.ico");
}

#[cfg(windows)]
fn build_ico(entries: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let count = u16::try_from(entries.len()).expect("ICO entry count fits in u16");
    let mut data_offset = 6u32 + 16u32 * u32::from(count);
    let total_png_bytes: usize = entries.iter().map(|(_, png)| png.len()).sum();
    let mut out = Vec::with_capacity(data_offset as usize + total_png_bytes);

    // ICONDIR header: reserved (0), type (1 = icon), image count.
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    // ICONDIRENTRY table (width/height byte 0 denotes 256 px).
    for (size, png) in entries {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        let len = u32::try_from(png.len()).expect("PNG entry fits in u32");
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&len.to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&data_offset.to_le_bytes()); // dwImageOffset
        data_offset += len;
    }

    for (_, png) in entries {
        out.extend_from_slice(png);
    }
    out
}
