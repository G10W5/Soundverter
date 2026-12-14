use std::env;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("soundverter.ico");
    write_waveform_ico(&ico_path, 64).expect("failed to generate soundverter.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico_path.to_str().expect("non-utf8 ico path"));
    res.set("ProductName", "Soundverter");
    res.set(
        "FileDescription",
        "Soundverter — SoundCloud, YouTube & YouTube Music to MP3/WAV Converter",
    );

    if let Err(err) = res.compile() {
        panic!("winresource failed (ensure windres/rc.exe is installed for Windows builds): {err}");
    }
}

fn signed_dist_rounded_rect(x: f32, y: f32, rx: f32, ry: f32, rw: f32, rh: f32, radius: f32) -> f32 {
    let cx = rx + rw * 0.5;
    let cy = ry + rh * 0.5;
    let hx = (rw * 0.5 - radius).max(0.0);
    let hy = (rh * 0.5 - radius).max(0.0);
    let dx = (x - cx).abs() - hx;
    let dy = (y - cy).abs() - hy;
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let inside = dx.max(dy).min(0.0);
    outside + inside - radius
}

fn generate_icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let bg = [0x1bu8, 0x1e, 0x26];
    let accent = [0xffu8, 0x7a, 0x45];

    let bars = [0.30f32, 0.55, 0.85, 1.0, 0.7, 0.45, 0.25];
    let n = bars.len() as f32;
    let margin = s * 0.18;
    let avail = s - margin * 2.0;
    let gap = avail * 0.10;
    let bar_w = (avail - gap * (n - 1.0)) / n;
    let bar_radius = bar_w * 0.5;

    for py in 0..size {
        for px in 0..size {
            let x = px as f32 + 0.5;
            let y = py as f32 + 0.5;

            let d_bg = signed_dist_rounded_rect(x, y, 0.0, 0.0, s, s, s * 0.24);
            let bg_cov = (0.5 - d_bg).clamp(0.0, 1.0);
            if bg_cov <= 0.0 {
                continue;
            }

            let mut bar_cov = 0.0f32;
            for (i, &frac) in bars.iter().enumerate() {
                let bh = (avail * frac).max(2.0);
                let bx = margin + (i as f32) * (bar_w + gap);
                let by = (s - bh) * 0.5;
                let d_bar = signed_dist_rounded_rect(x, y, bx, by, bar_w, bh, bar_radius);
                let cov = (0.5 - d_bar).clamp(0.0, 1.0);
                if cov > bar_cov {
                    bar_cov = cov;
                }
            }

            let r = bg[0] as f32 * (1.0 - bar_cov) + accent[0] as f32 * bar_cov;
            let g = bg[1] as f32 * (1.0 - bar_cov) + accent[1] as f32 * bar_cov;
            let b = bg[2] as f32 * (1.0 - bar_cov) + accent[2] as f32 * bar_cov;
            let a = bg_cov * 255.0;

            let idx = ((py * size + px) * 4) as usize;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = a.round().clamp(0.0, 255.0) as u8;
        }
    }

    rgba
}

fn write_waveform_ico(path: &PathBuf, size: u32) -> std::io::Result<()> {
    let rgba = generate_icon_rgba(size);
    let xor_size = size * size * 4;
    let and_row_bytes = size.div_ceil(32) * 4;
    let and_size = and_row_bytes * size;
    let dib_size = 40 + xor_size + and_size;

    let mut out = Vec::with_capacity(22 + dib_size as usize);

    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    out.extend_from_slice(&1u16.to_le_bytes()); // count = 1

    // ICONDIRENTRY (16 bytes)
    out.push(if size >= 256 { 0 } else { size as u8 });
    out.push(if size >= 256 { 0 } else { size as u8 });
    out.push(0); // color count
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    out.extend_from_slice(&dib_size.to_le_bytes()); // bytes in res
    out.extend_from_slice(&22u32.to_le_bytes()); // image offset

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    out.extend_from_slice(&(xor_size + and_size).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up BGRA pixel rows
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            out.push(rgba[idx + 2]); // B
            out.push(rgba[idx + 1]); // G
            out.push(rgba[idx]); // R
            out.push(rgba[idx + 3]); // A
        }
    }

    // AND mask (all 0s for 32-bit RGBA alpha transparency)
    out.resize(out.len() + and_size as usize, 0u8);

    let mut file = File::create(path)?;
    file.write_all(&out)?;
    Ok(())
}
