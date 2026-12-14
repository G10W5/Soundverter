use crate::auth::{detect_firefox_profiles, FirefoxProfile};
use crate::config::{AppSettings, AudioFormat, AuthMode, Mp3Quality};
use crate::source::{parse_url, ParsedUrl, Platform};
use crate::theme::{
    accent_contrast_text, apply_theme, card_shadow_shapes, darken_color, generate_icon_rgba,
    lighten_color, paint_line_art_background, platform_accent, semibold_font, CARD_BG,
    CARD_BORDER, CARD_BORDER_SOFT, DISABLED_BG, DISABLED_BORDER, DISABLED_TEXT, ERROR, INPUT_BG,
    INPUT_BORDER, SUCCESS, TEXT, TEXT_DIM, TEXT_FAINT, WARNING,
};
use crate::worker::{run_conversion, ConversionRequest, WorkerEvent};
use eframe::egui::{
    self, Align, Color32, ComboBox, CornerRadius, FontId, Frame, Key, Layout, Margin, RichText,
    Shape, Stroke, TextureHandle, Vec2,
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

    activity_log: Vec<String>,
    show_log: bool,

    started_at: Option<Instant>,
    final_elapsed: Option<Duration>,
    cancel_flag: Option<Arc<AtomicBool>>,
    rx: Option<mpsc::Receiver<WorkerEvent>>,
    logo_texture: Option<TextureHandle>,
    last_theme_accent: Option<Color32>,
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
            status_text: "Ready — paste a SoundCloud, YouTube, or YouTube Music link above.".to_string(),
            status_kind: StatusKind::Info,
            warning_banner: None,
            last_result_path: None,
            activity_log: Vec::new(),
            show_log: false,
            started_at: None,
            final_elapsed: None,
            cancel_flag: None,
            rx: None,
            logo_texture: None,
            last_theme_accent: None,
        }
    }

    fn push_log(&mut self, msg: String) {
        if self.activity_log.len() >= 400 {
            self.activity_log.remove(0);
        }
        self.activity_log.push(msg);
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
        let mut pending = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            pending.push(ev);
        }

        for ev in pending {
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
                    self.push_log(format!("WARN: {msg}"));
                    self.warning_banner = Some(msg);
                }
                WorkerEvent::Log(line) => {
                    self.push_log(line);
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
                    self.push_log(format!("ERROR: {msg}"));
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
            self.status_text = "Please paste a SoundCloud or YouTube URL first.".to_string();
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
            yt_base_overrides: None,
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
            self.push_log("Cancellation requested…".to_string());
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
        "00:00".to_string()
    }
}

impl eframe::App for SoundverterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let parsed = parse_url(self.url_input.trim());
        let active_platform = parsed.as_ref().map(|p| p.platform());
        let accent = platform_accent(active_platform);

        if self.last_theme_accent != Some(accent) {
            apply_theme(ctx, accent);
            self.last_theme_accent = Some(accent);
        }

        self.poll_worker();
        if self.busy {
            ctx.request_repaint_after(Duration::from_millis(100));
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.cancel_conversion();
            }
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
                paint_line_art_background(ui.painter(), full_rect, accent);

                let card_w = (full_rect.width() - 48.0).clamp(360.0, 680.0);
                let est_h = if self.show_log { 740.0 } else { 615.0 };
                let top_pad = ((full_rect.height() - est_h) * 0.5).max(16.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(top_pad);
                        ui.with_layout(Layout::top_down(Align::Center), |ui| {
                            let shadow_idx = ui.painter().add(Shape::Noop);
                            let card_resp = Frame::NONE
                                .fill(CARD_BG)
                                .stroke(Stroke::new(1.5_f32, CARD_BORDER))
                                .corner_radius(CornerRadius::same(18))
                                .inner_margin(Margin::symmetric(28, 22))
                                .show(ui, |ui| {
                                    ui.set_width(card_w - 56.0);
                                    ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                                        self.render_card_contents(
                                            ui,
                                            logo_id,
                                            parsed.as_ref(),
                                            accent,
                                        );
                                    });
                                });
                            ui.painter().set(
                                shadow_idx,
                                Shape::Vec(card_shadow_shapes(card_resp.response.rect)),
                            );
                        });
                        ui.add_space(16.0);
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
    fn render_card_contents(
        &mut self,
        ui: &mut egui::Ui,
        logo_id: egui::TextureId,
        parsed: Option<&ParsedUrl>,
        accent: Color32,
    ) {
        let active_platform = parsed.map(|p| p.platform());

        // Centered header
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                let avail = ui.available_width();
                let header_w = 224.0;
                ui.add_space(((avail - header_w) * 0.5).max(0.0));
                ui.add(egui::Image::new((logo_id, Vec2::splat(34.0))));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Soundverter")
                        .font(semibold_font(22.0))
                        .color(TEXT),
                );
                pill_badge(
                    ui,
                    "v1.1",
                    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 28),
                    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 110),
                    accent,
                );
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(
                    "Convert SoundCloud, YouTube & YouTube Music tracks or playlists to MP3 or WAV.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(6.0);

            // Platform indicator chips
            ui.horizontal(|ui| {
                let avail = ui.available_width();
                let chips_w = 290.0;
                ui.add_space(((avail - chips_w) * 0.5).max(0.0));
                platform_chip(ui, "SoundCloud", active_platform == Some(Platform::SoundCloud), platform_accent(Some(Platform::SoundCloud)));
                platform_chip(ui, "YouTube", active_platform == Some(Platform::YouTube), platform_accent(Some(Platform::YouTube)));
                platform_chip(ui, "YouTube Music", active_platform == Some(Platform::YouTubeMusic), platform_accent(Some(Platform::YouTubeMusic)));
            });
        });

        ui.add_space(8.0);
        divider(ui);
        ui.add_space(8.0);

        // SOURCE
        eyebrow(ui, "S O U R C E");
        let mut trigger_enter = false;
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                let paste_w = 68.0;
                let clear_w = if self.url_input.is_empty() { 0.0 } else { 32.0 };
                let edit_w = (ui.available_width() - paste_w - clear_w - 12.0).max(160.0);

                let resp = ui.add_sized(
                    [edit_w, 36.0],
                    egui::TextEdit::singleline(&mut self.url_input)
                        .hint_text("https://soundcloud.com/...  or  https://youtube.com/watch?v=...  or  music.youtube.com/...")
                        .margin(Margin::symmetric(10, 9)),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    trigger_enter = true;
                }

                if !self.url_input.is_empty()
                    && ghost_button(ui, "×", 28.0, 36.0)
                        .on_hover_text("Clear URL")
                        .clicked()
                {
                    self.url_input.clear();
                }

                if ghost_button(ui, "Paste", paste_w, 36.0)
                    .on_hover_text("Paste URL from clipboard")
                    .clicked()
                {
                    self.paste_url();
                }
            });
        });

        if trigger_enter && !self.busy && !self.url_input.trim().is_empty() {
            let playlist = parsed.map(|p| p.is_playlist_primary()).unwrap_or(false);
            self.start_conversion(playlist);
        }

        // Live Detection Row
        let trimmed_url = self.url_input.trim();
        ui.horizontal(|ui| {
            if trimmed_url.is_empty() {
                ui.label(
                    RichText::new(
                        "Supports tracks, Shorts, albums, playlists & mixes from SoundCloud, YouTube, and YouTube Music.",
                    )
                    .font(FontId::proportional(12.0))
                    .color(TEXT_FAINT),
                );
            } else if let Some(p) = parsed {
                pill_badge(
                    ui,
                    p.kind_badge(),
                    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 30),
                    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 140),
                    accent,
                );
                let guidance = match p {
                    ParsedUrl::YouTubeVideoInPlaylist { .. } => {
                        "Contains both a track and a playlist — choose Convert Song or Convert Playlist (ZIP)."
                    }
                    _ if p.is_playlist_primary() => {
                        "Bundles all tracks into a resume-safe ZIP archive."
                    }
                    _ => "Press Enter or click Convert Song to download.",
                };
                ui.label(
                    RichText::new(guidance)
                        .font(FontId::proportional(12.5))
                        .color(TEXT_DIM),
                );
            } else {
                pill_badge(
                    ui,
                    "Unrecognized URL",
                    Color32::from_rgba_unmultiplied(WARNING.r(), WARNING.g(), WARNING.b(), 28),
                    Color32::from_rgba_unmultiplied(WARNING.r(), WARNING.g(), WARNING.b(), 130),
                    WARNING,
                );
                ui.label(
                    RichText::new("Use a soundcloud.com, youtube.com, youtu.be, or music.youtube.com link.")
                        .font(FontId::proportional(12.5))
                        .color(WARNING),
                );
            }
        });

        ui.add_space(6.0);

        // DESTINATION
        eyebrow(ui, "D E S T I N A T I O N");
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                let browse_w = 90.0;
                let path_w = (ui.available_width() - browse_w - 8.0).max(160.0);
                let mut out_str = self.settings.output_dir.display().to_string();
                ui.add_sized(
                    [path_w, 34.0],
                    egui::TextEdit::singleline(&mut out_str)
                        .interactive(false)
                        .text_color(TEXT_DIM)
                        .margin(Margin::symmetric(10, 8)),
                )
                .on_hover_text("Click \"Browse…\" to change output folder.");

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

        // AUDIO (Segmented Toggle Controls)
        eyebrow(ui, "A U D I O");
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Format").color(TEXT_DIM));
                ui.add_space(4.0);
                segmented_pair(
                    ui,
                    &mut self.settings.audio_format,
                    [(AudioFormat::Mp3, "MP3"), (AudioFormat::Wav, "WAV")],
                    accent,
                );

                ui.add_space(16.0);
                ui.label(RichText::new("Quality").color(TEXT_DIM));
                ui.add_space(4.0);
                if self.settings.audio_format == AudioFormat::Mp3 {
                    segmented_quality(ui, &mut self.settings.quality, accent);
                } else {
                    pill_badge(
                        ui,
                        "Lossless 16-bit PCM",
                        INPUT_BG,
                        INPUT_BORDER,
                        TEXT_DIM,
                    );
                }
            });
        });

        ui.add_space(6.0);

        // ACCESS (OPTIONAL)
        eyebrow(ui, "A C C E S S  ( O P T I O N A L )");
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [110.0, 28.0],
                    egui::Label::new(RichText::new("Cookies / Auth").color(TEXT_DIM)),
                );
                let sel_label = match self.auth_sel {
                    AuthSelection::None => "None (Public)".to_string(),
                    AuthSelection::Firefox(idx) => self
                        .firefox_profiles
                        .get(idx)
                        .map(|p| format!("Firefox ({})", p.display_name))
                        .unwrap_or_else(|| "None (Public)".to_string()),
                    AuthSelection::CookiesFile => "cookies.txt file…".to_string(),
                    AuthSelection::OAuthToken => "SoundCloud OAuth token".to_string(),
                };
                ComboBox::from_id_salt("auth_combo")
                    .selected_text(sel_label)
                    .width((ui.available_width() - 4.0).max(200.0))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.auth_sel,
                            AuthSelection::None,
                            "None (Public)",
                        );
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
                            "SoundCloud OAuth token",
                        );
                    });
            });

            if self.auth_sel == AuthSelection::CookiesFile {
                ui.horizontal(|ui| {
                    ui.add_space(118.0);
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
                    ui.add_space(118.0);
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

        let auth_hint = match self.auth_sel {
            AuthSelection::None => {
                "Optional — add Firefox cookies or cookies.txt for private playlists, Go+, or age-restricted YouTube videos."
            }
            AuthSelection::Firefox(_) => {
                "Reads soundcloud.com & youtube.com cookies safely from a snapshot of your Firefox profile (Firefox can stay open)."
            }
            AuthSelection::CookiesFile => {
                "Uses soundcloud.com & youtube.com cookies exported in Netscape cookies.txt format."
            }
            AuthSelection::OAuthToken => {
                "Sends Authorization: OAuth <token> for SoundCloud requests (YouTube uses public InnerTube)."
            }
        };
        ui.label(
            RichText::new(auth_hint)
                .font(FontId::proportional(12.0))
                .color(TEXT_DIM),
        );

        ui.add_space(10.0);

        // Smart Actions
        let url_nonempty = !trimmed_url.is_empty();
        let can_song = !self.busy
            && parsed
                .map(|p| p.supports_single())
                .unwrap_or(url_nonempty);
        let can_playlist = !self.busy
            && parsed
                .map(|p| p.supports_playlist())
                .unwrap_or(url_nonempty);
        let promote_playlist = parsed.is_some_and(|p| p.is_playlist_primary());

        ui.horizontal(|ui| {
            let cancel_w = 92.0;
            let avail = ui.available_width() - cancel_w - 20.0;
            let btn_w = (avail * 0.5).max(120.0);

            ui.add_enabled_ui(can_song, |ui| {
                let clicked = if promote_playlist {
                    outline_button(ui, "Convert Song", btn_w, 38.0, accent).clicked()
                } else {
                    accent_button(ui, "Convert Song", btn_w, 38.0, accent).clicked()
                };
                if clicked {
                    self.start_conversion(false);
                }
            });

            ui.add_enabled_ui(can_playlist, |ui| {
                let resp = if promote_playlist {
                    accent_button(ui, "Convert Playlist (ZIP)", btn_w, 38.0, accent)
                } else {
                    outline_button(ui, "Convert Playlist (ZIP)", btn_w, 38.0, accent)
                }
                .on_hover_text(
                    "Downloads all tracks into a ZIP archive. Progress is saved per track so interrupted runs can resume seamlessly.",
                );
                if resp.clicked() {
                    self.start_conversion(true);
                }
            });

            ui.add_enabled_ui(self.busy, |ui| {
                if outline_button(ui, "Cancel", cancel_w, 38.0, ERROR)
                    .on_hover_text("Cancel active conversion (Esc)")
                    .clicked()
                {
                    self.cancel_conversion();
                }
            });
        });

        ui.add_space(8.0);

        // Progress bar + live timer
        ui.horizontal(|ui| {
            let timer_w = 50.0;
            let bar_w = (ui.available_width() - timer_w - 8.0).max(120.0);
            let bar_text = if self.progress_label.is_empty() {
                String::new()
            } else {
                format!("{:.0}%  ·  {}", self.progress_pct, self.progress_label)
            };
            draw_progress_bar(ui, bar_w, 24.0, self.progress_pct / 100.0, &bar_text, accent);

            let timer_color = if self.busy { TEXT_DIM } else { TEXT_FAINT };
            ui.add_sized(
                [timer_w, 24.0],
                egui::Label::new(
                    RichText::new(self.elapsed_text())
                        .monospace()
                        .color(timer_color),
                ),
            );
        });

        // Status row + Activity Log toggle
        let status_color = match self.status_kind {
            StatusKind::Info => TEXT_DIM,
            StatusKind::Busy => accent,
            StatusKind::Success => SUCCESS,
            StatusKind::Error => ERROR,
            StatusKind::Warning => WARNING,
        };
        ui.horizontal(|ui| {
            let log_btn_w = 78.0;
            let status_w = (ui.available_width() - log_btn_w - 8.0).max(160.0);
            ui.allocate_ui_with_layout(
                Vec2::new(status_w, 22.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(egui::Label::new(RichText::new(&self.status_text).color(status_color)).wrap());
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let log_lbl = format!("Log ({})", self.activity_log.len());
                if ghost_button(ui, &log_lbl, log_btn_w, 24.0).clicked() {
                    self.show_log = !self.show_log;
                }
            });
        });

        if let Some(warn) = &self.warning_banner {
            ui.label(
                RichText::new(warn)
                    .font(FontId::proportional(12.5))
                    .color(WARNING),
            );
        }

        if self.show_log {
            ui.add_space(4.0);
            Frame::NONE
                .fill(INPUT_BG)
                .stroke(Stroke::new(1.0_f32, INPUT_BORDER))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Activity Log")
                                .font(FontId::proportional(11.5))
                                .color(TEXT_FAINT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ghost_button(ui, "Clear", 54.0, 20.0).clicked() {
                                self.activity_log.clear();
                            }
                        });
                    });
                    egui::ScrollArea::vertical()
                        .max_height(96.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            if self.activity_log.is_empty() {
                                ui.label(
                                    RichText::new("No activity recorded yet.")
                                        .monospace()
                                        .font(FontId::monospace(11.5))
                                        .color(TEXT_FAINT),
                                );
                            } else {
                                for entry in &self.activity_log {
                                    ui.label(
                                        RichText::new(entry)
                                            .monospace()
                                            .font(FontId::monospace(11.5))
                                            .color(TEXT_DIM),
                                    );
                                }
                            }
                        });
                });
        }

        ui.add_space(6.0);
        divider(ui);
        ui.add_space(5.0);

        // Footer
        ui.horizontal(|ui| {
            let dir_exists = self.settings.output_dir.is_dir();
            ui.add_enabled_ui(dir_exists, |ui| {
                if ghost_button(ui, "Open Folder", 102.0, 32.0).clicked() {
                    let _ = open::that(&self.settings.output_dir);
                }
            });
            if ghost_button(ui, "Copy Path", 88.0, 32.0).clicked() {
                self.copy_display_path();
            }
            if let Some(ref res_path) = self.last_result_path {
                if res_path.exists() && outline_button(ui, "Open File", 88.0, 32.0, accent).clicked() {
                    let _ = open::that(res_path);
                }
            }

            let display_target = self
                .last_result_path
                .as_deref()
                .unwrap_or(&self.settings.output_dir);
            let full_str = display_target.display().to_string();
            let elided = elide_path(&full_str, 38);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(elided).monospace().color(TEXT_FAINT))
                    .on_hover_text(full_str);
            });
        });
    }
}

fn eyebrow(ui: &mut egui::Ui, label: &str) {
    ui.label(
        RichText::new(label)
            .font(semibold_font(11.0))
            .color(TEXT_FAINT),
    );
}

fn divider(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(1.0_f32, CARD_BORDER_SOFT),
    );
}

fn pill_badge(ui: &mut egui::Ui, label: &str, fill: Color32, border: Color32, fg: Color32) {
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label).font(semibold_font(11.5)).color(fg));
        });
}

fn platform_chip(ui: &mut egui::Ui, label: &str, active: bool, accent: Color32) {
    let (fill, border, fg) = if active {
        (
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 34),
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 150),
            accent,
        )
    } else {
        (INPUT_BG, CARD_BORDER_SOFT, TEXT_FAINT)
    };
    pill_badge(ui, label, fill, border, fg);
}

fn segmented_pair<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: [(T, &str); 2],
    accent: Color32,
) {
    Frame::NONE
        .fill(INPUT_BG)
        .stroke(Stroke::new(1.0_f32, INPUT_BORDER))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (opt, label) in options {
                    let selected = *value == opt;
                    if segment_btn(ui, label, 54.0, 26.0, selected, accent).clicked() {
                        *value = opt;
                    }
                }
            });
        });
}

fn segmented_quality(ui: &mut egui::Ui, value: &mut Mp3Quality, accent: Color32) {
    let opts = [
        (Mp3Quality::K128, "128"),
        (Mp3Quality::K192, "192"),
        (Mp3Quality::K256, "256"),
        (Mp3Quality::K320, "320 kbps"),
    ];
    Frame::NONE
        .fill(INPUT_BG)
        .stroke(Stroke::new(1.0_f32, INPUT_BORDER))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (opt, label) in opts {
                    let w = if opt == Mp3Quality::K320 { 74.0 } else { 44.0 };
                    let selected = *value == opt;
                    if segment_btn(ui, label, w, 26.0, selected, accent).clicked() {
                        *value = opt;
                    }
                }
            });
        });
}

fn segment_btn(
    ui: &mut egui::Ui,
    label: &str,
    w: f32,
    h: f32,
    selected: bool,
    accent: Color32,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, fg) = if selected {
            (accent, accent_contrast_text(accent))
        } else if enabled && resp.hovered() {
            (Color32::from_rgb(0x2c, 0x30, 0x3d), TEXT)
        } else {
            (Color32::TRANSPARENT, TEXT_DIM)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        let font = if selected {
            semibold_font(12.5)
        } else {
            FontId::proportional(12.5)
        };
        ui.painter()
            .text(rect.center(), egui::Align2::CENTER_CENTER, label, font, fg);
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn accent_button(
    ui: &mut egui::Ui,
    label: &str,
    w: f32,
    h: f32,
    accent: Color32,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, border, fg) = if !enabled {
            (DISABLED_BG, Some(DISABLED_BORDER), DISABLED_TEXT)
        } else if resp.is_pointer_button_down_on() {
            (darken_color(accent, 18), None, accent_contrast_text(accent))
        } else if resp.hovered() {
            (lighten_color(accent, 22), None, accent_contrast_text(accent))
        } else {
            (accent, None, accent_contrast_text(accent))
        };
        ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
        if let Some(b) = border {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, b),
                egui::StrokeKind::Inside,
            );
        }
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            semibold_font(13.0),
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
            (Color32::TRANSPARENT, DISABLED_BORDER, DISABLED_TEXT)
        } else if resp.is_pointer_button_down_on() {
            (
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 60),
                color,
                color,
            )
        } else if resp.hovered() {
            (
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 35),
                lighten_color(color, 18),
                lighten_color(color, 18),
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
            semibold_font(13.0),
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
            (Color32::TRANSPARENT, CARD_BORDER_SOFT, TEXT_FAINT)
        } else if resp.hovered() {
            (
                Color32::from_rgb(0x26, 0x2a, 0x35),
                Color32::from_rgb(0x4a, 0x50, 0x64),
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

fn draw_progress_bar(
    ui: &mut egui::Ui,
    w: f32,
    h: f32,
    frac: f32,
    text: &str,
    accent: Color32,
) {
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
            painter.rect_filled(fill_rect, CornerRadius::same(8), accent);
        }
        if !text.is_empty() {
            let text_col = if f > 0.52 {
                accent_contrast_text(accent)
            } else {
                TEXT_DIM
            };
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
