"""
Synthesize minimalist Swiss-tech ambient background music and frame-accurate UI
SFX (clicks, keystrokes, recall chimes, transition sweeps) synced to the exact
durations and `events.json` timestamps of all shots.
"""

from __future__ import annotations

import json
import math
import subprocess
import wave
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
PROMO = ROOT / "promo-video"
SHOTS_DIR = PROMO / "shots"
REAL_DIR = PROMO / "real_shots"
SR = 48000


def probe_duration(path: Path) -> float:
    out = subprocess.check_output(
        [
            "ffprobe",
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            str(path),
        ],
        text=True,
    ).strip()
    return float(out)


def add_stereo(mix: np.ndarray, start_sec: float, mono_or_stereo: np.ndarray, pan: float = 0.0, gain: float = 1.0) -> None:
    idx = int(round(start_sec * SR))
    if idx < 0 or idx >= len(mix):
        return
    n = min(len(mono_or_stereo), len(mix) - idx)
    if n <= 0:
        return
    sig = mono_or_stereo[:n]
    if sig.ndim == 1:
        lg = math.sqrt(0.5 * (1.0 - pan)) * gain
        rg = math.sqrt(0.5 * (1.0 + pan)) * gain
        mix[idx : idx + n, 0] += sig * lg
        mix[idx : idx + n, 1] += sig * rg
    else:
        mix[idx : idx + n] += sig * gain


def synth_click() -> np.ndarray:
    n = int(0.028 * SR)
    t = np.arange(n) / SR
    env = np.exp(-t * 210.0)
    f = 1900.0 * np.exp(-t * 95.0) + 520.0
    phase = 2.0 * math.pi * np.cumsum(f) / SR
    body = np.sin(phase) * 0.65 + np.sin(phase * 2.1) * 0.25
    # Crisp transient impulse
    rng = np.random.default_rng(7)
    noise = rng.normal(0, 1, n) * np.exp(-t * 480.0) * 0.35
    return (body + noise) * env


def synth_key() -> np.ndarray:
    n = int(0.018 * SR)
    t = np.arange(n) / SR
    env = np.exp(-t * 320.0)
    tone = np.sin(2 * math.pi * 620.0 * t) * 0.4 + np.sin(2 * math.pi * 1240.0 * t) * 0.25
    rng = np.random.default_rng(19)
    tap = rng.normal(0, 1, n) * np.exp(-t * 600.0) * 0.45
    return (tone + tap) * env


def synth_pop() -> np.ndarray:
    n = int(0.065 * SR)
    t = np.arange(n) / SR
    env = np.sin(np.minimum(1.0, t / 0.006) * math.pi * 0.5) * np.exp(-t * 68.0)
    f = 340.0 + 380.0 * (1.0 - np.exp(-t * 55.0))
    phase = 2.0 * math.pi * np.cumsum(f) / SR
    return np.sin(phase) * env


def synth_chime() -> np.ndarray:
    n = int(0.55 * SR)
    t = np.arange(n) / SR
    # Two-note clean interval: C5 (523.25) -> G5 (783.99)
    def bell(freq: float, onset: float) -> np.ndarray:
        tt = np.maximum(0.0, t - onset)
        active = (t >= onset).astype(np.float64)
        atk = np.minimum(1.0, tt / 0.008)
        dec = np.exp(-tt * 7.8)
        return active * atk * dec * (
            0.70 * np.sin(2 * math.pi * freq * tt)
            + 0.22 * np.sin(2 * math.pi * freq * 2.0 * tt) * np.exp(-tt * 9.0)
            + 0.08 * np.sin(2 * math.pi * freq * 3.0 * tt) * np.exp(-tt * 14.0)
        )

    return bell(523.25, 0.0) + 0.9 * bell(783.99, 0.085)


def synth_whoosh() -> np.ndarray:
    n = int(0.28 * SR)
    t = np.arange(n) / SR
    rng = np.random.default_rng(42)
    noise = rng.normal(0, 1, n)
    # Simple moving-average smoothing to get warm air sweep without harsh hiss
    k = 26
    smooth = np.convolve(noise, np.ones(k) / k, mode="same")
    env = np.sin(math.pi * t / (n / SR)) ** 1.6
    return smooth * env * 0.65


def synth_bgm(total_sec: float) -> np.ndarray:
    n = int(math.ceil(total_sec * SR))
    mix = np.zeros((n, 2), dtype=np.float64)
    bpm = 108.0
    beat = 60.0 / bpm  # ~0.5556s

    # Chord progression in Hz (warm minor-major Rhodes voicings)
    chords = [
        [220.00, 261.63, 329.63, 392.00, 493.88],  # Am9
        [174.61, 220.00, 261.63, 329.63, 392.00],  # Fmaj9
        [130.81, 196.00, 246.94, 329.63, 392.00],  # Cmaj9
        [196.00, 246.94, 293.66, 329.63, 440.00],  # G6
    ]
    roots = [110.00, 87.31, 65.41, 98.00]

    bar_beats = 4
    bar_dur = beat * bar_beats
    num_bars = int(math.ceil(total_sec / bar_dur)) + 1

    for bar in range(num_bars):
        t0 = bar * bar_dur
        freqs = chords[bar % len(chords)]
        root = roots[bar % len(roots)]

        # Warm electric piano pad chord across the bar
        cn = int((bar_dur + 0.35) * SR)
        tt = np.arange(cn) / SR
        atk = np.minimum(1.0, tt / 0.045)
        dec = np.exp(-tt * 0.85)
        chord_l = np.zeros(cn, dtype=np.float64)
        chord_r = np.zeros(cn, dtype=np.float64)
        for j, f in enumerate(freqs):
            det = 1.0 + (j - 2) * 0.0012
            voice = (
                0.78 * np.sin(2 * math.pi * f * det * tt)
                + 0.18 * np.sin(2 * math.pi * f * 2.0 * det * tt) * np.exp(-tt * 2.5)
            )
            pan = -0.35 + 0.7 * (j / max(1, len(freqs) - 1))
            chord_l += voice * math.sqrt(0.5 * (1 - pan))
            chord_r += voice * math.sqrt(0.5 * (1 + pan))
        chord_stereo = np.stack([chord_l, chord_r], axis=1) * (atk * dec)[:, None] * 0.065
        add_stereo(mix, t0, chord_stereo, gain=1.0)

        # Warm sub-bass pulse on beats 1 and 3 (plus subtle syncopation on 2.5)
        for b_off, amp in [(0.0, 0.14), (1.5, 0.08), (2.0, 0.12), (3.5, 0.07)]:
            bt = t0 + b_off * beat
            bn = int(0.45 * SR)
            btt = np.arange(bn) / SR
            benv = np.minimum(1.0, btt / 0.012) * np.exp(-btt * 5.2)
            sub = (0.85 * np.sin(2 * math.pi * root * btt) + 0.15 * np.sin(2 * math.pi * root * 2.0 * btt)) * benv
            add_stereo(mix, bt, sub, pan=0.0, gain=amp)

        # Gentle minimalist arpeggio / plucks on 8th notes
        for step in range(8):
            st = t0 + step * (beat * 0.5)
            f = freqs[(step * 2 + bar) % len(freqs)] * 2.0
            pn = int(0.26 * SR)
            ptt = np.arange(pn) / SR
            penv = np.minimum(1.0, ptt / 0.005) * np.exp(-ptt * 11.0)
            pluck = np.sin(2 * math.pi * f * ptt) * penv
            pan = 0.28 * math.sin(step * 0.9)
            add_stereo(mix, st, pluck, pan=pan, gain=0.032)

        # Soft muted percussive tick / kick
        rng = np.random.default_rng(100 + bar)
        for b_idx in range(4):
            kt = t0 + b_idx * beat
            # Soft muted kick on 1 and 3
            if b_idx in (0, 2):
                kn = int(0.14 * SR)
                ktt = np.arange(kn) / SR
                kf = 115.0 * np.exp(-ktt * 28.0) + 46.0
                kph = 2 * math.pi * np.cumsum(kf) / SR
                kick = np.sin(kph) * np.exp(-ktt * 18.0) * np.minimum(1.0, ktt / 0.003)
                add_stereo(mix, kt, kick, pan=0.0, gain=0.14)
            # Soft closed hat on off-beats
            ht = kt + beat * 0.5
            hn = int(0.035 * SR)
            htt = np.arange(hn) / SR
            noise = rng.normal(0, 1, hn)
            hp = np.diff(noise, prepend=noise[0])
            hat = hp * np.exp(-htt * 95.0)
            add_stereo(mix, ht, hat, pan=0.15 if b_idx % 2 == 0 else -0.15, gain=0.025)

    # Fade in 0.6s and fade out 1.6s
    fi = int(0.6 * SR)
    fo = int(1.6 * SR)
    if fi < n:
        mix[:fi] *= np.linspace(0.0, 1.0, fi)[:, None]
    if fo < n:
        mix[-fo:] *= np.linspace(1.0, 0.0, fo)[:, None]
    return mix


def build_audio(shot_files: list[Path], out_wav: Path, crossfade_sec: float = 0.0) -> None:
    durations = [probe_duration(p) for p in shot_files]
    starts: list[float] = []
    cur = 0.0
    for i, d in enumerate(durations):
        starts.append(cur)
        cur += d - (crossfade_sec if i < len(durations) - 1 else 0.0)
    total_sec = cur

    mix = synth_bgm(total_sec)

    events: list[dict] = []
    seen_ev: set[tuple] = set()
    for p in [*sorted(SHOTS_DIR.glob("events_*.json")), SHOTS_DIR / "events.json"]:
        if not p.exists():
            continue
        for ev in json.loads(p.read_text(encoding="utf-8")):
            k = (ev.get("shot"), ev.get("t"), ev.get("kind"), ev.get("detail"))
            if k not in seen_ev:
                seen_ev.add(k)
                events.append(ev)
    shot_start_map = {p.stem: starts[i] for i, p in enumerate(shot_files)}

    sfx_cache = {
        "click": (synth_click(), 0.24),
        "key": (synth_key(), 0.11),
        "pop": (synth_pop(), 0.22),
        "chime": (synth_chime(), 0.28),
        "whoosh": (synth_whoosh(), 0.20),
    }

    for ev in events:
        shot_name = ev.get("shot", "")
        if shot_name not in shot_start_map:
            continue
        t_abs = shot_start_map[shot_name] + float(ev.get("t", 0.0))
        kind = ev.get("kind", "click")
        if kind in sfx_cache:
            sig, gain = sfx_cache[kind]
            add_stereo(mix, t_abs, sig, pan=0.0, gain=gain)

    # Subtle transition sweep between shots
    for st in starts[1:]:
        add_stereo(mix, max(0.0, st - 0.14), sfx_cache["whoosh"][0], pan=0.0, gain=0.14)

    # Gentle soft-clip and normalize to -1.5 dBFS
    mix = np.tanh(mix * 1.15)
    peak = float(np.max(np.abs(mix))) or 1.0
    target_peak = 10 ** (-1.5 / 20.0)
    if peak > target_peak:
        mix = mix * (target_peak / peak)

    pcm = (np.clip(mix, -1.0, 1.0) * 32767.0).astype(np.int16)
    with wave.open(str(out_wav), "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(SR)
        wf.writeframes(pcm.tobytes())
    print(f"[OK] Synthesized audio ({total_sec:.2f}s) -> {out_wav}")


if __name__ == "__main__":
    ordered = sorted(SHOTS_DIR.glob("shot_*.mp4"))
    build_audio(ordered, SHOTS_DIR / "master_audio.wav")
