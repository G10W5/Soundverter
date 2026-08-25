# Soundverter

Desktop SoundCloud → MP3 / WAV converter. Paste a track or playlist link → get a file (or a ZIP of a whole playlist). No browser, no uploads — everything runs locally via `yt-dlp` + `ffmpeg`.

![Python](https://img.shields.io/badge/python-3.10%2B-blue) ![PySide6](https://img.shields.io/badge/GUI-PySide6-green) ![yt--dlp](https://img.shields.io/badge/powered%20by-yt--dlp-red) ![License](https://img.shields.io/badge/license-MIT-lightgrey)

## Features

- **Single track → MP3 / WAV** (MP3: 128/192/256/320 kbps, WAV is lossless)
- **Playlist → ZIP** — every track converted, bundled as `Playlist Name.zip` with `01 - Title` ordering
- **Dark theme + line-art background** with a floating card UI
- **Browser cookies** (Firefox / Chrome / Edge / Brave auto-detected) to bypass SoundCloud `403`/`429` blocks — close the browser, be logged in at soundcloud.com
- **Resume-safe** — interrupted 180-track runs keep what they already converted. Re-run the same link to continue; already-done tracks are skipped
- **Rate-limit aware** — `sleep_interval`/`retry_sleep` pacing and `concurrent_fragment_downloads` so playlists don't trigger SoundCloud's `~600 req / 10 min` cap
- **Live validation** — URL regex, playlist hint, Paste / Clear / Enter-to-convert, elapsed timer, Copy Path, and `QSettings` persistence (output folder, format, quality, browser)

## Quick start

```bash
# 1) ffmpeg must be on PATH
winget install ffmpeg        # Windows
# brew install ffmpeg        # macOS
# sudo apt install ffmpeg    # Linux

# 2) install deps
pip install -r requirements.txt

# 3) run
python main.py
```

## Usage

1. Paste a SoundCloud URL (`https://soundcloud.com/artist/track` or `.../artist/sets/playlist`).
2. Pick output folder, format (MP3/WAV) and quality (MP3 only).
3. Select **Browser cookies** → choose the browser where you're logged into SoundCloud (close it first).
4. **Convert Song** or **Convert Playlist (ZIP)**. Playlists show “track X/Y” progress and resume if interrupted.

> **UTM junk?** Pasted links like `?utm_source=clipboard&utm_campaign=...` are stripped automatically.

## Troubleshooting

- **`403 Forbidden`**: close browser, log into SoundCloud, select that browser in the app, wait a few minutes and re-run the same link.
- **`429 Too Many Requests`**: SoundCloud caps ~600 requests / 10 min. Wait 10–15 min, then re-run the same playlist link — it resumes.
- **Only 71/180 after a retry**: rate-limit bucket is cumulative. Wait for it to reset, then resume.

## Project layout

```
main.py           # single-file PySide6 app + ConversionWorker (yt-dlp wrapper)
requirements.txt  # PySide6, yt-dlp, pycryptodome (+ ffmpeg system dep)
CHANGES.md        # detailed dev notes for this session
```

## Tech

`PySide6` (Qt) + `yt-dlp` + `ffmpeg` (`FFmpegExtractAudio`). Downloads run on a `QThread` via `moveToThread` with direct `started → worker.run_*` connection so the UI never freezes.

## License

MIT — see [LICENSE](LICENSE).
