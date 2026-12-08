use soundverter::audio::decode_audio;
use soundverter::auth::SoundCloudAuth;
use soundverter::config::{AudioFormat, AuthMode, Mp3Quality};
use soundverter::soundcloud::{ResolvedResource, SoundCloudClient};
use soundverter::worker::{run_conversion, ConversionRequest, WorkerEvent};
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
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
#[ignore = "hits live SoundCloud servers"]
fn test_live_soundcloud_track_to_mp3_and_wav() {
    let mut client = SoundCloudClient::new(SoundCloudAuth::default(), None).unwrap();
    let cid = client.discover_client_id().expect("discover client_id");
    assert_eq!(cid.len(), 32);

    // Query SoundCloud public search API for a non-snipped track with HLS aac_160k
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

    println!("Testing live track: {track_url}");

    let cancel = Arc::new(AtomicBool::new(false));
    let resolved = client.resolve(&track_url, &cancel).expect("resolve live track");
    assert!(matches!(resolved, ResolvedResource::Track(_)));

    let out_dir = std::env::temp_dir().join(format!("sv_live_test_{}", std::process::id()));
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
        println!("Generated {}: {} bytes", file_path.display(), meta.len());
        assert!(meta.len() > 10 * 1024, "output file too small: {}", meta.len());

        let decoded = decode_audio(fs::read(&file_path).unwrap(), Some(ext))
            .expect("re-decode live converted file with Symphonia");
        assert!(decoded.samples.len() > 44100, "decoded sample count too small");
    }

    let _ = fs::remove_dir_all(&out_dir);
}
