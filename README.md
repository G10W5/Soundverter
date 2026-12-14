# Soundverter

Portable desktop **SoundCloud, YouTube & YouTube Music → MP3 / WAV** converter written in pure **Rust**. Paste a track, video, album, or playlist link and get an audio file (or a ZIP of a whole playlist) — **no Python, no `yt-dlp`, no `ffmpeg`, and no browser installs required**.

Download the single **`Soundverter.exe`** binary from the [Releases](../../releases) tab and run it anywhere on Windows.

## Features

- **Multi-platform support** — converts tracks, Shorts, albums, mixes, and playlists from:
  - **SoundCloud** (`soundcloud.com`, `on.soundcloud.com`, `m.soundcloud.com`)
  - **YouTube** (`youtube.com`, `youtu.be`, `youtube.com/shorts/...`, `youtube.com/playlist?list=...`)
  - **YouTube Music** (`music.youtube.com/watch?v=...`, `music.youtube.com/playlist?list=...`)
- **Single portable executable** — zero runtime dependencies; built-in SoundCloud API v2 & YouTube InnerTube clients, HTTP range-chunked / HLS / progressive downloaders, Symphonia audio decoder, LAME MP3 encoder, and WAV writer.
- **MP3 & lossless WAV** — segmented toggles for `MP3` (`128 / 192 / 256 / 320 kbps` with ID3v2 tags + embedded cover art) or uncompressed 16-bit PCM `WAV`.
- **Playlist → ZIP** — batch-hydrates SoundCloud sets and paginated YouTube / YouTube Music playlists, numbers tracks (`01 - Title`), and packages them into `Playlist Name.zip`.
- **Resume-safe playlists** — progress is saved per track in `resume.json` inside `playlist_tmp_<hash>`. Cancelling (`Esc` or Cancel), closing, or hitting a `429` rate limit preserves already-converted tracks; re-running the same link skips completed tracks without re-fetching completed items.
- **Flexible authentication** —
  - **Firefox profile snapshot**: reads `soundcloud.com` and `youtube.com` / `google.com` cookies safely from a temporary copy of `cookies.sqlite` (Firefox can stay open).
  - **`cookies.txt`**: standard Netscape HTTP cookie file supporting both SoundCloud (`oauth_token`) and YouTube (`SAPISID` / `__Secure-3PAPISID` → `SAPISIDHASH`).
  - **OAuth token**: direct SoundCloud `oauth_token` header.
- **Refined dark UI & UX (`v1.1`)** — dynamic platform accents (SoundCloud orange, YouTube crimson, YouTube Music rose), live URL detection, segmented audio toggles, smart primary/secondary actions, collapsible activity log, `Enter`-to-convert, `Esc`-to-cancel, **Open File**, **Open Folder**, **Copy Path**, and persistent settings.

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
