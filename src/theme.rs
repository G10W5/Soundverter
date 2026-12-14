use crate::source::Platform;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shape, Stroke,
    TextStyle,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x11, 0x13, 0x18);
pub const CARD_BG: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x26);
pub const CARD_BORDER: Color32 = Color32::from_rgb(0x36, 0x3b, 0x4a);
pub const CARD_BORDER_SOFT: Color32 = Color32::from_rgb(0x25, 0x29, 0x35);
pub const TEXT: Color32 = Color32::from_rgb(0xf0, 0xf2, 0xf6);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x98, 0x9d, 0xae);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x6b, 0x71, 0x84);
pub const INPUT_BG: Color32 = Color32::from_rgb(0x22, 0x25, 0x2f);
pub const INPUT_BORDER: Color32 = Color32::from_rgb(0x34, 0x39, 0x4b);
pub const INPUT_HOVER_BORDER: Color32 = Color32::from_rgb(0x4a, 0x50, 0x64);

pub const DISABLED_BG: Color32 = Color32::from_rgb(0x28, 0x2c, 0x37);
pub const DISABLED_BORDER: Color32 = Color32::from_rgb(0x3a, 0x3f, 0x4f);
pub const DISABLED_TEXT: Color32 = Color32::from_rgb(0x8d, 0x93, 0xa6);

pub const SC_ACCENT: Color32 = Color32::from_rgb(0xff, 0x7a, 0x45);
pub const YT_ACCENT: Color32 = Color32::from_rgb(0xff, 0x47, 0x57);
pub const YTM_ACCENT: Color32 = Color32::from_rgb(0xff, 0x4f, 0x79);

pub const ACCENT: Color32 = SC_ACCENT;
pub const ACCENT_TEXT_DARK: Color32 = Color32::from_rgb(0x18, 0x0e, 0x08);
pub const ACCENT_TEXT_LIGHT: Color32 = Color32::from_rgb(0xfc, 0xfd, 0xff);
pub const SUCCESS: Color32 = Color32::from_rgb(0x45, 0xc9, 0x8a);
pub const ERROR: Color32 = Color32::from_rgb(0xef, 0x64, 0x61);
pub const WARNING: Color32 = Color32::from_rgb(0xf2, 0xb1, 0x55);

pub fn platform_accent(platform: Option<Platform>) -> Color32 {
    match platform {
        Some(Platform::YouTube) => YT_ACCENT,
        Some(Platform::YouTubeMusic) => YTM_ACCENT,
        Some(Platform::SoundCloud) | None => SC_ACCENT,
    }
}

pub fn accent_contrast_text(bg: Color32) -> Color32 {
    let luma = 0.2126 * (bg.r() as f32 / 255.0)
        + 0.7152 * (bg.g() as f32 / 255.0)
        + 0.0722 * (bg.b() as f32 / 255.0);
    if luma > 0.43 {
        ACCENT_TEXT_DARK
    } else {
        ACCENT_TEXT_LIGHT
    }
}

pub fn lighten_color(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgb(
        c.r().saturating_add(delta),
        c.g().saturating_add(delta),
        c.b().saturating_add(delta),
    )
}

pub fn darken_color(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgb(
        c.r().saturating_sub(delta),
        c.g().saturating_sub(delta),
        c.b().saturating_sub(delta),
    )
}

pub fn semibold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let reg_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        "C:\\Windows\\Fonts\\segoeui.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/SFNS.ttf",
        #[cfg(target_os = "linux")]
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let bold_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        "C:\\Windows\\Fonts\\seguisb.ttf",
        #[cfg(target_os = "windows")]
        "C:\\Windows\\Fonts\\segoeuib.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/SFNS.ttf",
        #[cfg(target_os = "linux")]
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ];
    let mono_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        "C:\\Windows\\Fonts\\consola.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/Menlo.ttc",
        #[cfg(target_os = "linux")]
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];

    if let Some(bytes) = load_first_font(reg_candidates) {
        fonts
            .font_data
            .insert("os_regular".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "os_regular".into());
        }
    }

    let mut semibold_list = Vec::new();
    if let Some(bytes) = load_first_font(bold_candidates) {
        fonts
            .font_data
            .insert("os_semibold".into(), Arc::new(FontData::from_owned(bytes)));
        semibold_list.push("os_semibold".into());
    }
    if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
        for fallback in prop {
            semibold_list.push(fallback.clone());
        }
    }
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), semibold_list);

    if let Some(bytes) = load_first_font(mono_candidates) {
        fonts
            .font_data
            .insert("os_mono".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
            list.insert(0, "os_mono".into());
        }
    }

    ctx.set_fonts(fonts);
}

fn load_first_font(paths: &[&str]) -> Option<Vec<u8>> {
    for p in paths {
        if let Ok(bytes) = std::fs::read(p) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

pub fn apply_theme(ctx: &egui::Context, accent: Color32) {
    let mut style = (*ctx.style()).clone();

    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.5));
    style
        .text_styles
        .insert(TextStyle::Heading, semibold_font(22.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.5));

    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.interact_size.y = 32.0;

    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.panel_fill = BG;
    visuals.window_fill = CARD_BG;
    visuals.window_stroke = Stroke::new(1.0_f32, INPUT_BORDER);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.extreme_bg_color = INPUT_BG;
    visuals.faint_bg_color = Color32::from_rgb(0x26, 0x2a, 0x35);
    visuals.selection.bg_fill = accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, accent_contrast_text(accent));

    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.weak_bg_fill = INPUT_BG;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, INPUT_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(9);

    visuals.widgets.inactive.bg_fill = INPUT_BG;
    visuals.widgets.inactive.weak_bg_fill = INPUT_BG;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.5_f32, INPUT_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(9);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x28, 0x2c, 0x38);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x28, 0x2c, 0x38);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.5_f32, INPUT_HOVER_BORDER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(9);

    visuals.widgets.active.bg_fill = Color32::from_rgb(0x2c, 0x31, 0x3f);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x2c, 0x31, 0x3f);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.active.corner_radius = CornerRadius::same(9);

    visuals.widgets.open.bg_fill = INPUT_BG;
    visuals.widgets.open.weak_bg_fill = INPUT_BG;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.open.corner_radius = CornerRadius::same(9);

    style.visuals = visuals;
    ctx.set_style(style);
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

pub fn generate_icon_rgba(size: u32) -> Vec<u8> {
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

pub fn card_shadow_shapes(card_rect: egui::Rect) -> Vec<Shape> {
    let layers: [(f32, f32, u8, u8); 4] = [
        (2.0, 4.0, 20, 45),
        (5.0, 8.0, 22, 30),
        (9.0, 12.0, 25, 18),
        (14.0, 16.0, 28, 10),
    ];
    layers
        .into_iter()
        .map(|(expand, dy, radius, alpha)| {
            let r = card_rect
                .expand(expand)
                .translate(egui::vec2(0.0, dy));
            Shape::rect_filled(
                r,
                CornerRadius::same(radius),
                Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
            )
        })
        .collect()
}

pub fn paint_line_art_background(painter: &egui::Painter, rect: egui::Rect, accent: Color32) {
    painter.rect_filled(rect, 0.0, BG);

    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let step = 36.0f32;
    let nx = (w / step).ceil() as usize;
    let ny = (h / step).ceil() as usize;

    for i in 0..=nx {
        let x = rect.left() + (i as f32) * step;
        let alpha = (5 + (i % 5)) as u8;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(210, 214, 226, alpha)),
        );
    }

    for j in 0..=ny {
        let y = rect.top() + (j as f32) * step;
        let alpha = (5 + (j % 5)) as u8;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(210, 214, 226, alpha)),
        );
    }

    // Subtle ambient accent aura behind the floating card
    let center = egui::pos2(rect.left() + w * 0.5, rect.top() + h * 0.45);
    let aura_center = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 18);
    let mut aura = egui::Mesh::default();
    let idx_c = aura.vertices.len() as u32;
    aura.colored_vertex(center, aura_center);
    let steps = 32u32;
    let arx = (w * 0.42).max(240.0);
    let ary = (h * 0.42).max(240.0);
    for k in 0..=steps {
        let ang = (k as f32 / steps as f32) * std::f32::consts::TAU;
        aura.colored_vertex(
            egui::pos2(center.x + arx * ang.cos(), center.y + ary * ang.sin()),
            Color32::TRANSPARENT,
        );
    }
    for k in 0..steps {
        aura.add_triangle(idx_c, idx_c + 1 + k, idx_c + 2 + k);
    }
    painter.add(Shape::mesh(aura));

    // Smooth harmonic layered sine waves with glow + crisp core
    let waves: [(f32, f32, f32, f32, u8); 3] = [
        (1.6, 0.2, 26.0, 0.24, 65),
        (2.3, 1.8, 19.0, 0.36, 48),
        (1.2, 3.3, 14.0, 0.48, 36),
    ];
    for (freq, phase, amp, yfrac, core_a) in waves {
        let mut pts = Vec::with_capacity((w as usize / 4) + 2);
        let mut x = 0.0f32;
        while x <= w {
            let t = x / w;
            let harmonic = (t * freq * std::f32::consts::TAU + phase).sin()
                + 0.32 * (t * freq * 2.0 * std::f32::consts::TAU + phase * 1.7).sin();
            let yv = rect.top() + h * yfrac + amp * harmonic;
            pts.push(egui::pos2(rect.left() + x, yv));
            x += 4.0;
        }
        painter.add(Shape::line(
            pts.clone(),
            Stroke::new(
                5.0_f32,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), core_a / 4),
            ),
        ));
        painter.add(Shape::line(
            pts,
            Stroke::new(
                1.35_f32,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), core_a),
            ),
        ));
    }

    // Soft edge vignette
    let v_center = egui::pos2(rect.left() + w * 0.5, rect.top() + h * 0.38);
    let edge_color = Color32::from_rgba_unmultiplied(0, 0, 0, 72);
    let mut mesh = egui::Mesh::default();
    let idx_center = mesh.vertices.len() as u32;
    mesh.colored_vertex(v_center, Color32::TRANSPARENT);
    let rx = w * 0.85;
    let ry = h * 0.85;
    for k in 0..=steps {
        let ang = (k as f32 / steps as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(
            egui::pos2(v_center.x + rx * ang.cos(), v_center.y + ry * ang.sin()),
            edge_color,
        );
    }
    for k in 0..steps {
        mesh.add_triangle(idx_center, idx_center + 1 + k, idx_center + 2 + k);
    }
    painter.add(Shape::mesh(mesh));
}
