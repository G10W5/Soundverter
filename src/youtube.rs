use crate::auth::YouTubeAuth;
use crate::soundcloud::{interruptible_sleep, parse_hls_manifest, DownloadedAudio, HlsManifest, ScError};
use crate::source::Platform;
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use url::Url;

const DEFAULT_WWW_BASE: &str = "https://www.youtube.com";
const DEFAULT_MUSIC_BASE: &str = "https://music.youtube.com";
const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct YouTubeTrackInfo {
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    pub thumbnail_url: Option<String>,
    pub duration_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTubePlaylistEntry {
    pub video_id: String,
    pub title: String,
    pub artist: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTubePlaylist {
    pub id: String,
    pub title: String,
    pub tracks: Vec<YouTubePlaylistEntry>,
}

#[derive(Debug, Clone)]
struct ClientProfile {
    name: &'static str,
    client_name: &'static str,
    client_version: &'static str,
    client_id_header: &'static str,
    user_agent: &'static str,
    device_make: Option<&'static str>,
    device_model: Option<&'static str>,
    os_name: Option<&'static str>,
    os_version: Option<&'static str>,
    android_sdk: Option<u32>,
    requires_auth: bool,
}

const VISIONOS_PROFILE: ClientProfile = ClientProfile {
    name: "VISIONOS",
    client_name: "VISIONOS",
    client_version: "1.02",
    client_id_header: "101",
    user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
    device_make: Some("Apple"),
    device_model: Some("RealityDevice17,1"),
    os_name: Some("visionOS"),
    os_version: Some("26.5.23O471"),
    android_sdk: None,
    requires_auth: false,
};

const IOS_PRODUCER_PROFILE: ClientProfile = ClientProfile {
    name: "IOS_PRODUCER",
    client_name: "IOS_PRODUCER",
    client_version: "0.147.945",
    client_id_header: "92",
    user_agent: "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
    device_make: Some("Apple"),
    device_model: Some("iPhone16,2"),
    os_name: Some("iPhone"),
    os_version: Some("18.3.2.22D82"),
    android_sdk: None,
    requires_auth: false,
};

const ANDROID_PROFILE: ClientProfile = ClientProfile {
    name: "ANDROID",
    client_name: "ANDROID",
    client_version: "20.10.38",
    client_id_header: "3",
    user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
    device_make: None,
    device_model: None,
    os_name: Some("Android"),
    os_version: Some("14"),
    android_sdk: Some(34),
    requires_auth: false,
};

const IOS_PROFILE: ClientProfile = ClientProfile {
    name: "IOS",
    client_name: "IOS",
    client_version: "20.10.4",
    client_id_header: "5",
    user_agent: "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
    device_make: Some("Apple"),
    device_model: Some("iPhone16,2"),
    os_name: Some("iPhone"),
    os_version: Some("18.3.2.22D82"),
    android_sdk: None,
    requires_auth: false,
};

const TV_DOWNGRADED_PROFILE: ClientProfile = ClientProfile {
    name: "TV_DOWNGRADED",
    client_name: "TVHTML5",
    client_version: "5.20260707",
    client_id_header: "7",
    user_agent: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version",
    device_make: None,
    device_model: None,
    os_name: None,
    os_version: None,
    android_sdk: None,
    requires_auth: true,
};

#[derive(Debug, Deserialize)]
struct PlayerResponse {
    #[serde(rename = "playabilityStatus", default)]
    playability_status: Option<PlayabilityStatus>,
    #[serde(rename = "videoDetails", default)]
    video_details: Option<VideoDetails>,
    #[serde(rename = "streamingData", default)]
    streaming_data: Option<StreamingData>,
}

#[derive(Debug, Deserialize, Default)]
struct PlayabilityStatus {
    #[serde(default)]
    status: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct VideoDetails {
    #[serde(rename = "videoId", default)]
    video_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(rename = "lengthSeconds", default)]
    length_seconds: Option<String>,
    #[serde(default)]
    thumbnail: Option<ThumbnailContainer>,
}

#[derive(Debug, Deserialize, Default)]
struct ThumbnailContainer {
    #[serde(default)]
    thumbnails: Vec<ThumbnailItem>,
}

#[derive(Debug, Deserialize, Default)]
struct ThumbnailItem {
    #[serde(default)]
    url: String,
    #[serde(default)]
    width: u32,
}

#[derive(Debug, Deserialize, Default)]
struct StreamingData {
    #[serde(default)]
    formats: Vec<FormatItem>,
    #[serde(rename = "adaptiveFormats", default)]
    adaptive_formats: Vec<FormatItem>,
    #[serde(rename = "hlsManifestUrl", default)]
    hls_manifest_url: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct FormatItem {
    #[serde(default)]
    itag: u32,
    #[serde(default)]
    url: Option<String>,
    #[serde(rename = "mimeType", default)]
    mime_type: String,
    #[serde(default)]
    bitrate: u64,
    #[serde(rename = "contentLength", default)]
    content_length: Option<String>,
}

pub struct YouTubeClient {
    http: Client,
    auth: YouTubeAuth,
    www_base: String,
    music_base: String,
    visitor_cache: HashMap<&'static str, String>,
}

impl YouTubeClient {
    pub fn new(auth: YouTubeAuth) -> Result<Self, ScError> {
        Self::with_bases(auth, DEFAULT_WWW_BASE, DEFAULT_MUSIC_BASE)
    }

    pub fn with_bases(
        auth: YouTubeAuth,
        www_base: &str,
        music_base: &str,
    ) -> Result<Self, ScError> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(|e| ScError::Network(format!("Failed initializing HTTP client: {e}")))?;

        Ok(Self {
            http,
            auth,
            www_base: www_base.trim_end_matches('/').to_string(),
            music_base: music_base.trim_end_matches('/').to_string(),
            visitor_cache: HashMap::new(),
        })
    }

    pub fn fetch_and_download_track<F>(
        &mut self,
        video_id: &str,
        cancel: &AtomicBool,
        mut on_progress: F,
    ) -> Result<(YouTubeTrackInfo, DownloadedAudio), ScError>
    where
        F: FnMut(f32),
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }

        let mut profiles = vec![
            VISIONOS_PROFILE,
            IOS_PRODUCER_PROFILE,
            ANDROID_PROFILE,
            IOS_PROFILE,
        ];
        if self.auth.has_cookies() {
            profiles.push(TV_DOWNGRADED_PROFILE);
        }

        let mut last_err: Option<ScError> = None;

        for profile in &profiles {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }

            let resp = match self.call_player(profile, video_id, cancel) {
                Ok(r) => r,
                Err(e @ ScError::Cancelled) | Err(e @ ScError::RateLimited { .. }) => return Err(e),
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };

            let status = resp
                .playability_status
                .as_ref()
                .map(|p| p.status.as_str())
                .unwrap_or("");
            let reason = resp
                .playability_status
                .as_ref()
                .and_then(|p| p.reason.as_deref())
                .unwrap_or("Stream unavailable");

            if !status.eq_ignore_ascii_case("OK") {
                last_err = Some(map_playability_error(status, reason));
                continue;
            }

            let Some(sd) = resp.streaming_data else {
                last_err = Some(ScError::TrackUnavailable(format!(
                    "No streamingData returned for {video_id}"
                )));
                continue;
            };

            let info = build_track_info(video_id, resp.video_details.as_ref());

            // 1. Direct audio/mp4 adaptive formats
            let mut mp4_formats: Vec<&FormatItem> = sd
                .adaptive_formats
                .iter()
                .filter(|f| {
                    f.url.is_some()
                        && f.mime_type.to_ascii_lowercase().starts_with("audio/mp4")
                })
                .collect();
            mp4_formats.sort_by_key(|f| {
                let lc = f.mime_type.to_ascii_lowercase();
                let is_aac_lc = lc.contains("mp4a.40.2");
                std::cmp::Reverse((is_aac_lc, f.bitrate))
            });

            for fmt in mp4_formats {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ScError::Cancelled);
                }
                let url = fmt.url.as_deref().unwrap();
                let clen = fmt
                    .content_length
                    .as_deref()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                match self.download_ranged_media(
                    url,
                    clen,
                    profile.user_agent,
                    "mp4",
                    cancel,
                    &mut on_progress,
                ) {
                    Ok(audio) => return Ok((info, audio)),
                    Err(e @ ScError::Cancelled) | Err(e @ ScError::RateLimited { .. }) => {
                        return Err(e);
                    }
                    Err(e) => {
                        last_err = Some(e);
                    }
                }
            }

            // 2. HLS audio manifest fallback
            if let Some(hls_url) = &sd.hls_manifest_url {
                match self.download_hls_audio(hls_url, profile.user_agent, cancel, &mut on_progress)
                {
                    Ok(audio) => return Ok((info, audio)),
                    Err(e @ ScError::Cancelled) | Err(e @ ScError::RateLimited { .. }) => {
                        return Err(e);
                    }
                    Err(e) => {
                        last_err = Some(e);
                    }
                }
            }

            // 3. Muxed MP4 fallback (itag 18 etc.)
            let mut muxed: Vec<&FormatItem> = sd
                .formats
                .iter()
                .filter(|f| f.url.is_some() && f.mime_type.to_ascii_lowercase().contains("mp4"))
                .collect();
            muxed.sort_by_key(|f| std::cmp::Reverse((f.itag == 18, f.bitrate)));

            for fmt in muxed {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ScError::Cancelled);
                }
                let url = fmt.url.as_deref().unwrap();
                let clen = fmt
                    .content_length
                    .as_deref()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                match self.download_ranged_media(
                    url,
                    clen,
                    profile.user_agent,
                    "mp4",
                    cancel,
                    &mut on_progress,
                ) {
                    Ok(audio) => return Ok((info, audio)),
                    Err(e @ ScError::Cancelled) | Err(e @ ScError::RateLimited { .. }) => {
                        return Err(e);
                    }
                    Err(e) => {
                        last_err = Some(e);
                    }
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            ScError::TrackUnavailable(format!("Could not extract audio stream for {video_id}"))
        }))
    }

    fn get_visitor_data(
        &mut self,
        profile: &ClientProfile,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, ScError> {
        if let Some(cached) = self.visitor_cache.get(profile.name) {
            return Ok(Some(cached.clone()));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }

        let payload = serde_json::json!({
            "context": {
                "client": build_client_json(profile, None)
            }
        });
        let url = format!("{}/youtubei/v1/visitor_id?prettyPrint=false", self.www_base);
        let resp = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", profile.user_agent)
            .header("X-YouTube-Client-Name", profile.client_id_header)
            .header("X-YouTube-Client-Version", profile.client_version)
            .json(&payload)
            .send();

        let Ok(r) = resp else {
            return Ok(None);
        };
        if !r.status().is_success() {
            return Ok(None);
        }
        let Ok(val) = r.json::<serde_json::Value>() else {
            return Ok(None);
        };
        let vd = val
            .pointer("/responseContext/visitorData")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if let Some(ref v) = vd {
            self.visitor_cache.insert(profile.name, v.clone());
        }
        Ok(vd)
    }

    fn call_player(
        &mut self,
        profile: &ClientProfile,
        video_id: &str,
        cancel: &AtomicBool,
    ) -> Result<PlayerResponse, ScError> {
        let vd = if profile.requires_auth {
            None
        } else {
            self.get_visitor_data(profile, cancel)?
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }

        let payload = serde_json::json!({
            "context": {
                "client": build_client_json(profile, vd.as_deref()),
            },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let url = format!("{}/youtubei/v1/player?prettyPrint=false", self.www_base);
        let mut req = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", profile.user_agent)
            .header("X-YouTube-Client-Name", profile.client_id_header)
            .header("X-YouTube-Client-Version", profile.client_version);

        if let Some(ref v) = vd {
            req = req.header("X-Goog-Visitor-Id", v);
        }

        if profile.requires_auth {
            if let Some(cookie) = &self.auth.cookie_header {
                req = req.header("Cookie", cookie);
            }
            if let Some(authz) = self.auth.sapisidhash("https://www.youtube.com") {
                req = req
                    .header("Authorization", authz)
                    .header("Origin", "https://www.youtube.com");
            }
        }

        let resp = req
            .json(&payload)
            .send()
            .map_err(|e| ScError::Network(format!("YouTube player request failed: {e}")))?;

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ScError::RateLimited { retry_after: None });
        }
        if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
            return Err(ScError::Forbidden(format!("HTTP {status} from YouTube")));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!(
                "YouTube player returned HTTP {status}"
            )));
        }

        resp.json::<PlayerResponse>()
            .map_err(|e| ScError::Parse(format!("Invalid YouTube player JSON: {e}")))
    }

    fn download_ranged_media<F>(
        &self,
        stream_url: &str,
        content_length: u64,
        user_agent: &str,
        format_hint: &str,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        if content_length == 0 {
            return self.download_plain_stream(stream_url, user_agent, format_hint, cancel, on_progress);
        }

        const CHUNK_SIZE: u64 = 1024 * 1024;
        let mut out = Vec::with_capacity(content_length.min(32 * 1024 * 1024) as usize);
        let mut offset = 0u64;

        while offset < content_length {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            let end = (offset + CHUNK_SIZE - 1).min(content_length - 1);
            let sep = if stream_url.contains('?') { "&" } else { "?" };
            let range_url = format!("{stream_url}{sep}range={offset}-{end}");

            let chunk = self.fetch_bytes_retried(&range_url, user_agent, cancel)?;
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len() as u64;
            out.extend_from_slice(&chunk);
            on_progress((offset as f32 / content_length as f32).clamp(0.0, 1.0));
        }

        if out.is_empty() {
            return Err(ScError::TrackUnavailable(
                "Downloaded zero bytes from YouTube stream".to_string(),
            ));
        }

        on_progress(1.0);
        Ok(DownloadedAudio {
            bytes: out,
            format_hint: Some(format_hint.to_string()),
            is_preview: false,
        })
    }

    fn download_plain_stream<F>(
        &self,
        stream_url: &str,
        user_agent: &str,
        format_hint: &str,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        let mut resp = self
            .http
            .get(stream_url)
            .header("User-Agent", user_agent)
            .send()
            .map_err(|e| ScError::Network(format!("YouTube stream download failed: {e}")))?;

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ScError::RateLimited { retry_after: None });
        }
        if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
            return Err(ScError::Forbidden(format!("HTTP {status} from stream")));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!("HTTP {status} from stream")));
        }

        let total = resp.content_length().unwrap_or(0);
        let mut buf = Vec::with_capacity(total.min(16 * 1024 * 1024) as usize);
        let mut chunk = [0u8; 32 * 1024];
        let mut downloaded = 0u64;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            let n = resp
                .read(&mut chunk)
                .map_err(|e| ScError::Network(format!("Stream read error: {e}")))?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            downloaded += n as u64;
            if total > 0 {
                on_progress((downloaded as f32 / total as f32).clamp(0.0, 1.0));
            }
        }

        on_progress(1.0);
        Ok(DownloadedAudio {
            bytes: buf,
            format_hint: Some(format_hint.to_string()),
            is_preview: false,
        })
    }

    fn download_hls_audio<F>(
        &self,
        master_url: &str,
        user_agent: &str,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        let master_text = self.fetch_text(master_url, user_agent)?;
        let media_url = pick_hls_audio_uri(master_url, &master_text)?;
        let media_text = self.fetch_text(&media_url, user_agent)?;

        let (init_url, segment_urls) = match parse_hls_manifest(&media_url, &media_text)? {
            HlsManifest::Media {
                init_url,
                segment_urls,
            } => (init_url, segment_urls),
            HlsManifest::Master(_) => {
                return Err(ScError::Parse(
                    "Unexpected nested HLS master playlist".to_string(),
                ));
            }
        };

        if segment_urls.is_empty() {
            return Err(ScError::TrackUnavailable(
                "YouTube HLS playlist contained zero segments".to_string(),
            ));
        }

        let has_init = init_url.is_some();
        let mut tasks = Vec::with_capacity(segment_urls.len() + 1);
        if let Some(init) = init_url {
            tasks.push(init);
        }
        tasks.extend(segment_urls);

        let total = tasks.len();
        let results: Mutex<Vec<Option<Vec<u8>>>> = Mutex::new(vec![None; total]);
        let next_idx = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let first_err: Mutex<Option<ScError>> = Mutex::new(None);

        let concurrency = total.clamp(1, 4);
        std::thread::scope(|s| {
            for _ in 0..concurrency {
                s.spawn(|| loop {
                    if cancel.load(Ordering::Relaxed) || first_err.lock().unwrap().is_some() {
                        return;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        return;
                    }
                    match self.fetch_bytes_retried(&tasks[idx], user_agent, cancel) {
                        Ok(bytes) => {
                            results.lock().unwrap()[idx] = Some(bytes);
                            completed.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => {
                            let mut guard = first_err.lock().unwrap();
                            if guard.is_none() {
                                *guard = Some(e);
                            }
                            return;
                        }
                    }
                });
            }

            while completed.load(Ordering::Relaxed) < total
                && first_err.lock().unwrap().is_none()
                && !cancel.load(Ordering::Relaxed)
            {
                let done = completed.load(Ordering::Relaxed);
                on_progress((done as f32 / total as f32).clamp(0.0, 1.0));
                std::thread::sleep(Duration::from_millis(60));
            }
        });

        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }
        if let Some(err) = first_err.into_inner().unwrap() {
            return Err(err);
        }

        let parts = results.into_inner().unwrap();
        let mut combined = Vec::new();
        for part in parts {
            let data = part.ok_or_else(|| {
                ScError::Network("Missing downloaded YouTube HLS segment".to_string())
            })?;
            if has_init {
                combined.extend_from_slice(&data);
            } else {
                combined.extend_from_slice(strip_leading_id3(&data));
            }
        }

        on_progress(1.0);
        Ok(DownloadedAudio {
            bytes: combined,
            format_hint: Some(if has_init { "mp4" } else { "aac" }.to_string()),
            is_preview: false,
        })
    }

    fn fetch_text(&self, url: &str, user_agent: &str) -> Result<String, ScError> {
        let resp = self
            .http
            .get(url)
            .header("User-Agent", user_agent)
            .send()
            .map_err(|e| ScError::Network(format!("HTTP fetch failed: {e}")))?;
        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ScError::RateLimited { retry_after: None });
        }
        if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
            return Err(ScError::Forbidden(format!("HTTP {status} fetching {url}")));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!("HTTP {status} fetching {url}")));
        }
        resp.text()
            .map_err(|e| ScError::Network(format!("Failed reading body: {e}")))
    }

    fn fetch_bytes_retried(
        &self,
        url: &str,
        user_agent: &str,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ScError> {
        let mut last_err = None;
        for attempt in 0..3 {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            match self.http.get(url).header("User-Agent", user_agent).send() {
                Ok(resp) => {
                    let status = resp.status();
                    if status == StatusCode::TOO_MANY_REQUESTS {
                        return Err(ScError::RateLimited { retry_after: None });
                    }
                    if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
                        return Err(ScError::Forbidden(format!("HTTP {status} fetching stream")));
                    }
                    if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
                        return Err(ScError::TrackUnavailable(format!(
                            "Stream unavailable (HTTP {status})"
                        )));
                    }
                    if status.is_success() {
                        match resp.bytes() {
                            Ok(b) => return Ok(b.to_vec()),
                            Err(e) => {
                                last_err = Some(ScError::Network(format!("Read error: {e}")));
                            }
                        }
                    } else {
                        last_err = Some(ScError::Network(format!("HTTP {status} from stream")));
                    }
                }
                Err(e) => {
                    last_err = Some(ScError::Network(format!("Request error: {e}")));
                }
            }

            if attempt < 2 && !interruptible_sleep(Duration::from_millis(300 * (attempt + 1)), cancel)
            {
                return Err(ScError::Cancelled);
            }
        }
        Err(last_err.unwrap_or_else(|| ScError::Network("Failed fetching media chunk".into())))
    }

    pub fn fetch_thumbnail(&self, track: &YouTubeTrackInfo) -> Option<Vec<u8>> {
        if let Some(ref url) = track.thumbnail_url {
            if let Ok(resp) = self.http.get(url).header("User-Agent", WEB_UA).send() {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes() {
                        if is_jpeg_or_png(&bytes) {
                            return Some(bytes.to_vec());
                        }
                    }
                }
            }
        }
        let fallback = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id);
        let resp = self
            .http
            .get(&fallback)
            .header("User-Agent", WEB_UA)
            .send()
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.bytes().ok()?;
        is_jpeg_or_png(&bytes).then(|| bytes.to_vec())
    }

    pub fn resolve_playlist(
        &self,
        platform: Platform,
        list_id: &str,
        browse_id: Option<&str>,
        seed_video_id: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<YouTubePlaylist, ScError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }

        let is_mix = list_id.starts_with("RD") && !list_id.starts_with("RDCLAK5uy_");
        if is_mix {
            return self.resolve_mix_next(list_id, seed_video_id, cancel);
        }

        let prefer_music = platform == Platform::YouTubeMusic
            || list_id.starts_with("OLAK5uy_")
            || list_id.starts_with("RDCLAK5uy_")
            || browse_id.is_some();

        let effective_browse_id = if let Some(bid) = browse_id {
            bid.to_string()
        } else if list_id.starts_with("VL") {
            list_id.to_string()
        } else {
            format!("VL{list_id}")
        };

        if prefer_music {
            if let Ok(pl) =
                self.browse_playlist(&self.music_base, "WEB_REMIX", "1.20261201.01.00", list_id, &effective_browse_id, cancel)
            {
                if !pl.tracks.is_empty() {
                    return Ok(pl);
                }
            }
        }

        self.browse_playlist(
            &self.www_base,
            "WEB",
            "2.20261201.01.00",
            list_id,
            &effective_browse_id,
            cancel,
        )
    }

    fn resolve_mix_next(
        &self,
        list_id: &str,
        seed_video_id: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<YouTubePlaylist, ScError> {
        let mut payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20261201.01.00",
                    "hl": "en",
                    "gl": "US",
                }
            },
            "playlistId": list_id,
        });
        if let Some(vid) = seed_video_id {
            payload["videoId"] = serde_json::Value::String(vid.to_string());
        }
        let val = self.post_innertube_web(&self.www_base, "/youtubei/v1/next?prettyPrint=false", &payload, cancel)?;
        let title = extract_playlist_title(&val).unwrap_or_else(|| "YouTube Mix".to_string());
        let mut seen = HashSet::new();
        let mut tracks = Vec::new();
        let mut _conts = Vec::new();
        collect_playlist_nodes(&val, &mut seen, &mut tracks, &mut _conts);

        if tracks.is_empty() {
            return Err(ScError::TrackUnavailable(format!(
                "No tracks found in mix '{list_id}'."
            )));
        }
        Ok(YouTubePlaylist {
            id: list_id.to_string(),
            title,
            tracks,
        })
    }

    fn browse_playlist(
        &self,
        base_url: &str,
        client_name: &str,
        client_version: &str,
        list_id: &str,
        browse_id: &str,
        cancel: &AtomicBool,
    ) -> Result<YouTubePlaylist, ScError> {
        let payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": client_name,
                    "clientVersion": client_version,
                    "hl": "en",
                    "gl": "US",
                }
            },
            "browseId": browse_id,
        });
        let first = self.post_innertube_web(
            base_url,
            "/youtubei/v1/browse?prettyPrint=false",
            &payload,
            cancel,
        )?;

        let title = extract_playlist_title(&first).unwrap_or_else(|| "youtube_playlist".to_string());
        let mut seen = HashSet::new();
        let mut tracks = Vec::new();
        let mut cont_queue = Vec::new();
        collect_playlist_nodes(&first, &mut seen, &mut tracks, &mut cont_queue);

        let mut used_conts = HashSet::new();
        let mut pages = 0usize;
        while let Some(token) = cont_queue.pop() {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            if pages >= 50 || !used_conts.insert(token.clone()) {
                continue;
            }
            pages += 1;

            let next_payload = serde_json::json!({
                "context": {
                    "client": {
                        "clientName": client_name,
                        "clientVersion": client_version,
                        "hl": "en",
                        "gl": "US",
                    }
                },
                "continuation": token,
            });
            let Ok(page) = self.post_innertube_web(
                base_url,
                "/youtubei/v1/browse?prettyPrint=false",
                &next_payload,
                cancel,
            ) else {
                break;
            };
            collect_playlist_nodes(&page, &mut seen, &mut tracks, &mut cont_queue);
        }

        if tracks.is_empty() {
            return Err(ScError::TrackUnavailable(format!(
                "No playable tracks found in playlist '{list_id}' (it may be private or empty)."
            )));
        }

        Ok(YouTubePlaylist {
            id: list_id.to_string(),
            title,
            tracks,
        })
    }

    fn post_innertube_web(
        &self,
        base_url: &str,
        endpoint: &str,
        payload: &serde_json::Value,
        cancel: &AtomicBool,
    ) -> Result<serde_json::Value, ScError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }
        let origin = if base_url.contains("music.") {
            "https://music.youtube.com"
        } else {
            "https://www.youtube.com"
        };
        let url = format!("{base_url}{endpoint}");
        let mut req = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", WEB_UA)
            .header("Origin", origin)
            .header("Referer", origin)
            .json(payload);

        if let Some(cookie) = &self.auth.cookie_header {
            req = req.header("Cookie", cookie);
        }
        if let Some(authz) = self.auth.sapisidhash(origin) {
            req = req.header("Authorization", authz);
        }

        let resp = req
            .send()
            .map_err(|e| ScError::Network(format!("YouTube browse request failed: {e}")))?;

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ScError::RateLimited { retry_after: None });
        }
        if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
            return Err(ScError::Forbidden(format!("HTTP {status} from YouTube")));
        }
        if status == StatusCode::NOT_FOUND {
            return Err(ScError::TrackUnavailable(
                "Playlist not found (HTTP 404)".to_string(),
            ));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!("HTTP {status} from YouTube")));
        }

        resp.json::<serde_json::Value>()
            .map_err(|e| ScError::Parse(format!("Invalid YouTube browse JSON: {e}")))
    }
}

fn build_client_json(profile: &ClientProfile, visitor_data: Option<&str>) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "clientName".into(),
        serde_json::Value::String(profile.client_name.into()),
    );
    map.insert(
        "clientVersion".into(),
        serde_json::Value::String(profile.client_version.into()),
    );
    map.insert("hl".into(), serde_json::Value::String("en".into()));
    map.insert("gl".into(), serde_json::Value::String("US".into()));
    if let Some(v) = profile.device_make {
        map.insert("deviceMake".into(), serde_json::Value::String(v.into()));
    }
    if let Some(v) = profile.device_model {
        map.insert("deviceModel".into(), serde_json::Value::String(v.into()));
    }
    if let Some(v) = profile.os_name {
        map.insert("osName".into(), serde_json::Value::String(v.into()));
    }
    if let Some(v) = profile.os_version {
        map.insert("osVersion".into(), serde_json::Value::String(v.into()));
    }
    if let Some(sdk) = profile.android_sdk {
        map.insert(
            "androidSdkVersion".into(),
            serde_json::Value::Number(sdk.into()),
        );
    }
    if let Some(vd) = visitor_data {
        map.insert(
            "visitorData".into(),
            serde_json::Value::String(vd.to_string()),
        );
    }
    serde_json::Value::Object(map)
}

fn build_track_info(video_id: &str, details: Option<&VideoDetails>) -> YouTubeTrackInfo {
    let title = details
        .map(|d| d.title.trim())
        .filter(|t| !t.is_empty())
        .unwrap_or(video_id)
        .to_string();

    let artist = details
        .map(|d| strip_topic_suffix(&d.author))
        .filter(|a| !a.is_empty());

    let thumbnail_url = details
        .and_then(|d| d.thumbnail.as_ref())
        .and_then(|tc| {
            tc.thumbnails
                .iter()
                .filter(|t| !t.url.is_empty())
                .max_by_key(|t| (t.url.contains(".jpg"), t.width))
                .map(|t| t.url.clone())
        })
        .or_else(|| Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")));

    let duration_secs = details
        .and_then(|d| d.length_seconds.as_deref())
        .and_then(|s| s.parse::<u64>().ok());

    YouTubeTrackInfo {
        id: details
            .map(|d| d.video_id.trim())
            .filter(|id| !id.is_empty())
            .unwrap_or(video_id)
            .to_string(),
        title,
        artist,
        thumbnail_url,
        duration_secs,
    }
}

pub fn strip_topic_suffix(author: &str) -> String {
    let trimmed = author.trim();
    trimmed
        .strip_suffix(" - Topic")
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

pub fn strip_leading_id3(segment: &[u8]) -> &[u8] {
    if segment.len() >= 10 && &segment[0..3] == b"ID3" {
        let size = (((segment[6] as usize) & 0x7f) << 21)
            | (((segment[7] as usize) & 0x7f) << 14)
            | (((segment[8] as usize) & 0x7f) << 7)
            | ((segment[9] as usize) & 0x7f);
        let footer = if (segment[5] & 0x10) != 0 { 10 } else { 0 };
        let total = 10 + size + footer;
        if total < segment.len() {
            return &segment[total..];
        }
    }
    segment
}

fn is_jpeg_or_png(bytes: &[u8]) -> bool {
    (bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff)
        || (bytes.len() >= 4 && &bytes[0..4] == b"\x89PNG")
}

fn map_playability_error(status: &str, reason: &str) -> ScError {
    let low = reason.to_ascii_lowercase();
    if low.contains("sign in") || status.eq_ignore_ascii_case("LOGIN_REQUIRED") {
        ScError::Forbidden(format!(
            "{reason} (select Firefox cookies or cookies.txt if this requires sign-in)"
        ))
    } else if low.contains("rate") || low.contains("too many") {
        ScError::RateLimited { retry_after: None }
    } else {
        ScError::TrackUnavailable(reason.to_string())
    }
}

fn pick_hls_audio_uri(base_url: &str, master: &str) -> Result<String, ScError> {
    let base = Url::parse(base_url)
        .map_err(|e| ScError::Parse(format!("Invalid HLS base URL: {e}")))?;

    let mut candidates: Vec<(bool, bool, String)> = Vec::new();
    for line in master.lines().map(str::trim) {
        if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            if let Some(uri) = extract_quoted_val(line, "URI") {
                if let Ok(joined) = base.join(&uri) {
                    let lc = line.to_ascii_lowercase();
                    let is_high = lc.contains("234") || lc.contains("high") || lc.contains("128");
                    let is_default = lc.contains("default=yes");
                    candidates.push((is_high, is_default, joined.to_string()));
                }
            }
        }
    }

    if let Some((_, _, best)) = candidates.into_iter().max_by_key(|c| (c.0, c.1)) {
        return Ok(best);
    }

    // Fallback if manifest wasn't master-with-media-groups
    if let HlsManifest::Master(vars) = parse_hls_manifest(base_url, master)? {
        if let Some(best) = vars.into_iter().max_by_key(|v| v.bandwidth) {
            return Ok(best.url);
        }
    }
    Ok(base_url.to_string())
}

fn extract_quoted_val(line: &str, key: &str) -> Option<String> {
    let pat = format!("{key}=\"");
    let pos = line.find(&pat)?;
    let rest = &line[pos + pat.len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

pub fn extract_playlist_title(val: &serde_json::Value) -> Option<String> {
    let pointers = [
        "/metadata/playlistMetadataRenderer/title",
        "/header/musicResponsiveHeaderRenderer/title/runs/0/text",
        "/header/musicDetailHeaderRenderer/title/runs/0/text",
        "/header/playlistHeaderRenderer/title/simpleText",
        "/header/playlistHeaderRenderer/title/runs/0/text",
        "/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicResponsiveHeaderRenderer/title/runs/0/text",
        "/contents/twoColumnWatchNextResults/playlist/playlist/title",
    ];
    for ptr in pointers {
        if let Some(s) = val.pointer(ptr).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn collect_playlist_nodes(
    val: &serde_json::Value,
    seen_ids: &mut HashSet<String>,
    tracks: &mut Vec<YouTubePlaylistEntry>,
    continuations: &mut Vec<String>,
) {
    match val {
        serde_json::Value::Object(map) => {
            if let Some(lvm) = map.get("lockupViewModel") {
                if let Some(entry) = parse_lockup_view_model(lvm) {
                    if seen_ids.insert(entry.video_id.clone()) {
                        tracks.push(entry);
                    }
                }
                return;
            }
            if let Some(pvr) = map.get("playlistVideoRenderer") {
                if let Some(entry) = parse_playlist_video_renderer(pvr) {
                    if seen_ids.insert(entry.video_id.clone()) {
                        tracks.push(entry);
                    }
                }
                return;
            }
            if let Some(mrli) = map.get("musicResponsiveListItemRenderer") {
                if let Some(entry) = parse_music_responsive_item(mrli) {
                    if seen_ids.insert(entry.video_id.clone()) {
                        tracks.push(entry);
                    }
                }
                return;
            }
            if let Some(ppvr) = map.get("playlistPanelVideoRenderer") {
                if let Some(entry) = parse_playlist_video_renderer(ppvr) {
                    if seen_ids.insert(entry.video_id.clone()) {
                        tracks.push(entry);
                    }
                }
                return;
            }
            if let Some(cir) = map.get("continuationItemRenderer") {
                if let Some(tok) = cir
                    .pointer("/continuationEndpoint/continuationCommand/token")
                    .and_then(|v| v.as_str())
                {
                    if !tok.is_empty() {
                        continuations.push(tok.to_string());
                    }
                }
                return;
            }
            if let Some(ncd) = map.get("nextContinuationData") {
                if let Some(tok) = ncd.get("continuation").and_then(|v| v.as_str()) {
                    if !tok.is_empty() {
                        continuations.push(tok.to_string());
                    }
                }
            }

            for child in map.values() {
                collect_playlist_nodes(child, seen_ids, tracks, continuations);
            }
        }
        serde_json::Value::Array(arr) => {
            for child in arr {
                collect_playlist_nodes(child, seen_ids, tracks, continuations);
            }
        }
        _ => {}
    }
}

fn parse_lockup_view_model(lvm: &serde_json::Value) -> Option<YouTubePlaylistEntry> {
    let video_id = lvm
        .get("contentId")
        .and_then(|v| v.as_str())
        .or_else(|| {
            lvm.pointer("/rendererContext/commandContext/onTap/innertubeCommand/watchEndpoint/videoId")
                .and_then(|v| v.as_str())
        })?
        .trim()
        .to_string();

    if video_id.len() != 11 {
        return None;
    }

    let title = lvm
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&video_id)
        .to_string();

    let artist = lvm
        .pointer("/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows/0/metadataParts/0/text/content")
        .and_then(|v| v.as_str())
        .map(strip_topic_suffix)
        .filter(|s| !s.is_empty());

    Some(YouTubePlaylistEntry {
        video_id,
        title,
        artist,
    })
}

fn parse_playlist_video_renderer(pvr: &serde_json::Value) -> Option<YouTubePlaylistEntry> {
    let video_id = pvr.get("videoId").and_then(|v| v.as_str())?.trim().to_string();
    if video_id.len() != 11 {
        return None;
    }
    let title = read_text_field(pvr.get("title"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| video_id.clone());
    let artist = read_text_field(pvr.get("shortBylineText"))
        .map(|s| strip_topic_suffix(&s))
        .filter(|s| !s.is_empty());
    Some(YouTubePlaylistEntry {
        video_id,
        title,
        artist,
    })
}

fn parse_music_responsive_item(item: &serde_json::Value) -> Option<YouTubePlaylistEntry> {
    let video_id = item
        .pointer("/playlistItemData/videoId")
        .and_then(|v| v.as_str())
        .or_else(|| {
            item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId")
                .and_then(|v| v.as_str())
        })?
        .trim()
        .to_string();

    if video_id.len() != 11 {
        return None;
    }

    let title = item
        .pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text")
        .and_then(|t| read_text_field(Some(t)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| video_id.clone());

    let artist = item
        .pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text")
        .and_then(|t| read_text_field(Some(t)))
        .map(|s| {
            // Music items often separate artist • album • duration; take first run if clean
            let first = s.split(" • ").next().unwrap_or(&s);
            strip_topic_suffix(first)
        })
        .filter(|s| !s.is_empty());

    Some(YouTubePlaylistEntry {
        video_id,
        title,
        artist,
    })
}

fn read_text_field(val: Option<&serde_json::Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.get("simpleText").and_then(|s| s.as_str()) {
        return Some(s.trim().to_string());
    }
    if let Some(s) = v.get("content").and_then(|s| s.as_str()) {
        return Some(s.trim().to_string());
    }
    if let Some(runs) = v.get("runs").and_then(|r| r.as_array()) {
        let joined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
            .collect();
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_id3_header_and_topic_suffix() {
        assert_eq!(strip_topic_suffix("Daft Punk - Topic"), "Daft Punk");
        assert_eq!(strip_topic_suffix("Rick Astley"), "Rick Astley");

        // ID3v2 header of 10 + 5 bytes followed by ADTS sync word 0xFF 0xF1
        let mut seg = vec![b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 5, 1, 2, 3, 4, 5];
        seg.extend_from_slice(&[0xff, 0xf1, 0x50, 0x80]);
        assert_eq!(strip_leading_id3(&seg), &[0xff, 0xf1, 0x50, 0x80]);

        let raw = &[0xff, 0xf1, 0x50, 0x80];
        assert_eq!(strip_leading_id3(raw), raw);
    }

    #[test]
    fn parses_all_playlist_renderer_shapes_and_continuations() {
        let json = serde_json::json!({
            "metadata": {
                "playlistMetadataRenderer": { "title": "2026 Mixtape" }
            },
            "contents": {
                "items": [
                    {
                        "lockupViewModel": {
                            "contentId": "dQw4w9WgXcQ",
                            "metadata": {
                                "lockupMetadataViewModel": {
                                    "title": { "content": "Never Gonna Give You Up" },
                                    "metadata": {
                                        "contentMetadataViewModel": {
                                            "metadataRows": [{
                                                "metadataParts": [{ "text": { "content": "Rick Astley - Topic" } }]
                                            }]
                                        }
                                    }
                                }
                            }
                        }
                    },
                    {
                        "playlistVideoRenderer": {
                            "videoId": "FGBhQbmPwH8",
                            "title": { "runs": [{ "text": "One More Time" }] },
                            "shortBylineText": { "runs": [{ "text": "Daft Punk" }] }
                        }
                    },
                    {
                        "musicResponsiveListItemRenderer": {
                            "playlistItemData": { "videoId": "tutZKLeGrCs" },
                            "flexColumns": [
                                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Feelin' good" }] } } },
                                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Gooey Music" }, { "text": " • " }, { "text": "3:12" }] } } }
                            ]
                        }
                    },
                    {
                        "playlistPanelVideoRenderer": {
                            "videoId": "9t1nGNKdIgE",
                            "title": { "simpleText": "Jubilant Day" },
                            "shortBylineText": { "simpleText": "Lo-Fi Beats" }
                        }
                    },
                    {
                        "continuationItemRenderer": {
                            "continuationEndpoint": {
                                "continuationCommand": { "token": "NEXT_PAGE_TOK" }
                            }
                        }
                    }
                ]
            }
        });

        assert_eq!(
            extract_playlist_title(&json).as_deref(),
            Some("2026 Mixtape")
        );
        let mut seen = HashSet::new();
        let mut tracks = Vec::new();
        let mut conts = Vec::new();
        collect_playlist_nodes(&json, &mut seen, &mut tracks, &mut conts);

        assert_eq!(tracks.len(), 4);
        assert_eq!(tracks[0].video_id, "dQw4w9WgXcQ");
        assert_eq!(tracks[0].artist.as_deref(), Some("Rick Astley"));
        assert_eq!(tracks[1].video_id, "FGBhQbmPwH8");
        assert_eq!(tracks[2].video_id, "tutZKLeGrCs");
        assert_eq!(tracks[2].artist.as_deref(), Some("Gooey Music"));
        assert_eq!(tracks[3].video_id, "9t1nGNKdIgE");
        assert_eq!(conts, vec!["NEXT_PAGE_TOK".to_string()]);
    }
}
