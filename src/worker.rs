use crate::audio::{decode_audio, encode_mp3, encode_wav, TrackMetadata};
use crate::auth::{load_auth, SoundCloudAuth};
use crate::config::{AudioFormat, AuthMode, Mp3Quality};
use crate::soundcloud::{
    interruptible_sleep, Playlist, PlaylistTrackItem, ResolvedResource, ScError, SoundCloudClient,
    Track,
};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    Progress { percent: f32, label: String },
    Status(String),
    Warning(String),
    ClientIdUpdated(String),
    Finished(PathBuf),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct ConversionRequest {
    pub url: String,
    pub output_dir: PathBuf,
    pub playlist: bool,
    pub format: AudioFormat,
    pub quality: Mp3Quality,
    pub auth_mode: AuthMode,
    pub cached_client_id: Option<String>,
    pub base_overrides: Option<(String, String)>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ResumeState {
    completed: HashMap<u64, String>,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn safe_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            continue;
        }
        out.push(ch);
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']).to_string();
    let candidate = if trimmed.is_empty() {
        "output".to_string()
    } else {
        trimmed
    };
    let upper = candidate.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        format!("_{candidate}")
    } else {
        candidate
    }
}

pub fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = path.extension().and_then(|e| e.to_str());
    let mut i = 1usize;
    loop {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({i}).{e}"),
            _ => format!("{stem} ({i})"),
        };
        let cand = parent.join(name);
        if !cand.exists() {
            return cand;
        }
        i += 1;
    }
}

pub fn run_conversion(
    req: ConversionRequest,
    cancel: Arc<AtomicBool>,
    mut emit: impl FnMut(WorkerEvent),
) {
    if cancel.load(Ordering::Relaxed) {
        emit(WorkerEvent::Error("Cancelled.".to_string()));
        return;
    }

    if let Err(e) = fs::create_dir_all(&req.output_dir) {
        emit(WorkerEvent::Error(format!(
            "Cannot create output folder: {e}"
        )));
        return;
    }

    let auth = match load_auth(&req.auth_mode) {
        Ok(a) => a,
        Err(e) => {
            emit(WorkerEvent::Error(e));
            return;
        }
    };

    let mut client = match create_client(&req, auth) {
        Ok(c) => c,
        Err(e) => {
            emit(WorkerEvent::Error(e.to_string()));
            return;
        }
    };

    let prev_cid = req.cached_client_id.clone();

    if req.playlist {
        run_playlist(&req, &mut client, &cancel, &mut emit);
    } else {
        run_single(&req, &mut client, &cancel, &mut emit);
    }

    if let Some(new_cid) = client.client_id() {
        if prev_cid.as_deref() != Some(new_cid) {
            emit(WorkerEvent::ClientIdUpdated(new_cid.to_string()));
        }
    }
}

fn create_client(req: &ConversionRequest, auth: SoundCloudAuth) -> Result<SoundCloudClient, ScError> {
    if let Some((site, api)) = &req.base_overrides {
        SoundCloudClient::with_bases(auth, req.cached_client_id.clone(), site, api)
    } else {
        SoundCloudClient::new(auth, req.cached_client_id.clone())
    }
}

fn run_single(
    req: &ConversionRequest,
    client: &mut SoundCloudClient,
    cancel: &AtomicBool,
    emit: &mut impl FnMut(WorkerEvent),
) {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let job_dir = req
        .output_dir
        .join(format!("sc_song_{}_{}", std::process::id(), nonce));
    if let Err(e) = fs::create_dir_all(&job_dir) {
        emit(WorkerEvent::Error(format!(
            "Cannot create temp folder: {e}"
        )));
        return;
    }
    let _guard = TempDirGuard(job_dir.clone());

    emit(WorkerEvent::Status("Resolving track…".to_string()));
    let resource = match client.resolve(&req.url, cancel) {
        Ok(r) => r,
        Err(e) => {
            emit(WorkerEvent::Error(format_single_error(&e)));
            return;
        }
    };

    let track = match resource {
        ResolvedResource::Track(t) => t,
        ResolvedResource::Playlist(_) => {
            emit(WorkerEvent::Error(
                "This link points to a playlist. Use \"Convert Playlist (ZIP)\" instead."
                    .to_string(),
            ));
            return;
        }
    };

    let title = if track.title.trim().is_empty() {
        "unknown track".to_string()
    } else {
        track.title.clone()
    };

    emit(WorkerEvent::Status(format!("Downloading '{title}'…")));
    let audio = match client.download_track(&track, cancel, |frac| {
        emit(WorkerEvent::Progress {
            percent: (frac * 85.0).clamp(0.0, 85.0),
            label: title.clone(),
        });
    }) {
        Ok(a) => a,
        Err(e) => {
            emit(WorkerEvent::Error(format_single_error(&e)));
            return;
        }
    };

    if audio.is_preview {
        emit(WorkerEvent::Warning(
            "Only a 30-second preview stream was publicly available for this track (add Firefox cookies or an OAuth token if you have access).".to_string(),
        ));
    }

    if cancel.load(Ordering::Relaxed) {
        emit(WorkerEvent::Error("Cancelled by user.".to_string()));
        return;
    }

    let enc_msg = match req.format {
        AudioFormat::Mp3 => format!("Encoding '{title}' to MP3 ({} kbps)…", req.quality.kbps()),
        AudioFormat::Wav => format!("Encoding '{title}' to WAV (lossless)…"),
    };
    emit(WorkerEvent::Status(enc_msg));
    emit(WorkerEvent::Progress {
        percent: 90.0,
        label: "encoding…".to_string(),
    });

    let pcm = match decode_audio(audio.bytes, audio.format_hint.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            emit(WorkerEvent::Error(format!("Audio decoding failed: {e}")));
            return;
        }
    };

    let cover_jpeg = if req.format == AudioFormat::Mp3 {
        client.fetch_cover_art(track.artwork_url.as_deref())
    } else {
        None
    };

    let meta = TrackMetadata {
        title: title.clone(),
        artist: track.user.as_ref().map(|u| u.username.clone()),
        album: None,
        track_number: None,
        total_tracks: None,
        cover_jpeg,
    };

    let base_name = format!("{}.{}", safe_filename(&title), req.format.ext());
    let temp_out = job_dir.join(&base_name);

    let encode_res = match req.format {
        AudioFormat::Mp3 => encode_mp3(&pcm, req.quality.kbps(), &meta, &temp_out),
        AudioFormat::Wav => encode_wav(&pcm, &temp_out),
    };
    if let Err(e) = encode_res {
        emit(WorkerEvent::Error(format!("Encoding failed: {e}")));
        return;
    }

    let dest = unique_path(&req.output_dir.join(&base_name));
    if let Err(e) = fs::rename(&temp_out, &dest) {
        emit(WorkerEvent::Error(format!(
            "Failed moving converted file to output folder: {e}"
        )));
        return;
    }

    emit(WorkerEvent::Progress {
        percent: 100.0,
        label: "done".to_string(),
    });
    emit(WorkerEvent::Finished(dest));
}

fn run_playlist(
    req: &ConversionRequest,
    client: &mut SoundCloudClient,
    cancel: &AtomicBool,
    emit: &mut impl FnMut(WorkerEvent),
) {
    emit(WorkerEvent::Status("Resolving playlist…".to_string()));
    let canonical_url = match client.resolve_short_url(&req.url) {
        Ok(u) => u,
        Err(e) => {
            emit(WorkerEvent::Error(e.to_string()));
            return;
        }
    };

    let key_input = match req.format {
        AudioFormat::Mp3 => format!("{}|mp3|{}", canonical_url, req.quality.kbps()),
        AudioFormat::Wav => format!("{}|wav|lossless", canonical_url),
    };
    let hash = Md5::digest(key_input.as_bytes());
    let tmp_key = format!("{hash:x}")[..12].to_string();
    let tmp_dir = req.output_dir.join(format!("playlist_tmp_{tmp_key}"));

    if let Err(e) = fs::create_dir_all(&tmp_dir) {
        emit(WorkerEvent::Error(format!(
            "Cannot create playlist resume folder: {e}"
        )));
        return;
    }

    let resume_path = tmp_dir.join("resume.json");
    let mut resume = load_resume_state(&resume_path, &tmp_dir);

    let resource = match client.resolve(&canonical_url, cancel) {
        Ok(r) => r,
        Err(e) => {
            emit(WorkerEvent::Error(format_playlist_error(&e, resume.completed.len())));
            return;
        }
    };

    let playlist: Playlist = match resource {
        ResolvedResource::Playlist(p) => p,
        ResolvedResource::Track(_) => {
            emit(WorkerEvent::Error(
                "This link points to a single track. Use \"Convert Song\" instead.".to_string(),
            ));
            return;
        }
    };

    let total = playlist.tracks.len();
    if total == 0 {
        emit(WorkerEvent::Error("Playlist contains no tracks.".to_string()));
        return;
    }

    let pad_width = total.to_string().len().max(2);
    let already_done = playlist
        .tracks
        .iter()
        .filter(|item| match item {
            PlaylistTrackItem::Full(t) => resume
                .completed
                .get(&t.id)
                .map(|f| tmp_dir.join(f).is_file())
                .unwrap_or(false),
            PlaylistTrackItem::Unavailable(_) => false,
        })
        .count();

    if already_done > 0 {
        emit(WorkerEvent::Status(format!(
            "Resuming '{}' — {already_done}/{total} tracks already converted…",
            playlist.title
        )));
    } else {
        emit(WorkerEvent::Status(format!(
            "Downloading '{}' ({total} tracks)…",
            playlist.title
        )));
    }

    let mut ordered_files: Vec<PathBuf> = Vec::with_capacity(total);
    let mut skipped_tracks: Vec<String> = Vec::new();

    for (idx, item) in playlist.tracks.iter().enumerate() {
        let track_num = idx + 1;
        if cancel.load(Ordering::Relaxed) {
            emit(WorkerEvent::Error(format!(
                "Cancelled by user. {} converted tracks are kept — re-run the same playlist link to resume.",
                ordered_files.len()
            )));
            return;
        }

        let track: &Track = match item {
            PlaylistTrackItem::Unavailable(id) => {
                skipped_tracks.push(format!("Track #{track_num} (ID {id}) unavailable"));
                continue;
            }
            PlaylistTrackItem::Full(t) => t,
        };

        if let Some(existing_name) = resume.completed.get(&track.id) {
            let existing_path = tmp_dir.join(existing_name);
            if existing_path.is_file() {
                ordered_files.push(existing_path);
                let pct = (track_num as f32 / total as f32) * 90.0;
                emit(WorkerEvent::Progress {
                    percent: pct,
                    label: format!("track {track_num}/{total} (cached): {}", track.title),
                });
                continue;
            }
        }

        let title = if track.title.trim().is_empty() {
            format!("Track {track_num}")
        } else {
            track.title.clone()
        };

        emit(WorkerEvent::Status(format!(
            "Downloading track {track_num}/{total}: {title}…"
        )));

        let audio = match download_track_with_429_backoff(
            client,
            track,
            idx,
            total,
            &title,
            cancel,
            emit,
        ) {
            Ok(a) => a,
            Err(e @ ScError::Cancelled)
            | Err(e @ ScError::RateLimited { .. })
            | Err(e @ ScError::Forbidden(_)) => {
                emit(WorkerEvent::Error(format_playlist_error(&e, ordered_files.len())));
                return;
            }
            Err(e) => {
                skipped_tracks.push(format!("{title} ({e})"));
                continue;
            }
        };

        if cancel.load(Ordering::Relaxed) {
            emit(WorkerEvent::Error(format!(
                "Cancelled by user. {} converted tracks are kept — re-run the same playlist link to resume.",
                ordered_files.len()
            )));
            return;
        }

        let pcm = match decode_audio(audio.bytes, audio.format_hint.as_deref()) {
            Ok(p) => p,
            Err(e) => {
                skipped_tracks.push(format!("{title} (decode error: {e})"));
                continue;
            }
        };

        let cover_jpeg = if req.format == AudioFormat::Mp3 {
            client.fetch_cover_art(track.artwork_url.as_deref())
        } else {
            None
        };

        let meta = TrackMetadata {
            title: title.clone(),
            artist: track.user.as_ref().map(|u| u.username.clone()),
            album: Some(playlist.title.clone()),
            track_number: Some(track_num as u32),
            total_tracks: Some(total as u32),
            cover_jpeg,
        };

        let fname = format!(
            "{:0width$} - {}.{}",
            track_num,
            safe_filename(&title),
            req.format.ext(),
            width = pad_width
        );
        let dest_track = tmp_dir.join(&fname);

        let encode_res = match req.format {
            AudioFormat::Mp3 => encode_mp3(&pcm, req.quality.kbps(), &meta, &dest_track),
            AudioFormat::Wav => encode_wav(&pcm, &dest_track),
        };
        if let Err(e) = encode_res {
            emit(WorkerEvent::Error(format!(
                "Encoding failed on '{title}': {e}\n\n{} converted tracks are kept — re-run to resume.",
                ordered_files.len()
            )));
            return;
        }

        resume.completed.insert(track.id, fname);
        if let Err(e) = save_resume_state(&resume_path, &resume) {
            emit(WorkerEvent::Warning(format!(
                "Warning: could not update resume state: {e}"
            )));
        }
        ordered_files.push(dest_track);

        if track_num < total {
            let jitter_ms = 1500 + ((track_num as u64 * 379) % 1500);
            if !interruptible_sleep(Duration::from_millis(jitter_ms), cancel) {
                emit(WorkerEvent::Error(format!(
                    "Cancelled by user. {} converted tracks are kept — re-run the same playlist link to resume.",
                    ordered_files.len()
                )));
                return;
            }
        }
    }

    if ordered_files.is_empty() {
        emit(WorkerEvent::Error(format!(
            "No {} files were produced for this playlist.",
            req.format.label()
        )));
        return;
    }

    let ok_count = ordered_files.len();
    if skipped_tracks.is_empty() {
        emit(WorkerEvent::Status(format!(
            "All {ok_count} tracks converted. Creating ZIP…"
        )));
    } else {
        emit(WorkerEvent::Status(format!(
            "Converted {ok_count}/{total} tracks ({} unavailable skipped). Creating ZIP…",
            skipped_tracks.len()
        )));
    }

    let zip_name = format!("{}.zip", safe_filename(&playlist.title));
    let zip_path = unique_path(&req.output_dir.join(zip_name));
    let zip_part = {
        let mut os = zip_path.as_os_str().to_os_string();
        os.push(".part");
        PathBuf::from(os)
    };

    let compression = match req.format {
        AudioFormat::Mp3 => CompressionMethod::Stored,
        AudioFormat::Wav => CompressionMethod::Deflated,
    };

    if let Err(e) = build_zip(
        &ordered_files,
        &zip_part,
        compression,
        cancel,
        |i, n| {
            let pct = 90.0 + (i as f32 / n as f32) * 10.0;
            emit(WorkerEvent::Progress {
                percent: pct,
                label: format!("zipping {i}/{n}"),
            });
        },
    ) {
        let _ = fs::remove_file(&zip_part);
        emit(WorkerEvent::Error(e));
        return;
    }

    if let Err(e) = fs::rename(&zip_part, &zip_path) {
        let _ = fs::remove_file(&zip_part);
        emit(WorkerEvent::Error(format!(
            "Failed finalizing ZIP archive: {e}"
        )));
        return;
    }

    let _ = fs::remove_dir_all(&tmp_dir);

    if !skipped_tracks.is_empty() {
        emit(WorkerEvent::Warning(format!(
            "Skipped {} unavailable track(s): {}",
            skipped_tracks.len(),
            skipped_tracks
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }

    emit(WorkerEvent::Progress {
        percent: 100.0,
        label: "done".to_string(),
    });
    emit(WorkerEvent::Finished(zip_path));
}

fn download_track_with_429_backoff(
    client: &mut SoundCloudClient,
    track: &Track,
    idx: usize,
    total: usize,
    title: &str,
    cancel: &AtomicBool,
    emit: &mut impl FnMut(WorkerEvent),
) -> Result<crate::soundcloud::DownloadedAudio, ScError> {
    let delays = [15u64, 45u64];
    let track_num = idx + 1;
    let base = (idx as f32 / total as f32) * 90.0;
    let span = 90.0 / total as f32;
    for attempt in 0..=delays.len() {
        match client.download_track(track, cancel, |frac| {
            emit(WorkerEvent::Progress {
                percent: (base + frac * span).clamp(0.0, 90.0),
                label: format!("track {track_num}/{total}: {title}"),
            });
        }) {
            Ok(audio) => return Ok(audio),
            Err(ScError::RateLimited { retry_after }) if attempt < delays.len() => {
                let wait_secs = retry_after.unwrap_or(delays[attempt]).clamp(5, 120);
                emit(WorkerEvent::Status(format!(
                    "Rate limit (429) — waiting {wait_secs}s before retry…"
                )));
                if !interruptible_sleep(Duration::from_secs(wait_secs), cancel) {
                    return Err(ScError::Cancelled);
                }
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn build_zip(
    files: &[PathBuf],
    zip_part: &Path,
    compression: CompressionMethod,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<(), String> {
    let file = File::create(zip_part).map_err(|e| format!("Failed creating ZIP file: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(compression);
    let mut used_names: HashSet<String> = HashSet::new();
    let total = files.len();

    for (idx, path) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(
                "Cancelled by user. Your converted tracks are kept — re-run the same playlist link to resume and finish the ZIP.".to_string(),
            );
        }

        let raw_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("track.audio");
        let entry_name = dedup_zip_name(raw_name, &mut used_names);

        zip.start_file(&entry_name, options)
            .map_err(|e| format!("ZIP entry error: {e}"))?;
        let mut src =
            File::open(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
        io::copy(&mut src, &mut zip).map_err(|e| format!("ZIP write error: {e}"))?;

        on_progress(idx + 1, total);
    }

    zip.finish()
        .map_err(|e| format!("Failed finalizing ZIP archive: {e}"))?;
    Ok(())
}

fn dedup_zip_name(raw_name: &str, used: &mut HashSet<String>) -> String {
    let candidate = safe_filename(raw_name);
    if used.insert(candidate.to_ascii_lowercase()) {
        return candidate;
    }
    let p = Path::new(&candidate);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("track");
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut i = 1usize;
    loop {
        let next = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        if used.insert(next.to_ascii_lowercase()) {
            return next;
        }
        i += 1;
    }
}

fn load_resume_state(path: &Path, tmp_dir: &Path) -> ResumeState {
    let Ok(raw) = fs::read_to_string(path) else {
        return ResumeState::default();
    };
    let mut state: ResumeState = serde_json::from_str(&raw).unwrap_or_default();
    state
        .completed
        .retain(|_, fname| tmp_dir.join(fname).is_file());
    state
}

fn save_resume_state(path: &Path, state: &ResumeState) -> Result<(), String> {
    let part = {
        let mut os = path.as_os_str().to_os_string();
        os.push(".part");
        PathBuf::from(os)
    };
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("Serialize resume error: {e}"))?;
    fs::write(&part, json).map_err(|e| format!("Write resume error: {e}"))?;
    fs::rename(&part, path).map_err(|e| format!("Rename resume error: {e}"))
}

fn format_single_error(err: &ScError) -> String {
    match err {
        ScError::Cancelled => "Cancelled by user.".to_string(),
        ScError::RateLimited { .. } => {
            "SoundCloud rate limit hit (HTTP 429). Wait 10–15 minutes before trying again."
                .to_string()
        }
        ScError::Forbidden(_) => {
            "SoundCloud blocked the request (HTTP 403). Select your Firefox profile, cookies.txt, or OAuth token and try again.".to_string()
        }
        other => other.to_string(),
    }
}

fn format_playlist_error(err: &ScError, saved_count: usize) -> String {
    let kept_note = if saved_count > 0 {
        format!(" Your {saved_count} converted tracks are kept — re-run the same playlist link to resume.")
    } else {
        String::new()
    };
    match err {
        ScError::Cancelled => format!("Cancelled by user.{kept_note}"),
        ScError::RateLimited { .. } => {
            format!("SoundCloud rate limit hit (HTTP 429). Wait 10–15 minutes, then re-run the same playlist link.{kept_note}")
        }
        ScError::Forbidden(_) => {
            format!("SoundCloud blocked the request (HTTP 403). Configure Firefox cookies, cookies.txt, or an OAuth token and re-run.{kept_note}")
        }
        other => format!("{other}{kept_note}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn filename_sanitization_and_unique_paths() {
        assert_eq!(safe_filename("a/b:c*d?\"e<f>g|h."), "abcdefgh");
        assert_eq!(safe_filename("   ...  "), "output");
        assert_eq!(safe_filename("CON"), "_CON");

        let dir = std::env::temp_dir().join(format!("sv_uniq_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("song.mp3");
        fs::write(&p, b"1").unwrap();
        let u1 = unique_path(&p);
        assert_eq!(u1, dir.join("song (1).mp3"));
        fs::write(&u1, b"2").unwrap();
        assert_eq!(unique_path(&p), dir.join("song (2).mp3"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn make_test_wav_bytes() -> Vec<u8> {
        let mut cursor = io::Cursor::new(Vec::new());
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::new(&mut cursor, spec).unwrap();
        for i in 0..4410 {
            let s = ((i as f32 / 44100.0 * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16;
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
        cursor.into_inner()
    }

    #[test]
    fn mock_playlist_stub_hydration_cancel_and_resume() {
        let wav_bytes = Arc::new(make_test_wav_bytes());
        let stream_hits_t1 = Arc::new(AtomicUsize::new(0));
        let stream_hits_t2 = Arc::new(AtomicUsize::new(0));

        let (base, stop, srv) = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let base = format!("http://127.0.0.1:{port}");
            let base_c = base.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_c = stop.clone();
            let wav1 = wav_bytes.clone();
            let h1 = stream_hits_t1.clone();
            let h2 = stream_hits_t2.clone();
            let handle = std::thread::spawn(move || {
                while !stop_c.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let req_str = String::from_utf8_lossy(&buf[..n]);
                            let path = req_str
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let (status, ctype, body) = if path == "/" {
                                (200, "text/html", b"<script src=\"/assets/app.js\"></script>".to_vec())
                            } else if path == "/assets/app.js" {
                                (200, "application/javascript", br#"var x = {client_id:"ABCDEFGHIJKLMNOPQRSTUVWXYZ123456"};"#.to_vec())
                            } else if path.starts_with("/api/resolve") {
                                let json = format!(
                                    r#"{{"kind":"playlist","id":999,"title":"Test Mix","user":{{"username":"DJ Mock"}},"tracks":[{{"id":101,"title":"First Song","user":{{"username":"A1"}},"media":{{"transcodings":[{{"url":"{base_c}/api/stream/101","snipped":false,"format":{{"protocol":"progressive","mime_type":"audio/wav"}}}}]}}}},{{"id":102}}]}}"#
                                );
                                (200, "application/json", json.into_bytes())
                            } else if path.starts_with("/api/tracks") {
                                let json = format!(
                                    r#"[{{"id":102,"title":"Second Song","user":{{"username":"A2"}},"media":{{"transcodings":[{{"url":"{base_c}/api/stream/102","snipped":false,"format":{{"protocol":"progressive","mime_type":"audio/wav"}}}}]}}}}]"#
                                );
                                (200, "application/json", json.into_bytes())
                            } else if path.starts_with("/api/stream/101") {
                                (200, "application/json", format!(r#"{{"url":"{base_c}/cdn/101.wav"}}"#).into_bytes())
                            } else if path.starts_with("/api/stream/102") {
                                (200, "application/json", format!(r#"{{"url":"{base_c}/cdn/102.wav"}}"#).into_bytes())
                            } else if path == "/cdn/101.wav" {
                                h1.fetch_add(1, Ordering::SeqCst);
                                (200, "audio/wav", wav1.as_ref().clone())
                            } else if path == "/cdn/102.wav" {
                                h2.fetch_add(1, Ordering::SeqCst);
                                (200, "audio/wav", wav1.as_ref().clone())
                            } else {
                                (404, "text/plain", b"nope".to_vec())
                            };
                            let hdr = format!(
                                "HTTP/1.1 {status} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&body);
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            (base, stop, handle)
        };

        let out_dir = std::env::temp_dir().join(format!("sv_mock_pl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&out_dir);
        fs::create_dir_all(&out_dir).unwrap();

        let req = ConversionRequest {
            url: "https://soundcloud.com/dj/sets/test-mix".into(),
            output_dir: out_dir.clone(),
            playlist: true,
            format: AudioFormat::Wav,
            quality: Mp3Quality::K320,
            auth_mode: AuthMode::None,
            cached_client_id: None,
            base_overrides: Some((base.clone(), format!("{base}/api"))),
        };

        // Run 1: cancel right after track 1 finishes!
        let cancel1 = Arc::new(AtomicBool::new(false));
        let cancel1_c = cancel1.clone();
        let mut events1 = Vec::new();
        run_conversion(req.clone(), cancel1, |ev| {
            if let WorkerEvent::Status(ref s) = ev {
                if s.contains("Downloading track 2/2") {
                    cancel1_c.store(true, Ordering::SeqCst);
                }
            }
            events1.push(ev);
        });

        assert!(events1.iter().any(|e| matches!(e, WorkerEvent::Error(m) if m.contains("Cancelled"))));
        assert_eq!(stream_hits_t1.load(Ordering::SeqCst), 1);
        assert_eq!(stream_hits_t2.load(Ordering::SeqCst), 0);

        // Verify tmp_dir + resume.json preserved on disk!
        let tmp_dirs: Vec<_> = fs::read_dir(&out_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("playlist_tmp_"))
            .collect();
        assert_eq!(tmp_dirs.len(), 1);
        assert!(tmp_dirs[0].path().join("resume.json").is_file());

        // Run 2: resume — must NOT re-download track 1, only track 2, produce ZIP, and clean tmp_dir!
        let cancel2 = Arc::new(AtomicBool::new(false));
        let mut finished_zip = None;
        run_conversion(req, cancel2, |ev| {
            if let WorkerEvent::Finished(p) = ev {
                finished_zip = Some(p);
            }
        });

        let zip_path = finished_zip.expect("expected ZIP output");
        assert!(zip_path.is_file());
        assert_eq!(stream_hits_t1.load(Ordering::SeqCst), 1); // NOT re-downloaded!
        assert_eq!(stream_hits_t2.load(Ordering::SeqCst), 1);

        let zf = File::open(&zip_path).unwrap();
        let archive = zip::ZipArchive::new(zf).unwrap();
        assert_eq!(archive.len(), 2);
        let names: Vec<String> = archive.file_names().map(str::to_string).collect();
        assert_eq!(names, vec!["01 - First Song.wav", "02 - Second Song.wav"]);

        // tmp_dir should now be cleaned up!
        let remaining_tmps = fs::read_dir(&out_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("playlist_tmp_"))
            .count();
        assert_eq!(remaining_tmps, 0);

        stop.store(true, Ordering::Relaxed);
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn mock_playlist_429_preserves_resume_state() {
        let wav_bytes = Arc::new(make_test_wav_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let base_c = base.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();

        let srv = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req_str = String::from_utf8_lossy(&buf[..n]);
                        let path = req_str
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, ctype, extra, body) = if path == "/" {
                            (200, "text/html", "", b"<script src=\"/assets/app.js\"></script>".to_vec())
                        } else if path == "/assets/app.js" {
                            (200, "application/javascript", "", br#"var x = {client_id:"ABCDEFGHIJKLMNOPQRSTUVWXYZ123456"};"#.to_vec())
                        } else if path.starts_with("/api/resolve") {
                            let json = format!(
                                r#"{{"kind":"playlist","id":777,"title":"429 Mix","tracks":[{{"id":201,"title":"Good Track","media":{{"transcodings":[{{"url":"{base_c}/api/stream/201","snipped":false,"format":{{"protocol":"progressive","mime_type":"audio/wav"}}}}]}}}},{{"id":202,"title":"Rate Limited Track","media":{{"transcodings":[{{"url":"{base_c}/api/stream/202","snipped":false,"format":{{"protocol":"progressive","mime_type":"audio/wav"}}}}]}}}}]}}"#
                            );
                            (200, "application/json", "", json.into_bytes())
                        } else if path.starts_with("/api/stream/201") {
                            (200, "application/json", "", format!(r#"{{"url":"{base_c}/cdn/201.wav"}}"#).into_bytes())
                        } else if path == "/cdn/201.wav" {
                            (200, "audio/wav", "", wav_bytes.as_ref().clone())
                        } else if path.starts_with("/api/stream/202") {
                            (429, "text/plain", "Retry-After: 5\r\n", b"rate limited".to_vec())
                        } else {
                            (404, "text/plain", "", b"nope".to_vec())
                        };
                        let hdr = format!(
                            "HTTP/1.1 {status} Resp\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&body);
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let out_dir = std::env::temp_dir().join(format!("sv_mock_429_{}", std::process::id()));
        let _ = fs::remove_dir_all(&out_dir);
        fs::create_dir_all(&out_dir).unwrap();

        let req = ConversionRequest {
            url: "https://soundcloud.com/dj/sets/429-mix".into(),
            output_dir: out_dir.clone(),
            playlist: true,
            format: AudioFormat::Mp3,
            quality: Mp3Quality::K192,
            auth_mode: AuthMode::None,
            cached_client_id: None,
            base_overrides: Some((base.clone(), format!("{base}/api"))),
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let mut events = Vec::new();
        run_conversion(req, cancel, |ev| events.push(ev));

        assert!(events.iter().any(|e| matches!(e, WorkerEvent::Error(m) if m.contains("429") && m.contains("1 converted tracks are kept"))));
        let tmp_dirs: Vec<_> = fs::read_dir(&out_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("playlist_tmp_"))
            .collect();
        assert_eq!(tmp_dirs.len(), 1);
        assert!(tmp_dirs[0].path().join("01 - Good Track.mp3").is_file());
        assert!(tmp_dirs[0].path().join("resume.json").is_file());

        stop.store(true, Ordering::Relaxed);
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&out_dir);
    }
}
