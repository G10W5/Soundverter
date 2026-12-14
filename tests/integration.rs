use soundverter::audio::decode_audio;
use soundverter::auth::{SoundCloudAuth, YouTubeAuth};
use soundverter::config::{AudioFormat, AuthMode, Mp3Quality};
use soundverter::soundcloud::{ResolvedResource, SoundCloudClient};
use soundverter::source::Platform;
use soundverter::worker::{run_conversion, ConversionRequest, WorkerEvent};
use soundverter::youtube::YouTubeClient;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn make_wav_bytes() -> Vec<u8> {
    let mut cursor = io::Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::new(&mut cursor, spec).unwrap();
    for i in 0..8820 {
        let s = ((i as f32 / 44100.0 * 440.0 * std::f32::consts::TAU).sin() * 10000.0) as i16;
        w.write_sample(s).unwrap();
        w.write_sample(s).unwrap();
    }
    w.finalize().unwrap();
    cursor.into_inner()
}

fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut content_len = 0usize;
    let mut header_end = None;

    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let hdr_txt = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr_txt.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }

    let head = header_end.unwrap_or(buf.len());
    let hdr_txt = String::from_utf8_lossy(&buf[..head]);
    let path = hdr_txt
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let body = if let Some(end) = header_end {
        String::from_utf8_lossy(&buf[end..]).to_string()
    } else {
        String::new()
    };
    (path, body)
}

#[test]
fn mock_single_track_hls_download_and_convert() {
    let wav = Arc::new(make_wav_bytes());
    let half = wav.len() / 2;
    let part1 = Arc::new(wav[..half].to_vec());
    let part2 = Arc::new(wav[half..].to_vec());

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
                    let (path, _) = read_http_request(&mut stream);
                    let (status, ctype, body) = if path == "/" {
                        (
                            200,
                            "text/html",
                            b"<script src=\"/assets/bundle.js\"></script>".to_vec(),
                        )
                    } else if path == "/assets/bundle.js" {
                        (
                            200,
                            "application/javascript",
                            br#"const cfg={client_id:"1234567890abcdef1234567890abcdef"};"#.to_vec(),
                        )
                    } else if path.starts_with("/api/resolve") {
                        let json = format!(
                            r#"{{
                                "kind":"track",
                                "id":42,
                                "title":"Mock Single Track",
                                "user":{{"username":"Mock Artist"}},
                                "track_authorization":"ta42",
                                "media":{{"transcodings":[{{
                                    "url":"{base_c}/api/stream/42",
                                    "preset":"aac_160k",
                                    "snipped":false,
                                    "format":{{"protocol":"hls","mime_type":"audio/mp4"}}
                                }}]}}
                            }}"#
                        );
                        (200, "application/json", json.into_bytes())
                    } else if path.starts_with("/api/stream/42") {
                        (
                            200,
                            "application/json",
                            format!(r#"{{"url":"{base_c}/cdn/list.m3u8"}}"#).into_bytes(),
                        )
                    } else if path == "/cdn/list.m3u8" {
                        let m3u8 = format!(
                            "#EXTM3U\n#EXT-X-MAP:URI=\"{base_c}/cdn/init.seg\"\n#EXTINF:0.1,\n{base_c}/cdn/seg0.seg\n"
                        );
                        (200, "application/vnd.apple.mpegurl", m3u8.into_bytes())
                    } else if path == "/cdn/init.seg" {
                        (200, "application/octet-stream", part1.as_ref().clone())
                    } else if path == "/cdn/seg0.seg" {
                        (200, "application/octet-stream", part2.as_ref().clone())
                    } else {
                        (404, "text/plain", b"not found".to_vec())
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

    let out_dir = std::env::temp_dir().join(format!("sv_int_single_{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).unwrap();

    let req = ConversionRequest {
        url: "https://soundcloud.com/mock-artist/mock-single-track".into(),
        output_dir: out_dir.clone(),
        playlist: false,
        format: AudioFormat::Mp3,
        quality: Mp3Quality::K320,
        auth_mode: AuthMode::None,
        cached_client_id: None,
        base_overrides: Some((base.clone(), format!("{base}/api"))),
        yt_base_overrides: None,
    };

    let mut result: Option<PathBuf> = None;
    let mut errors = Vec::new();
    run_conversion(req, Arc::new(AtomicBool::new(false)), |ev| match ev {
        WorkerEvent::Finished(p) => result = Some(p),
        WorkerEvent::Error(e) => errors.push(e),
        _ => {}
    });

    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let out_mp3 = result.expect("expected output MP3");
    assert!(out_mp3.is_file());
    let decoded = decode_audio(fs::read(&out_mp3).unwrap(), Some("mp3")).unwrap();
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.sample_rate, 44100);

    stop.store(true, Ordering::Relaxed);
    srv.join().unwrap();
    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn mock_youtube_single_track_ranged_download_and_convert() {
    let wav = Arc::new(make_wav_bytes());
    let range_seen = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let base_c = base.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();
    let wav_c = wav.clone();
    let range_seen_c = range_seen.clone();

    let srv = std::thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let (path, _body) = read_http_request(&mut stream);
                    let (status, ctype, body) = if path.starts_with("/youtubei/v1/visitor_id") {
                        (
                            200,
                            "application/json",
                            br#"{"responseContext":{"visitorData":"TEST_VD_123"}}"#.to_vec(),
                        )
                    } else if path.starts_with("/youtubei/v1/player") {
                        let json = format!(
                            r#"{{
                                "playabilityStatus": {{"status": "OK"}},
                                "videoDetails": {{
                                    "videoId": "dQw4w9WgXcQ",
                                    "title": "Mock YT Song",
                                    "author": "Mock Artist - Topic",
                                    "lengthSeconds": "2"
                                }},
                                "streamingData": {{
                                    "adaptiveFormats": [{{
                                        "itag": 140,
                                        "url": "{base_c}/videoplayback?id=1",
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                        "bitrate": 128000,
                                        "contentLength": "{}"
                                    }}]
                                }}
                            }}"#,
                            wav_c.len()
                        );
                        (200, "application/json", json.into_bytes())
                    } else if path.starts_with("/videoplayback") {
                        if path.contains("range=") {
                            range_seen_c.store(true, Ordering::SeqCst);
                        }
                        (200, "audio/mp4", wav_c.as_ref().clone())
                    } else {
                        (404, "text/plain", b"not found".to_vec())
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

    let out_dir = std::env::temp_dir().join(format!("sv_int_yt_single_{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).unwrap();

    for (fmt, ext) in [(AudioFormat::Mp3, "mp3"), (AudioFormat::Wav, "wav")] {
        let req = ConversionRequest {
            url: "https://youtu.be/dQw4w9WgXcQ".into(),
            output_dir: out_dir.clone(),
            playlist: false,
            format: fmt,
            quality: Mp3Quality::K320,
            auth_mode: AuthMode::None,
            cached_client_id: None,
            base_overrides: None,
            yt_base_overrides: Some((base.clone(), base.clone())),
        };
        let mut out_file = None;
        let mut errs = Vec::new();
        run_conversion(req, Arc::new(AtomicBool::new(false)), |ev| match ev {
            WorkerEvent::Finished(p) => out_file = Some(p),
            WorkerEvent::Error(e) => errs.push(e),
            _ => {}
        });
        assert!(errs.is_empty(), "errors: {errs:?}");
        let p = out_file.expect("output path");
        assert!(p.is_file());
        let decoded = decode_audio(fs::read(&p).unwrap(), Some(ext)).unwrap();
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.sample_rate, 44100);
    }

    assert!(range_seen.load(Ordering::SeqCst), "expected &range= chunk fetch");
    stop.store(true, Ordering::Relaxed);
    srv.join().unwrap();
    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn mock_youtube_playlist_lockup_pagination_cancel_and_resume() {
    let wav = Arc::new(make_wav_bytes());
    let hits_t1 = Arc::new(AtomicUsize::new(0));
    let hits_t2 = Arc::new(AtomicUsize::new(0));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let base_c = base.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();
    let wav_c = wav.clone();
    let h1 = hits_t1.clone();
    let h2 = hits_t2.clone();

    let srv = std::thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let (path, req_body) = read_http_request(&mut stream);
                    let (status, ctype, body) = if path.starts_with("/youtubei/v1/visitor_id") {
                        (
                            200,
                            "application/json",
                            br#"{"responseContext":{"visitorData":"PL_VD"}}"#.to_vec(),
                        )
                    } else if path.starts_with("/youtubei/v1/browse") {
                        if req_body.contains("PAGE2_TOK") {
                            let p2 = r#"{
                                "contents": [{
                                    "lockupViewModel": {
                                        "contentId": "bbbbbbbbbbb",
                                        "metadata": {
                                            "lockupMetadataViewModel": {
                                                "title": { "content": "Second YT Track" },
                                                "metadata": {
                                                    "contentMetadataViewModel": {
                                                        "metadataRows": [{"metadataParts": [{"text": {"content": "Artist B"}}]}]
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }]
                            }"#;
                            (200, "application/json", p2.as_bytes().to_vec())
                        } else {
                            let p1 = r#"{
                                "metadata": { "playlistMetadataRenderer": { "title": "YT Mock Playlist" } },
                                "contents": [
                                    {
                                        "lockupViewModel": {
                                            "contentId": "aaaaaaaaaaa",
                                            "metadata": {
                                                "lockupMetadataViewModel": {
                                                    "title": { "content": "First YT Track" }
                                                }
                                            }
                                        }
                                    },
                                    {
                                        "continuationItemRenderer": {
                                            "continuationEndpoint": {
                                                "continuationCommand": { "token": "PAGE2_TOK" }
                                            }
                                        }
                                    }
                                ]
                            }"#;
                            (200, "application/json", p1.as_bytes().to_vec())
                        }
                    } else if path.starts_with("/youtubei/v1/player") {
                        let vid = if req_body.contains("bbbbbbbbbbb") {
                            "bbbbbbbbbbb"
                        } else {
                            "aaaaaaaaaaa"
                        };
                        let title = if vid == "bbbbbbbbbbb" {
                            "Second YT Track"
                        } else {
                            "First YT Track"
                        };
                        let json = format!(
                            r#"{{
                                "playabilityStatus": {{"status": "OK"}},
                                "videoDetails": {{ "videoId": "{vid}", "title": "{title}", "author": "Channel" }},
                                "streamingData": {{
                                    "adaptiveFormats": [{{
                                        "itag": 140,
                                        "url": "{base_c}/videoplayback?vid={vid}",
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                        "bitrate": 128000,
                                        "contentLength": "{}"
                                    }}]
                                }}
                            }}"#,
                            wav_c.len()
                        );
                        (200, "application/json", json.into_bytes())
                    } else if path.starts_with("/videoplayback") {
                        if path.contains("vid=bbbbbbbbbbb") {
                            h2.fetch_add(1, Ordering::SeqCst);
                        } else {
                            h1.fetch_add(1, Ordering::SeqCst);
                        }
                        (200, "audio/mp4", wav_c.as_ref().clone())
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

    let out_dir = std::env::temp_dir().join(format!("sv_int_yt_pl_{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).unwrap();

    let req = ConversionRequest {
        url: "https://www.youtube.com/playlist?list=PLmock123".into(),
        output_dir: out_dir.clone(),
        playlist: true,
        format: AudioFormat::Wav,
        quality: Mp3Quality::K320,
        auth_mode: AuthMode::None,
        cached_client_id: None,
        base_overrides: None,
        yt_base_overrides: Some((base.clone(), base.clone())),
    };

    // Run 1: cancel when track 2 starts downloading
    let cancel1 = Arc::new(AtomicBool::new(false));
    let cancel1_c = cancel1.clone();
    let mut errs1 = Vec::new();
    run_conversion(req.clone(), cancel1, |ev| {
        if let WorkerEvent::Status(ref s) = ev {
            if s.contains("Downloading track 2/2") {
                cancel1_c.store(true, Ordering::SeqCst);
            }
        }
        if let WorkerEvent::Error(e) = ev {
            errs1.push(e);
        }
    });

    assert!(errs1.iter().any(|m| m.contains("Cancelled")));
    assert_eq!(hits_t1.load(Ordering::SeqCst), 1);
    assert_eq!(hits_t2.load(Ordering::SeqCst), 0);

    // Run 2: resume — skips track 1 without re-fetching, builds ordered ZIP, cleans tmp_dir
    let mut zip_out = None;
    let mut errs2 = Vec::new();
    run_conversion(req, Arc::new(AtomicBool::new(false)), |ev| match ev {
        WorkerEvent::Finished(p) => zip_out = Some(p),
        WorkerEvent::Error(e) => errs2.push(e),
        _ => {}
    });

    assert!(errs2.is_empty(), "resume errors: {errs2:?}");
    let zip_path = zip_out.expect("expected ZIP output");
    assert_eq!(hits_t1.load(Ordering::SeqCst), 1);
    assert_eq!(hits_t2.load(Ordering::SeqCst), 1);

    let archive = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
    let names: Vec<String> = archive.file_names().map(str::to_string).collect();
    assert_eq!(names, vec!["01 - First YT Track.wav", "02 - Second YT Track.wav"]);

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
#[ignore = "hits live SoundCloud servers"]
fn test_live_soundcloud_track_to_mp3_and_wav() {
    let mut client = SoundCloudClient::new(SoundCloudAuth::default(), None).unwrap();
    let cid = client.discover_client_id().expect("discover client_id");
    assert_eq!(cid.len(), 32);

    let search_url = format!(
        "https://api-v2.soundcloud.com/search/tracks?q=piano&limit=5&client_id={cid}"
    );
    let resp: serde_json::Value = reqwest::blocking::Client::new()
        .get(&search_url)
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .unwrap()
        .json()
        .unwrap();

    let track_url = resp["collection"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| {
            t["media"]["transcodings"]
                .as_array()
                .map(|arr| arr.iter().any(|tr| !tr["snipped"].as_bool().unwrap_or(true)))
                .unwrap_or(false)
        })
        .and_then(|t| t["permalink_url"].as_str())
        .expect("found a live playable track")
        .to_string();

    println!("Testing live SoundCloud track: {track_url}");

    let cancel = Arc::new(AtomicBool::new(false));
    let resolved = client.resolve(&track_url, &cancel).expect("resolve live track");
    assert!(matches!(resolved, ResolvedResource::Track(_)));

    let out_dir = std::env::temp_dir().join(format!("sv_live_sc_{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).unwrap();

    for (fmt, ext) in [(AudioFormat::Mp3, "mp3"), (AudioFormat::Wav, "wav")] {
        let req = ConversionRequest {
            url: track_url.clone(),
            output_dir: out_dir.clone(),
            playlist: false,
            format: fmt,
            quality: Mp3Quality::K320,
            auth_mode: AuthMode::None,
            cached_client_id: Some(cid.clone()),
            base_overrides: None,
            yt_base_overrides: None,
        };

        let mut output_file = None;
        let mut errors = Vec::new();
        run_conversion(req, Arc::new(AtomicBool::new(false)), |ev| match ev {
            WorkerEvent::Finished(p) => output_file = Some(p),
            WorkerEvent::Error(e) => errors.push(e),
            _ => {}
        });

        assert!(errors.is_empty(), "live conversion error ({ext}): {errors:?}");
        let file_path = output_file.expect("output path");
        let meta = fs::metadata(&file_path).unwrap();
        assert!(meta.len() > 10 * 1024, "output file too small: {}", meta.len());

        let decoded = decode_audio(fs::read(&file_path).unwrap(), Some(ext))
            .expect("re-decode live converted file with Symphonia");
        assert!(decoded.samples.len() > 44100);
    }

    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
#[ignore = "hits live YouTube servers"]
fn test_live_youtube_track_to_mp3_and_wav() {
    let out_dir = std::env::temp_dir().join(format!("sv_live_yt_{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).unwrap();

    for (fmt, ext) in [(AudioFormat::Mp3, "mp3"), (AudioFormat::Wav, "wav")] {
        let req = ConversionRequest {
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            output_dir: out_dir.clone(),
            playlist: false,
            format: fmt,
            quality: Mp3Quality::K320,
            auth_mode: AuthMode::None,
            cached_client_id: None,
            base_overrides: None,
            yt_base_overrides: None,
        };

        let mut output_file = None;
        let mut errors = Vec::new();
        run_conversion(req, Arc::new(AtomicBool::new(false)), |ev| match ev {
            WorkerEvent::Finished(p) => output_file = Some(p),
            WorkerEvent::Error(e) => errors.push(e),
            _ => {}
        });

        assert!(errors.is_empty(), "live YT error ({ext}): {errors:?}");
        let file_path = output_file.expect("YT output path");
        let meta = fs::metadata(&file_path).unwrap();
        println!("Generated live YT {}: {} bytes", file_path.display(), meta.len());
        assert!(meta.len() > 10 * 1024, "YT output file too small");

        let decoded = decode_audio(fs::read(&file_path).unwrap(), Some(ext))
            .expect("re-decode live YT output with Symphonia");
        assert!(decoded.samples.len() > 44100 * 30);
    }

    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
#[ignore = "hits live YouTube & YouTube Music servers"]
fn test_live_youtube_playlist_resolve() {
    let yt = YouTubeClient::new(YouTubeAuth::default()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let list_id = "PLeFGGPbf3tlhdG2msNhAa60ifird5L4N1";

    let yt_pl = yt
        .resolve_playlist(Platform::YouTube, list_id, None, None, &cancel)
        .expect("resolve live YouTube playlist");
    println!("Live YT playlist '{}': {} tracks", yt_pl.title, yt_pl.tracks.len());
    assert!(yt_pl.tracks.len() > 10);

    let ytm_pl = yt
        .resolve_playlist(Platform::YouTubeMusic, list_id, None, None, &cancel)
        .expect("resolve live YouTube Music playlist");
    println!("Live YTM playlist '{}': {} tracks", ytm_pl.title, ytm_pl.tracks.len());
    assert!(ytm_pl.tracks.len() > 10);
}
