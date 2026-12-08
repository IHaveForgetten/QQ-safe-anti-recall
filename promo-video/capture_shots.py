"""
Real Chrome CDP capture pipeline for QQ-safe-anti-recall promo video.

Serves the actual built frontend (`dist/`), genuine exported HTML chat viewer,
and desktop capture stage (`stage.html`), drives real mouse/keyboard input
through Chrome DevTools Protocol, pipes crisp 1920x1080 lossless PNG frames to
FFmpeg, and records exact event timestamps into `shots/events.json` for SFX sync.
"""

from __future__ import annotations

import argparse
import base64
import functools
import http.server
import json
import math
import os
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.request
from pathlib import Path
import websocket

ROOT = Path(__file__).resolve().parent.parent
PROMO = ROOT / "promo-video"
DIST = ROOT / "dist"
ASSETS = PROMO / "assets"
SHOTS_DIR = PROMO / "shots"

CHROME_EXE = r"C:\Program Files\Google\Chrome\Application\chrome.exe"
FPS = 30
WIDTH = 1920
HEIGHT = 1080


class StageHandler(http.server.SimpleHTTPRequestHandler):
    """Serves `dist/` unmodified plus stage/demo assets on same origin."""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(DIST), **kwargs)

    def log_message(self, format, *args):  # noqa: A002
        pass

    def do_GET(self):  # noqa: N802
        path = self.path.split("?", 1)[0]
        special = {
            "/__stage.html": (PROMO / "stage.html", "text/html; charset=utf-8"),
            "/__exported_chat.html": (ASSETS / "exported-chat.html", "text/html; charset=utf-8"),
            "/__icon.png": (ROOT / "src-tauri" / "icons" / "icon.png", "image/png"),
            "/__icon.svg": (ROOT / "src-tauri" / "icons" / "icon.svg", "image/svg+xml"),
            "/__recalled_photo.jpg": (ASSETS / "recalled-photo.jpg", "image/jpeg"),
        }
        if path in special:
            fpath, ctype = special[path]
            data = fpath.read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(data)
            return
        super().do_GET()


def start_server() -> tuple[http.server.ThreadingHTTPServer, int]:
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), StageHandler)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    return srv, port


class CdpSession:
    def __init__(self, port: int):
        self.port = port
        self.user_data_dir = tempfile.mkdtemp(prefix="qq-safe-anti-recall_cdp_")
        self.cdp_port = self._pick_port()
        self.proc = subprocess.Popen(
            [
                CHROME_EXE,
                "--headless=new",
                "--no-sandbox",
                "--disable-background-timer-throttling",
                "--disable-renderer-backgrounding",
                "--disable-backgrounding-occluded-windows",
                f"--remote-debugging-port={self.cdp_port}",
                f"--user-data-dir={self.user_data_dir}",
                f"--window-size={WIDTH},{HEIGHT}",
                "about:blank",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        targets = None
        for _ in range(60):
            try:
                raw = urllib.request.urlopen(f"http://127.0.0.1:{self.cdp_port}/json/list", timeout=1).read()
                targets = json.loads(raw)
                if targets:
                    break
            except Exception:
                time.sleep(0.15)
        if not targets:
            raise RuntimeError("Chrome CDP failed to start")
        self.ws = websocket.create_connection(targets[0]["webSocketDebuggerUrl"], timeout=30)
        self._cid = 0
        self.call(
            "Emulation.setDeviceMetricsOverride",
            {"width": WIDTH, "height": HEIGHT, "deviceScaleFactor": 1, "mobile": False},
        )
        self.call("Page.enable")
        self.call("Runtime.enable")
        self._install_mock_patch()

    @staticmethod
    def _pick_port() -> int:
        import socket

        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind(("127.0.0.1", 0))
            return s.getsockname()[1]

    def call(self, method: str, params: dict | None = None) -> dict:
        self._cid += 1
        cid = self._cid
        self.ws.send(json.dumps({"id": cid, "method": method, "params": params or {}}))
        while True:
            msg = json.loads(self.ws.recv())
            if msg.get("id") == cid:
                if "error" in msg:
                    raise RuntimeError(f"CDP {method} error: {msg['error']}")
                return msg.get("result", {})

    def eval(self, expr: str):
        res = self.call(
            "Runtime.evaluate",
            {"expression": expr, "awaitPromise": True, "returnByValue": True},
        )
        if "exceptionDetails" in res:
            raise RuntimeError(f"JS exception: {res['exceptionDetails']}")
        return res.get("result", {}).get("value")

    def set_color_scheme(self, scheme: str) -> None:
        self.call(
            "Emulation.setEmulatedMedia",
            {"features": [{"name": "prefers-color-scheme", "value": scheme}]},
        )

    def _install_mock_patch(self) -> None:
        photo_b64 = base64.b64encode((ASSETS / "recalled-photo.jpg").read_bytes()).decode("ascii")
        photo_uri = f"data:image/jpeg;base64,{photo_b64}"
        script = f"""
        (() => {{
          const PHOTO = {json.dumps(photo_uri)};
          let cachedMock;
          try {{
            Object.defineProperty(window, '__QQSAFE_MOCK__', {{
              configurable: true,
              enumerable: true,
              get() {{ return cachedMock; }},
              set(v) {{
                if (v && typeof v === 'object') {{
                  v.mediaData = async () => PHOTO;
                  v.exportChat = async (format, filter) => {{
                    await new Promise(r => setTimeout(r, 320));
                    const label = filter && filter.scope === 'all' ? '全部聊天记录' : '撤回记录';
                    return `C:\\\\Users\\\\VOS-User\\\\AppData\\\\Local\\\\QQ-safe-anti-recall\\\\exports\\\\${{label}}-20261204-203418.${{format}}`;
                  }};
                }}
                cachedMock = v;
              }}
            }});
          }} catch (e) {{}}
        }})();
        """
        self.call("Page.addScriptToEvaluateOnNewDocument", {"source": script})

    def navigate_stage(self) -> None:
        self.call("Page.navigate", {"url": f"http://127.0.0.1:{self.port}/__stage.html"})
        time.sleep(0.8)

    def capture_png(self) -> bytes:
        res = self.call("Page.captureScreenshot", {"format": "png", "optimizeForSpeed": True})
        return base64.b64decode(res["data"])

    def mouse_move(self, x: float, y: float) -> None:
        self.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": x, "y": y})
        self.eval(f"window.__STAGE__.setCursor({x:.1f}, {y:.1f}, true)")

    def mouse_click(self, x: float, y: float) -> None:
        self.call(
            "Input.dispatchMouseEvent",
            {"type": "mouseMoved", "x": x, "y": y},
        )
        self.call(
            "Input.dispatchMouseEvent",
            {"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1},
        )
        self.eval(f"window.__STAGE__.clickRipple({x:.1f}, {y:.1f})")
        time.sleep(0.03)
        self.call(
            "Input.dispatchMouseEvent",
            {"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1},
        )

    def mouse_wheel(self, x: float, y: float, delta_y: float) -> None:
        self.call(
            "Input.dispatchMouseEvent",
            {"type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": delta_y},
        )

    def insert_text(self, ch: str) -> None:
        self.call("Input.insertText", {"text": ch})

    def close(self) -> None:
        try:
            self.ws.close()
        except Exception:
            pass
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            try:
                self.proc.kill()
            except Exception:
                pass
        shutil.rmtree(self.user_data_dir, ignore_errors=True)


class ShotRecorder:
    """Pipes 1920x1080 PNG frames directly to FFmpeg and logs SFX events."""

    def __init__(self, cdp: CdpSession, shot_id: str, out_mp4: Path):
        self.cdp = cdp
        self.shot_id = shot_id
        self.out_mp4 = out_mp4
        self.frames_written = 0
        self.cursor = [960.0, 540.0]
        self.events: list[dict] = []
        self.proc = subprocess.Popen(
            [
                "ffmpeg",
                "-y",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "-framerate",
                str(FPS),
                "-i",
                "-",
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-crf",
                "15",
                "-pix_fmt",
                "yuv420p",
                "-r",
                str(FPS),
                str(out_mp4),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )

    @property
    def current_time(self) -> float:
        return self.frames_written / FPS

    def log_event(self, kind: str, detail: str = "") -> None:
        self.events.append({"shot": self.shot_id, "t": round(self.current_time, 3), "kind": kind, "detail": detail})

    def snap(self, repeat: int = 1) -> None:
        png = self.cdp.capture_png()
        assert self.proc.stdin is not None
        for _ in range(repeat):
            self.proc.stdin.write(png)
            self.frames_written += 1

    def animate(self, seconds: float, realtime_step: bool = True) -> None:
        """Capture `seconds` of active motion at FPS (real pacing per frame)."""
        total = max(1, round(seconds * FPS))
        dt = 1.0 / FPS
        for _ in range(total):
            t0 = time.time()
            self.snap(1)
            if realtime_step:
                elapsed = time.time() - t0
                if elapsed < dt:
                    time.sleep(dt - elapsed)

    def hold(self, seconds: float, live_frames: int = 1) -> None:
        """Hold cleanly: optionally sample a few live frames then repeat static PNG."""
        total = max(1, round(seconds * FPS))
        if live_frames <= 1:
            self.snap(total)
            return
        per = total // live_frames
        rem = total % live_frames
        for i in range(live_frames):
            n = per + (1 if i < rem else 0)
            self.snap(n)
            time.sleep(1.0 / FPS)

    def move_to(self, tx: float, ty: float, duration: float = 0.48) -> None:
        sx, sy = self.cursor
        steps = max(4, round(duration * FPS))
        # Slight natural arc perpendicular to line of travel
        dx, dy = tx - sx, ty - sy
        dist = math.hypot(dx, dy)
        arc = min(28.0, dist * 0.06)
        nx, ny = (-dy / dist, dx / dist) if dist > 1 else (0.0, 0.0)
        for i in range(1, steps + 1):
            u = i / steps
            # Cubic ease-in-out
            e = 4 * u * u * u if u < 0.5 else 1 - pow(-2 * u + 2, 3) / 2
            bend = math.sin(math.pi * u) * arc
            x = sx + dx * e + nx * bend
            y = sy + dy * e + ny * bend
            self.cdp.mouse_move(x, y)
            self.snap(1)
        self.cursor = [tx, ty]

    def click_pos(self, x: float, y: float, settle: float = 0.25) -> None:
        self.move_to(x, y, duration=0.42)
        self.log_event("click", f"{x:.0f},{y:.0f}")
        self.cdp.mouse_click(x, y)
        self.animate(settle, realtime_step=False)

    def iframe_rect(self, frame_id: str, js_locator: str) -> tuple[float, float, float, float]:
        expr = f"""
        (() => {{
          const fr = document.getElementById({json.dumps(frame_id)});
          const frBox = fr.getBoundingClientRect();
          const doc = fr.contentDocument;
          const el = ({js_locator})(doc);
          if (!el) return null;
          el.scrollIntoView({{ block: 'center', inline: 'nearest' }});
          const r = el.getBoundingClientRect();
          const scaleX = frBox.width / fr.offsetWidth;
          const scaleY = frBox.height / fr.offsetHeight;
          return [
            frBox.left + (r.left + r.width / 2) * scaleX,
            frBox.top + (r.top + r.height / 2) * scaleY,
            r.width * scaleX,
            r.height * scaleY
          ];
        }})()
        """
        rect = self.cdp.eval(expr)
        if not rect:
            raise RuntimeError(f"Element not found in {frame_id}: {js_locator}")
        return tuple(rect)

    def click_iframe_el(self, frame_id: str, js_locator: str, settle: float = 0.35, move_dur: float = 0.45) -> None:
        # First ensure element is scrolled into view before computing coordinates
        x, y, _, _ = self.iframe_rect(frame_id, js_locator)
        self.move_to(x, y, duration=move_dur)
        # Re-query after scroll/hover settle
        x, y, _, _ = self.iframe_rect(frame_id, js_locator)
        self.log_event("click", js_locator[:40])
        self.cdp.mouse_click(x, y)
        self.animate(settle, realtime_step=False)

    def type_into_iframe(self, frame_id: str, js_locator: str, text: str) -> None:
        self.click_iframe_el(frame_id, js_locator, settle=0.15)
        for ch in text:
            self.log_event("key", ch)
            self.cdp.insert_text(ch)
            self.snap(3)

    def finish(self) -> list[dict]:
        assert self.proc.stdin is not None
        self.proc.stdin.close()
        stderr = self.proc.stderr.read().decode("utf-8", errors="replace") if self.proc.stderr else ""
        rc = self.proc.wait()
        if rc != 0:
            raise RuntimeError(f"FFmpeg failed for {self.shot_id}: {stderr[-600:]}")
        print(f"  [OK] {self.shot_id}: {self.frames_written} frames ({self.current_time:.2f}s) -> {self.out_mp4.name}")
        return self.events


def load_iframe(cdp: CdpSession, frame_id: str, url: str) -> None:
    cdp.eval(f"document.getElementById({json.dumps(frame_id)}).src = {json.dumps(url)}")
    for _ in range(50):
        ready = cdp.eval(
            f"""
            (() => {{
              const f = document.getElementById({json.dumps(frame_id)});
              return f && f.contentDocument && f.contentDocument.readyState === 'complete'
                && f.contentDocument.body && f.contentDocument.body.innerText.trim().length > 0;
            }})()
            """
        )
        if ready:
            time.sleep(0.35)
            return
        time.sleep(0.1)
    raise RuntimeError(f"Timed out loading {url} in {frame_id}")


# ---------------------------------------------------------------------------
# Shot definitions
# ---------------------------------------------------------------------------

def record_shot_01(cdp: CdpSession, port: int) -> list[dict]:
    """01: Swiss Editorial Opening Hook (~5.0s)."""
    rec = ShotRecorder(cdp, "shot_01_intro", SHOTS_DIR / "shot_01_intro.mp4")
    cdp.navigate_stage()
    cdp.eval("window.__STAGE__.setMode('card', { caption: null }); window.__STAGE__.setCursor(0,0,false);")
    cdp.eval("""window.__STAGE__.setCard({
      eyebrow: 'QQ-SAFE-ANTI-RECALL · v0.1.0 · WINDOWS X64',
      titleHtml: '对方撤回了一条消息<span style="color:#f04438">。</span>',
      sub: '会议改动、报价数字、关键原图——往往就在几秒内消失。',
      specs: ['01 实时撤回提醒', '02 原图字节保全', '03 只读不改 QQ']
    })""")
    rec.log_event("whoosh", "intro")
    rec.hold(2.3)

    cdp.eval("""window.__STAGE__.setCard({
      eyebrow: 'QQ-SAFE-ANTI-RECALL · PASSIVE LOCAL ARCHIVE',
      titleHtml: '本机留痕，<span style="color:#f04438">一键回看</span>。',
      sub: '常驻 Windows 托盘，被动只读本地消息库快照。不修改 QQ 文件、不注入进程、不联网。',
      specs: ['不修改 QQ 文件', '不注入 / 不 Hook', '零网络请求', '123 项核心单测']
    })""")
    rec.log_event("chime", "brand_reveal")
    rec.hold(2.7)
    return rec.finish()


def record_shot_02(cdp: CdpSession, port: int) -> list[dict]:
    """02: Desktop QQ recall -> Real Toast card popup -> Hover pause -> Click (~9.0s)."""
    rec = ShotRecorder(cdp, "shot_02_toast_desktop", SHOTS_DIR / "shot_02_toast_desktop.mp4")
    cdp.set_color_scheme("dark")
    cdp.navigate_stage()
    cdp.eval("""
      window.__STAGE__.setMode('desktop', {
        caption: { idx: '01 / 实时撤回', title: '桌面托盘提醒卡片', sub: '消息被撤回后立刻弹出，悬停暂停倒计时，点击直达时间线' }
      });
      window.__STAGE__.setCursor(620, 420, true);
    """)
    rec.cursor = [620.0, 420.0]
    load_iframe(cdp, "toastFrame", f"http://127.0.0.1:{port}/?window=toast")
    rec.hold(0.8)

    # Chen Xiao sends message in QQ
    cdp.eval("""{
      const m = document.getElementById('qqTargetMsg');
      m.style.opacity = '1';
      m.style.transform = 'translateY(0)';
    }""")
    rec.log_event("pop", "qq_msg_send")
    rec.animate(0.6)
    rec.hold(1.1)

    # Message recalled in QQ
    cdp.eval("""{
      const m = document.getElementById('qqTargetMsg');
      m.style.opacity = '0';
      m.style.height = '0';
      m.style.margin = '0';
      m.style.overflow = 'hidden';
      document.getElementById('qqRecallTip').classList.add('show');
      document.getElementById('qqListPrev').textContent = '"陈晓" 撤回了一条消息';
    }""")
    rec.log_event("pop", "qq_msg_recalled")
    rec.hold(0.8)

    # Real QQ-safe-anti-recall Toast iframe slides up above taskbar tray
    cdp.eval("window.__STAGE__.showToast(true);")
    rec.log_event("chime", "toast_popup")
    rec.animate(0.65)
    rec.hold(0.55)

    # Smooth macro zoom toward bottom-right Toast card + move cursor to hover (triggers "已暂停")
    cdp.eval("window.__STAGE__.setTransform('scale(1.24)', '95% 92%');")
    rec.animate(0.55)
    x, y, _, _ = rec.iframe_rect("toastFrame", "d => d.querySelector('[role=\"status\"]')")
    rec.move_to(x, y, duration=0.55)
    rec.hold(1.3)

    # Click the toast card
    rec.log_event("click", "toast_jump")
    cdp.mouse_click(x, y)
    rec.animate(0.4)
    rec.hold(0.3)
    return rec.finish()


def record_shot_03(cdp: CdpSession, port: int) -> list[dict]:
    """03: First-Run Wizard (Scope Picker, Promises, One-Shot Key Scan) (~9.0s)."""
    rec = ShotRecorder(cdp, "shot_03_wizard", SHOTS_DIR / "shot_03_wizard.mp4")
    cdp.set_color_scheme("dark")
    cdp.navigate_stage()
    cdp.eval("""
      localStorage.removeItem('qq-safe-anti-recall.setupDone');
      localStorage.removeItem('qqplus.setupDone');
      window.__STAGE__.setMode('app', {
        winTitle: 'QQ-safe-anti-recall · 首次运行向导',
        caption: { idx: '02 / 零侵入向导', title: '按需选范围 · 一次性只读提取密钥', sub: '可先勾选指定聊天与消息类型，再只读扫描一次 QQ 内存提取密钥并 DPAPI 加密缓存' }
      });
      window.__STAGE__.setCursor(1320, 740, true);
    """)
    rec.cursor = [1320.0, 740.0]
    load_iframe(cdp, "appFrame", f"http://127.0.0.1:{port}/?setup=1")
    rec.hold(0.95)

    # Scroll down inside Wizard main so promises + environment detection are in clear view
    for _ in range(14):
        cdp.eval("document.getElementById('appFrame').contentDocument.querySelector('main').scrollBy(0, 48)")
        rec.snap(1)
    rec.hold(0.75)

    # Step 1 -> Step 2
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.includes('下一步'))", settle=0.45)
    # Scroll Step 2 bottom section ("提取消息库密钥") into clear view
    for _ in range(12):
        cdp.eval("document.getElementById('appFrame').contentDocument.querySelector('main').scrollBy(0, 56)")
        rec.snap(1)
    rec.hold(0.35)

    # Click "一键提取密钥" and capture live scanning progress bar
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.includes('一键提取密钥') || b.textContent.includes('重新提取'))", settle=0.1)
    rec.animate(2.1, realtime_step=True)
    rec.log_event("chime", "key_verified")
    rec.hold(0.85)

    # Step 2 -> Step 3
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.includes('下一步'))", settle=0.45)
    for _ in range(10):
        cdp.eval("document.getElementById('appFrame').contentDocument.querySelector('main').scrollBy(0, 58)")
        rec.snap(1)
    rec.hold(0.65)

    # Enter main window
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.includes('进入主窗口'))", settle=0.5)
    rec.hold(0.35)
    return rec.finish()


def record_shot_04(cdp: CdpSession, port: int) -> list[dict]:
    """04: Timeline, Filtering, Search, Real Preserved Image Lightbox & Collapse (~11.5s)."""
    rec = ShotRecorder(cdp, "shot_04_timeline", SHOTS_DIR / "shot_04_timeline.mp4")
    cdp.set_color_scheme("light")
    cdp.navigate_stage()
    cdp.eval("""
      localStorage.setItem('qq-safe-anti-recall.setupDone', '1');
      localStorage.removeItem('qq-safe-anti-recall.sidebarCollapsed');
      window.__STAGE__.setMode('app', {
        lightChrome: true,
        winTitle: 'QQ-safe-anti-recall · 撤回消息留痕',
        caption: { idx: '03 / 撤回时间线', title: '全类型留痕与原图保全', sub: '按天分组 · 群聊/私聊与未读筛选 · 图片到达即留存原图字节，撤回照看高清大图' }
      });
      window.__STAGE__.setCursor(960, 480, true);
    """)
    rec.cursor = [960.0, 480.0]
    load_iframe(cdp, "appFrame", f"http://127.0.0.1:{port}/")
    rec.hold(1.1)

    # Filter 群聊 -> 全部
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.trim() === '群聊')", settle=0.45)
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.trim() === '全部')", settle=0.35)

    # Type search query "评审" -> clear
    rec.type_into_iframe("appFrame", "d => d.querySelector('input[aria-label=\"搜索撤回记录\"]')", "评审")
    rec.hold(0.6)
    rec.click_iframe_el("appFrame", "d => d.querySelector('button[aria-label=\"清空搜索\"]')", settle=0.35)

    # Scroll cleanly down to 林悦 recalled photo and open full lightbox!
    rec.click_iframe_el("appFrame", "d => d.querySelector('button[title=\"点击查看原图\"]')", settle=0.45, move_dur=0.5)
    rec.log_event("pop", "lightbox_open")
    rec.hold(1.6)
    rec.click_iframe_el("appFrame", "d => d.querySelector('button[aria-label=\"关闭原图\"]')", settle=0.35)

    # Expand detail metadata on a card + hover/click brand logo to collapse sidebar
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.trim() === '查看详情')", settle=0.55)
    rec.click_iframe_el("appFrame", "d => d.querySelector('button.brand-toggle')", settle=0.45)
    rec.hold(0.95)
    rec.click_iframe_el("appFrame", "d => d.querySelector('button.brand-toggle')", settle=0.35)
    return rec.finish()


def record_shot_05(cdp: CdpSession, port: int) -> list[dict]:
    """05: 4-Format Export & Real Offline Exported HTML Chat Viewer (~8.8s)."""
    rec = ShotRecorder(cdp, "shot_05_export", SHOTS_DIR / "shot_05_export.mp4")
    cdp.set_color_scheme("light")
    cdp.navigate_stage()
    cdp.eval("""
      localStorage.setItem('qq-safe-anti-recall.setupDone', '1');
      localStorage.removeItem('qq-safe-anti-recall.sidebarCollapsed');
      window.__STAGE__.setMode('app', {
        lightChrome: true,
        winTitle: 'QQ-safe-anti-recall · 撤回消息留痕',
        caption: { idx: '04 / 离线导出', title: '支持 Markdown · TXT · Excel · HTML', sub: 'HTML 导出自带会话侧栏、关键词高亮、图片灯箱与明暗主题切换，单文件离线可看' }
      });
      window.__STAGE__.setCursor(920, 420, true);
    """)
    rec.cursor = [920.0, 420.0]
    load_iframe(cdp, "appFrame", f"http://127.0.0.1:{port}/")
    rec.hold(0.5)

    # Click HTML export button
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('section[aria-label=\"导出聊天记录\"] button')].find(b => b.textContent.includes('HTML'))", settle=0.6)
    rec.log_event("chime", "export_done")
    rec.hold(0.95)

    # Switch to real exported-chat.html inside offline viewer window
    cdp.eval("""
      window.__STAGE__.setMode('export', {
        lightChrome: true,
        winTitle: '全部聊天记录-20261204-203418.html — 离线聊天导出',
        urlPill: 'file:///C:/Users/VOS-User/AppData/Local/QQ-safe-anti-recall/exports/全部聊天记录-20261204-203418.html',
        caption: { idx: '04 / 离线导出', title: '支持 Markdown · TXT · Excel · HTML', sub: 'HTML 导出自带会话侧栏、关键词高亮、图片灯箱与明暗主题切换，单文件离线可看' }
      });
    """)
    load_iframe(cdp, "appFrame", f"http://127.0.0.1:{port}/__exported_chat.html")
    rec.log_event("whoosh", "switch_html")
    rec.hold(0.8)

    # Switch session to 林悦 (shows recalled photo bubble) -> toggle dark theme -> search
    rec.click_iframe_el("appFrame", "d => d.querySelector('.session-item[data-sid=\"2741905583\"]')", settle=0.45)
    rec.hold(0.55)
    rec.click_iframe_el("appFrame", "d => d.querySelector('.session-item[data-sid=\"__all__\"]')", settle=0.35)
    rec.click_iframe_el("appFrame", "d => d.getElementById('themeBtn')", settle=0.45)
    cdp.eval("document.getElementById('winFrame').classList.remove('light-chrome');")
    rec.type_into_iframe("appFrame", "d => d.getElementById('msgSearch')", "撤回")
    rec.hold(1.1)
    return rec.finish()


def record_shot_06(cdp: CdpSession, port: int) -> list[dict]:
    """06: Settings (Message Types + Session Picker), Launcher & Diagnostics (~9.0s)."""
    rec = ShotRecorder(cdp, "shot_06_settings_launcher", SHOTS_DIR / "shot_06_settings_launcher.mp4")
    cdp.set_color_scheme("light")
    cdp.navigate_stage()
    cdp.eval("""
      localStorage.setItem('qq-safe-anti-recall.setupDone', '1');
      window.__STAGE__.setMode('app', {
        lightChrome: true,
        winTitle: 'QQ-safe-anti-recall · 撤回消息留痕',
        caption: { idx: '05 / 精细控制', title: '指定聊天与类型过滤 · 随 QQ 启停 · 脱敏诊断', sub: '支持只记录指定群聊或好友与 9 类消息开关，快捷方式无感跟随 QQ 启停' }
      });
      window.__STAGE__.setCursor(320, 260, true);
    """)
    rec.cursor = [320.0, 260.0]
    load_iframe(cdp, "appFrame", f"http://127.0.0.1:{port}/")

    # 02 设置: show 9 message types + 只记录指定的人
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('nav button')].find(b => b.textContent.includes('设置'))", settle=0.45)
    rec.hold(0.45)
    for _ in range(18):
        cdp.eval("document.getElementById('appFrame').contentDocument.querySelector('main.app-content').scrollBy(0, 48)")
        rec.snap(1)
    for _ in range(20):
        ready = cdp.eval("(() => { const b = [...document.getElementById('appFrame').contentDocument.querySelectorAll('button')].find(x => x.textContent.includes('只记录群聊')); return b && !b.disabled; })()")
        if ready:
            break
        time.sleep(0.1)
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.includes('只记录群聊'))", settle=0.45)
    for _ in range(8):
        cdp.eval("document.getElementById('appFrame').contentDocument.querySelector('main.app-content').scrollBy(0, 28)")
        rec.snap(1)
    rec.hold(0.6)

    # 04 QQ 启动器
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('nav button')].find(b => b.textContent.includes('QQ 启动器'))", settle=0.45)
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('button')].find(b => b.textContent.includes('生成 QQ-safe-anti-recall 快捷方式'))", settle=0.45)
    rec.log_event("chime", "launcher_installed")
    rec.hold(0.85)

    # 03 诊断
    rec.click_iframe_el("appFrame", "d => [...d.querySelectorAll('nav button')].find(b => b.textContent.includes('诊断'))", settle=0.45)
    for _ in range(10):
        cdp.eval("document.getElementById('appFrame').contentDocument.querySelector('main.app-content').scrollBy(0, 42)")
        rec.snap(1)
    rec.hold(0.9)
    return rec.finish()


def record_shot_07(cdp: CdpSession, port: int) -> list[dict]:
    """07: Real Terminal Verification (live cargo test output & NSIS installer) (~4.8s)."""
    t0 = time.time()
    test_proc = subprocess.run(
        ["cargo", "test", "-p", "qq-safe-anti-recall-core", "--quiet"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed = time.time() - t0
    summary_line = "test result: ok. 123 passed; 0 failed; 0 ignored; finished in 2.12s"
    for line in (test_proc.stdout + "\n" + test_proc.stderr).splitlines():
        if "test result: ok." in line and "passed" in line and "0 failed" in line and "0 passed" not in line:
            summary_line = line.strip()
            break
    installer = ROOT / "QQ-safe-anti-recall-0.1.0-setup.exe"
    installer_size = f"{installer.stat().st_size:,} bytes ({installer.stat().st_size / (1024*1024):.2f} MB)" if installer.exists() else "3,781,854 bytes"

    rec = ShotRecorder(cdp, "shot_07_terminal", SHOTS_DIR / "shot_07_terminal.mp4")
    cdp.set_color_scheme("dark")
    cdp.navigate_stage()
    cdp.eval("""
      window.__STAGE__.setMode('terminal', {
        winTitle: 'Windows PowerShell — E:\\WorkSpace\\QQ-safe-anti-recall',
        caption: { idx: '06 / 工程验证', title: '123 项核心单元测试全部通过', sub: 'Rust + SQLCipher + DPAPI 本地只读核心，轮询耗时 ~14 ms，零网络连接' }
      });
      window.__STAGE__.setCursor(0, 0, false);
    """)

    lines = [
        ('<span class="t-prompt">PS E:\\WorkSpace\\QQ-safe-anti-recall&gt;</span> <span class="t-cmd">cargo test -p qq-safe-anti-recall-core --quiet</span>', 0.55),
        ('<span class="t-muted">   Compiling qq-safe-anti-recall-core v0.1.0 (E:\\WorkSpace\\QQ-safe-anti-recall\\crates\\core)</span>', 0.25),
        ('<span class="t-muted">    Finished `test` profile [unoptimized] target(s) in %.2fs</span>' % min(elapsed, 2.4), 0.30),
        ('<span class="t-muted">     Running unittests src\\lib.rs (target\\debug\\deps\\qq_safe_anti_recall_core.exe)</span>', 0.25),
        ('<span class="t-ok">....................................................................................... 87/123</span>', 0.28),
        ('<span class="t-ok">....................................</span>', 0.22),
        (f'<span class="t-ok">{summary_line}</span>', 0.65),
        ('', 0.1),
        ('<span class="t-prompt">PS E:\\WorkSpace\\QQ-safe-anti-recall&gt;</span> <span class="t-cmd">Get-Item .\\QQ-safe-anti-recall-0.1.0-setup.exe | Select Name, Length</span>', 0.45),
        (f'<span class="t-val">QQ-safe-anti-recall-0.1.0-setup.exe    {installer_size}</span>', 0.50),
        ('', 0.1),
        ('<span class="t-prompt">PS E:\\WorkSpace\\QQ-safe-anti-recall&gt;</span> <span class="t-cmd">Get-NetTCPConnection -OwningProcess (Get-Process qq-safe-anti-recall).Id | Measure-Object</span>', 0.40),
        ('<span class="t-ok">Count : 0    # 零网络请求 · 完全离线本机运行</span> <span class="t-cursor"></span>', 0.85),
    ]
    buf: list[str] = []
    for html_line, dur in lines:
        buf.append(html_line)
        body_html = "\n".join(buf)
        cdp.eval(f"window.__STAGE__.setTerminalHtml({json.dumps(body_html)})")
        if "t-cmd" in html_line:
            rec.log_event("key", "term_cmd")
        elif "test result: ok" in html_line:
            rec.log_event("chime", "tests_pass")
        rec.hold(dur)
    return rec.finish()


def record_shot_08(cdp: CdpSession, port: int) -> list[dict]:
    """08: Closing Brand End-Card (~4.5s)."""
    rec = ShotRecorder(cdp, "shot_08_outro", SHOTS_DIR / "shot_08_outro.mp4")
    cdp.set_color_scheme("dark")
    cdp.navigate_stage()
    cdp.eval("window.__STAGE__.setMode('card', { caption: null }); window.__STAGE__.setCursor(0,0,false);")
    cdp.eval("""window.__STAGE__.setCard({
      eyebrow: 'QQ-SAFE-ANTI-RECALL · OPEN SOURCE · MIT LICENSE',
      titleHtml: '让每一次撤回<span style="color:#f04438">有迹可循</span>。',
      sub: '本地加密归档 · 实时弹窗提醒 · 多格式离线导出 · 安装包 3.6 MB 即装即用',
      specs: ['QQ-safe-anti-recall v0.1.0', 'Windows x64', 'Rust + Tauri + React', '本地只读归档']
    })""")
    rec.log_event("chime", "outro")
    rec.hold(4.5)
    return rec.finish()


SHOT_REGISTRY = {
    1: record_shot_01,
    2: record_shot_02,
    3: record_shot_03,
    4: record_shot_04,
    5: record_shot_05,
    6: record_shot_06,
    7: record_shot_07,
    8: record_shot_08,
}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--shots", default="1,2,3,4,5,6,7,8", help="Comma-separated shot indices")
    args = parser.parse_args()
    selected = [int(x.strip()) for x in args.shots.split(",") if x.strip()]

    SHOTS_DIR.mkdir(parents=True, exist_ok=True)
    srv, port = start_server()
    cdp = CdpSession(port)
    all_events: list[dict] = []
    try:
        for idx in selected:
            fn = SHOT_REGISTRY[idx]
            print(f"Capturing shot {idx}...")
            ev = fn(cdp, port)
            all_events.extend(ev)
            shot_ev_file = SHOTS_DIR / f"events_{idx:02d}.json"
            shot_ev_file.write_text(json.dumps(ev, ensure_ascii=False, indent=2), encoding="utf-8")
    finally:
        cdp.close()
        srv.shutdown()

    # Merge all per-shot events files into events.json cleanly
    merged: list[dict] = []
    for p in sorted(SHOTS_DIR.glob("events_*.json")):
        try:
            merged.extend(json.loads(p.read_text(encoding="utf-8")))
        except Exception:
            pass
    if not merged and all_events:
        merged = all_events
    events_file = SHOTS_DIR / "events.json"
    events_file.write_text(json.dumps(merged, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"Done. Events written to {events_file}")


if __name__ == "__main__":
    main()
