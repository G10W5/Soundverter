use crate::auth::{detect_firefox_profiles, FirefoxProfile};
use crate::config::{AppSettings, AudioFormat, AuthMode, Mp3Quality};
use crate::soundcloud::{is_playlist_url, is_soundcloud_url};
use crate::theme::{
    apply_theme, generate_icon_rgba, paint_line_art_background, ACCENT, ACCENT_HOVER,
    ACCENT_PRESSED, ACCENT_TEXT, CARD_BG, CARD_BORDER, CARD_BORDER_SOFT, ERROR, INPUT_BG,
    INPUT_BORDER, SUCCESS, TEXT, TEXT_DIM, TEXT_FAINT, WARNING,
};
use crate::worker::{run_conversion, ConversionRequest, WorkerEvent};
use eframe::egui::{
    self, Align, Color32, ComboBox, CornerRadius, FontId, Frame, Key, Layout, Margin, RichText,
    Stroke, TextureHandle, Vec2,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Busy,
    Success,
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AuthSelection {
    None,
    Firefox(usize),
    CookiesFile,
    OAuthToken,
}

pub struct SoundverterApp {
    settings: AppSettings,
    url_input: String,
    firefox_profiles: Vec<FirefoxProfile>,
    cookies_file_buf: PathBuf,
    oauth_token_buf: String,
    auth_sel: AuthSelection,

    busy: bool,
    progress_pct: f32,
    progress_label: String,
    status_text: String,
    status_kind: StatusKind,
    warning_banner: Option<String>,
    last_result_path: Option<PathBuf>,

    started_at: Option<Instant>,
    final_elapsed: Option<Duration>,
    cancel_flag: Option<Arc<AtomicBool>>,
    rx: Option<mpsc::Receiver<WorkerEvent>>,
    logo_texture: Option<TextureHandle>,
    theme_applied: bool,
}

impl SoundverterApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let settings = AppSettings::load();
        let firefox_profiles = detect_firefox_profiles();

        let mut cookies_file_buf = PathBuf::new();
        let mut oauth_token_buf = String::new();
        let auth_sel = match &settings.auth_mode {
            AuthMode::None => AuthSelection::None,
            AuthMode::FirefoxProfile { path, .. } => {
                if let Some(idx) = firefox_profiles.iter().position(|p| &p.path == path) {
                    AuthSelection::Firefox(idx)
                } else {
                    AuthSelection::None
                }
            }
            AuthMode::CookiesFile(p) => {
                cookies_file_buf = p.clone();
                AuthSelection::CookiesFile
            }
            AuthMode::OAuthToken(tok) => {
                oauth_token_buf = tok.clone();
                AuthSelection::OAuthToken
            }
        };

        Self {
            settings,
            url_input: String::new(),
            firefox_profiles,
            cookies_file_buf,
            oauth_token_buf,
            auth_sel,
            busy: false,
            progress_pct: 0.0,
            progress_label: String::new(),
            status_text: "Ready — paste a link above to get started.".to_string(),
            status_kind: StatusKind::Info,
            warning_banner: None,
            last_result_path: None,
            started_at: None,
            final_elapsed: None,
            cancel_flag: None,
            rx: None,
            logo_texture: None,
            theme_applied: false,
        }
    }

    fn sync_auth_mode(&mut self) {
        self.settings.auth_mode = match self.auth_sel {
            AuthSelection::None => AuthMode::None,
            AuthSelection::Firefox(idx) => {
                if let Some(prof) = self.firefox_profiles.get(idx) {
                    AuthMode::FirefoxProfile {
                        name: prof.display_name.clone(),
                        path: prof.path.clone(),
                    }
                } else {
                    AuthMode::None
                }
            }
            AuthSelection::CookiesFile => AuthMode::CookiesFile(self.cookies_file_buf.clone()),
            AuthSelection::OAuthToken => AuthMode::OAuthToken(self.oauth_token_buf.clone()),
        };
    }

    fn poll_worker(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        let mut done = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                WorkerEvent::Progress { percent, label } => {
                    self.progress_pct = percent.clamp(0.0, 100.0);
                    self.progress_label = label;
                }
                WorkerEvent::Status(msg) => {
                    self.status_text = msg;
                    self.status_kind = StatusKind::Busy;
                }
                WorkerEvent::Warning(msg) => {
                    self.warning_banner = Some(msg);
                }
                WorkerEvent::ClientIdUpdated(cid) => {
                    self.settings.cached_client_id = Some(cid);
                    let _ = self.settings.save();
                }
                WorkerEvent::Finished(path) => {
                    self.busy = false;
                    self.progress_pct = 100.0;
                    self.progress_label = "done".to_string();
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("output");
                    self.status_text = format!("Done — saved {name}");
                    self.status_kind = StatusKind::Success;
                    self.last_result_path = Some(path);
                    self.final_elapsed = self.started_at.map(|t| t.elapsed());
                    done = true;
                }
                WorkerEvent::Error(msg) => {
                    self.busy = false;
                    self.progress_label.clear();
                    self.status_text = format!("Error — {msg}");
                    self.status_kind = StatusKind::Error;
                    self.final_elapsed = self.started_at.map(|t| t.elapsed());
                    done = true;
                }
            }
        }
        if done {
            self.rx = None;
            self.cancel_flag = None;
        }
    }

    fn start_conversion(&mut self, playlist: bool) {
        if self.busy {
            return;
        }
        let url = self.url_input.trim().to_string();
        if url.is_empty() {
            self.status_text = "Please paste a SoundCloud URL first.".to_string();
            self.status_kind = StatusKind::Error;
            return;
        }

        self.sync_auth_mode();
        if let AuthMode::CookiesFile(ref p) = self.settings.auth_mode {
            if p.as_os_str().is_empty() || !p.is_file() {
                self.status_text = "Please choose a valid cookies.txt file first.".to_string();
                self.status_kind = StatusKind::Error;
                return;
            }
        }
        if let AuthMode::OAuthToken(ref tok) = self.settings.auth_mode {
            if tok.trim().is_empty() {
                self.status_text = "Please enter an OAuth token or switch Auth mode.".to_string();
                self.status_kind = StatusKind::Error;
                return;
            }
        }

        let _ = self.settings.save();

        self.busy = true;
        self.progress_pct = 0.0;
        self.progress_label.clear();
        self.warning_banner = None;
        self.last_result_path = None;
        self.started_at = Some(Instant::now());
        self.final_elapsed = None;
        let kind = if playlist { "playlist" } else { "track" };
        self.status_text = format!("Starting {kind} conversion…");
        self.status_kind = StatusKind::Busy;

        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        self.cancel_flag = Some(cancel.clone());
        self.rx = Some(rx);

        let req = ConversionRequest {
            url,
            output_dir: self.settings.output_dir.clone(),
            playlist,
            format: self.settings.audio_format,
            quality: self.settings.quality,
            auth_mode: self.settings.auth_mode.clone(),
            cached_client_id: self.settings.cached_client_id.clone(),
            base_overrides: None,
        };

        std::thread::spawn(move || {
            run_conversion(req, cancel, |ev| {
                let _ = tx.send(ev);
            });
        });
    }

    fn cancel_conversion(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
            self.status_text = "Cancelling…".to_string();
            self.status_kind = StatusKind::Warning;
        }
    }

    fn paste_url(&mut self) {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if let Ok(text) = cb.get_text() {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    self.url_input = trimmed.to_string();
                }
            }
        }
    }

    fn copy_display_path(&mut self) {
        let target = self
            .last_result_path
            .as_deref()
            .unwrap_or(&self.settings.output_dir);
        let text = target.display().to_string();
        match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text)) {
            Ok(()) => {
                self.status_text = "Path copied to clipboard.".to_string();
                self.status_kind = StatusKind::Info;
            }
            Err(e) => {
                self.status_text = format!("Could not copy to clipboard: {e}");
                self.status_kind = StatusKind::Warning;
            }
        }
    }

    fn ensure_logo_texture(&mut self, ctx: &egui::Context) -> &TextureHandle {
        self.logo_texture.get_or_insert_with(|| {
            let rgba = generate_icon_rgba(64);
            let image = egui::ColorImage::from_rgba_unmultiplied([64, 64], &rgba);
            ctx.load_texture("soundverter_logo", image, egui::TextureOptions::LINEAR)
        })
    }

    fn elapsed_text(&self) -> String {
        if let Some(d) = self.final_elapsed {
            let secs = d.as_secs();
            return format!("{:02}:{:02}", secs / 60, secs % 60);
        }
        if let Some(start) = self.started_at {
            if self.busy {
                let secs = start.elapsed().as_secs();
                return format!("{:02}:{:02}", secs / 60, secs % 60);
            }
        }
        String::new()
    }
}

impl eframe::App for SoundverterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.theme_applied {
            apply_theme(ctx);
            self.theme_applied = true;
        }

        self.poll_worker();
        if self.busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.settings.window_width = rect.width();
            self.settings.window_height = rect.height();
        }

        let logo_id = self.ensure_logo_texture(ctx).id();

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let full_rect = ui.max_rect();
                paint_line_art_background(ui.painter(), full_rect);

                let card_w = (full_rect.width() - 48.0).clamp(320.0, 640.0);
                let top_pad = ((full_rect.height() - 560.0) * 0.5).clamp(16.0, 48.0);

                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(full_rect), |ui| {
                    ui.add_space(top_pad);
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        Frame::NONE
                            .fill(CARD_BG)
                            .stroke(Stroke::new(1.5_f32, CARD_BORDER))
                            .corner_radius(CornerRadius::same(18))
                            .inner_margin(Margin::symmetric(28, 22))
                            .show(ui, |ui| {
                                ui.set_width(card_w - 56.0);
                                self.render_card_contents(ui, logo_id);
                            });
                    });
                });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        self.sync_auth_mode();
        let _ = self.settings.save();
    }
}

impl SoundverterApp {
    fn render_card_contents(&mut self, ui: &mut egui::Ui, logo_id: egui::TextureId) {
        // Header
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                let avail = ui.available_width();
                let header_w = 185.0;
                ui.add_space(((avail - header_w) * 0.5).max(0.0));
                ui.add(egui::Image::new((logo_id, Vec2::splat(32.0))));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Soundverter")
                        .font(FontId::proportional(21.0))
                        .strong()
                        .color(TEXT),
                );
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Convert SoundCloud tracks or playlists to MP3 or WAV — playlists are bundled into a single ZIP.",
                )
                .color(TEXT_DIM),
            );
        });

        ui.add_space(6.0);
        divider(ui);
        ui.add_space(6.0);

        // SOURCE
        eyebrow(ui, "S O U R C E");
        let mut trigger_enter = false;
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                let paste_w = 64.0;
                let clear_w = if self.url_input.is_empty() { 0.0 } else { 30.0 };
                let edit_w = (ui.available_width() - paste_w - clear_w - 12.0).max(160.0);

                let resp = ui.add_sized(
                    [edit_w, 34.0],
                    egui::TextEdit::singleline(&mut self.url_input)
                        .hint_text("https://soundcloud.com/artist/track   or   …/artist/sets/playlist")
                        .margin(Margin::symmetric(10, 8)),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    trigger_enter = true;
                }

                if !self.url_input.is_empty()
                    && ghost_button(ui, "×", 26.0, 34.0)
                        .on_hover_text("Clear URL")
                        .clicked()
                {
                    self.url_input.clear();
                }

                if ghost_button(ui, "Paste", paste_w, 34.0).clicked() {
                    self.paste_url();
                }
            });
        });

        if trigger_enter && !self.busy && !self.url_input.trim().is_empty() {
            let playlist = is_playlist_url(self.url_input.trim());
            self.start_conversion(playlist);
        }

        let trimmed_url = self.url_input.trim();
        if !trimmed_url.is_empty() {
            if !is_soundcloud_url(trimmed_url) {
                ui.label(
                    RichText::new("This doesn't look like a soundcloud.com link.").color(WARNING),
                );
            } else if is_playlist_url(trimmed_url) {
                ui.label(
                    RichText::new("Looks like a playlist — use \"Convert Playlist (ZIP)\".")
                        .color(ACCENT),
                );
            }
        }

        ui.add_space(6.0);

        // DESTINATION
        eyebrow(ui, "D E S T I N A T I O N");
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                let browse_w = 88.0;
                let path_w = (ui.available_width() - browse_w - 8.0).max(160.0);
                let mut out_str = self.settings.output_dir.display().to_string();
                ui.add_sized(
                    [path_w, 34.0],
                    egui::TextEdit::singleline(&mut out_str)
                        .interactive(false)
                        .text_color(TEXT_DIM)
                        .margin(Margin::symmetric(10, 8)),
                )
                .on_hover_text("Click \"Browse…\" to change this folder.");

                if ghost_button(ui, "Browse…", browse_w, 34.0).clicked() {
                    if let Some(dir) = rfd::FileDialog::new()
                        .set_directory(&self.settings.output_dir)
                        .pick_folder()
                    {
                        self.settings.output_dir = dir;
                        let _ = self.settings.save();
                    }
                }
            });
        });

        ui.add_space(6.0);

        // AUDIO & ACCESS
        eyebrow(ui, "A U D I O   &   A C C E S S");
        ui.add_enabled_ui(!self.busy, |ui| {
            // Format
            ui.horizontal(|ui| {
                ui.add_sized([112.0, 28.0], egui::Label::new(RichText::new("Format").color(TEXT_DIM)));
                ComboBox::from_id_salt("format_combo")
                    .selected_text(self.settings.audio_format.label())
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.settings.audio_format,
                            AudioFormat::Mp3,
                            "MP3",
                        );
                        ui.selectable_value(
                            &mut self.settings.audio_format,
                            AudioFormat::Wav,
                            "WAV",
                        );
                    })
                    .response
                    .on_hover_text("MP3: smaller, configurable bitrate. WAV: uncompressed lossless.");
            });

            // MP3 quality
            let is_mp3 = self.settings.audio_format == AudioFormat::Mp3;
            ui.horizontal(|ui| {
                ui.add_sized(
                    [112.0, 28.0],
                    egui::Label::new(RichText::new("MP3 quality").color(TEXT_DIM)),
                );
                ui.add_enabled_ui(is_mp3, |ui| {
                    let tip = if is_mp3 {
                        "Output MP3 bitrate. Higher = better quality."
                    } else {
                        "Not applicable — WAV is uncompressed and lossless."
                    };
                    ComboBox::from_id_salt("quality_combo")
                        .selected_text(self.settings.quality.label())
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for q in Mp3Quality::all() {
                                ui.selectable_value(&mut self.settings.quality, q, q.label());
                            }
                        })
                        .response
                        .on_hover_text(tip);
                });
            });

            // Browser / Auth
            ui.horizontal(|ui| {
                ui.add_sized(
                    [112.0, 28.0],
                    egui::Label::new(RichText::new("Browser / Auth").color(TEXT_DIM)),
                );
                let sel_label = match self.auth_sel {
                    AuthSelection::None => "None (Public)".to_string(),
                    AuthSelection::Firefox(idx) => self
                        .firefox_profiles
                        .get(idx)
                        .map(|p| format!("Firefox ({})", p.display_name))
                        .unwrap_or_else(|| "None (Public)".to_string()),
                    AuthSelection::CookiesFile => "cookies.txt file…".to_string(),
                    AuthSelection::OAuthToken => "OAuth token".to_string(),
                };
                ComboBox::from_id_salt("auth_combo")
                    .selected_text(sel_label)
                    .width((ui.available_width() - 8.0).max(180.0))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.auth_sel, AuthSelection::None, "None (Public)");
                        for (idx, prof) in self.firefox_profiles.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.auth_sel,
                                AuthSelection::Firefox(idx),
                                format!("Firefox ({})", prof.display_name),
                            );
                        }
                        ui.selectable_value(
                            &mut self.auth_sel,
                            AuthSelection::CookiesFile,
                            "cookies.txt file…",
                        );
                        ui.selectable_value(
                            &mut self.auth_sel,
                            AuthSelection::OAuthToken,
                            "OAuth token",
                        );
                    });
            });

            if self.auth_sel == AuthSelection::CookiesFile {
                ui.horizontal(|ui| {
                    ui.add_space(120.0);
                    let btn_w = 88.0;
                    let edit_w = (ui.available_width() - btn_w - 8.0).max(120.0);
                    let mut p_str = if self.cookies_file_buf.as_os_str().is_empty() {
                        String::new()
                    } else {
                        self.cookies_file_buf.display().to_string()
                    };
                    ui.add_sized(
                        [edit_w, 30.0],
                        egui::TextEdit::singleline(&mut p_str)
                            .interactive(false)
                            .hint_text("Select Netscape cookies.txt…"),
                    );
                    if ghost_button(ui, "Pick file…", btn_w, 30.0).clicked() {
                        if let Some(f) = rfd::FileDialog::new()
                            .add_filter("Cookies text file", &["txt"])
                            .pick_file()
                        {
                            self.cookies_file_buf = f;
                        }
                    }
                });
            } else if self.auth_sel == AuthSelection::OAuthToken {
                ui.horizontal(|ui| {
                    ui.add_space(120.0);
                    let edit_w = ui.available_width().max(140.0);
                    ui.add_sized(
                        [edit_w, 30.0],
                        egui::TextEdit::singleline(&mut self.oauth_token_buf)
                            .password(true)
                            .hint_text("Paste SoundCloud oauth_token cookie value…"),
                    );
                });
            }
        });

        let (auth_hint, auth_hint_color) = match self.auth_sel {
            AuthSelection::None => (
                "No auth selected — SoundCloud may rate-limit or restrict private tracks.",
                WARNING,
            ),
            AuthSelection::Firefox(_) => (
                "Reads soundcloud.com cookies from a safe snapshot of your Firefox profile (Firefox can stay open).",
                TEXT_DIM,
            ),
            AuthSelection::CookiesFile => (
                "Uses soundcloud.com cookies exported in Netscape cookies.txt format.",
                TEXT_DIM,
            ),
            AuthSelection::OAuthToken => (
                "Sends Authorization: OAuth <token> with SoundCloud API v2 requests.",
                TEXT_DIM,
            ),
        };
        ui.label(RichText::new(auth_hint).color(auth_hint_color));

        ui.add_space(10.0);

        // Actions
        let has_url = !self.url_input.trim().is_empty();
        ui.horizontal(|ui| {
            let cancel_w = 92.0;
            let avail = ui.available_width() - cancel_w - 20.0;
            let btn_w = (avail * 0.5).max(120.0);

            ui.add_enabled_ui(has_url && !self.busy, |ui| {
                if accent_button(ui, "Convert Song", btn_w, 36.0).clicked() {
                    self.start_conversion(false);
                }
                if outline_button(ui, "Convert Playlist (ZIP)", btn_w, 36.0, ACCENT)
                    .on_hover_text(
                        "If interrupted (cancelled, closed, or rate-limited), already-converted tracks are kept — re-run the same playlist link to resume.",
                    )
                    .clicked()
                {
                    self.start_conversion(true);
                }
            });

            ui.add_enabled_ui(self.busy, |ui| {
                if outline_button(ui, "Cancel", cancel_w, 36.0, ERROR).clicked() {
                    self.cancel_conversion();
                }
            });
        });

        ui.add_space(8.0);

        // Progress + elapsed timer
        ui.horizontal(|ui| {
            let timer_w = 50.0;
            let bar_w = (ui.available_width() - timer_w - 8.0).max(120.0);
            let bar_text = if self.progress_label.is_empty() {
                String::new()
            } else {
                format!("{:.0}%  ·  {}", self.progress_pct, self.progress_label)
            };
            draw_progress_bar(ui, bar_w, 22.0, self.progress_pct / 100.0, &bar_text);

            ui.add_sized(
                [timer_w, 22.0],
                egui::Label::new(
                    RichText::new(self.elapsed_text())
                        .monospace()
                        .color(TEXT_FAINT),
                ),
            );
        });

        let status_color = match self.status_kind {
            StatusKind::Info => TEXT_DIM,
            StatusKind::Busy => ACCENT,
            StatusKind::Success => SUCCESS,
            StatusKind::Error => ERROR,
            StatusKind::Warning => WARNING,
        };
        ui.label(RichText::new(&self.status_text).color(status_color));

        if let Some(warn) = &self.warning_banner {
            ui.label(RichText::new(warn).color(WARNING));
        }

        ui.add_space(6.0);
        divider(ui);
        ui.add_space(4.0);

        // Footer
        ui.horizontal(|ui| {
            let dir_exists = self.settings.output_dir.is_dir();
            ui.add_enabled_ui(dir_exists, |ui| {
                if ghost_button(ui, "Open Folder", 104.0, 32.0).clicked() {
                    let _ = open::that(&self.settings.output_dir);
                }
            });
            if ghost_button(ui, "Copy Path", 92.0, 32.0).clicked() {
                self.copy_display_path();
            }

            let display_target = self
                .last_result_path
                .as_deref()
                .unwrap_or(&self.settings.output_dir);
            let full_str = display_target.display().to_string();
            let elided = elide_path(&full_str, 42);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(elided)
                        .monospace()
                        .color(TEXT_FAINT),
                )
                .on_hover_text(full_str);
            });
        });
    }
}

fn eyebrow(ui: &mut egui::Ui, label: &str) {
    ui.label(
        RichText::new(label)
            .font(FontId::proportional(11.0))
            .strong()
            .color(TEXT_FAINT),
    );
}

fn divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter()
        .line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0_f32, CARD_BORDER_SOFT));
}

fn accent_button(ui: &mut egui::Ui, label: &str, w: f32, h: f32) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if !enabled {
            Color32::from_rgb(0x3c, 0x3f, 0x4a)
        } else if resp.is_pointer_button_down_on() {
            ACCENT_PRESSED
        } else if resp.hovered() {
            ACCENT_HOVER
        } else {
            ACCENT
        };
        let fg = if enabled {
            ACCENT_TEXT
        } else {
            Color32::from_rgb(0x76, 0x7b, 0x8c)
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(9), fill);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            FontId::proportional(13.0),
            fg,
        );
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn outline_button(
    ui: &mut egui::Ui,
    label: &str,
    w: f32,
    h: f32,
    color: Color32,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, stroke_col, fg) = if !enabled {
            (
                Color32::TRANSPARENT,
                Color32::from_rgb(0x3c, 0x3f, 0x4a),
                Color32::from_rgb(0x76, 0x7b, 0x8c),
            )
        } else if resp.is_pointer_button_down_on() {
            (
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 60),
                color,
                color,
            )
        } else if resp.hovered() {
            (
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 35),
                color,
                color,
            )
        } else {
            (Color32::TRANSPARENT, color, color)
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(9),
            fill,
            Stroke::new(1.5_f32, stroke_col),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            FontId::proportional(13.0),
            fg,
        );
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn ghost_button(ui: &mut egui::Ui, label: &str, w: f32, h: f32) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, stroke_col, fg) = if !enabled {
            (
                Color32::TRANSPARENT,
                CARD_BORDER_SOFT,
                Color32::from_rgb(0x56, 0x5b, 0x6a),
            )
        } else if resp.hovered() {
            (
                Color32::from_rgb(0x26, 0x2a, 0x35),
                Color32::from_rgb(0x45, 0x4a, 0x5c),
                TEXT,
            )
        } else {
            (Color32::TRANSPARENT, INPUT_BORDER, TEXT_DIM)
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(9),
            fill,
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            FontId::proportional(13.0),
            fg,
        );
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn draw_progress_bar(ui: &mut egui::Ui, w: f32, h: f32, frac: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(9),
            INPUT_BG,
            Stroke::new(1.0_f32, INPUT_BORDER),
            egui::StrokeKind::Inside,
        );
        let f = frac.clamp(0.0, 1.0);
        if f > 0.0 {
            let fill_rect = egui::Rect::from_min_max(
                rect.min + Vec2::splat(1.0),
                egui::pos2(
                    rect.left() + 1.0 + (rect.width() - 2.0) * f,
                    rect.bottom() - 1.0,
                ),
            );
            painter.rect_filled(fill_rect, CornerRadius::same(8), ACCENT);
        }
        if !text.is_empty() {
            let text_col = if f > 0.52 { ACCENT_TEXT } else { TEXT_DIM };
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                FontId::monospace(12.5),
                text_col,
            );
        }
    }
}

fn elide_path(path: &str, max_chars: usize) -> String {
    let count = path.chars().count();
    if count <= max_chars {
        return path.to_string();
    }
    let tail: String = path
        .chars()
        .rev()
        .take(max_chars.saturating_sub(1))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}
