# Soundverter

Portable desktop SoundCloud → MP3 / WAV converter written in pure **Rust**. Paste a track or playlist link and get an audio file (or a ZIP of a whole playlist) — **no Python, no `yt-dlp`, no `ffmpeg`, and no browser installs required**.

Download the single **`Soundverter.exe`** binary from the [Releases](../../releases) tab and run it anywhere on Windows.

## Features

- **Single portable executable** — zero runtime dependencies; built-in SoundCloud API v2 client, concurrent HLS/progressive downloader, Symphonia decoder, LAME MP3 encoder, and WAV writer.
- **MP3 & lossless WAV** — MP3 at `128 / 192 / 256 / 320 kbps` (with ID3v2 tags + embedded cover art) or uncompressed 16-bit PCM WAV.
- **Playlist → ZIP** — batch-hydrates large playlists quickly, numbers tracks (`01 - Title`), and packages them into `Playlist Name.zip`.
- **Resume-safe playlists** — progress is saved per track in `resume.json` inside `playlist_tmp_<hash>`. Cancelling, closing, or hitting a `429` rate limit preserves already-converted tracks; re-running the same link skips completed tracks without hitting SoundCloud again.
- **Flexible authentication** —
  - **Firefox profile snapshot**: reads `soundcloud.com` cookies safely from a temporary copy of `cookies.sqlite` (Firefox can stay open).
  - **`cookies.txt`**: standard Netscape HTTP cookie file.
  - **OAuth token**: direct SoundCloud `oauth_token` header.
- **Polished dark UI** — ember-orange waveform aesthetic (`egui` / `eframe`), live URL validation, Paste/Clear, Enter-to-convert, elapsed timer, Open Folder, Copy Path, and persistent settings.

## Download

Grab the latest **`Soundverter.exe`** from the [GitHub Releases](../../releases) page — just download and double-click.

## Building from source

Requires Rust (1.85+):

```bash
# Run tests
cargo test

# Build release binary
cargo build --release
```

On Windows, the portable executable is generated at `target/release/Soundverter.exe` (statically linked with `+crt-static` and embedded waveform icon).

## License

MIT — see [LICENSE](LICENSE).
