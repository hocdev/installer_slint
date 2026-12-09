use image::{ImageEncoder, Rgba, RgbaImage};

fn main() {
    // Step 1: Generate a crisp RGBA icon programmatically (transparent background).
    // This avoids relying on the AI-generated image which may be opaque JPEG.
    let src_path = std::path::Path::new("resources/app_icon.png");
    let ico_path = std::path::Path::new("resources/app_icon.ico");

    // Create a 256x256 RGBA image with transparent background.
    let img256 = draw_icon(256);
    // Save as proper PNG (with alpha channel).
    save_png(&img256, src_path);

    // Generate a proper ICO with 3 BMP entries: 16, 32, 256.
    if let Err(e) = generate_ico(src_path, ico_path) {
        println!("cargo:warning=ICO generation failed: {:?}", e);
    }

    println!("cargo:rerun-if-changed=build.rs");

    // Step 2: Compile the Slint UI. EmbedFiles causes the PNG bytes
    // to be baked directly into the executable — no resources folder needed.
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/appwindow.slint", config).unwrap();

    // Step 3: Embed the manifest and ICO into the Windows PE resource section.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        let manifest = r#"
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
        <requestedPrivileges>
            <requestedExecutionLevel level="requireAdministrator" uiAccess="false" />
        </requestedPrivileges>
    </security>
</trustInfo>
</assembly>
"#;
        res.set_manifest(manifest);
        if ico_path.exists() {
            res.set_icon("resources/app_icon.ico");
        }
        res.compile().expect("Failed to embed Windows resources");
    }
}

// ---------------------------------------------------------------------------
// Icon drawing — a download arrow on a rounded blue square with gradient
// ---------------------------------------------------------------------------

fn draw_icon(size: u32) -> RgbaImage {
    let mut img = RgbaImage::new(size, size);
    let s = size as f32;
    let radius = s * 0.18; // rounded corner radius

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            // Rounded rectangle mask with anti-aliasing
            let in_rect = rounded_rect_coverage(fx, fy, 0.0, 0.0, s, s, radius);
            if in_rect < 0.01 {
                img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
                continue;
            }

            // Background gradient: dark navy (#1e293b) → indigo (#2563eb)
            let t = fy / s; // 0 at top, 1 at bottom
            let r = lerp(0x1e as f32, 0x25 as f32, t) as u8;
            let g = lerp(0x29 as f32, 0x63 as f32, t) as u8;
            let b = lerp(0x3b as f32, 0xeb as f32, t) as u8;

            // Subtle top-left highlight (glass effect)
            let highlight = {
                let dx = fx / s;
                let dy = fy / s;
                (0.18_f32 - (dx * dx + dy * dy).sqrt()).max(0.0) * 60.0
            } as u8;
            let r = r.saturating_add(highlight);
            let g = g.saturating_add(highlight);
            let b = b.saturating_add(highlight);

            // Foreground: download arrow + tray
            let fg = draw_foreground(fx, fy, s);

            let alpha_bg = (in_rect * 255.0) as u8;
            let (pr, pg, pb, pa) = if let Some((fr, fg_c, fb, fa)) = fg {
                // Blend foreground over background
                let a = fa as f32 / 255.0;
                (
                    lerp(r as f32, fr as f32, a) as u8,
                    lerp(g as f32, fg_c as f32, a) as u8,
                    lerp(b as f32, fb as f32, a) as u8,
                    alpha_bg,
                )
            } else {
                (r, g, b, alpha_bg)
            };

            img.put_pixel(x, y, Rgba([pr, pg, pb, pa]));
        }
    }
    img
}

/// Returns Some(r,g,b,a) for foreground pixels (white arrow + tray)
fn draw_foreground(fx: f32, fy: f32, s: f32) -> Option<(u8, u8, u8, u8)> {
    let cx = s / 2.0;
    let arrow_w = s * 0.12;  // half-width of arrow stem
    let arrow_tip_y = s * 0.62;  // bottom of arrowhead point
    let arrow_top = s * 0.18;  // top of stem
    let head_top = s * 0.44;   // where the arrowhead widens
    let head_half = s * 0.24;  // half-width of arrowhead

    // Stem: vertical rectangle
    let in_stem = fx >= cx - arrow_w && fx <= cx + arrow_w
        && fy >= arrow_top && fy <= head_top;

    // Arrowhead: triangle pointing down
    let dy_head = arrow_tip_y - fy;
    let half_at = if dy_head >= 0.0 { dy_head / (arrow_tip_y - head_top) * head_half } else { 0.0 };
    let in_head = fy >= head_top && fy <= arrow_tip_y && (fx - cx).abs() <= half_at;

    // Tray (bottom bar)
    let tray_top = s * 0.72;
    let tray_bot = s * 0.82;
    let tray_left = cx - s * 0.30;
    let tray_right = cx + s * 0.30;
    let tray_h = s * 0.05; // thickness of the bottom line of tray
    let in_tray_h = fy >= tray_top && fy <= tray_top + tray_h
        && fx >= tray_left && fx <= tray_right;
    let in_tray_l = fx >= tray_left && fx <= tray_left + tray_h
        && fy >= tray_top && fy <= tray_bot;
    let in_tray_r = fx >= tray_right - tray_h && fx <= tray_right
        && fy >= tray_top && fy <= tray_bot;

    if in_stem || in_head || in_tray_h || in_tray_l || in_tray_r {
        Some((255, 255, 255, 235))
    } else {
        None
    }
}

fn rounded_rect_coverage(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    // SDF for a rounded rectangle. Returns 1.0 inside, 0.0 outside, smooth at edges.
    // Map pixel into the quadrant relative to the inner rectangle.
    let qx = (px - (x + w * 0.5)).abs() - (w * 0.5 - r);
    let qy = (py - (y + h * 0.5)).abs() - (h * 0.5 - r);
    // Signed distance: negative = inside
    let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
        + qx.max(qy).min(0.0)
        - r;
    // Convert: inside (dist <= 0) → 1.0, smooth AA at edge
    ((-dist).clamp(0.0, 1.5) / 1.5).clamp(0.0, 1.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Save PNG with alpha
// ---------------------------------------------------------------------------

fn save_png(img: &RgbaImage, path: &std::path::Path) {
    let file = std::fs::File::create(path).expect("Cannot create app_icon.png");
    let encoder = image::codecs::png::PngEncoder::new(file);
    encoder
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .expect("Cannot write PNG");
}

// ---------------------------------------------------------------------------
// Generate a proper BMP-based ICO (no PNG-in-ICO to avoid rc.exe RC2176)
// ---------------------------------------------------------------------------

fn generate_ico(src_path: &std::path::Path, out: &std::path::Path) -> std::io::Result<()> {
    use std::io::Write;

    // Load the PNG we just wrote (guaranteed real PNG now)
    let bytes = std::fs::read(src_path)?;
    let src = image::load_from_memory(&bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;

    let sizes: &[u32] = &[16, 32, 256];
    let mut entries: Vec<(u8, Vec<u8>)> = Vec::new();

    for &sz in sizes {
        let resized = src.resize_exact(sz, sz, image::imageops::FilterType::Lanczos3);
        let rgba = resized.to_rgba8();
        let pixels = rgba.as_raw();

        // BITMAPINFOHEADER (40 bytes)
        let mut bmp: Vec<u8> = Vec::new();
        let pixel_data_size = sz * sz * 4;
        let and_mask_row_bytes = ((sz + 31) / 32) * 4;
        let and_mask_size = and_mask_row_bytes * sz;

        bmp.extend_from_slice(&40u32.to_le_bytes());               // biSize
        bmp.extend_from_slice(&(sz as i32).to_le_bytes());         // biWidth
        bmp.extend_from_slice(&((sz * 2) as i32).to_le_bytes());   // biHeight (*2)
        bmp.extend_from_slice(&1u16.to_le_bytes());                // biPlanes
        bmp.extend_from_slice(&32u16.to_le_bytes());               // biBitCount
        bmp.extend_from_slice(&0u32.to_le_bytes());                // biCompression
        bmp.extend_from_slice(&pixel_data_size.to_le_bytes());     // biSizeImage
        bmp.extend_from_slice(&0i32.to_le_bytes());                // biXPelsPerMeter
        bmp.extend_from_slice(&0i32.to_le_bytes());                // biYPelsPerMeter
        bmp.extend_from_slice(&0u32.to_le_bytes());                // biClrUsed
        bmp.extend_from_slice(&0u32.to_le_bytes());                // biClrImportant

        // Pixel data – bottom-up, BGRA
        for row in (0..sz).rev() {
            for col in 0..sz {
                let i = ((row * sz + col) * 4) as usize;
                bmp.push(pixels[i + 2]); // B
                bmp.push(pixels[i + 1]); // G
                bmp.push(pixels[i]);     // R
                bmp.push(pixels[i + 3]); // A
            }
        }

        // AND mask – all zeros (alpha channel handles transparency)
        bmp.extend(std::iter::repeat(0u8).take(and_mask_size as usize));

        let size_byte = if sz >= 256 { 0u8 } else { sz as u8 };
        entries.push((size_byte, bmp));
    }

    let mut f = std::fs::File::create(out)?;
    let count = entries.len() as u16;

    // ICO header
    f.write_all(&[0, 0, 1, 0])?;
    f.write_all(&count.to_le_bytes())?;

    // Directory
    let dir_offset: u32 = 6 + 16 * count as u32;
    let mut current_offset = dir_offset;
    for (size_byte, bmp) in &entries {
        f.write_all(&[*size_byte, *size_byte, 0, 0])?;
        f.write_all(&1u16.to_le_bytes())?;
        f.write_all(&32u16.to_le_bytes())?;
        f.write_all(&(bmp.len() as u32).to_le_bytes())?;
        f.write_all(&current_offset.to_le_bytes())?;
        current_offset += bmp.len() as u32;
    }

    // Data
    for (_, bmp) in &entries {
        f.write_all(bmp)?;
    }

    Ok(())
}
