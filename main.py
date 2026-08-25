#!/usr/bin/env python3
"""
SoundCloud Converter — desktop app.
Convert single SoundCloud tracks to MP3, or full playlists to MP3 inside a ZIP.

Tech: PySide6 (Qt) GUI + yt-dlp engine + ffmpeg for audio extraction.
Run:  python main.py

Dark theme + choice of MP3 (configurable bitrate up to 320 kbps) or lossless
WAV output. For original-quality SoundCloud streams, select a browser under
"Browser cookies" so yt-dlp can use your logged-in session.

Downloads and encoding run on a background QThread, so the window stays
responsive and the progress bar updates live while a conversion is running.

The app remembers your last output folder, format, quality, and browser
choice between launches.
"""

import hashlib
import os
import re
import sys
import tempfile
import zipfile
from pathlib import Path

import yt_dlp
from PySide6.QtCore import (
    Qt,
    Signal,
    QObject,
    QThread,
    QTimer,
    QElapsedTimer,
    QSettings,
)
from PySide6.QtGui import (
    QColor,
    QFont,
    QIcon,
    QPixmap,
    QPainter,
    QPainterPath,
    QPen,
    QBrush,
    QRadialGradient,
    QDesktopServices,
)
from PySide6.QtWidgets import (
    QApplication,
    QMainWindow,
    QWidget,
    QVBoxLayout,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QPushButton,
    QProgressBar,
    QFileDialog,
    QFrame,
    QSpacerItem,
    QSizePolicy,
    QMessageBox,
    QComboBox,
)

APP_NAME = "SoundCloud Converter"
ORG_NAME = "SCConverter"

DEFAULT_OUTPUT = str(Path.home() / "Music" / "SoundCloud Downloads")
if not os.path.isdir(DEFAULT_OUTPUT):
    DEFAULT_OUTPUT = str(Path.home() / "Downloads")

DEFAULT_QUALITY = "320"
ALLOWED_QUALITIES = {"128", "192", "256", "320"}

SC_URL_RE = re.compile(r"^https?://([\w.-]*\.)?soundcloud\.com/", re.I)

# --------------------------------------------------------------------------
# Color tokens. One warm accent against a near-black canvas, tied to the
# subject (audio waveforms / SoundCloud's own orange) instead of a generic
# blue "AI assistant" palette.
# --------------------------------------------------------------------------
BG = "#131419"
CARD_BG = "#1b1e26"
CARD_BORDER = "#2a2e3a"
CARD_BORDER_SOFT = "#242732"
TEXT = "#eef0f4"
TEXT_DIM = "#8b90a0"
TEXT_FAINT = "#5b5f6e"
INPUT_BG = "#22252e"
INPUT_BORDER = "#333748"
ACCENT = "#ff7a45"
ACCENT_HOVER = "#ff9166"
ACCENT_PRESSED = "#e8642f"
ACCENT_TEXT = "#1a0f08"
SUCCESS = "#45c98a"
ERROR = "#ef6461"
WARNING = "#f2b155"


def make_app_icon(size=64):
    """Paint a small rounded waveform mark — used as the window icon and the
    in-card logo, so the app has a distinct identity with no image assets."""
    pm = QPixmap(size, size)
    pm.fill(Qt.transparent)
    p = QPainter(pm)
    p.setRenderHint(QPainter.Antialiasing, True)
    p.setPen(Qt.NoPen)
    p.setBrush(QColor(CARD_BG))
    p.drawRoundedRect(0, 0, size, size, size * 0.24, size * 0.24)

    bars = [0.30, 0.55, 0.85, 1.0, 0.7, 0.45, 0.25]
    n = len(bars)
    margin = size * 0.18
    avail = size - margin * 2
    gap = avail * 0.10
    bar_w = (avail - gap * (n - 1)) / n
    p.setBrush(QColor(ACCENT))
    for i, frac in enumerate(bars):
        bh = max(2.0, avail * frac)
        x = margin + i * (bar_w + gap)
        y = (size - bh) / 2
        radius = bar_w / 2
        p.drawRoundedRect(x, y, bar_w, bh, radius, radius)
    p.end()
    return pm


# --------------------------------------------------------------------------
# Background widget that paints a subtle "line art" pattern behind a
# floating card which holds the controls.
# --------------------------------------------------------------------------
class LineArtBackground(QWidget):
    def __init__(self):
        super().__init__()

    def paintEvent(self, ev):
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing, True)
        r = self.rect()
        w, h = r.width(), r.height()

        p.fillRect(r, QColor(BG))

        pen = QPen()
        pen.setWidthF(0.9)

        step = 36
        nx = max(1, int(w / step) + 1)
        ny = max(1, int(h / step) + 1)

        for i in range(nx + 1):
            x = i * step
            alpha = 8 + (i % 5) * 3
            pen.setColor(QColor(210, 214, 226, alpha))
            p.setPen(pen)
            p.drawLine(x, 0, x, h)
        for j in range(ny + 1):
            y = j * step
            alpha = 8 + (j % 5) * 3
            pen.setColor(QColor(210, 214, 226, alpha))
            p.setPen(pen)
            p.drawLine(0, y, w, y)

        # soft waveform curves — line-art accent, now in the app's own warm
        # accent color instead of a generic blue
        pen.setWidthF(1.4)
        curves = [(0, 40, 0.20, 55), (1, 30, 0.32, 45), (2, 22, 0.44, 38)]
        for wave, amp, yfrac, base_a in curves:
            pen.setColor(QColor(255, 122, 69, base_a))
            p.setPen(pen)
            path = QPainterPath()
            started = False
            for i in range(0, w + 1, 6):
                t = i / max(1, w)
                yv = h * yfrac + amp * (0.5 - 0.5 * ((t * 3.0 + wave * 0.9) % 1.0))
                if not started:
                    path.moveTo(i, yv)
                    started = True
                else:
                    path.lineTo(i, yv)
            p.drawPath(path)

        # soft vignette for depth
        grad = QRadialGradient(w * 0.5, h * 0.35, max(w, h) * 0.75)
        grad.setColorAt(0.0, QColor(0, 0, 0, 0))
        grad.setColorAt(1.0, QColor(0, 0, 0, 60))
        p.fillRect(r, QBrush(grad))


# --------------------------------------------------------------------------
# Dark theme stylesheet + the floating card that holds the controls.
# --------------------------------------------------------------------------
APP_DARK_STYLE = f"""
QMainWindow {{ background:{BG}; }}
#card {{
    background:{CARD_BG};
    border:1.5px solid #363b4a;
    border-radius:18px;
}}
QLabel {{ color:{TEXT}; font-size:13px; }}
QLabel[class="dim"] {{ color:{TEXT_DIM}; }}
QLabel[class="faint"] {{ color:{TEXT_FAINT}; font-size:12px; }}

QPushButton {{
    background:{ACCENT}; color:{ACCENT_TEXT}; border:none;
    padding:9px 18px; border-radius:9px; font-weight:600; font-size:13px;
}}
QPushButton:hover {{ background:{ACCENT_HOVER}; }}
QPushButton:pressed {{ background:{ACCENT_PRESSED}; }}
QPushButton:disabled {{ background:#3c3f4a; color:#767b8c; }}

QPushButton[class="outline"] {{
    background:transparent; color:{ACCENT}; border:1.5px solid {ACCENT};
    padding:7.5px 17px;
}}
QPushButton[class="outline"]:hover {{
    background:rgba(255,122,69,35); color:{ACCENT_HOVER}; border-color:{ACCENT_HOVER};
}}
QPushButton[class="outline"]:pressed {{ background:rgba(255,122,69,60); }}
QPushButton[class="outline"]:disabled {{
    border-color:#3c3f4a; color:#767b8c; background:transparent;
}}

QPushButton[class="ghost"] {{
    background:transparent; border:1px solid {INPUT_BORDER}; color:{TEXT_DIM};
    padding:7px 14px; font-weight:500;
}}
QPushButton[class="ghost"]:hover {{
    background:#262a35; color:{TEXT}; border-color:#454a5c;
}}
QPushButton[class="ghost"]:disabled {{ color:#565b6a; border-color:{CARD_BORDER_SOFT}; }}

QPushButton[class="danger"] {{
    background:transparent; border:1.5px solid {ERROR}; color:{ERROR};
    padding:7.5px 17px;
}}
QPushButton[class="danger"]:hover {{ background:rgba(239,100,97,35); }}
QPushButton[class="danger"]:disabled {{
    border-color:#3c3f4a; color:#565b6a; background:transparent;
}}

QProgressBar {{
    border:1px solid {INPUT_BORDER}; border-radius:9px;
    background:{INPUT_BG}; text-align:center; color:{TEXT_DIM};
    font-family:Consolas,"SFMono-Regular",Menlo,monospace; font-size:13px;
}}
QProgressBar::chunk {{ background:{ACCENT}; border-radius:8px; }}

QLineEdit, QComboBox {{
    font-size:13px;
    padding:8px 11px; border:1.5px solid {INPUT_BORDER}; border-radius:9px;
    background:{INPUT_BG}; color:{TEXT}; selection-background-color:{ACCENT};
}}
QLineEdit:hover, QComboBox:hover {{ border-color:#454a5c; }}
QLineEdit:focus, QComboBox:focus {{ border-color:{ACCENT}; }}
QLineEdit:disabled, QComboBox:disabled {{ color:#6b7280; }}
QComboBox::drop-down {{ border:0px; background:transparent; width:26px; }}
QComboBox QAbstractItemView {{
    background:{INPUT_BG}; color:{TEXT}; border:1px solid {INPUT_BORDER};
    selection-background-color:{ACCENT}; selection-color:{ACCENT_TEXT}; outline:0;
}}
QToolTip {{
    background:{CARD_BG}; color:{TEXT};
    border:1px solid {INPUT_BORDER}; border-radius:6px; padding:6px 9px;
}}
"""


class CardedWindow(QMainWindow):
    def __init__(self):
        super().__init__()
        self.setWindowTitle(APP_NAME)
        self.resize(700, 600)
        self.setMinimumSize(640, 560)
        self.setAttribute(Qt.WA_TranslucentBackground, False)

        central = LineArtBackground()
        self.setCentralWidget(central)

        outer = QVBoxLayout(central)
        outer.setContentsMargins(24, 24, 24, 24)
        outer.setSpacing(0)

        self.card = QFrame()
        self.card.setObjectName("card")
        # Deliberately no QGraphicsDropShadowEffect here: compositing the
        # card through a graphics effect can render the first frame with
        # under-opacity/washed-out text on Windows until something forces a
        # repaint (e.g. a resize) — the border below gives depth without
        # that risk.

        self.card_layout = QVBoxLayout(self.card)
        self.card_layout.setContentsMargins(30, 26, 30, 22)
        self.card_layout.setSpacing(13)

        # center the card, let the line-art bg breathe around it
        row = QHBoxLayout()
        row.addSpacerItem(QSpacerItem(0, 0, QSizePolicy.Expanding, QSizePolicy.Minimum))
        row.addWidget(self.card, 1)
        row.addSpacerItem(QSpacerItem(0, 0, QSizePolicy.Expanding, QSizePolicy.Minimum))
        outer.addLayout(row)
        outer.addSpacerItem(QSpacerItem(0, 0, QSizePolicy.Minimum, QSizePolicy.Expanding))

    def add_widget(self, w):
        self.card_layout.addWidget(w)

    def add_layout(self, l):
        self.card_layout.addLayout(l)

    def add_spacer(self):
        self.card_layout.addSpacerItem(
            QSpacerItem(0, 0, QSizePolicy.Minimum, QSizePolicy.Expanding)
        )


# --------------------------------------------------------------------------
# Worker that performs the download / conversion in a background thread and
# reports progress and status back to the GUI through Qt signals.
# --------------------------------------------------------------------------
class WorkerSignals(QObject):
    progress = Signal(int, str)     # percent, description
    status = Signal(str)            # status line
    finished = Signal(str)          # result path on success
    error = Signal(str)             # error message


class ConversionWorker(QObject):
    def __init__(self, url, output_dir, playlist=False, quality="192", browser=None,
                 audio_format="mp3"):
        super().__init__()
        self.url = self._clean_url(url)
        self.output_dir = output_dir
        self.playlist = playlist
        self.quality = quality
        self.browser = browser  # e.g. "firefox", "chrome", or None
        self.audio_format = (audio_format or "mp3").lower()  # "mp3" or "wav"
        self.signals = WorkerSignals()
        self._cancel = False

    def cancel(self):
        self._cancel = True

    def _progress_hook(self, d):
        if self._cancel:
            raise yt_dlp.utils.DownloadError("cancelled by user")
        if d.get("status") == "downloading":
            total = d.get("total_bytes") or 0
            downloaded = d.get("downloaded_bytes", 0)
            pct = int(downloaded / total * 100) if total else 0
            fname = os.path.basename(d.get("_filename") or d.get("filename") or "")
            pl_idx = d.get("playlist_index") or 0
            pl_count = d.get("playlist_count") or 0
            if pl_idx and pl_count:
                label = f"track {pl_idx}/{pl_count}: {fname}"
            else:
                label = fname or "downloading…"
            self.signals.progress.emit(max(0, min(pct, 100)), label)

    def _list_audio(self, directory):
        out = []
        if not os.path.isdir(directory):
            return out
        ext = f".{self.audio_format}"
        for root, _dirs, files in os.walk(directory):
            for f in files:
                if f.lower().endswith(ext):
                    out.append(os.path.join(root, f))
        return out

    def _base_opts(self):
        postprocessor = {
            "key": "FFmpegExtractAudio",
            "preferredcodec": self.audio_format,
        }
        if self.audio_format == "mp3":
            # bitrate only makes sense for a lossy codec; wav is uncompressed PCM
            postprocessor["preferredquality"] = self.quality
        opts = {
            "format": "bestaudio/best",
            "postprocessors": [postprocessor],
            "quiet": True,
            "noprogress": True,
            "progress_hooks": [self._progress_hook],
            "windowsfilenames": True,
        }
        if self.browser:
            opts["cookiesfrombrowser"] = (self.browser,)
        return opts

    def run_single(self):
        try:
            if self._cancel:
                self.signals.error.emit("Cancelled.")
                return
            os.makedirs(self.output_dir, exist_ok=True)
            before = set(self._list_audio(self.output_dir))

            job_dir = tempfile.mkdtemp(prefix="sc_song_", dir=self.output_dir)
            opts = self._base_opts()
            opts["outtmpl"] = os.path.join(job_dir, "%(title)s.%(ext)s")
            opts["noplaylist"] = True

            self.signals.status.emit("Resolving track …")
            with yt_dlp.YoutubeDL(opts) as ydl:
                info = ydl.extract_info(self.url, download=True)
                title = info.get("title", "unknown track")
                if self.audio_format == "mp3":
                    self.signals.status.emit(f"Encoding '{title}' to MP3 ({self.quality} kbps)…")
                else:
                    self.signals.status.emit(f"Encoding '{title}' to WAV (lossless)…")

            self.signals.status.emit("Finalizing …")
            after = set(self._list_audio(self.output_dir))
            new_files = sorted(after - before, key=os.path.getmtime)

            result = None
            for f in new_files:
                if os.path.dirname(f) == job_dir:
                    dest = self._unique(os.path.join(self.output_dir, os.path.basename(f)))
                    os.replace(f, dest)
                    result = dest
                else:
                    result = f
            try:
                os.rmdir(job_dir)
            except OSError:
                pass

            if not result or not os.path.isfile(result):
                self.signals.error.emit(
                    f"Could not locate the converted {self.audio_format.upper()} file."
                )
                return

            self.signals.progress.emit(100, "done")
            self.signals.finished.emit(result)
        except yt_dlp.utils.DownloadError as e:
            msg = str(e)
            if "cancelled" in msg.lower():
                self.signals.error.emit("Cancelled by user.")
            elif "429" in msg or "rate limit" in msg.lower():
                self.signals.error.emit(
                    "SoundCloud rate limit hit (HTTP 429). "
                    "Wait 10-15 minutes before trying again."
                )
            elif "403" in msg:
                self.signals.error.emit(
                    "SoundCloud blocked the request (HTTP 403). "
                    "Close your browser, make sure you're logged into SoundCloud, "
                    "and try again in a few minutes."
                )
            else:
                self.signals.error.emit(f"Download error: {msg}")
        except Exception as e:
            self.signals.error.emit(f"Unexpected error: {e}")

    def run_playlist(self):
        tmp_dir = None
        succeeded = False
        try:
            if self._cancel:
                self.signals.error.emit("Cancelled.")
                return
            os.makedirs(self.output_dir, exist_ok=True)

            # Temp folder is keyed to this playlist's URL, so re-running the
            # same link reuses it (and yt-dlp skips tracks already converted
            # there) instead of starting over.
            tmp_key = hashlib.md5(self.url.encode("utf-8")).hexdigest()[:12]
            tmp_dir = os.path.join(self.output_dir, f"playlist_tmp_{tmp_key}")

            # One-time migration: earlier versions of this app used a single
            # unkeyed "playlist_tmp" folder and deleted it on any interruption.
            # If one is sitting there from a run that was force-stopped before
            # this fix, adopt it so that progress isn't lost.
            legacy_dir = os.path.join(self.output_dir, "playlist_tmp")
            if os.path.isdir(legacy_dir) and not os.path.isdir(tmp_dir):
                try:
                    os.rename(legacy_dir, tmp_dir)
                except OSError:
                    pass

            os.makedirs(tmp_dir, exist_ok=True)

            opts = self._base_opts()
            opts["outtmpl"] = os.path.join(tmp_dir, "%(playlist_index)s - %(title)s.%(ext)s")
            opts["yesplaylist"] = True
            opts["ignoreerrors"] = True
            # Paced to stay comfortably under SoundCloud's/yt-dlp's reported
            # ~600 requests/10min limit without adding minutes of dead time
            # per track. If you still see 429s, raise these back up.
            opts["sleep_interval"] = 3
            opts["max_sleep_interval"] = 6
            opts["sleep_interval_requests"] = 2
            # Segments of a single track's own audio stream can download in
            # parallel — this doesn't add extra "API" requests, just speeds
            # up the transfer for each track.
            opts["concurrent_fragment_downloads"] = 4
            opts["extractor_retries"] = 5
            opts["retries"] = 5
            opts["fragment_retries"] = 5
            opts["retry_sleep"] = {"extractor": 120}

            already = len(self._list_audio(tmp_dir))
            self.signals.status.emit(
                f"Resuming playlist — {already} tracks already converted …"
                if already else "Resolving playlist …"
            )
            with yt_dlp.YoutubeDL(opts) as ydl:
                info = ydl.extract_info(self.url, download=True)

            pl_title = "soundcloud_playlist"
            count = 0
            if info:
                pl_title = info.get("title", pl_title)
                count = info.get("playlist_count") or len(info.get("entries", []) or [])
                ok = sum(1 for e in (info.get("entries") or []) if e and not e.get("_failed"))
                failed = count - ok if count else 0
            else:
                failed = -1

            audio_files = sorted(self._list_audio(tmp_dir), key=os.path.getmtime)
            if not audio_files:
                self.signals.error.emit(
                    f"No {self.audio_format.upper()} files were produced for the playlist."
                )
                return

            ok = len(audio_files)
            if failed > 0:
                self.signals.status.emit(
                    f"Downloaded {ok}/{count} tracks ({failed} failed). Creating ZIP…"
                )
            else:
                self.signals.status.emit(
                    f"All {ok} tracks downloaded. Creating ZIP…"
                )

            zip_name = self._safe_name(pl_title) + ".zip"
            zip_path = self._unique(os.path.join(self.output_dir, zip_name))

            total = len(audio_files)
            with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as zf:
                for i, f in enumerate(audio_files, 1):
                    if self._cancel:
                        self.signals.error.emit(
                            "Cancelled by user. Your converted tracks are kept — "
                            "re-run the same playlist link to resume and finish the ZIP."
                        )
                        return
                    zf.write(f, arcname=self._safe_name(os.path.basename(f)))
                    self.signals.progress.emit(int(i / total * 100), f"zipping {i}/{total}")

            self.signals.progress.emit(100, "done")
            succeeded = True
            self.signals.finished.emit(zip_path)
        except yt_dlp.utils.DownloadError as e:
            msg = str(e)
            if "cancelled" in msg.lower():
                self.signals.error.emit(
                    "Cancelled by user. Your converted tracks are kept — re-run "
                    "the same playlist link to resume."
                )
            elif "429" in msg or "rate limit" in msg.lower():
                self.signals.error.emit(
                    "SoundCloud rate limit hit (HTTP 429). Your converted tracks "
                    "are kept — wait 10-15 minutes, then re-run the same "
                    "playlist link to resume."
                )
            elif "403" in msg:
                self.signals.error.emit(
                    "SoundCloud blocked the request (HTTP 403). Close your "
                    "browser, make sure you're logged into SoundCloud, and "
                    "re-run the same playlist link to resume — your converted "
                    "tracks are kept."
                )
            else:
                self.signals.error.emit(
                    f"Download error: {msg}\n\nYour converted tracks are kept — "
                    "re-run the same playlist link to resume."
                )
        except Exception as e:
            self.signals.error.emit(
                f"Unexpected error: {e}\n\nYour converted tracks are kept — "
                "re-run the same playlist link to resume."
            )
        finally:
            # Only clean up the temp folder once the ZIP was actually built —
            # on any error/cancel it's left in place so a retry can resume.
            if succeeded and tmp_dir and os.path.isdir(tmp_dir):
                for root, dirs, files in os.walk(tmp_dir, topdown=False):
                    for f in files:
                        try:
                            os.remove(os.path.join(root, f))
                        except OSError:
                            pass
                    for d in dirs:
                        try:
                            os.rmdir(os.path.join(root, d))
                        except OSError:
                            pass
                try:
                    os.rmdir(tmp_dir)
                except OSError:
                    pass

    def _unique(self, path):
        if not os.path.exists(path):
            return path
        base, ext = os.path.splitext(path)
        i = 1
        while os.path.exists(f"{base} ({i}){ext}"):
            i += 1
        return f"{base} ({i}){ext}"

    @staticmethod
    def _safe_name(name):
        # keep characters that are safe across filesystems; yt-dlp already
        # sanitised the mp3 names via ``windowsfilenames`` so this only polishes
        # the final zip filename/entries (e.g. the playlist title).
        name = "".join(c for c in name if c.isalnum() or c in " ._-()[]")
        return (name or "output").strip()

    @staticmethod
    def _clean_url(url):
        from urllib.parse import urlparse, urlunparse, parse_qs, urlencode
        parsed = urlparse(url)
        if parsed.scheme not in ("http", "https"):
            return url
        params = parse_qs(parsed.query)
        cleaned = {k: v for k, v in params.items()
                   if not k.startswith("utm_") and k not in ("si", "nd", "fbclid")}
        new_query = urlencode(cleaned, doseq=True) if cleaned else ""
        return urlunparse(parsed._replace(query=new_query, fragment=""))


# --------------------------------------------------------------------------
# GUI
# --------------------------------------------------------------------------
class MainWindow(CardedWindow):
    def __init__(self):
        super().__init__()
        self._active_worker = None
        self._active_thread = None
        self._busy = False
        self._elapsed_timer = None

        self.settings = QSettings(ORG_NAME, APP_NAME)
        self.output_dir = self.settings.value("output_dir", DEFAULT_OUTPUT) or DEFAULT_OUTPUT
        self.quality = self.settings.value("quality", DEFAULT_QUALITY) or DEFAULT_QUALITY
        if self.quality not in ALLOWED_QUALITIES:
            self.quality = DEFAULT_QUALITY
        self.audio_format = (self.settings.value("audio_format", "mp3") or "mp3").lower()
        if self.audio_format not in ("mp3", "wav"):
            self.audio_format = "mp3"
        self._saved_browser = self.settings.value("browser", "") or None

        self._elapsed_qtimer = QTimer(self)
        self._elapsed_qtimer.timeout.connect(self._update_elapsed)

        self.setWindowIcon(QIcon(make_app_icon(64)))

        self._build_ui()
        self.setStyleSheet(APP_DARK_STYLE)

        geo = self.settings.value("geometry")
        if geo is not None:
            self.restoreGeometry(geo)

    def _build_ui(self):
        # Header — logo mark + title
        header_row = QHBoxLayout()
        header_row.setSpacing(10)
        header_row.addStretch(1)
        logo = QLabel()
        logo.setPixmap(make_app_icon(32))
        header_row.addWidget(logo)
        title = QLabel(APP_NAME)
        title_font = QFont()
        title_font.setFamilies(
            ["Segoe UI Semibold", "Segoe UI", "SF Pro Display", "Inter", "Helvetica Neue", "Arial"]
        )
        title_font.setPointSize(20)
        title_font.setBold(True)
        title.setFont(title_font)
        title.setStyleSheet(f"color:{TEXT};")
        header_row.addWidget(title)
        header_row.addStretch(1)
        self.add_layout(header_row)

        subtitle = QLabel(
            "Convert SoundCloud tracks or playlists to MP3 — playlists are "
            "bundled into a single ZIP."
        )
        subtitle.setAlignment(Qt.AlignCenter)
        subtitle.setWordWrap(True)
        subtitle.setProperty("class", "dim")
        self.add_widget(subtitle)

        self.add_widget(self._divider())

        # Source
        self.add_widget(self._eyebrow("SOURCE"))
        url_row = QHBoxLayout()
        url_row.setSpacing(8)
        self.url_edit = QLineEdit()
        self.url_edit.setPlaceholderText(
            "https://soundcloud.com/artist/track   or   …/artist/sets/playlist"
        )
        self.url_edit.setClearButtonEnabled(True)
        self.url_edit.textChanged.connect(self._on_url_changed)
        self.url_edit.returnPressed.connect(self._on_return_pressed)
        self.paste_btn = QPushButton("Paste")
        self.paste_btn.setProperty("class", "ghost")
        self.paste_btn.setCursor(Qt.PointingHandCursor)
        self.paste_btn.clicked.connect(self._paste_url)
        url_row.addWidget(self.url_edit, 1)
        url_row.addWidget(self.paste_btn)
        self.add_layout(url_row)

        self.url_hint = QLabel("")
        self.url_hint.setWordWrap(True)
        self.url_hint.setProperty("class", "faint")
        self.add_widget(self.url_hint)

        # Destination
        self.add_widget(self._eyebrow("DESTINATION"))
        out_row = QHBoxLayout()
        out_row.setSpacing(8)
        self.out_path_edit = QLineEdit(self.output_dir)
        self.out_path_edit.setReadOnly(True)
        self.out_path_edit.setToolTip("Click \u201cBrowse…\u201d to change this folder.")
        self.out_path_edit.setStyleSheet(f"color:{TEXT_DIM};")
        self.browse_btn = QPushButton("Browse…")
        self.browse_btn.setProperty("class", "ghost")
        self.browse_btn.setCursor(Qt.PointingHandCursor)
        self.browse_btn.clicked.connect(self._pick_output)
        out_row.addWidget(self.out_path_edit, 1)
        out_row.addWidget(self.browse_btn)
        self.add_layout(out_row)

        # Audio & access
        self.add_widget(self._eyebrow("AUDIO & ACCESS"))

        fmt_row = QHBoxLayout()
        fmt_row.setSpacing(10)
        flabel = QLabel("Format")
        flabel.setFixedWidth(112)
        flabel.setProperty("class", "dim")
        self.format_combo = QComboBox()
        self.format_combo.addItems(["MP3", "WAV"])
        self.format_combo.setCurrentText(self.audio_format.upper())
        self.format_combo.setToolTip(
            "MP3: smaller, configurable bitrate. WAV: uncompressed, lossless — "
            "larger files, no quality setting needed."
        )
        fmt_row.addWidget(flabel)
        fmt_row.addWidget(self.format_combo)
        fmt_row.addSpacerItem(QSpacerItem(0, 0, QSizePolicy.Expanding, QSizePolicy.Minimum))
        self.add_layout(fmt_row)

        qual_row = QHBoxLayout()
        qual_row.setSpacing(10)
        qlabel = QLabel("MP3 quality")
        qlabel.setFixedWidth(112)
        qlabel.setProperty("class", "dim")
        self.quality_combo = QComboBox()
        self.quality_combo.addItems(["128 kbps", "192 kbps", "256 kbps", "320 kbps"])
        self.quality_combo.setCurrentText(f"{self.quality} kbps")
        self.quality_combo.currentTextChanged.connect(self._on_quality_changed)
        self.quality_combo.setToolTip(
            "Output MP3 bitrate. Higher = better quality. Note: without a "
            "cookies file, SoundCloud's public stream caps effective quality; "
            "add cookies to fetch original uploads."
        )
        qual_row.addWidget(qlabel)
        qual_row.addWidget(self.quality_combo)
        qual_row.addSpacerItem(QSpacerItem(0, 0, QSizePolicy.Expanding, QSizePolicy.Minimum))
        self.add_layout(qual_row)

        # connect after both combos exist, and after the initial current-text
        # is set, so this doesn't fire prematurely during setup
        self.format_combo.currentTextChanged.connect(self._on_format_changed)
        self._on_format_changed(self.format_combo.currentText())

        self._add_browser_row()

        # Spacer — lets the action area anchor toward the bottom on resize
        self.add_spacer()

        # Actions
        btn_row = QHBoxLayout()
        btn_row.setSpacing(10)
        self.song_btn = QPushButton("Convert Song")
        self.song_btn.setCursor(Qt.PointingHandCursor)
        self.playlist_btn = QPushButton("Convert Playlist (ZIP)")
        self.playlist_btn.setProperty("class", "outline")
        self.playlist_btn.setCursor(Qt.PointingHandCursor)
        self.playlist_btn.setToolTip(
            "If this gets interrupted (cancelled, closed, or an error), your "
            "already-converted tracks are kept — just run the same playlist "
            "link again to resume instead of starting over."
        )
        self.cancel_btn = QPushButton("Cancel")
        self.cancel_btn.setProperty("class", "danger")
        self.cancel_btn.setCursor(Qt.PointingHandCursor)
        self.cancel_btn.setEnabled(False)
        self.song_btn.clicked.connect(lambda: self._start(False))
        self.playlist_btn.clicked.connect(lambda: self._start(True))
        self.cancel_btn.clicked.connect(self._cancel)
        btn_row.addWidget(self.song_btn, 1)
        btn_row.addWidget(self.playlist_btn, 1)
        btn_row.addWidget(self.cancel_btn)
        self.add_layout(btn_row)

        # Progress
        prog_row = QHBoxLayout()
        prog_row.setSpacing(10)
        self.progress = QProgressBar()
        self.progress.setRange(0, 100)
        self.progress.setValue(0)
        self.progress.setFormat("")
        self.progress.setFixedHeight(22)
        prog_row.addWidget(self.progress, 1)
        self.elapsed_label = QLabel("")
        self.elapsed_label.setFixedWidth(48)
        self.elapsed_label.setAlignment(Qt.AlignRight | Qt.AlignVCenter)
        self.elapsed_label.setStyleSheet(
            f"color:{TEXT_FAINT}; font-family:Consolas,monospace; font-size:13px;"
        )
        prog_row.addWidget(self.elapsed_label)
        self.add_layout(prog_row)

        self.status = QLabel("")
        self.status.setWordWrap(True)
        self.add_widget(self.status)
        self._set_status("Ready — paste a link above to get started.", "info")

        # Footer
        self.add_widget(self._divider())

        footer = QHBoxLayout()
        footer.setSpacing(8)
        self.open_folder_btn = QPushButton("Open Folder")
        self.open_folder_btn.setProperty("class", "ghost")
        self.open_folder_btn.setCursor(Qt.PointingHandCursor)
        self.open_folder_btn.clicked.connect(self._open_output)
        self.copy_path_btn = QPushButton("Copy Path")
        self.copy_path_btn.setProperty("class", "ghost")
        self.copy_path_btn.setCursor(Qt.PointingHandCursor)
        self.copy_path_btn.clicked.connect(self._copy_path)
        footer.addWidget(self.open_folder_btn)
        footer.addWidget(self.copy_path_btn)
        footer.addSpacerItem(QSpacerItem(20, 0, QSizePolicy.Expanding, QSizePolicy.Minimum))
        self.path_display = QLabel("")
        self.path_display.setStyleSheet(
            f"color:{TEXT_FAINT}; font-family:Consolas,monospace; font-size:13px;"
        )
        footer.addWidget(self.path_display)
        self.add_layout(footer)

        self._refresh_path_display()
        self._update_action_buttons()
        self.open_folder_btn.setEnabled(os.path.isdir(self.output_dir))

    # -- small ui helpers -----------------------------------------------
    def _eyebrow(self, text):
        lbl = QLabel(" ".join(list(text)))
        lbl.setStyleSheet(f"color:{TEXT_FAINT}; font-size:11px; font-weight:600;")
        return lbl

    def _divider(self):
        sep = QFrame()
        sep.setFrameShape(QFrame.HLine)
        sep.setFrameShadow(QFrame.Sunken)
        sep.setStyleSheet(
            f"background:transparent; border:none; border-top:1px solid {CARD_BORDER_SOFT};"
        )
        return sep

    def _set_status(self, text, kind="info"):
        colors = {
            "info": TEXT_DIM,
            "busy": ACCENT,
            "success": SUCCESS,
            "error": ERROR,
            "warning": WARNING,
        }
        self.status.setText(text)
        self.status.setStyleSheet(f"color:{colors.get(kind, TEXT_DIM)}; font-size:13px;")

    @staticmethod
    def _elide_path(path, max_len=44):
        if len(path) <= max_len:
            return path
        return "…" + path[-(max_len - 1):]

    def _add_browser_row(self):
        row = QHBoxLayout()
        row.setSpacing(10)
        lbl = QLabel("Browser cookies")
        lbl.setFixedWidth(112)
        lbl.setProperty("class", "dim")
        tip = (
            "Select the browser where you're logged into SoundCloud.\n"
            "This lets yt-dlp use your session to bypass 403 errors.\n"
            "Make sure SoundCloud is open and you're signed in."
        )
        lbl.setToolTip(tip)
        self.browser_combo = QComboBox()
        self.browser_combo.addItem("None (may fail on playlists)", None)
        for name, label in self._detect_browsers():
            self.browser_combo.addItem(label, name)
        self.browser_combo.setToolTip(tip)
        row.addWidget(lbl)
        row.addWidget(self.browser_combo, 1)
        self.add_layout(row)

        self.browser_hint = QLabel("")
        self.browser_hint.setWordWrap(True)
        self.add_widget(self.browser_hint)

        if self._saved_browser:
            idx = self.browser_combo.findData(self._saved_browser)
            if idx >= 0:
                self.browser_combo.setCurrentIndex(idx)
        self.browser_combo.currentIndexChanged.connect(self._on_browser_changed)
        self._update_browser_hint()

    def _on_browser_changed(self, _idx):
        self._update_browser_hint()

    def _update_browser_hint(self):
        browser = self.browser_combo.currentData()
        if browser:
            self.browser_hint.setText(
                f"Using {self.browser_combo.currentText()} cookies — close that "
                "browser first, then make sure you're signed into SoundCloud."
            )
            self.browser_hint.setStyleSheet(f"color:{TEXT_DIM}; font-size:13px;")
        else:
            self.browser_hint.setText(
                "No browser selected — SoundCloud may block bulk downloads or rate-limit you."
            )
            self.browser_hint.setStyleSheet(f"color:{WARNING}; font-size:13px;")

    def _selected_browser(self):
        return self.browser_combo.currentData() or None

    @staticmethod
    def _detect_browsers():
        found = []
        chrome = os.path.join(os.environ.get("LOCALAPPDATA", ""),
                              "Google", "Chrome", "User Data", "Default", "Network", "Cookies")
        if os.path.isfile(chrome):
            found.append(("chrome", "Chrome"))
        edge = os.path.join(os.environ.get("LOCALAPPDATA", ""),
                            "Microsoft", "Edge", "User Data", "Default", "Cookies")
        if os.path.isfile(edge):
            found.append(("edge", "Edge"))
        firefox_profiles = os.path.join(os.environ.get("APPDATA", ""),
                                        "Mozilla", "Firefox", "Profiles")
        if os.path.isdir(firefox_profiles) and os.listdir(firefox_profiles):
            found.append(("firefox", "Firefox"))
        brave = os.path.join(os.environ.get("LOCALAPPDATA", ""),
                             "BraveSoftware", "Brave-Browser", "User Data", "Default", "Cookies")
        if os.path.isfile(brave):
            found.append(("brave", "Brave"))
        return found

    # -- validation / url helpers ----------------------------------------
    def _on_url_changed(self, _text):
        self._update_action_buttons()
        self._update_url_hint()

    def _update_url_hint(self):
        text = self.url_edit.text().strip()
        if not text:
            self.url_hint.setText("")
            return
        if not SC_URL_RE.match(text):
            self.url_hint.setText("This doesn't look like a soundcloud.com link.")
            self.url_hint.setStyleSheet(f"color:{WARNING}; font-size:13px;")
            return
        if "/sets/" in text.lower():
            self.url_hint.setText("Looks like a playlist — use \u201cConvert Playlist (ZIP)\u201d.")
            self.url_hint.setStyleSheet(f"color:{ACCENT}; font-size:13px;")
        else:
            self.url_hint.setText("")

    def _update_action_buttons(self):
        has_text = bool(self.url_edit.text().strip())
        enabled = has_text and not self._busy
        self.song_btn.setEnabled(enabled)
        self.playlist_btn.setEnabled(enabled)

    def _paste_url(self):
        text = QApplication.clipboard().text().strip()
        if text:
            self.url_edit.setText(text)
        self.url_edit.setFocus()

    def _on_return_pressed(self):
        if self._busy:
            return
        url = self.url_edit.text().strip()
        if not url:
            return
        self._start("/sets/" in url.lower())

    # -- quality/format/browser ---------------------------------------------
    def _on_format_changed(self, text):
        self.audio_format = text.strip().lower() or "mp3"
        is_mp3 = self.audio_format == "mp3"
        self.quality_combo.setEnabled(is_mp3 and not self._busy)
        self.quality_combo.setToolTip(
            "Output MP3 bitrate. Higher = better quality. Note: without a "
            "cookies file, SoundCloud's public stream caps effective quality; "
            "add cookies to fetch original uploads."
            if is_mp3 else
            "Not applicable — WAV is uncompressed and lossless, so there's no "
            "bitrate to set. Switch back to MP3 to choose a quality."
        )

    def _on_quality_changed(self, text):
        q = {"128 kbps": "128", "192 kbps": "192", "256 kbps": "256", "320 kbps": "320"}
        self.quality = q.get(text, "320")

    # -- output -------------------------------------------------------------
    def _pick_output(self):
        d = QFileDialog.getExistingDirectory(self, "Select Output Folder", self.output_dir)
        if d:
            self.output_dir = d
            self.out_path_edit.setText(d)
            self._refresh_path_display()
            self.open_folder_btn.setEnabled(os.path.isdir(self.output_dir))

    def _open_output(self):
        d = self.output_dir
        if d and os.path.isdir(d):
            QDesktopServices.openUrl("file://" + os.path.abspath(d))

    def _copy_path(self):
        if self.output_dir:
            QApplication.clipboard().setText(self.output_dir)
            self._set_status("Output path copied to clipboard.", "info")

    def _refresh_path_display(self):
        self.path_display.setText(self._elide_path(self.output_dir))
        self.path_display.setToolTip(self.output_dir)

    # -- elapsed timer --------------------------------------------------
    def _update_elapsed(self):
        if self._elapsed_timer is None:
            return
        secs = int(self._elapsed_timer.elapsed() / 1000)
        self.elapsed_label.setText(f"{secs // 60:02d}:{secs % 60:02d}")

    # -- control flow -------------------------------------------------------
    def _set_busy(self, busy):
        self._busy = busy
        self.cancel_btn.setEnabled(busy)
        self.url_edit.setEnabled(not busy)
        self.paste_btn.setEnabled(not busy)
        self.browse_btn.setEnabled(not busy)
        self.format_combo.setEnabled(not busy)
        self.quality_combo.setEnabled(not busy and self.audio_format == "mp3")
        self.browser_combo.setEnabled(not busy)
        self._update_action_buttons()
        if busy:
            self._elapsed_timer = QElapsedTimer()
            self._elapsed_timer.start()
            self.elapsed_label.setText("00:00")
            self._elapsed_qtimer.start(500)
        else:
            self._elapsed_qtimer.stop()

    def _start(self, playlist):
        url = self.url_edit.text().strip()
        if not url:
            self._error("Please paste a SoundCloud URL first.")
            return
        if not os.path.isdir(self.output_dir):
            try:
                os.makedirs(self.output_dir, exist_ok=True)
            except OSError as e:
                self._error(f"Cannot create output folder: {e}")
                return

        self.progress.setValue(0)
        self.progress.setFormat("")
        self._refresh_path_display()
        self._set_busy(True)
        kind = "playlist" if playlist else "track"
        self._set_status(f"Starting {kind} conversion…", "busy")

        self._active_thread = QThread()
        self._active_worker = ConversionWorker(
            url, self.output_dir,
            playlist=playlist, quality=self.quality,
            browser=self._selected_browser(),
            audio_format=self.audio_format,
        )
        self._active_worker.moveToThread(self._active_thread)

        self._active_worker.signals.progress.connect(self._on_progress)
        self._active_worker.signals.status.connect(self._on_status)
        self._active_worker.signals.finished.connect(self._on_success)
        self._active_worker.signals.error.connect(self._on_error)

        # Connect started directly to the worker's own bound method — not a
        # lambda/wrapper on `self` (MainWindow). The worker really lives on
        # _active_thread (via moveToThread), so Qt can detect that thread
        # affinity from the bound method and correctly run the conversion on
        # the background thread. Routing this through a lambda that calls a
        # MainWindow method silently runs the whole download/encode on the
        # GUI thread instead — which is what was freezing the window.
        entry_point = self._active_worker.run_playlist if playlist else self._active_worker.run_single
        self._active_thread.started.connect(entry_point)
        self._active_worker.signals.finished.connect(self._active_thread.quit)
        self._active_worker.signals.error.connect(self._active_thread.quit)
        self._active_thread.finished.connect(self._active_thread.deleteLater)

        self._active_thread.start()

    def _cancel(self):
        if self._active_worker is not None:
            self._active_worker.cancel()
        self._set_status("Cancelling…", "warning")

    def _on_progress(self, pct, desc):
        self.progress.setValue(pct)
        self.progress.setFormat(f"{pct}%  ·  {desc}")

    def _on_status(self, msg):
        self._set_status(msg, "busy")

    def _on_success(self, result_path):
        self._set_busy(False)
        self.progress.setValue(100)
        self.progress.setFormat("100%  ·  done")
        name = os.path.basename(result_path)
        self._set_status(f"Done — saved {name}", "success")
        self.path_display.setText(self._elide_path(result_path))
        self.path_display.setToolTip(result_path)
        self.open_folder_btn.setEnabled(os.path.isdir(self.output_dir))

        QTimer.singleShot(0, self._teardown_worker)

    def _on_error(self, msg):
        self._set_busy(False)
        self.progress.setFormat("")
        self._set_status(f"Error — {msg}", "error")
        self._refresh_path_display()
        QMessageBox.critical(self, "Conversion error", msg)
        self._teardown_worker()

    def _teardown_worker(self):
        if self._active_thread is not None and self._active_thread.isRunning():
            self._active_thread.quit()
        if self._active_worker is not None:
            self._active_worker.deleteLater()
            self._active_worker = None
        self._active_thread = None

    def _error(self, msg):
        QMessageBox.critical(self, "Error", msg)

    def closeEvent(self, event):
        if self._active_worker is not None:
            try:
                self._active_worker.cancel()
            except Exception:
                pass
        if self._active_thread is not None and self._active_thread.isRunning():
            self._active_thread.quit()
            self._active_thread.wait(3000)

        self.settings.setValue("output_dir", self.output_dir)
        self.settings.setValue("quality", self.quality)
        self.settings.setValue("audio_format", self.audio_format)
        self.settings.setValue("browser", self.browser_combo.currentData() or "")
        self.settings.setValue("geometry", self.saveGeometry())
        event.accept()


def _declare_windows_dpi_awareness():
    """Without this, Windows treats a plain ``python.exe`` process as not
    DPI-aware and bitmap-stretches the whole window to match the display's
    scale factor — this is what produces blurry/doubled-looking text in
    input boxes and buttons at "normal" window sizes (maximizing sometimes
    happens to bypass that stretch, which is why it looks fine there).
    Must run before QApplication is constructed."""
    if sys.platform != "win32":
        return
    try:
        import ctypes
        ctypes.windll.shcore.SetProcessDpiAwareness(2)  # PROCESS_PER_MONITOR_DPI_AWARE
    except Exception:
        try:
            import ctypes
            ctypes.windll.user32.SetProcessDPIAware()  # fallback for older Windows
        except Exception:
            pass


def main():
    _declare_windows_dpi_awareness()
    if hasattr(Qt, "HighDpiScaleFactorRoundingPolicy"):
        QApplication.setHighDpiScaleFactorRoundingPolicy(
            Qt.HighDpiScaleFactorRoundingPolicy.PassThrough
        )
    app = QApplication.instance() or QApplication(sys.argv)
    app.setWindowIcon(QIcon(make_app_icon(64)))
    win = MainWindow()
    win.show()
    sys.exit(app.exec())


if __name__ == "__main__":
    main()
