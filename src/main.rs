#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use soundverter::app::SoundverterApp;
use soundverter::config::AppSettings;
use soundverter::theme::{configure_fonts, generate_icon_rgba};
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    let settings = AppSettings::load();
    let rgba = generate_icon_rgba(64);
    let icon = Arc::new(egui::IconData {
        rgba,
        width: 64,
        height: 64,
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Soundverter")
            .with_inner_size([settings.window_width, settings.window_height])
            .with_min_inner_size([660.0, 600.0])
            .with_icon(icon),
        ..Default::default()
    };

    eframe::run_native(
        "Soundverter",
        options,
        Box::new(|cc| {
            configure_fonts(&cc.egui_ctx);
            Ok(Box::new(SoundverterApp::new(cc)))
        }),
    )
}
