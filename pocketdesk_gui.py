#!/usr/bin/env python3
"""PocketDesk Desktop Control Center (GTK4 + Libadwaita) with built-in live terminal."""

from __future__ import annotations

import argparse
import os
import pty
import re
import select
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Optional

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, Gtk, Pango
from PIL import Image

PROJECT_DIR = Path(__file__).resolve().parent
_LOCAL_BIN = PROJECT_DIR / "target/release/pd-agent"
AGENT_BIN = str(_LOCAL_BIN) if _LOCAL_BIN.exists() else (shutil.which("pocketdesk-agent") or str(_LOCAL_BIN))
STOP_SCRIPT = PROJECT_DIR / "stop-pocketdesk.sh"
ICON_PATH = PROJECT_DIR / "deploy/linux/pocketdesk-icon.png"
SERVICE_NAME = "pocketdesk-agent"

ANSI_RE = re.compile(r"\x1b\[([0-9;]*)m")
CF_URL_RE = re.compile(r"https://[a-zA-Z0-9.-]+\.trycloudflare\.com")
PAIR_LINK_RE = re.compile(r"^Auto-Link\s*:\s*(\S+)", re.MULTILINE)
PAIR_PIN_RE = re.compile(r"^PIN\s*:\s*(\d+)", re.MULTILINE)
LAN_IP_RE = re.compile(r"lan_url=(https://[^\s]+)")

APP_CSS = """
window, .main-bg {
  background-color: #0b0c10;
  color: #f3f4f6;
}
.titlebar-strip, headerbar {
  background-color: #0f1118;
  border-bottom: 1px solid #222533;
  min-height: 36px;
}
.top-strip {
  background-color: #10121a;
  padding: 6px 12px;
}
.pd-card {
  background-color: #13151d;
  border: 1px solid #262938;
  border-radius: 10px;
  padding: 8px 10px;
}
.pd-chip-card {
  background-color: #141720;
  border: 1px solid #262a3a;
  border-radius: 8px;
  padding: 5px 8px;
}
.pd-qr-frame {
  background-color: #ffffff;
  border-radius: 8px;
  padding: 6px;
}
.pd-title {
  font-weight: 700;
  font-size: 13px;
  color: #f9fafb;
}
.pd-subtitle {
  font-size: 10.5px;
  color: #9ca3af;
}
.pd-section-title {
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.5px;
  color: #9ca3af;
}
.pd-mono {
  font-family: monospace;
  font-size: 11.5px;
}
.pd-url {
  font-family: monospace;
  font-size: 11px;
  color: #fca5a5;
}
.pd-pin {
  font-family: monospace;
  font-size: 16px;
  font-weight: 700;
  color: #f87171;
  letter-spacing: 2px;
}
.pill {
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 10.5px;
  font-weight: 700;
}
.pill-live {
  background-color: rgba(16, 185, 129, 0.16);
  color: #34d399;
  border: 1px solid rgba(52, 211, 153, 0.35);
}
.pill-wait {
  background-color: rgba(245, 158, 11, 0.16);
  color: #fbbf24;
  border: 1px solid rgba(251, 191, 36, 0.35);
}
.pill-stop {
  background-color: rgba(239, 68, 68, 0.14);
  color: #f87171;
  border: 1px solid rgba(248, 113, 113, 0.30);
}
.pill-metric {
  background-color: #181b25;
  color: #cbd5e1;
  border: 1px solid #2b3042;
}
button.btn-primary {
  background-image: linear-gradient(to bottom, #ef4444, #dc2626);
  color: #ffffff;
  border: 1px solid #f87171;
  border-radius: 7px;
  font-weight: 700;
  font-size: 12px;
  padding: 5px 11px;
}
button.btn-primary:hover {
  background-image: linear-gradient(to bottom, #f87171, #ef4444);
}
button.btn-stop {
  background-color: rgba(185, 28, 28, 0.22);
  color: #fca5a5;
  border: 1px solid rgba(239, 68, 68, 0.48);
  border-radius: 7px;
  font-weight: 700;
  font-size: 12px;
  padding: 5px 11px;
}
button.btn-stop:hover {
  background-color: rgba(220, 38, 38, 0.38);
  color: #ffffff;
}
button.btn-subtle {
  background-color: #1b1e2a;
  color: #e5e7eb;
  border: 1px solid #2e3347;
  border-radius: 7px;
  font-size: 12px;
  padding: 5px 10px;
}
button.btn-subtle:hover {
  background-color: #25293a;
  border-color: #474f6b;
}
button.btn-mini {
  background-color: #1b1e2a;
  color: #d1d5db;
  border: 1px solid #2e3347;
  border-radius: 5px;
  padding: 2px 7px;
  font-size: 10.5px;
}
button.btn-mini:hover {
  background-color: #272b3b;
}
button.win-btn {
  background-color: transparent;
  color: #9ca3af;
  border: 1px solid transparent;
  border-radius: 6px;
  min-width: 28px;
  min-height: 24px;
  padding: 0 7px;
  font-size: 12px;
  font-weight: 700;
}
button.win-btn:hover {
  background-color: #252938;
  color: #ffffff;
}
button.win-btn-close:hover {
  background-color: #dc2626;
  color: #ffffff;
}
paned > separator {
  background-color: #232736;
  min-width: 5px;
  min-height: 5px;
  border-radius: 3px;
  margin: 2px;
  transition: background-color 150ms ease;
}
paned > separator:hover {
  background-color: #ef4444;
}
.term-box {
  background-color: #07080b;
  border: 1px solid #262938;
  border-radius: 10px;
}
.term-header {
  background-color: #101219;
  border-bottom: 1px solid #222534;
  border-top-left-radius: 9px;
  border-top-right-radius: 9px;
  padding: 6px 10px;
}
.term-view, .term-view text {
  background-color: #07080b;
  color: #d1d5db;
  font-family: monospace;
  font-size: 10.5pt;
}
.term-input-row {
  background-color: #0d0f15;
  border-top: 1px solid #222534;
  border-bottom-left-radius: 9px;
  border-bottom-right-radius: 9px;
  padding: 5px 10px;
}
entry.term-entry {
  background-color: transparent;
  border: none;
  box-shadow: none;
  color: #f9fafb;
  font-family: monospace;
  font-size: 10.5pt;
}
"""


def qr_ascii_to_texture(qr_ascii: str, target_px: int = 192) -> Optional[Gdk.Texture]:
    """Convert Unicode Dense1x2 QR block output into a crisp RGBA Gdk.Texture."""
    raw_lines = [ln for ln in qr_ascii.splitlines() if any(ch in ln for ch in ("█", "▀", "▄"))]
    if not raw_lines:
        return None
    cols = max(len(ln) for ln in raw_lines)
    rows = len(raw_lines) * 2
    img = Image.new("RGBA", (cols, rows), (255, 255, 255, 255))
    px = img.load()
    black = (12, 13, 18, 255)
    white = (255, 255, 255, 255)

    for r_idx, ln in enumerate(raw_lines):
        padded = ln.ljust(cols)
        for c_idx, ch in enumerate(padded):
            if ch == "█":
                t, b = black, black
            elif ch == "▀":
                t, b = black, white
            elif ch == "▄":
                t, b = white, black
            else:
                t, b = white, white
            px[c_idx, r_idx * 2] = t
            px[c_idx, r_idx * 2 + 1] = b

    scaled = img.resize((target_px, target_px), Image.Resampling.NEAREST)
    gbytes = GLib.Bytes.new(scaled.tobytes())
    return Gdk.MemoryTexture.new(target_px, target_px, Gdk.MemoryFormat.R8G8B8A8, gbytes, target_px * 4)


class PocketDeskWindow(Adw.ApplicationWindow):
    def __init__(self, app: Adw.Application, demo_mode: bool = False, screenshot_path: Optional[str] = None):
        super().__init__(application=app)
        self.set_title("PocketDesk Control Center")
        self.set_default_size(1080, 720)
        self.set_size_request(760, 500)
        self.set_resizable(True)

        self._demo_mode = demo_mode
        self._screenshot_path = screenshot_path
        self._stop_requested = threading.Event()
        self._log_proc: Optional[subprocess.Popen[str]] = None
        self._auto_scroll = True
        self._cf_url = ""
        self._ts_url = ""
        self._lan_url = ""
        self._auto_link = ""
        self._pair_expires_at = 0.0
        self._cmd_history: list[str] = []
        self._history_idx = -1

        self._build_ui()
        self._setup_terminal_tags()

        self.connect("close-request", self._on_close_request)
        if self._demo_mode:
            self._populate_demo_state()
        else:
            GLib.timeout_add(1000, self._poll_status_tick)
            threading.Thread(target=self._bootstrap_session, daemon=True).start()

        if self._screenshot_path:
            GLib.timeout_add(700, self._capture_self_screenshot)

    def _build_ui(self) -> None:
        toolbar_view = Adw.ToolbarView()
        toolbar_view.add_css_class("main-bg")
        self.set_content(toolbar_view)

        # 1. Native GNOME Adw.HeaderBar with real OS minimize/maximize/close buttons at top-right
        header = Adw.HeaderBar()
        header.set_decoration_layout(":minimize,maximize,close")
        header.set_show_start_title_buttons(False)
        header.set_show_end_title_buttons(True)

        if ICON_PATH.exists():
            logo = Gtk.Image.new_from_file(str(ICON_PATH))
            logo.set_pixel_size(20)
            logo.set_margin_start(4)
            header.pack_start(logo)

        title_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        title_lbl = Gtk.Label(label="PocketDesk")
        title_lbl.add_css_class("pd-title")
        sub_lbl = Gtk.Label(label="· Wayland + Tailscale + Cloudflare")
        sub_lbl.add_css_class("pd-subtitle")
        title_box.append(title_lbl)
        title_box.append(sub_lbl)
        header.set_title_widget(title_box)

        toolbar_view.add_top_bar(header)

        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        root.add_css_class("main-bg")
        toolbar_view.set_content(root)

        # 2. Resizable Vertical Split: Compact Horizontal Top Bar <-> Main Bottom Workspace
        main_paned = Gtk.Paned(orientation=Gtk.Orientation.VERTICAL)
        main_paned.set_wide_handle(True)
        main_paned.set_vexpand(True)
        main_paned.set_margin_top(6)
        main_paned.set_margin_bottom(10)
        main_paned.set_margin_start(12)
        main_paned.set_margin_end(12)
        main_paned.set_resize_start_child(False)
        main_paned.set_shrink_start_child(True)
        main_paned.set_resize_end_child(True)
        main_paned.set_shrink_end_child(True)
        main_paned.set_position(102)

        # Compact Top Panel: Row 1 = Buttons + Status/CPU pills; Row 2 = Horizontal 3-column endpoints
        top_scroll = Gtk.ScrolledWindow()
        top_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        top_scroll.set_min_content_height(48)

        top_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        top_box.add_css_class("top-strip")

        # Row 1: Action buttons on left, horizontal status & resource pills on right
        row1 = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        self._btn_start = Gtk.Button(label="▶ Запустить")
        self._btn_start.add_css_class("btn-primary")
        self._btn_start.connect("clicked", lambda *_: self._run_async(self._action_start_restart))
        row1.append(self._btn_start)

        self._btn_stop = Gtk.Button(label="■ Стоп")
        self._btn_stop.add_css_class("btn-stop")
        self._btn_stop.connect("clicked", lambda *_: self._run_async(self._action_stop_all))
        row1.append(self._btn_stop)

        self._btn_pair = Gtk.Button(label="◫ Новый QR")
        self._btn_pair.add_css_class("btn-subtle")
        self._btn_pair.connect("clicked", lambda *_: self._run_async(self._action_pair))
        row1.append(self._btn_pair)

        self._btn_devices = Gtk.Button(label="Устройства")
        self._btn_devices.add_css_class("btn-subtle")
        self._btn_devices.connect("clicked", lambda *_: self._run_async(self._action_devices))
        row1.append(self._btn_devices)

        self._hint_lbl = Gtk.Label(label="", xalign=0)
        self._hint_lbl.add_css_class("pd-subtitle")
        self._hint_lbl.set_hexpand(True)
        self._hint_lbl.set_margin_start(6)
        row1.append(self._hint_lbl)

        self._cpu_pill = Gtk.Label(label="CPU 0.0% · RAM 0 MB")
        self._cpu_pill.add_css_class("pill")
        self._cpu_pill.add_css_class("pill-metric")
        row1.append(self._cpu_pill)

        self._status_pill = Gtk.Label(label="◐ ПРОВЕРКА")
        self._status_pill.add_css_class("pill")
        self._status_pill.add_css_class("pill-wait")
        row1.append(self._status_pill)

        top_box.append(row1)

        # Row 2: Horizontal 3-column compact endpoint chips (no tall stacking!)
        ep_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        ep_row.set_homogeneous(True)

        cf_chip, self._cf_lbl = self._make_compact_endpoint(
            "Cloudflare (4G/5G)",
            "Ожидание...",
            lambda: self._copy_text(self._cf_url, "Cloudflare URL"),
            lambda: self._open_url(self._cf_url),
        )
        ts_chip, self._ts_lbl = self._make_compact_endpoint(
            "Tailscale (Wi-Fi/4G)",
            "Определение...",
            lambda: self._copy_text(self._ts_url, "Tailscale URL"),
            lambda: self._open_url(self._ts_url),
        )
        lan_chip, self._lan_lbl = self._make_compact_endpoint(
            "Wi-Fi (LAN)",
            "Определение...",
            lambda: self._copy_text(self._lan_url, "LAN URL"),
            lambda: self._open_url(self._lan_url),
        )
        ep_row.append(cf_chip)
        ep_row.append(ts_chip)
        ep_row.append(lan_chip)
        top_box.append(ep_row)

        top_scroll.set_child(top_box)
        main_paned.set_start_child(top_scroll)

        # 3. Resizable Horizontal Bottom Split: Built-in Terminal (Left) <-> QR Pairing (Right)
        bottom_paned = Gtk.Paned(orientation=Gtk.Orientation.HORIZONTAL)
        bottom_paned.set_wide_handle(True)
        bottom_paned.set_vexpand(True)
        bottom_paned.set_resize_start_child(True)
        bottom_paned.set_shrink_start_child(True)
        bottom_paned.set_resize_end_child(False)
        bottom_paned.set_shrink_end_child(True)
        bottom_paned.set_position(790)

        # Built-in Embedded Terminal
        term_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        term_box.add_css_class("term-box")
        term_box.set_vexpand(True)
        term_box.set_size_request(360, 220)

        term_hdr = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        term_hdr.add_css_class("term-header")

        term_title = Gtk.Label(label=">_  ВСТРОЕННЫЙ ТЕРМИНАЛ  //  ЛОГИ АГЕНТА И КОМАНДЫ", xalign=0)
        term_title.add_css_class("pd-section-title")
        term_title.set_hexpand(True)
        term_hdr.append(term_title)

        self._btn_autoscroll = Gtk.ToggleButton(label="Автоскролл")
        self._btn_autoscroll.set_active(True)
        self._btn_autoscroll.add_css_class("btn-mini")
        self._btn_autoscroll.connect("toggled", self._on_toggle_autoscroll)
        term_hdr.append(self._btn_autoscroll)

        btn_clear = Gtk.Button(label="Очистить")
        btn_clear.add_css_class("btn-mini")
        btn_clear.connect("clicked", self._on_clear_terminal)
        term_hdr.append(btn_clear)

        term_box.append(term_hdr)

        scroll = Gtk.ScrolledWindow()
        scroll.set_vexpand(True)
        scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        self._term_scroll = scroll

        self._term_view = Gtk.TextView()
        self._term_view.add_css_class("term-view")
        self._term_view.set_editable(False)
        self._term_view.set_cursor_visible(False)
        self._term_view.set_monospace(True)
        self._term_view.set_wrap_mode(Gtk.WrapMode.WORD_CHAR)
        self._term_view.set_left_margin(10)
        self._term_view.set_right_margin(10)
        self._term_view.set_top_margin(8)
        self._term_view.set_bottom_margin(8)
        self._term_buf = self._term_view.get_buffer()
        scroll.set_child(self._term_view)
        term_box.append(scroll)

        input_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        input_row.add_css_class("term-input-row")

        prompt_lbl = Gtk.Label()
        prompt_lbl.add_css_class("pd-mono")
        prompt_lbl.set_markup('<span foreground="#f87171" weight="bold">pocketdesk $</span>')
        input_row.append(prompt_lbl)

        self._cmd_entry = Gtk.Entry()
        self._cmd_entry.add_css_class("term-entry")
        self._cmd_entry.set_hexpand(True)
        self._cmd_entry.set_placeholder_text("Команда (pair, devices, status, stop, restart или bash)...")
        self._cmd_entry.connect("activate", self._on_cmd_activate)

        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect("key-pressed", self._on_entry_key_pressed)
        self._cmd_entry.add_controller(key_ctrl)
        input_row.append(self._cmd_entry)

        term_box.append(input_row)
        bottom_paned.set_start_child(term_box)

        # Right Resizable QR Pairing Panel
        qr_scroll = Gtk.ScrolledWindow()
        qr_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        qr_scroll.set_min_content_width(170)

        qr_card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        qr_card.add_css_class("pd-card")
        qr_card.set_vexpand(True)

        qr_title = Gtk.Label(label="QR-ПОДКЛЮЧЕНИЕ", xalign=0.5)
        qr_title.add_css_class("pd-section-title")
        qr_card.append(qr_title)

        qr_frame = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        qr_frame.add_css_class("pd-qr-frame")
        qr_frame.set_halign(Gtk.Align.CENTER)
        self._qr_pic = Gtk.Picture()
        self._qr_pic.set_size_request(140, 140)
        self._qr_pic.set_can_shrink(True)
        self._qr_pic.set_content_fit(Gtk.ContentFit.CONTAIN)
        qr_frame.append(self._qr_pic)
        qr_card.append(qr_frame)

        self._pin_lbl = Gtk.Label(label="PIN: ------", xalign=0.5)
        self._pin_lbl.add_css_class("pd-pin")
        qr_card.append(self._pin_lbl)

        self._ttl_lbl = Gtk.Label(label="Нажмите «Новый QR»", xalign=0.5)
        self._ttl_lbl.add_css_class("pd-subtitle")
        qr_card.append(self._ttl_lbl)

        self._btn_copy_link = Gtk.Button(label="Копировать Auto-Link")
        self._btn_copy_link.add_css_class("btn-subtle")
        self._btn_copy_link.connect("clicked", lambda *_: self._copy_text(self._auto_link, "Auto-Link"))
        qr_card.append(self._btn_copy_link)

        qr_scroll.set_child(qr_card)
        bottom_paned.set_end_child(qr_scroll)

        main_paned.set_end_child(bottom_paned)
        root.append(main_paned)

    def _make_compact_endpoint(self, title: str, initial: str, on_copy, on_open):
        box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        box.add_css_class("pd-chip-card")

        col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        col.set_hexpand(True)

        t = Gtk.Label(label=title, xalign=0)
        t.add_css_class("pd-subtitle")
        v = Gtk.Label(label=initial, xalign=0)
        v.add_css_class("pd-url")
        v.set_selectable(True)
        v.set_ellipsize(Pango.EllipsizeMode.MIDDLE)
        col.append(t)
        col.append(v)
        box.append(col)

        b_copy = Gtk.Button(label="📋")
        b_copy.add_css_class("btn-mini")
        b_copy.set_tooltip_text(f"Копировать {title}")
        b_copy.connect("clicked", lambda *_: on_copy())
        box.append(b_copy)

        b_open = Gtk.Button(label="↗")
        b_open.add_css_class("btn-mini")
        b_open.set_tooltip_text(f"Открыть {title}")
        b_open.connect("clicked", lambda *_: on_open())
        box.append(b_open)
        return box, v

    def _setup_terminal_tags(self) -> None:
        tt = self._term_buf.get_tag_table()
        colors = {
            "info": "#34d399",
            "warn": "#fbbf24",
            "err": "#f87171",
            "cyan": "#38bdf8",
            "crimson": "#fb7185",
            "muted": "#6b7280",
            "cmd": "#fda4af",
        }
        for name, hx in colors.items():
            tag = Gtk.TextTag.new(name)
            tag.set_property("foreground", hx)
            tt.add(tag)
        bold = Gtk.TextTag.new("bold")
        bold.set_property("weight", Pango.Weight.BOLD)
        tt.add(bold)

    def _term_append(self, text: str, tag_name: Optional[str] = None) -> None:
        clean = ANSI_RE.sub("", text)

        def _do():
            end_iter = self._term_buf.get_end_iter()
            if tag_name is None:
                for line in clean.splitlines(keepends=True):
                    t = None
                    if " ERROR " in line or "[!]" in line or "GstError" in line:
                        t = "err"
                    elif " WARN " in line:
                        t = "warn"
                    elif " INFO " in line or "[OK]" in line:
                        t = "info"
                    elif "trycloudflare.com" in line or "Auto-Link" in line:
                        t = "cyan"
                    elif line.startswith("==="):
                        t = "crimson"
                    it = self._term_buf.get_end_iter()
                    if t:
                        self._term_buf.insert_with_tags_by_name(it, line, t)
                    else:
                        self._term_buf.insert(it, line)
            else:
                self._term_buf.insert_with_tags_by_name(end_iter, clean, tag_name)

            line_cnt = self._term_buf.get_line_count()
            if line_cnt > 2500:
                s = self._term_buf.get_start_iter()
                cut = self._term_buf.get_iter_at_line(line_cnt - 2000)[1]
                self._term_buf.delete(s, cut)

            if self._auto_scroll:
                adj = self._term_scroll.get_vadjustment()
                GLib.idle_add(lambda: adj.set_value(adj.get_upper() - adj.get_page_size()) or False)
            return False

        GLib.idle_add(_do)

    def _on_toggle_autoscroll(self, btn: Gtk.ToggleButton) -> None:
        self._auto_scroll = btn.get_active()

    def _on_clear_terminal(self, *_) -> None:
        self._term_buf.set_text("")

    def _copy_text(self, value: str, label: str) -> None:
        if not value:
            self._term_append(f"[!] {label} пока не готов.\n", "warn")
            return
        display = Gdk.Display.get_default()
        if display is not None:
            display.get_clipboard().set(value)
            self._term_append(f"[OK] Скопировано ({label}): {value}\n", "info")

    def _open_url(self, value: str) -> None:
        if not value:
            self._term_append("[!] Ссылка пока не готова.\n", "warn")
            return
        subprocess.Popen(["xdg-open", value], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def _run_async(self, fn) -> None:
        threading.Thread(target=fn, daemon=True).start()

    def _import_wayland_env(self) -> None:
        subprocess.run(
            [
                "systemctl",
                "--user",
                "import-environment",
                "WAYLAND_DISPLAY",
                "DISPLAY",
                "XDG_SESSION_TYPE",
                "XDG_CURRENT_DESKTOP",
                "DBUS_SESSION_BUS_ADDRESS",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        subprocess.run(
            [
                "dbus-update-activation-environment",
                "--systemd",
                "WAYLAND_DISPLAY",
                "DISPLAY",
                "XDG_SESSION_TYPE",
                "XDG_CURRENT_DESKTOP",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def _bootstrap_session(self) -> None:
        self._term_append("=== PocketDesk Control Center // Инициализация ===\n", "crimson")
        self._refresh_network_urls()
        self._start_journal_tail()

        active = subprocess.run(
            ["systemctl", "--user", "is-active", "--quiet", SERVICE_NAME]
        ).returncode == 0
        port_up = self._is_port_listening()

        if active and port_up:
            logs = self._recent_logs(40)
            if "session_type=tty-headless" in logs and os.environ.get("WAYLAND_DISPLAY"):
                self._term_append("[!] Обнаружен tty-headless режим — перезапуск в Wayland-сессии...\n", "warn")
                self._action_start_restart()
            else:
                self._term_append("[OK] Агент уже активен на порту 8443.\n", "info")
                self._extract_urls_from_logs(logs)
                self._action_pair()
        else:
            self._action_start_restart()

    def _start_journal_tail(self) -> None:
        if self._log_proc is not None and self._log_proc.poll() is None:
            return
        self._log_proc = subprocess.Popen(
            ["journalctl", "--user", "-u", SERVICE_NAME, "-n", "12", "-f", "--no-pager"],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
        )

        def _reader():
            assert self._log_proc and self._log_proc.stdout
            for line in self._log_proc.stdout:
                if self._stop_requested.is_set():
                    break
                self._term_append(line)
                m = CF_URL_RE.search(line)
                if m:
                    url = m.group(0)
                    self._cf_url = url
                    GLib.idle_add(lambda u=url: self._cf_lbl.set_text(u) or False)
                lm = LAN_IP_RE.search(line)
                if lm:
                    lurl = lm.group(1)
                    self._lan_url = lurl
                    GLib.idle_add(lambda u=lurl: self._lan_lbl.set_text(u) or False)
                if "ScreenCast consent" in line:
                    GLib.idle_add(lambda: self._hint_lbl.set_text("Подтвердите ScreenCast") or False)
                if "PocketDesk Host Agent listening" in line:
                    GLib.idle_add(lambda: self._hint_lbl.set_text("") or False)

        threading.Thread(target=_reader, daemon=True).start()

    def _action_start_restart(self) -> None:
        self._term_append("\n[*] Запуск/перезапуск PocketDesk (Wayland + Tailscale + Cloudflare)...\n", "cyan")
        GLib.idle_add(lambda: self._hint_lbl.set_text("Запуск...") or False)
        self._import_wayland_env()
        subprocess.run(["systemctl", "--user", "daemon-reload"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        res = subprocess.run(
            ["systemctl", "--user", "restart", SERVICE_NAME],
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            self._term_append(f"[!] Ошибка запуска сервиса: {res.stderr}\n", "err")
            return

        self._start_journal_tail()
        self._refresh_network_urls()
        self._term_append("[*] Если появилось окно «Предоставить доступ к экрану» (ScreenCast) — нажмите «Поделиться».\n", "warn")

        for _ in range(60):
            if self._stop_requested.is_set():
                return
            if self._is_port_listening():
                break
            time.sleep(1)

        if self._is_port_listening():
            self._extract_urls_from_logs(self._recent_logs(35))
            self._action_pair()
        else:
            self._term_append("[!] Время ожидания порта 8443 истекло (возможно, отменён диалог ScreenCast).\n", "err")

    def _action_stop_all(self) -> None:
        self._term_append("\n[*] Остановка всех процессов PocketDesk...\n", "warn")
        res = subprocess.run([str(STOP_SCRIPT)], capture_output=True, text=True)
        if res.stdout:
            self._term_append(res.stdout)
        if res.stderr:
            self._term_append(res.stderr, "err")
        self._cf_url = ""
        self._auto_link = ""
        self._pair_expires_at = 0.0
        GLib.idle_add(self._reset_stopped_ui)

    def _reset_stopped_ui(self) -> bool:
        self._cf_lbl.set_text("Остановлен")
        self._pin_lbl.set_text("PIN: ------")
        self._ttl_lbl.set_text("Сервис остановлен")
        self._hint_lbl.set_text("")
        return False

    def _action_pair(self) -> None:
        if not self._is_port_listening():
            self._term_append("[!] Агент не запущен — сначала нажмите «Запустить».\n", "warn")
            return
        res = subprocess.run([str(AGENT_BIN), "pair"], capture_output=True, text=True)
        out = res.stdout or ""
        if res.stderr:
            out += res.stderr
        if res.returncode != 0:
            self._term_append(f"[!] Ошибка генерации QR: {out}\n", "err")
            return

        tex = qr_ascii_to_texture(out, 184)
        idx = out.find("=== POCKETDESK ONE-TIME PAIRING ===")
        summary = out[idx:] if idx != -1 else out
        self._term_append("\n" + summary.strip() + "\n", "cyan")

        link_m = PAIR_LINK_RE.search(out)
        pin_m = PAIR_PIN_RE.search(out)
        link = link_m.group(1) if link_m else ""
        pin = pin_m.group(1) if pin_m else "------"

        if link:
            self._auto_link = link
            cf_m = CF_URL_RE.search(link)
            if cf_m:
                self._cf_url = cf_m.group(0)
        self._pair_expires_at = time.time() + 120

        def _update_qr():
            if tex is not None:
                self._qr_pic.set_paintable(tex)
            self._pin_lbl.set_text(f"PIN: {pin}")
            if self._cf_url:
                self._cf_lbl.set_text(self._cf_url)
            return False

        GLib.idle_add(_update_qr)

    def _action_devices(self) -> None:
        res = subprocess.run([str(AGENT_BIN), "devices"], capture_output=True, text=True)
        self._term_append("\n=== Доверенные устройства ===\n", "crimson")
        self._term_append((res.stdout or res.stderr or "Нет данных").strip() + "\n")

    def _refresh_network_urls(self) -> None:
        ts_res = subprocess.run(["tailscale", "ip", "-4"], capture_output=True, text=True)
        ts_ip = ts_res.stdout.strip() if ts_res.returncode == 0 else ""
        if ts_ip:
            self._ts_url = f"https://{ts_ip}:8443"
            GLib.idle_add(lambda u=self._ts_url: self._ts_lbl.set_text(u) or False)
        else:
            GLib.idle_add(lambda: self._ts_lbl.set_text("Не активен") or False)

        ip_res = subprocess.run(["ip", "-4", "route", "get", "1.1.1.1"], capture_output=True, text=True)
        m = re.search(r"\bsrc\s+(\d+\.\d+\.\d+\.\d+)", ip_res.stdout or "")
        if m:
            self._lan_url = f"https://{m.group(1)}:8443"
            GLib.idle_add(lambda u=self._lan_url: self._lan_lbl.set_text(u) or False)

    def _recent_logs(self, lines: int = 35) -> str:
        res = subprocess.run(
            ["journalctl", "--user", "-u", SERVICE_NAME, "-n", str(lines), "--no-pager"],
            capture_output=True,
            text=True,
        )
        return res.stdout or ""

    def _extract_urls_from_logs(self, logs: str) -> None:
        m = CF_URL_RE.findall(logs)
        if m:
            self._cf_url = m[-1]
            GLib.idle_add(lambda u=self._cf_url: self._cf_lbl.set_text(u) or False)
        lm = LAN_IP_RE.findall(logs)
        if lm:
            self._lan_url = lm[-1]
            GLib.idle_add(lambda u=self._lan_url: self._lan_lbl.set_text(u) or False)

    def _is_port_listening(self) -> bool:
        res = subprocess.run(["ss", "-tln"], capture_output=True, text=True)
        return ":8443 " in (res.stdout or "")

    def _poll_status_tick(self) -> bool:
        if self._stop_requested.is_set():
            return False

        if self._pair_expires_at > 0:
            rem = int(self._pair_expires_at - time.time())
            if rem > 0:
                self._ttl_lbl.set_text(f"QR: {rem} с")
            else:
                self._ttl_lbl.set_text("QR истёк")

        def _check():
            active = subprocess.run(
                ["systemctl", "--user", "is-active", "--quiet", SERVICE_NAME]
            ).returncode == 0
            port_up = self._is_port_listening()

            ps_res = subprocess.run(
                ["ps", "-eo", "pcpu,rss,args"],
                capture_output=True,
                text=True,
            )
            cpu_sum = 0.0
            rss_kb = 0
            for ln in (ps_res.stdout or "").splitlines():
                if any(
                    k in ln
                    for k in (
                        "pocketdesk/target/release/pd-agent",
                        "/usr/local/bin/pocketdesk-agent",
                        "cloudflared tunnel --url https://127.0.0.1:8443",
                        "h264parse config-interval=-1",
                    )
                ):
                    parts = ln.split(None, 2)
                    if len(parts) >= 2:
                        try:
                            cpu_sum += float(parts[0].replace(",", "."))
                            rss_kb += int(parts[1])
                        except ValueError:
                            pass

            def _apply():
                self._cpu_pill.set_text(f"CPU {cpu_sum:.1f}% · RAM {rss_kb // 1024} MB")
                for cls in ("pill-live", "pill-wait", "pill-stop"):
                    self._status_pill.remove_css_class(cls)
                if active and port_up:
                    self._status_pill.set_text("● АКТИВЕН")
                    self._status_pill.add_css_class("pill-live")
                elif active:
                    self._status_pill.set_text("◐ ОЖИДАНИЕ SCREENCAST")
                    self._status_pill.add_css_class("pill-wait")
                else:
                    self._status_pill.set_text("○ ОСТАНОВЛЕН")
                    self._status_pill.add_css_class("pill-stop")
                return False

            GLib.idle_add(_apply)

        threading.Thread(target=_check, daemon=True).start()
        return True

    def _on_entry_key_pressed(self, _ctrl, keyval, _keycode, _state) -> bool:
        if keyval == Gdk.KEY_Up and self._cmd_history:
            self._history_idx = max(0, len(self._cmd_history) - 1) if self._history_idx == -1 else max(0, self._history_idx - 1)
            self._cmd_entry.set_text(self._cmd_history[self._history_idx])
            self._cmd_entry.set_position(-1)
            return True
        if keyval == Gdk.KEY_Down and self._cmd_history:
            if self._history_idx == -1:
                return False
            self._history_idx += 1
            if self._history_idx >= len(self._cmd_history):
                self._history_idx = -1
                self._cmd_entry.set_text("")
            else:
                self._cmd_entry.set_text(self._cmd_history[self._history_idx])
                self._cmd_entry.set_position(-1)
            return True
        return False

    def _on_cmd_activate(self, entry: Gtk.Entry) -> None:
        cmd = entry.get_text().strip()
        entry.set_text("")
        if not cmd:
            return
        self._cmd_history.append(cmd)
        self._history_idx = -1
        self._term_append(f"\npocketdesk $ {cmd}\n", "cmd")

        low = cmd.lower()
        if low in ("clear", "cls"):
            self._term_buf.set_text("")
            return
        if low == "help":
            self._term_append(
                "Встроенные команды: pair, devices, status, restart, stop, clear, либо любая bash-команда.\n",
                "cyan",
            )
            return
        if low == "pair":
            self._run_async(self._action_pair)
            return
        if low == "devices":
            self._run_async(self._action_devices)
            return
        if low in ("stop", "стоп"):
            self._run_async(self._action_stop_all)
            return
        if low in ("start", "restart"):
            self._run_async(self._action_start_restart)
            return
        if low == "status":
            self._run_async(lambda: self._run_pty_shell("systemctl --user status pocketdesk-agent --no-pager -l"))
            return

        self._run_async(lambda: self._run_pty_shell(cmd))

    def _run_pty_shell(self, cmd: str) -> None:
        master_fd, slave_fd = pty.openpty()
        try:
            proc = subprocess.Popen(
                ["bash", "-lc", cmd],
                cwd=str(PROJECT_DIR),
                stdin=slave_fd,
                stdout=slave_fd,
                stderr=slave_fd,
                close_fds=True,
            )
        finally:
            os.close(slave_fd)

        try:
            while True:
                rlist, _, _ = select.select([master_fd], [], [], 0.1)
                if rlist:
                    try:
                        chunk = os.read(master_fd, 4096)
                    except OSError:
                        break
                    if not chunk:
                        break
                    self._term_append(chunk.decode("utf-8", errors="replace"))
                elif proc.poll() is not None:
                    break
        finally:
            try:
                os.close(master_fd)
            except OSError:
                pass
            rc = proc.wait()
            if rc != 0:
                self._term_append(f"[exit {rc}]\n", "warn")

    def _populate_demo_state(self) -> None:
        self._cf_url = "https://sample-tunnel.trycloudflare.com"
        self._ts_url = "https://100.64.0.10:8443"
        self._lan_url = "https://192.168.1.50:8443"
        self._auto_link = "https://sample-tunnel.trycloudflare.com/#pair=demo&pin=482910"
        self._cf_lbl.set_text(self._cf_url)
        self._ts_lbl.set_text(self._ts_url)
        self._lan_lbl.set_text(self._lan_url)
        self._pin_lbl.set_text("PIN: 482910")
        self._ttl_lbl.set_text("QR: 118 с")
        self._cpu_pill.set_text("CPU 4.2% · RAM 58 MB")
        for cls in ("pill-wait", "pill-stop"):
            self._status_pill.remove_css_class(cls)
        self._status_pill.set_text("● АКТИВЕН")
        self._status_pill.add_css_class("pill-live")

        # Render synthetic QR pattern for demo screenshot (no real host keys)
        n = 29
        img = Image.new("RGBA", (n, n), (255, 255, 255, 255))
        px = img.load()
        blk = (12, 13, 18, 255)
        wht = (255, 255, 255, 255)

        def finder(ox: int, oy: int):
            for y in range(7):
                for x in range(7):
                    border = x in (0, 6) or y in (0, 6)
                    core = 2 <= x <= 4 and 2 <= y <= 4
                    px[ox + x, oy + y] = blk if (border or core) else wht

        finder(2, 2)
        finder(n - 9, 2)
        finder(2, n - 9)
        for y in range(2, n - 2):
            for x in range(2, n - 2):
                if (x < 10 and y < 10) or (x >= n - 10 and y < 10) or (x < 10 and y >= n - 10):
                    continue
                if ((x * 7 + y * 13 + x * y) % 5) in (0, 2):
                    px[x, y] = blk
        scaled = img.resize((184, 184), Image.Resampling.NEAREST)
        tex = Gdk.MemoryTexture.new(
            184, 184, Gdk.MemoryFormat.R8G8B8A8, GLib.Bytes.new(scaled.tobytes()), 184 * 4
        )
        self._qr_pic.set_paintable(tex)

        demo_logs = (
            "=== PocketDesk Control Center // Инициализация ===\n"
            "2026-12-09T07:30:01Z  INFO pd_hal::linux: initializing Linux HAL session_type=wayland\n"
            "2026-12-09T07:30:01Z  INFO pd_hal::linux: input HAL active: /dev/uinput kernel virtual HID\n"
            "2026-12-09T07:30:03Z  INFO pd_hal::linux::capture: starting GStreamer H.264 pipeline encoder=x264enc width=1920 height=1080\n"
            "2026-12-09T07:30:06Z  INFO pd_agent: Cloudflare Quick Tunnel active url=https://sample-tunnel.trycloudflare.com\n"
            "2026-12-09T07:30:06Z  INFO pd_agent: PocketDesk Host Agent listening (TLS 1.3 + WebRTC) bind_addr=0.0.0.0:8443\n"
            "2026-12-09T07:30:07Z  INFO pd_agent::rtc: WebRTC DTLS/SRTP + SCTP connection established\n"
            "\n=== POCKETDESK ONE-TIME PAIRING ===\n"
            "Auto-Link : https://sample-tunnel.trycloudflare.com/#pair=demo&pin=482910\n"
            "PIN       : 482910 (manual fallback)\n"
            "Expires   : 120s\n"
        )
        self._term_append(demo_logs)

    def _capture_self_screenshot(self) -> bool:
        assert self._screenshot_path is not None
        paintable = Gtk.WidgetPaintable.new(self)
        w = max(1, self.get_width())
        h = max(1, self.get_height())
        snapshot = Gtk.Snapshot()
        paintable.snapshot(snapshot, w, h)
        node = snapshot.to_node()
        if node is not None:
            surface = self.get_surface()
            renderer = self.get_native().get_renderer() if self.get_native() else None
            if renderer is not None:
                tex = renderer.render_texture(node, None)
                out = Path(self._screenshot_path)
                out.parent.mkdir(parents=True, exist_ok=True)
                tex.save_to_png(str(out))
        self.close()
        return False

    def _on_close_request(self, *_) -> bool:
        self._stop_requested.set()
        if self._log_proc is not None and self._log_proc.poll() is None:
            self._log_proc.terminate()
        return False


class PocketDeskApp(Adw.Application):
    def __init__(self, demo_mode: bool = False, screenshot_path: Optional[str] = None):
        super().__init__(
            application_id="dev.pocketdesk.ControlCenter",
            flags=Gio.ApplicationFlags.NON_UNIQUE if (demo_mode or screenshot_path) else Gio.ApplicationFlags.FLAGS_NONE,
        )
        self._demo_mode = demo_mode
        self._screenshot_path = screenshot_path

    def do_activate(self) -> None:
        Adw.StyleManager.get_default().set_color_scheme(Adw.ColorScheme.FORCE_DARK)
        provider = Gtk.CssProvider()
        provider.load_from_string(APP_CSS)
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(
                display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
            )
        win = self.get_active_window()
        if win is None:
            win = PocketDeskWindow(self, demo_mode=self._demo_mode, screenshot_path=self._screenshot_path)
        win.present()


def main() -> int:
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    parser = argparse.ArgumentParser(description="PocketDesk Control Center")
    parser.add_argument("--demo", action="store_true", help="Populate sanitized demo state")
    parser.add_argument("--screenshot", type=str, default=None, help="Capture window PNG and exit")
    args, remaining = parser.parse_known_args()
    app = PocketDeskApp(demo_mode=args.demo, screenshot_path=args.screenshot)
    return app.run([sys.argv[0], *remaining])


if __name__ == "__main__":
    raise SystemExit(main())
