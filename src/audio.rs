use hound::{SampleFormat, WavSpec, WavWriter};
use id3::frame::{Picture, PictureType};
use id3::{Tag, TagLike, Version};
use mp3lame_encoder::{Builder, FlushNoGap, InterleavedPcm, MonoPcm, Quality};
use std::fs::{self, File};
use std::io::{BufWriter, Cursor, ErrorKind, Write};
use std::mem::MaybeUninit;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

#[derive(Debug, Clone, Default)]
pub struct TrackMetadata {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<u32>,
    pub total_tracks: Option<u32>,
    pub cover_jpeg: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct DecodedPcm {
    pub samples: Vec<i16>,
    pub channels: u16,
    pub sample_rate: u32,
}

pub fn decode_audio(bytes: Vec<u8>, ext_hint: Option<&str>) -> Result<DecodedPcm, String> {
    if bytes.is_empty() {
        return Err("Audio buffer is empty".to_string());
    }

    let probed = match try_probe(&bytes, ext_hint) {
        Ok(p) => p,
        Err(first_err) => {
            if ext_hint.is_some() {
                try_probe(&bytes, None).map_err(|_| first_err)?
            } else {
                return Err(first_err);
            }
        }
    };

    let mut format = probed.format;
    let codecs = symphonia::default::get_codecs();
    let track = format
        .tracks()
        .iter()
        .find(|t| {
            t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL
                && (t.codec_params.channels.is_some() || t.codec_params.sample_rate.is_some())
                && codecs
                    .make(&t.codec_params, &DecoderOptions::default())
                    .is_ok()
        })
        .or_else(|| {
            format.tracks().iter().find(|t| {
                t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL
                    && codecs
                        .make(&t.codec_params, &DecoderOptions::default())
                        .is_ok()
            })
        })
        .ok_or_else(|| "No supported audio track found in stream".to_string())?;

    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let mut decoder = codecs
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Failed creating audio decoder: {e}"))?;

    let mut out_samples: Vec<i16> = Vec::new();
    let mut detected_channels: Option<u16> = codec_params.channels.map(|c| c.count() as u16);
    let mut detected_rate: Option<u32> = codec_params.sample_rate;
    let mut sample_buf: Option<SampleBuffer<i16>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("Container demux error: {e}")),
        };

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let ch = spec.channels.count() as u16;
                if ch == 0 {
                    continue;
                }
                detected_channels.get_or_insert(ch.min(2));
                detected_rate.get_or_insert(spec.rate);

                let needed = decoded.capacity() as u64;
                let buf = match &mut sample_buf {
                    Some(b) if b.capacity() >= decoded.capacity() * ch as usize => b,
                    _ => {
                        sample_buf = Some(SampleBuffer::<i16>::new(needed, spec));
                        sample_buf.as_mut().unwrap()
                    }
                };
                buf.copy_interleaved_ref(decoded);
                let slice = buf.samples();

                if ch <= 2 {
                    out_samples.extend_from_slice(slice);
                } else {
                    for frame in slice.chunks_exact(ch as usize) {
                        let left = frame[0];
                        let right = frame[1];
                        out_samples.push(left);
                        out_samples.push(right);
                    }
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("Audio decode error: {e}")),
        }
    }

    if out_samples.is_empty() {
        return Err("Decoded audio produced zero PCM samples".to_string());
    }

    Ok(DecodedPcm {
        samples: out_samples,
        channels: detected_channels.unwrap_or(2).clamp(1, 2),
        sample_rate: detected_rate.unwrap_or(44100),
    })
}

fn try_probe(
    bytes: &[u8],
    ext_hint: Option<&str>,
) -> Result<symphonia::core::probe::ProbeResult, String> {
    let mut hint = Hint::new();
    if let Some(ext) = ext_hint {
        hint.with_extension(ext);
    }
    let cursor = Cursor::new(bytes.to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Unsupported or invalid audio stream: {e}"))
}

pub fn encode_wav(pcm: &DecodedPcm, dest: &Path) -> Result<(), String> {
    let part = part_path(dest);
    let spec = WavSpec {
        channels: pcm.channels,
        sample_rate: pcm.sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };

    {
        let mut writer =
            WavWriter::create(&part, spec).map_err(|e| format!("Failed creating WAV file: {e}"))?;
        for &sample in &pcm.samples {
            writer
                .write_sample(sample)
                .map_err(|e| format!("Failed writing WAV sample: {e}"))?;
        }
        writer
            .finalize()
            .map_err(|e| format!("Failed finalizing WAV file: {e}"))?;
    }

    fs::rename(&part, dest).map_err(|e| format!("Failed finalizing WAV output path: {e}"))
}

pub fn encode_mp3(
    pcm: &DecodedPcm,
    bitrate_kbps: u32,
    meta: &TrackMetadata,
    dest: &Path,
) -> Result<(), String> {
    const VALID_RATES: &[u32] = &[
        8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000,
    ];

    let (samples_owned, rate) = if VALID_RATES.contains(&pcm.sample_rate) {
        (None, pcm.sample_rate)
    } else {
        (
            Some(linear_resample_i16(&pcm.samples, pcm.channels, pcm.sample_rate, 44100)),
            44100,
        )
    };
    let samples: &[i16] = samples_owned.as_deref().unwrap_or(&pcm.samples);

    let bitrate = match bitrate_kbps {
        128 => mp3lame_encoder::Bitrate::Kbps128,
        192 => mp3lame_encoder::Bitrate::Kbps192,
        256 => mp3lame_encoder::Bitrate::Kbps256,
        _ => mp3lame_encoder::Bitrate::Kbps320,
    };

    let mut builder =
        Builder::new().ok_or_else(|| "Failed to initialize LAME MP3 encoder".to_string())?;
    builder
        .set_num_channels(pcm.channels as u8)
        .map_err(|e| format!("LAME channels error: {e:?}"))?;
    builder
        .set_sample_rate(rate)
        .map_err(|e| format!("LAME sample rate error: {e:?}"))?;
    builder
        .set_brate(bitrate)
        .map_err(|e| format!("LAME bitrate error: {e:?}"))?;
    builder
        .set_quality(Quality::Best)
        .map_err(|e| format!("LAME quality error: {e:?}"))?;

    let mut encoder = builder
        .build()
        .map_err(|e| format!("Failed building LAME MP3 encoder: {e:?}"))?;

    let part = part_path(dest);
    {
        let file = File::create(&part).map_err(|e| format!("Failed creating MP3 file: {e}"))?;
        let mut writer = BufWriter::new(file);

        let chunk_frames = 1152 * 64;
        let chunk_samples = chunk_frames * pcm.channels as usize;
        let mut out_buf: Vec<MaybeUninit<u8>> = Vec::new();

        for chunk in samples.chunks(chunk_samples) {
            let frames = chunk.len() / pcm.channels as usize;
            let needed = mp3lame_encoder::max_required_buffer_size(frames);
            if out_buf.len() < needed {
                out_buf.resize(needed, MaybeUninit::uninit());
            }

            let written = if pcm.channels == 1 {
                encoder
                    .encode(MonoPcm(chunk), &mut out_buf)
                    .map_err(|e| format!("MP3 encoding error: {e:?}"))?
            } else {
                encoder
                    .encode(InterleavedPcm(chunk), &mut out_buf)
                    .map_err(|e| format!("MP3 encoding error: {e:?}"))?
            };

            let bytes = unsafe { std::slice::from_raw_parts(out_buf.as_ptr() as *const u8, written) };
            writer
                .write_all(bytes)
                .map_err(|e| format!("Failed writing MP3 bytes: {e}"))?;
        }

        let flush_cap = mp3lame_encoder::max_required_buffer_size(0).max(7200);
        if out_buf.len() < flush_cap {
            out_buf.resize(flush_cap, MaybeUninit::uninit());
        }
        let flushed = encoder
            .flush::<FlushNoGap>(&mut out_buf)
            .map_err(|e| format!("MP3 flush error: {e:?}"))?;
        let flush_bytes =
            unsafe { std::slice::from_raw_parts(out_buf.as_ptr() as *const u8, flushed) };
        writer
            .write_all(flush_bytes)
            .map_err(|e| format!("Failed writing final MP3 bytes: {e}"))?;
        writer
            .flush()
            .map_err(|e| format!("Failed flushing MP3 writer: {e}"))?;
    }

    let mut tag = Tag::new();
    if !meta.title.trim().is_empty() {
        tag.set_title(&meta.title);
    }
    if let Some(artist) = &meta.artist {
        if !artist.trim().is_empty() {
            tag.set_artist(artist);
        }
    }
    if let Some(album) = &meta.album {
        if !album.trim().is_empty() {
            tag.set_album(album);
        }
    }
    if let Some(n) = meta.track_number {
        tag.set_track(n);
    }
    if let Some(total) = meta.total_tracks {
        tag.set_total_tracks(total);
    }
    if let Some(cover) = &meta.cover_jpeg {
        if !cover.is_empty() {
            let mime = if cover.starts_with(&[0x89, b'P', b'N', b'G']) {
                "image/png"
            } else {
                "image/jpeg"
            };
            tag.add_frame(Picture {
                mime_type: mime.to_string(),
                picture_type: PictureType::CoverFront,
                description: "Cover".to_string(),
                data: cover.clone(),
            });
        }
    }

    tag.write_to_path(&part, Version::Id3v23)
        .map_err(|e| format!("Failed writing ID3 tags: {e}"))?;

    fs::rename(&part, dest).map_err(|e| format!("Failed finalizing MP3 output path: {e}"))
}

fn part_path(dest: &Path) -> std::path::PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    std::path::PathBuf::from(os)
}

fn linear_resample_i16(samples: &[i16], channels: u16, src_rate: u32, dst_rate: u32) -> Vec<i16> {
    let ch = channels as usize;
    let src_frames = samples.len() / ch;
    if src_frames == 0 || src_rate == 0 {
        return Vec::new();
    }
    let dst_frames = ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * ch);
    let ratio = src_rate as f64 / dst_rate as f64;

    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(src_frames - 1);
        let next = (idx + 1).min(src_frames - 1);
        let frac = pos - idx as f64;
        for c in 0..ch {
            let s0 = samples[idx * ch + c] as f64;
            let s1 = samples[next * ch + c] as f64;
            let interp = s0 + (s1 - s0) * frac;
            out.push(interp.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_and_mp3_roundtrip_with_id3_tags_and_cover() {
        let sample_rate = 44100u32;
        let channels = 2u16;
        let frames = sample_rate as usize; // 1 second
        let mut samples = Vec::with_capacity(frames * channels as usize);
        for i in 0..frames {
            let t = i as f32 / sample_rate as f32;
            let v = ((t * 440.0 * std::f32::consts::TAU).sin() * 12000.0) as i16;
            samples.push(v);
            samples.push(v);
        }

        let pcm = DecodedPcm {
            samples,
            channels,
            sample_rate,
        };

        let dir = std::env::temp_dir().join(format!("sv_audio_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        let wav_path = dir.join("test.wav");
        encode_wav(&pcm, &wav_path).unwrap();
        let wav_bytes = fs::read(&wav_path).unwrap();
        let decoded_wav = decode_audio(wav_bytes, Some("wav")).unwrap();
        assert_eq!(decoded_wav.channels, 2);
        assert_eq!(decoded_wav.sample_rate, 44100);
        assert_eq!(decoded_wav.samples.len(), pcm.samples.len());

        let meta = TrackMetadata {
            title: "Test Track".into(),
            artist: Some("Glows".into()),
            album: Some("Test Mix".into()),
            track_number: Some(3),
            total_tracks: Some(12),
            cover_jpeg: Some(vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]),
        };

        for bitrate in [128u32, 320u32] {
            let mp3_path = dir.join(format!("test_{bitrate}.mp3"));
            encode_mp3(&decoded_wav, bitrate, &meta, &mp3_path).unwrap();

            let mp3_bytes = fs::read(&mp3_path).unwrap();
            let stripped = crate::youtube::strip_leading_id3(&mp3_bytes);
            assert!(stripped.len() < mp3_bytes.len());
            let decoded_stripped = decode_audio(stripped.to_vec(), Some("mp3")).unwrap();
            assert!(decoded_stripped.samples.len() > 80000);

            let decoded_mp3 = decode_audio(mp3_bytes, Some("mp3")).unwrap();
            assert_eq!(decoded_mp3.channels, 2);
            assert_eq!(decoded_mp3.sample_rate, 44100);
            assert!(decoded_mp3.samples.len() > 80000);

            let tag = Tag::read_from_path(&mp3_path).unwrap();
            assert_eq!(tag.title(), Some("Test Track"));
            assert_eq!(tag.artist(), Some("Glows"));
            assert_eq!(tag.album(), Some("Test Mix"));
            assert_eq!(tag.track(), Some(3));
            assert_eq!(tag.total_tracks(), Some(12));
            assert_eq!(tag.pictures().count(), 1);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
