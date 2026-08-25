# SoundCloud Converter — session summary

Context for picking up this codebase: `main.py` is a single-file PySide6
desktop app that wraps yt-dlp + ffmpeg to convert SoundCloud tracks/playlists
to MP3 or WAV. This session took it from a first-draft functional app to a
redesigned, debugged, resume-safe version. Everything below was verified by
actually running the code (headless PySide6 smoke tests, unit-style tests of
`ConversionWorker`, `py_compile`), not just read over — noted per section.

## 1. Visual/UX redesign

- New palette: near-black canvas + warm ember/orange accent (`#ff7a45`),
  replacing a generic dark-blue theme. Semantic colors for info/success/
  error/warning states.
- Custom-painted waveform mark used as window icon + in-card logo
  (`make_app_icon()`), no external assets.
- Content grouped under eyebrow section labels (SOURCE / DESTINATION /
  AUDIO & ACCESS) instead of a flat control list.
- `QSettings`-backed persistence: output folder, format, quality, browser
  choice, and window geometry all survive restarts (`ORG_NAME`/`APP_NAME`
  keys, loaded in `MainWindow.__init__`, saved in `closeEvent`).
- Live URL validation (regex `SC_URL_RE`), playlist-link detection with a
  hint, Convert buttons disabled until a URL is present.
- Fixed a latent bug from the original file: the output-path field was
  editable but typing in it never actually updated `self.output_dir` (only
  the Browse dialog did). Now read-only; Browse is the single source of
  truth.
- Added Paste button, built-in clear (×) on the URL field, Enter-to-convert
  (auto-detects playlist vs track), elapsed-time readout, Copy Path button.

## 2. Critical bug fix: GUI freeze during conversion

**Root cause (confirmed empirically, not guessed):** the original code
started the background job via
```python
self._active_thread.started.connect(lambda: self._run_worker(playlist))
```
`_run_worker` was a method on `MainWindow` (main-thread object). Wrapping it
in a `lambda` hides the real receiver from Qt/PySide's thread-affinity
detection, so despite `worker.moveToThread(thread)`, the entire
download/encode ran synchronously on the **GUI thread** — hence "Not
Responding" in Windows and a progress bar that never visibly updated.

Verified with an isolated repro (`threading.current_thread()` inside the
worker printed `MainThread` with the old pattern, printed a real spawned
OS thread with the fix) and again inside the full app via a clean subclass
override (monkeypatching an existing bound method turned out to interfere
with PySide's connection machinery and gave a false negative — the
subclass-override test is the trustworthy one).

**Fix:** connect `QThread.started` directly to the worker's own bound
method, since the worker object itself was the thing moved via
`moveToThread()`:
```python
entry_point = self._active_worker.run_playlist if playlist else self._active_worker.run_single
self._active_thread.started.connect(entry_point)
```
The old `_run_worker` wrapper method was removed. Re-verified after the fix:
a QTimer on the main thread ticked 18 times while a simulated worker job ran
on a background thread, with the progress bar visibly updating live
throughout.

## 3. WAV support

- New "Format" dropdown (MP3 / WAV) in Audio & Access, above Quality.
- `ConversionWorker` takes `audio_format="mp3"` param; `_base_opts()` sets
  `preferredcodec` accordingly and only sets `preferredquality` for MP3
  (WAV is lossless PCM, no bitrate).
- `_list_mp3` generalized to `_list_audio()`, keyed off the selected
  extension; all MP3-specific status/error strings made format-aware.
- Quality combo auto-disables when WAV is selected (`_on_format_changed`),
  and is kept disabled correctly through busy/idle transitions.
- Format choice persists via QSettings like the other settings.

## 4. Playlist speed + resume-on-interruption

User reported 130/180 songs in 6 hours (~166 sec/song) on a playlist run.
Root-caused to two issues in `run_playlist()`:

**a) Over-conservative pacing.** `sleep_interval_requests=15` sleeps 15s
before *every HTTP request* the SoundCloud extractor makes (2-4 per track,
not per song), plus another 15-25s per track. Reduced to:
- `sleep_interval` 15→3, `max_sleep_interval` 25→6 (per-track pause)
- `sleep_interval_requests` 15→2 (per-request pause)
- Added `concurrent_fragment_downloads=4` — parallelizes a single track's
  own audio segment fetches (not the rate-limited resolution endpoint), a
  real speed win with low rate-limit risk.

These are tuned against the ~600-requests/10-min figure yt-dlp itself
reports on a 429 from SoundCloud's internal API (confirmed via web search
against yt-dlp's own source/error message — this is *not* the same as
SoundCloud's public OAuth developer-API limits, which are different
numbers and don't apply since this app doesn't use OAuth). **Not tested
against live SoundCloud** — no network access to soundcloud.com from this
environment, so if 429s reappear, raise `sleep_interval`/
`max_sleep_interval` back up.

**b) Destructive cleanup on interruption (more serious).** The `finally`
block in `run_playlist()` deleted the whole temp folder unconditionally —
on success, error, *and* cancel. Any interruption of a long playlist run
lost all progress, not just the unfinished part. Fixed:
- Temp folder renamed to `playlist_tmp_<md5(url)[:12]>` — keyed to the
  playlist URL, so re-running the same link reuses it and yt-dlp skips
  tracks whose final output file already exists (yt-dlp's default
  behavior; no extra code needed for the skip itself).
- Cleanup only happens after a successful ZIP is built (`succeeded` flag
  gates the `finally` cleanup). Cancel/error paths now leave the temp
  folder intact and tell the user to re-run the same link to resume.
- One-time migration shim: if the old unkeyed `playlist_tmp` folder exists
  and the new hashed one doesn't, it's renamed over — so a user upgrading
  mid-run (via a hard process kill, since a graceful stop on the *old*
  code still deletes it) doesn't lose in-flight progress.

Verified with two direct tests of `ConversionWorker.run_playlist()`
(mocking `yt_dlp.YoutubeDL`, no network): (1) legacy-folder migration +
resume-to-completion producing a correct ZIP from pre-existing files, and
(2) cancelling mid-run leaves the temp folder and its files untouched.

## 5. Readability fix

`QLineEdit`/`QComboBox` had no explicit `font-size` in the stylesheet and
fell back to a small system default. Added `font-size:13px` there, and
bumped the smallest supplementary text (progress bar label, elapsed-time
readout, path display bottom-right, url/browser hint text) from 11-12px up
to 13px to match. Eyebrow section labels (SOURCE/DESTINATION/etc.) left at
11px intentionally — those are small-caps headers, not primary content.

## Known open items / things to watch

- No end-to-end test against live SoundCloud was possible in this sandbox
  (network restricted to a small domain allowlist that excludes
  soundcloud.com). Everything above was verified by unit-style tests of
  `ConversionWorker` with a mocked `yt_dlp.YoutubeDL`, plus headless
  PySide6 GUI smoke tests (`QT_QPA_PLATFORM=offscreen`) — not by actually
  downloading anything.
- The new playlist pacing numbers are a calculated estimate, not a
  measured one — watch for 429s and adjust `sleep_interval`/
  `max_sleep_interval` in `run_playlist()` if they reappear.
- `run_single()` (single-track path) doesn't have the resume/temp-folder
  concerns `run_playlist()` does — it's a short-lived job with its own temp
  dir per run, not something users leave running for hours.
