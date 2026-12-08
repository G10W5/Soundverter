use crate::auth::SoundCloudAuth;
use regex::Regex;
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde::Deserialize;
use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use url::Url;

const DEFAULT_SITE_BASE: &str = "https://soundcloud.com";
const DEFAULT_API_BASE: &str = "https://api-v2.soundcloud.com";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub enum ScError {
    Cancelled,
    RateLimited { retry_after: Option<u64> },
    Forbidden(String),
    TrackUnavailable(String),
    Network(String),
    Parse(String),
    Audio(String),
    Io(String),
}

impl fmt::Display for ScError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Cancelled by user."),
            Self::RateLimited { retry_after } => {
                if let Some(secs) = retry_after {
                    write!(
                        f,
                        "SoundCloud rate limit hit (HTTP 429). Retry after ~{secs}s."
                    )
                } else {
                    write!(
                        f,
                        "SoundCloud rate limit hit (HTTP 429). Wait 10–15 minutes before resuming."
                    )
                }
            }
            Self::Forbidden(msg) => write!(f, "Access forbidden (HTTP 403): {msg}"),
            Self::TrackUnavailable(msg) => write!(f, "Track unavailable: {msg}"),
            Self::Network(msg) => write!(f, "Network error: {msg}"),
            Self::Parse(msg) => write!(f, "Parse error: {msg}"),
            Self::Audio(msg) => write!(f, "Audio error: {msg}"),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
        }
    }
}

impl std::error::Error for ScError {}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    #[serde(default)]
    pub username: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranscodingFormat {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Transcoding {
    pub url: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub snipped: bool,
    pub format: TranscodingFormat,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Media {
    #[serde(default)]
    pub transcodings: Vec<Transcoding>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub downloadable: bool,
    #[serde(default)]
    pub has_downloads_left: bool,
    #[serde(default)]
    pub track_authorization: Option<String>,
    #[serde(default)]
    pub media: Media,
    #[serde(default)]
    pub permalink_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum PlaylistTrackItem {
    Full(Track),
    Unavailable(u64),
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub id: u64,
    pub title: String,
    pub author: Option<String>,
    pub tracks: Vec<PlaylistTrackItem>,
}

#[derive(Debug, Clone)]
pub enum ResolvedResource {
    Track(Track),
    Playlist(Playlist),
}

#[derive(Debug, Clone)]
pub struct DownloadedAudio {
    pub bytes: Vec<u8>,
    pub format_hint: Option<String>,
    pub is_preview: bool,
}

#[derive(Debug, Deserialize)]
struct PlaylistRaw {
    id: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    secret_token: Option<String>,
    #[serde(default)]
    user: Option<User>,
    #[serde(default)]
    tracks: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct StreamEndpointResp {
    url: String,
}

#[derive(Debug, Deserialize)]
struct DownloadEndpointResp {
    #[serde(rename = "redirectUri")]
    redirect_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HlsManifest {
    Master(Vec<HlsVariant>),
    Media {
        init_url: Option<String>,
        segment_urls: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsVariant {
    pub bandwidth: u64,
    pub codecs: Option<String>,
    pub url: String,
}

pub fn clean_and_normalize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return trimmed.to_string();
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return trimmed.to_string();
    }
    let _ = parsed.set_scheme("https");

    if let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) {
        if host == "m.soundcloud.com" || host == "www.soundcloud.com" {
            let _ = parsed.set_host(Some("soundcloud.com"));
        }
    }

    let kept: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| !k.starts_with("utm_") && k != "si" && k != "nd" && k != "fbclid")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    if kept.is_empty() {
        parsed.set_query(None);
    } else {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in kept {
            ser.append_pair(&k, &v);
        }
        let q = ser.finish();
        parsed.set_query(Some(&q));
    }
    parsed.set_fragment(None);

    let path = parsed.path().trim_end_matches('/').to_string();
    if path.is_empty() {
        parsed.set_path("/");
    } else {
        parsed.set_path(&path);
    }

    let mut out = parsed.to_string();
    if out.ends_with('/') && parsed.query().is_none() && parsed.path() == "/" {
        out.pop();
    }
    out
}

pub fn is_soundcloud_url(s: &str) -> bool {
    let trimmed = s.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host == "soundcloud.com" || host.ends_with(".soundcloud.com")
}

pub fn is_playlist_url(s: &str) -> bool {
    s.to_ascii_lowercase().contains("/sets/")
}

pub fn high_res_artwork_url(artwork_url: Option<&str>) -> Option<String> {
    let url = artwork_url?.trim();
    if url.is_empty() {
        return None;
    }
    Some(url.replace("-large.", "-t500x500."))
}

pub fn interruptible_sleep(duration: Duration, cancel: &AtomicBool) -> bool {
    let step = Duration::from_millis(100);
    let mut elapsed = Duration::ZERO;
    while elapsed < duration {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let chunk = (duration - elapsed).min(step);
        std::thread::sleep(chunk);
        elapsed += chunk;
    }
    !cancel.load(Ordering::Relaxed)
}

pub struct SoundCloudClient {
    http: Client,
    auth: SoundCloudAuth,
    client_id: Option<String>,
    site_base: String,
    api_base: String,
}

impl SoundCloudClient {
    pub fn new(auth: SoundCloudAuth, cached_client_id: Option<String>) -> Result<Self, ScError> {
        Self::with_bases(auth, cached_client_id, DEFAULT_SITE_BASE, DEFAULT_API_BASE)
    }

    pub fn with_bases(
        auth: SoundCloudAuth,
        cached_client_id: Option<String>,
        site_base: &str,
        api_base: &str,
    ) -> Result<Self, ScError> {
        let http = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(|e| ScError::Network(format!("Failed to initialize HTTP client: {e}")))?;

        Ok(Self {
            http,
            auth,
            client_id: cached_client_id.filter(|s| s.len() == 32),
            site_base: site_base.trim_end_matches('/').to_string(),
            api_base: api_base.trim_end_matches('/').to_string(),
        })
    }

    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    pub fn resolve_short_url(&self, raw_url: &str) -> Result<String, ScError> {
        let Ok(parsed) = Url::parse(raw_url.trim()) else {
            return Ok(clean_and_normalize_url(raw_url));
        };
        let is_short = parsed
            .host_str()
            .map(|h| h.eq_ignore_ascii_case("on.soundcloud.com"))
            .unwrap_or(false);
        if !is_short {
            return Ok(clean_and_normalize_url(raw_url));
        }

        let resp = self
            .http
            .head(raw_url.trim())
            .send()
            .or_else(|_| self.http.get(raw_url.trim()).send())
            .map_err(|e| ScError::Network(format!("Failed to resolve short link: {e}")))?;

        Ok(clean_and_normalize_url(resp.url().as_str()))
    }

    pub fn discover_client_id(&mut self) -> Result<String, ScError> {
        let html = self
            .http
            .get(&self.site_base)
            .send()
            .map_err(|e| ScError::Network(format!("Failed to load SoundCloud homepage: {e}")))?
            .error_for_status()
            .map_err(|e| ScError::Network(format!("SoundCloud homepage returned error: {e}")))?
            .text()
            .map_err(|e| ScError::Network(format!("Failed reading homepage body: {e}")))?;

        let script_re = Regex::new(r#"<script[^>]+src="([^"]+\.js[^"]*)""#).unwrap();
        let cid_re = Regex::new(r#"client_id\s*[:=]\s*["']([A-Za-z0-9]{32})["']"#).unwrap();

        let mut scripts: Vec<String> = script_re
            .captures_iter(&html)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .filter(|src| {
                src.contains("sndcdn.com/assets/")
                    || src.contains("/assets/")
                    || src.starts_with(&self.site_base)
            })
            .collect();

        if scripts.is_empty() {
            scripts = script_re
                .captures_iter(&html)
                .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
                .collect();
        }

        let base_url = Url::parse(&self.site_base).ok();
        for src in scripts.into_iter().rev() {
            let full_url = if src.starts_with("http://") || src.starts_with("https://") {
                src
            } else if let Some(ref base) = base_url {
                base.join(&src)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|_| src)
            } else {
                src
            };

            let Ok(resp) = self.http.get(&full_url).send() else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(js) = resp.text() else {
                continue;
            };
            if let Some(caps) = cid_re.captures(&js) {
                let cid = caps[1].to_string();
                self.client_id = Some(cid.clone());
                return Ok(cid);
            }
        }

        Err(ScError::Parse(
            "Could not discover SoundCloud client_id from page bundles.".to_string(),
        ))
    }

    fn ensure_client_id(&mut self) -> Result<(String, bool), ScError> {
        if let Some(cid) = &self.client_id {
            return Ok((cid.clone(), true));
        }
        let cid = self.discover_client_id()?;
        Ok((cid, false))
    }

    fn api_get_text(&self, full_url: &str, cancel: &AtomicBool) -> Result<String, ScError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }

        let mut req = self
            .http
            .get(full_url)
            .header("Accept", "application/json, text/javascript, */*; q=0.01")
            .header("Origin", "https://soundcloud.com")
            .header("Referer", "https://soundcloud.com/");

        if let Some(token) = &self.auth.oauth_token {
            req = req.header("Authorization", format!("OAuth {token}"));
        }
        if let Some(cookie) = &self.auth.cookie_header {
            req = req.header("Cookie", cookie);
        }

        let resp = req
            .send()
            .map_err(|e| ScError::Network(format!("API request failed: {e}")))?;

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            return Err(ScError::RateLimited { retry_after });
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            let body = resp.text().unwrap_or_default();
            return Err(ScError::Forbidden(format!("HTTP {}: {}", status.as_u16(), body)));
        }
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Err(ScError::TrackUnavailable(format!(
                "HTTP {} for {}",
                status.as_u16(),
                full_url
            )));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!(
                "HTTP {} from SoundCloud API",
                status.as_u16()
            )));
        }

        resp.text()
            .map_err(|e| ScError::Network(format!("Failed reading API response: {e}")))
    }

    fn api_get_with_cid_refresh(
        &mut self,
        build_url: impl Fn(&str) -> String,
        cancel: &AtomicBool,
    ) -> Result<String, ScError> {
        let (cid, was_cached) = self.ensure_client_id()?;
        let url = build_url(&cid);
        match self.api_get_text(&url, cancel) {
            Err(ScError::Forbidden(_)) if was_cached => {
                let fresh_cid = self.discover_client_id()?;
                let retry_url = build_url(&fresh_cid);
                self.api_get_text(&retry_url, cancel)
            }
            other => other,
        }
    }

    pub fn resolve(
        &mut self,
        raw_url: &str,
        cancel: &AtomicBool,
    ) -> Result<ResolvedResource, ScError> {
        let canonical = self.resolve_short_url(raw_url)?;
        let api_base = self.api_base.clone();
        let body = self.api_get_with_cid_refresh(
            |cid| {
                let mut u = Url::parse(&format!("{api_base}/resolve")).unwrap();
                u.query_pairs_mut()
                    .append_pair("url", &canonical)
                    .append_pair("client_id", cid);
                u.to_string()
            },
            cancel,
        )?;

        let val: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| ScError::Parse(format!("Invalid JSON from /resolve: {e}")))?;

        let kind = val.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "track" => {
                let track: Track = serde_json::from_value(val)
                    .map_err(|e| ScError::Parse(format!("Failed parsing track object: {e}")))?;
                Ok(ResolvedResource::Track(track))
            }
            "playlist" => {
                let pl: PlaylistRaw = serde_json::from_value(val)
                    .map_err(|e| ScError::Parse(format!("Failed parsing playlist object: {e}")))?;
                let hydrated = self.hydrate_playlist(pl, cancel)?;
                Ok(ResolvedResource::Playlist(hydrated))
            }
            other => Err(ScError::Parse(format!(
                "Unsupported SoundCloud resource kind: '{other}'"
            ))),
        }
    }

    fn hydrate_playlist(
        &mut self,
        pl: PlaylistRaw,
        cancel: &AtomicBool,
    ) -> Result<Playlist, ScError> {
        let mut full_by_id: HashMap<u64, Track> = HashMap::new();
        let mut ordered_ids: Vec<u64> = Vec::with_capacity(pl.tracks.len());
        let mut stub_ids: Vec<u64> = Vec::new();

        for item in &pl.tracks {
            let Some(id) = item.get("id").and_then(|v| v.as_u64()) else {
                continue;
            };
            ordered_ids.push(id);
            let has_media = item.get("title").is_some() && item.get("media").is_some();
            if has_media {
                if let Ok(t) = serde_json::from_value::<Track>(item.clone()) {
                    full_by_id.insert(t.id, t);
                    continue;
                }
            }
            stub_ids.push(id);
        }

        let api_base = self.api_base.clone();
        let pl_id = pl.id;
        let secret_token = pl.secret_token.clone();

        for chunk in stub_ids.chunks(50) {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            let ids_param = chunk
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");

            let body = self.api_get_with_cid_refresh(
                |cid| {
                    let mut u = Url::parse(&format!("{api_base}/tracks")).unwrap();
                    {
                        let mut qp = u.query_pairs_mut();
                        qp.append_pair("ids", &ids_param);
                        qp.append_pair("client_id", cid);
                        qp.append_pair("playlistId", &pl_id.to_string());
                        if let Some(tok) = &secret_token {
                            qp.append_pair("playlistSecretToken", tok);
                        }
                    }
                    u.to_string()
                },
                cancel,
            )?;

            let batch: Vec<Track> = serde_json::from_str(&body)
                .map_err(|e| ScError::Parse(format!("Failed parsing /tracks batch: {e}")))?;
            for t in batch {
                full_by_id.insert(t.id, t);
            }
        }

        let tracks = ordered_ids
            .into_iter()
            .map(|id| match full_by_id.remove(&id) {
                Some(t) => PlaylistTrackItem::Full(t),
                None => PlaylistTrackItem::Unavailable(id),
            })
            .collect();

        Ok(Playlist {
            id: pl.id,
            title: if pl.title.trim().is_empty() {
                "soundcloud_playlist".to_string()
            } else {
                pl.title
            },
            author: pl.user.map(|u| u.username).filter(|s| !s.is_empty()),
            tracks,
        })
    }

    pub fn fetch_cover_art(&self, artwork_url: Option<&str>) -> Option<Vec<u8>> {
        let url = high_res_artwork_url(artwork_url)?;
        let resp = self.http.get(&url).send().ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.bytes().ok()?;
        if bytes.is_empty() {
            None
        } else {
            Some(bytes.to_vec())
        }
    }

    pub fn download_track<F>(
        &mut self,
        track: &Track,
        cancel: &AtomicBool,
        mut on_progress: F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScError::Cancelled);
        }

        // Try original downloadable file first if OAuth token is configured
        if track.downloadable && track.has_downloads_left && self.auth.oauth_token.is_some() {
            if let Ok(dl) = self.try_original_download(track, cancel, &mut on_progress) {
                return Ok(dl);
            }
        }

        let candidates = select_transcodings(track);
        if candidates.is_empty() {
            return Err(ScError::TrackUnavailable(format!(
                "No playable streams for '{}'",
                track.title
            )));
        }

        let mut last_err: Option<ScError> = None;

        for (tr, is_preview) in candidates {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            let stream_url = match self.resolve_transcoding_url(tr, track, cancel) {
                Ok(u) => u,
                Err(e @ ScError::Cancelled) | Err(e @ ScError::RateLimited { .. }) => {
                    return Err(e);
                }
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };

            let is_progressive = tr.format.protocol.eq_ignore_ascii_case("progressive")
                && !stream_url.to_ascii_lowercase().contains(".m3u8");

            let res = if is_progressive {
                self.download_progressive(
                    &stream_url,
                    &tr.format.mime_type,
                    is_preview,
                    cancel,
                    &mut on_progress,
                )
            } else {
                self.download_hls(
                    &stream_url,
                    &tr.format.mime_type,
                    is_preview,
                    cancel,
                    &mut on_progress,
                )
            };

            match res {
                Ok(audio) => return Ok(audio),
                Err(e @ ScError::Cancelled) | Err(e @ ScError::RateLimited { .. }) => {
                    return Err(e);
                }
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            ScError::TrackUnavailable(format!("All stream candidates failed for '{}'", track.title))
        }))
    }

    fn try_original_download<F>(
        &mut self,
        track: &Track,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        let api_base = self.api_base.clone();
        let track_id = track.id;
        let body = self.api_get_with_cid_refresh(
            |cid| format!("{api_base}/tracks/{track_id}/download?client_id={cid}"),
            cancel,
        )?;
        let parsed: DownloadEndpointResp = serde_json::from_str(&body)
            .map_err(|e| ScError::Parse(format!("Invalid download endpoint response: {e}")))?;
        let redirect_uri = parsed
            .redirect_uri
            .ok_or_else(|| ScError::TrackUnavailable("Missing redirectUri".into()))?;
        self.download_progressive(&redirect_uri, "", false, cancel, on_progress)
    }

    fn resolve_transcoding_url(
        &mut self,
        tr: &Transcoding,
        track: &Track,
        cancel: &AtomicBool,
    ) -> Result<String, ScError> {
        let tr_url = tr.url.clone();
        let track_auth = track.track_authorization.clone().unwrap_or_default();
        let api_base = self.api_base.clone();

        let body = self.api_get_with_cid_refresh(
            |cid| {
                let mut u = Url::parse(&tr_url).unwrap_or_else(|_| {
                    Url::parse(&format!("{api_base}/{}", tr_url.trim_start_matches('/')))
                        .unwrap()
                });
                {
                    let mut qp = u.query_pairs_mut();
                    qp.append_pair("client_id", cid);
                    if !track_auth.is_empty() {
                        qp.append_pair("track_authorization", &track_auth);
                    }
                }
                u.to_string()
            },
            cancel,
        )?;

        let parsed: StreamEndpointResp = serde_json::from_str(&body)
            .map_err(|e| ScError::Parse(format!("Invalid transcoding response JSON: {e}")))?;
        Ok(parsed.url)
    }

    fn download_progressive<F>(
        &self,
        url: &str,
        mime_type: &str,
        is_preview: bool,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        let mut resp = self
            .http
            .get(url)
            .send()
            .map_err(|e| ScError::Network(format!("Stream download failed: {e}")))?;

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ScError::RateLimited { retry_after: None });
        }
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Err(ScError::TrackUnavailable(format!("Stream returned HTTP {status}")));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!("Stream returned HTTP {status}")));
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
            format_hint: mime_to_ext(mime_type, None).map(str::to_string),
            is_preview,
        })
    }

    fn download_hls<F>(
        &self,
        playlist_url: &str,
        mime_type: &str,
        is_preview: bool,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadedAudio, ScError>
    where
        F: FnMut(f32),
    {
        let mut cur_url = playlist_url.to_string();
        let (init_url, segment_urls) = {
            let mut resolved = None;
            for _depth in 0..3 {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ScError::Cancelled);
                }
                let text = self.fetch_text(&cur_url)?;
                match parse_hls_manifest(&cur_url, &text)? {
                    HlsManifest::Master(variants) => {
                        let best = pick_best_hls_variant(&variants).ok_or_else(|| {
                            ScError::TrackUnavailable("No compatible audio variant in HLS master".into())
                        })?;
                        cur_url = best.url.clone();
                    }
                    HlsManifest::Media {
                        init_url,
                        segment_urls,
                    } => {
                        resolved = Some((init_url, segment_urls));
                        break;
                    }
                }
            }
            resolved.ok_or_else(|| {
                ScError::Parse("HLS master playlist nested too deeply".to_string())
            })?
        };

        if segment_urls.is_empty() {
            return Err(ScError::TrackUnavailable(
                "HLS playlist contained zero media segments".to_string(),
            ));
        }

        let mut tasks = Vec::with_capacity(segment_urls.len() + 1);
        let has_init = init_url.is_some();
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
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if first_err.lock().unwrap().is_some() {
                        return;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        return;
                    }
                    match self.fetch_bytes_with_retries(&tasks[idx], cancel) {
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

            // Progress watcher in scope until workers finish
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
        let total_bytes: usize = parts.iter().filter_map(|p| p.as_ref().map(|b| b.len())).sum();
        let mut combined = Vec::with_capacity(total_bytes);
        for part in parts {
            let data = part.ok_or_else(|| {
                ScError::Network("Missing downloaded HLS segment".to_string())
            })?;
            combined.extend_from_slice(&data);
        }

        on_progress(1.0);
        let hint = if has_init {
            Some("mp4".to_string())
        } else {
            mime_to_ext(mime_type, tasks.last().map(String::as_str)).map(str::to_string)
        };

        Ok(DownloadedAudio {
            bytes: combined,
            format_hint: hint,
            is_preview,
        })
    }

    fn fetch_text(&self, url: &str) -> Result<String, ScError> {
        let resp = self
            .http
            .get(url)
            .send()
            .map_err(|e| ScError::Network(format!("Failed fetching {url}: {e}")))?;
        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ScError::RateLimited { retry_after: None });
        }
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Err(ScError::TrackUnavailable(format!("HTTP {status} for {url}")));
        }
        if !status.is_success() {
            return Err(ScError::Network(format!("HTTP {status} fetching {url}")));
        }
        resp.text()
            .map_err(|e| ScError::Network(format!("Failed reading text from {url}: {e}")))
    }

    fn fetch_bytes_with_retries(&self, url: &str, cancel: &AtomicBool) -> Result<Vec<u8>, ScError> {
        let mut last_err = None;
        for attempt in 0..5 {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScError::Cancelled);
            }
            match self.http.get(url).send() {
                Ok(resp) => {
                    let status = resp.status();
                    if status == StatusCode::TOO_MANY_REQUESTS {
                        return Err(ScError::RateLimited { retry_after: None });
                    }
                    if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
                        return Err(ScError::TrackUnavailable(format!(
                            "Segment missing (HTTP {status})"
                        )));
                    }
                    if status.is_success() {
                        match resp.bytes() {
                            Ok(b) => return Ok(b.to_vec()),
                            Err(e) => {
                                last_err = Some(ScError::Network(format!(
                                    "Failed reading segment body: {e}"
                                )));
                            }
                        }
                    } else {
                        last_err = Some(ScError::Network(format!(
                            "Segment returned HTTP {status}"
                        )));
                    }
                }
                Err(e) => {
                    last_err = Some(ScError::Network(format!("Segment request failed: {e}")));
                }
            }

            let backoff = Duration::from_millis(250 * (attempt as u64 + 1));
            if !interruptible_sleep(backoff, cancel) {
                return Err(ScError::Cancelled);
            }
        }
        Err(last_err.unwrap_or_else(|| ScError::Network("Segment download failed".into())))
    }
}

pub fn select_transcodings(track: &Track) -> Vec<(&Transcoding, bool)> {
    let mut non_snipped: Vec<&Transcoding> = track
        .media
        .transcodings
        .iter()
        .filter(|t| !t.snipped)
        .collect();
    let is_preview = non_snipped.is_empty();
    let mut pool: Vec<&Transcoding> = if is_preview {
        track.media.transcodings.iter().collect()
    } else {
        std::mem::take(&mut non_snipped)
    };

    pool.sort_by_key(|t| transcoding_rank(t));
    pool.into_iter().map(|t| (t, is_preview)).collect()
}

fn transcoding_rank(t: &Transcoding) -> (u8, std::cmp::Reverse<u32>) {
    let mime = t.format.mime_type.to_ascii_lowercase();
    let proto = t.format.protocol.to_ascii_lowercase();
    let preset = t.preset.as_deref().unwrap_or("").to_ascii_lowercase();

    let bitrate = if preset.contains("320") {
        320
    } else if preset.contains("256") {
        256
    } else if preset.contains("160") || preset.contains("hq") {
        160
    } else if preset.contains("128") {
        128
    } else if preset.contains("96") {
        96
    } else {
        0
    };

    let tier = if mime.contains("mp4") && (bitrate >= 160 || preset.contains("hq")) {
        0
    } else if proto == "progressive" && mime.contains("mpeg") {
        1
    } else if proto == "hls" && mime.contains("mpeg") && !mime.contains("mpegurl") {
        2
    } else if mime.contains("mp4") {
        3
    } else if mime.contains("ogg") || mime.contains("opus") {
        4
    } else if mime.contains("mpegurl") {
        5
    } else {
        6
    };

    (tier, std::cmp::Reverse(bitrate))
}

fn mime_to_ext(mime: &str, seg_url: Option<&str>) -> Option<&'static str> {
    let m = mime.to_ascii_lowercase();
    if m.contains("mp4") || m.contains("aac") {
        Some("mp4")
    } else if m.contains("mpeg") && !m.contains("mpegurl") {
        Some("mp3")
    } else if m.contains("ogg") || m.contains("opus") {
        Some("ogg")
    } else if let Some(u) = seg_url {
        let lower = u.to_ascii_lowercase();
        if lower.contains(".m4s") || lower.contains(".mp4") || lower.contains(".m4a") {
            Some("mp4")
        } else if lower.contains(".mp3") {
            Some("mp3")
        } else if lower.contains(".ogg") {
            Some("ogg")
        } else {
            None
        }
    } else {
        None
    }
}

pub fn parse_hls_manifest(base_url: &str, manifest: &str) -> Result<HlsManifest, ScError> {
    let base = Url::parse(base_url)
        .map_err(|e| ScError::Parse(format!("Invalid HLS base URL '{base_url}': {e}")))?;

    let lines: Vec<&str> = manifest.lines().map(str::trim).collect();
    if lines.iter().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
        let mut variants = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if let Some(attrs) = lines[i].strip_prefix("#EXT-X-STREAM-INF:") {
                let bandwidth = extract_u64_attr(attrs, "BANDWIDTH").unwrap_or(0);
                let codecs = extract_quoted_attr(attrs, "CODECS");
                let mut j = i + 1;
                while j < lines.len() && (lines[j].is_empty() || lines[j].starts_with('#')) {
                    j += 1;
                }
                if j < lines.len() {
                    let joined = base
                        .join(lines[j])
                        .map_err(|e| ScError::Parse(format!("Invalid variant URI: {e}")))?;
                    variants.push(HlsVariant {
                        bandwidth,
                        codecs,
                        url: joined.to_string(),
                    });
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
        return Ok(HlsManifest::Master(variants));
    }

    let mut init_url = None;
    let mut segment_urls = Vec::new();

    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let method = extract_unquoted_or_quoted_attr(rest, "METHOD")
                .unwrap_or_default()
                .to_ascii_uppercase();
            if !method.is_empty() && method != "NONE" {
                return Err(ScError::TrackUnavailable(format!(
                    "Encrypted HLS stream ({method}) is not supported"
                )));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some(uri) = extract_quoted_attr(rest, "URI") {
                let joined = base
                    .join(&uri)
                    .map_err(|e| ScError::Parse(format!("Invalid EXT-X-MAP URI: {e}")))?;
                init_url = Some(joined.to_string());
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let joined = base
            .join(line)
            .map_err(|e| ScError::Parse(format!("Invalid HLS segment URI '{line}': {e}")))?;
        segment_urls.push(joined.to_string());
    }

    Ok(HlsManifest::Media {
        init_url,
        segment_urls,
    })
}

pub fn pick_best_hls_variant(variants: &[HlsVariant]) -> Option<&HlsVariant> {
    variants
        .iter()
        .filter(|v| match v.codecs.as_deref() {
            None => true,
            Some(c) => {
                let lc = c.to_ascii_lowercase();
                lc.contains("mp4a") || lc.contains("mp3")
            }
        })
        .max_by_key(|v| v.bandwidth)
        .or_else(|| variants.iter().max_by_key(|v| v.bandwidth))
}

fn extract_u64_attr(attrs: &str, key: &str) -> Option<u64> {
    let pat = format!("{key}=");
    let pos = attrs.find(&pat)?;
    let rest = &attrs[pos + pat.len()..];
    let end = rest.find(',').unwrap_or(rest.len());
    rest[..end].trim().trim_matches('"').parse().ok()
}

fn extract_quoted_attr(attrs: &str, key: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{key}={quote}");
        if let Some(pos) = attrs.find(&pat) {
            let rest = &attrs[pos + pat.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

fn extract_unquoted_or_quoted_attr(attrs: &str, key: &str) -> Option<String> {
    if let Some(q) = extract_quoted_attr(attrs, key) {
        return Some(q);
    }
    let pat = format!("{key}=");
    let pos = attrs.find(&pat)?;
    let rest = &attrs[pos + pat.len()..];
    let end = rest.find(',').unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_cleaning_and_detection() {
        assert!(is_soundcloud_url("https://soundcloud.com/artist/track"));
        assert!(is_soundcloud_url("http://m.soundcloud.com/artist/sets/mix"));
        assert!(is_soundcloud_url("https://on.soundcloud.com/AbCdE"));
        assert!(!is_soundcloud_url("https://youtube.com/watch?v=1"));

        assert!(is_playlist_url("https://soundcloud.com/artist/sets/mix"));
        assert!(!is_playlist_url("https://soundcloud.com/artist/track"));

        let cleaned = clean_and_normalize_url(
            "http://m.soundcloud.com/artist/sets/mix/?utm_source=clipboard&si=123&secret_token=s-abc#t=10",
        );
        assert_eq!(
            cleaned,
            "https://soundcloud.com/artist/sets/mix?secret_token=s-abc"
        );
    }

    #[test]
    fn parses_fmp4_hls_media_manifest_with_init_and_relative_uris() {
        let m3u8 = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MAP:URI=\"init.m4s?token=abc\"
#EXTINF:10.0,
data000.m4s?token=abc
#EXTINF:9.5,
https://cdn.example.com/data001.m4s
";
        let parsed =
            parse_hls_manifest("https://media.example.com/track/hls/playlist.m3u8", m3u8).unwrap();
        assert_eq!(
            parsed,
            HlsManifest::Media {
                init_url: Some("https://media.example.com/track/hls/init.m4s?token=abc".into()),
                segment_urls: vec![
                    "https://media.example.com/track/hls/data000.m4s?token=abc".into(),
                    "https://cdn.example.com/data001.m4s".into(),
                ],
            }
        );
    }

    #[test]
    fn parses_master_playlist_and_picks_highest_aac_variant() {
        let m3u8 = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"opus\"
opus64.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=160000,CODECS=\"mp4a.40.2\"
aac160.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=96000,CODECS=\"mp4a.40.2\"
aac96.m3u8
";
        let parsed = parse_hls_manifest("https://sc.example.com/master.m3u8", m3u8).unwrap();
        let HlsManifest::Master(variants) = parsed else {
            panic!("expected master");
        };
        let best = pick_best_hls_variant(&variants).unwrap();
        assert_eq!(best.bandwidth, 160000);
        assert_eq!(best.url, "https://sc.example.com/aac160.m3u8");
    }

    #[test]
    fn rejects_aes128_encrypted_hls() {
        let m3u8 = "\
#EXTM3U
#EXT-X-KEY:METHOD=AES-128,URI=\"https://example.com/key\"
#EXTINF:10.0,
seg0.ts
";
        let err = parse_hls_manifest("https://example.com/p.m3u8", m3u8).unwrap_err();
        assert!(matches!(err, ScError::TrackUnavailable(_)));
    }
}
