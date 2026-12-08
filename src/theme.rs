use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(0x13, 0x14, 0x19);
pub const CARD_BG: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x26);
pub const CARD_BORDER: Color32 = Color32::from_rgb(0x36, 0x3b, 0x4a);
pub const CARD_BORDER_SOFT: Color32 = Color32::from_rgb(0x24, 0x27, 0x32);
pub const TEXT: Color32 = Color32::from_rgb(0xee, 0xf0, 0xf4);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8b, 0x90, 0xa0);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x5b, 0x5f, 0x6e);
pub const INPUT_BG: Color32 = Color32::from_rgb(0x22, 0x25, 0x2e);
pub const INPUT_BORDER: Color32 = Color32::from_rgb(0x33, 0x37, 0x48);
pub const INPUT_HOVER_BORDER: Color32 = Color32::from_rgb(0x45, 0x4a, 0x5c);
pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x7a, 0x45);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xff, 0x91, 0x66);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0xe8, 0x64, 0x2f);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(0x1a, 0x0f, 0x08);
pub const SUCCESS: Color32 = Color32::from_rgb(0x45, 0xc9, 0x8a);
pub const ERROR: Color32 = Color32::from_rgb(0xef, 0x64, 0x61);
pub const WARNING: Color32 = Color32::from_rgb(0xf2, 0xb1, 0x55);

pub fn apply_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();

    style.text_styles.insert(TextStyle::Body, FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Button, FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
    style.text_styles.insert(TextStyle::Heading, FontId::proportional(20.0));
    style.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));

    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 8.0);
    style.spacing.interact_size.y = 32.0;

    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.panel_fill = BG;
    visuals.window_fill = CARD_BG;
    visuals.window_stroke = Stroke::new(1.0_f32, INPUT_BORDER);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.extreme_bg_color = INPUT_BG;
    visuals.faint_bg_color = Color32::from_rgb(0x26, 0x2a, 0x35);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_TEXT);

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
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.active.corner_radius = CornerRadius::same(9);

    visuals.widgets.open.bg_fill = INPUT_BG;
    visuals.widgets.open.weak_bg_fill = INPUT_BG;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, ACCENT);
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

pub fn paint_line_art_background(painter: &egui::Painter, rect: egui::Rect) {
    painter.rect_filled(rect, 0.0, BG);

    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let step = 36.0f32;
    let nx = (w / step).ceil() as usize;
    let ny = (h / step).ceil() as usize;

    for i in 0..=nx {
        let x = rect.left() + (i as f32) * step;
        let alpha = (8 + (i % 5) * 3) as u8;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            Stroke::new(0.9_f32, Color32::from_rgba_unmultiplied(210, 214, 226, alpha)),
        );
    }

    for j in 0..=ny {
        let y = rect.top() + (j as f32) * step;
        let alpha = (8 + (j % 5) * 3) as u8;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            Stroke::new(0.9_f32, Color32::from_rgba_unmultiplied(210, 214, 226, alpha)),
        );
    }

    // Soft waveform curves in SoundCloud ember orange
    let curves: [(f32, f32, f32, u8); 3] = [
        (0.0, 40.0, 0.20, 55),
        (1.0, 30.0, 0.32, 45),
        (2.0, 22.0, 0.44, 38),
    ];
    for (wave, amp, yfrac, base_a) in curves {
        let stroke = Stroke::new(1.4_f32, Color32::from_rgba_unmultiplied(255, 122, 69, base_a));
        let mut points = Vec::with_capacity((w as usize / 6) + 2);
        let mut x = 0.0f32;
        while x <= w {
            let t = x / w;
            let phase = (t * 3.0 + wave * 0.9).rem_euclid(1.0);
            let yv = rect.top() + h * yfrac + amp * (0.5 - 0.5 * phase);
            points.push(egui::pos2(rect.left() + x, yv));
            x += 6.0;
        }
        painter.add(egui::Shape::line(points, stroke));
    }

    // Subtle edge vignette using a radial mesh
    let center = egui::pos2(rect.left() + w * 0.5, rect.top() + h * 0.35);
    let edge_color = Color32::from_rgba_unmultiplied(0, 0, 0, 65);
    let mut mesh = egui::Mesh::default();
    let idx_center = mesh.vertices.len() as u32;
    mesh.colored_vertex(center, Color32::TRANSPARENT);
    let steps = 24u32;
    let rx = w * 0.85;
    let ry = h * 0.85;
    for k in 0..=steps {
        let ang = (k as f32 / steps as f32) * std::f32::consts::TAU;
        let px = center.x + rx * ang.cos();
        let py = center.y + ry * ang.sin();
        mesh.colored_vertex(egui::pos2(px, py), edge_color);
    }
    for k in 0..steps {
        mesh.add_triangle(idx_center, idx_center + 1 + k, idx_center + 2 + k);
    }
    painter.add(egui::Shape::mesh(mesh));
}
