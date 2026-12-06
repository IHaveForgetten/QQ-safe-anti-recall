"""
Master assembly script for QQ-safe-anti-recall promotional video.

Supports Hybrid Mode:
  - Uses user-supplied real desktop/camera clips in `promo-video/real_shots/`
    whenever a matching `shot_XX_*.mp4` (or .mov/.mkv) exists.
  - Falls back to real Chrome-captured UI & terminal clips in `promo-video/shots/`.
  - Synthesizes synchronized BGM + UI SFX matching exact clip durations.
  - Composites 1920x1080 @ 30fps H.264 MP4 -> `promo-video/output/QQ-safe-anti-recall-promo-1080p.mp4`.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

from render_audio import build_audio, probe_duration

ROOT = Path(__file__).resolve().parent.parent
PROMO = ROOT / "promo-video"
SHOTS_DIR = PROMO / "shots"
REAL_DIR = PROMO / "real_shots"
OUT_DIR = PROMO / "output"

SHOT_IDS = [
    "shot_01_intro",
    "shot_02_toast_desktop",
    "shot_03_wizard",
    "shot_04_timeline",
    "shot_05_export",
    "shot_06_settings_launcher",
    "shot_07_terminal",
    "shot_08_outro",
]

XFADE_SEC = 0.25


def find_real_override(shot_id: str) -> Path | None:
    for ext in (".mp4", ".mov", ".mkv", ".webm"):
        cand = REAL_DIR / f"{shot_id}{ext}"
        if cand.is_file():
            return cand
    return None


def normalize_clip(src: Path, dst: Path) -> Path:
    cmd = [
        "ffmpeg",
        "-y",
        "-i",
        str(src),
        "-vf",
        "scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:(ow-iw)/2:(oh-ih)/2:color=#0a0c10,fps=30,format=yuv420p,setsar=1",
        "-an",
        "-c:v",
        "libx264",
        "-preset",
        "medium",
        "-crf",
        "15",
        str(dst),
    ]
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    return dst


def resolve_clips() -> list[tuple[str, Path, bool]]:
    resolved: list[tuple[str, Path, bool]] = []
    for sid in SHOT_IDS:
        override = find_real_override(sid)
        if override is not None:
            norm = SHOTS_DIR / f"_norm_{sid}.mp4"
            print(f"[REAL OVERRIDE] {sid} <- {override.name}")
            normalize_clip(override, norm)
            resolved.append((sid, norm, True))
        else:
            clip = SHOTS_DIR / f"{sid}.mp4"
            if not clip.is_file():
                raise FileNotFoundError(f"Missing shot clip: {clip}. Run capture_shots.py first.")
            resolved.append((sid, clip, False))
    return resolved


def assemble(clips: list[Path], audio_wav: Path, out_mp4: Path) -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    durations = [probe_duration(p) for p in clips]

    cmd = ["ffmpeg", "-y"]
    for p in clips:
        cmd += ["-i", str(p)]
    cmd += ["-i", str(audio_wav)]

    # Chain xfade filters across all video inputs
    filters: list[str] = []
    for i in range(len(clips)):
        filters.append(f"[{i}:v]settb=AVTB,fps=30,format=yuv420p[v{i}]")

    cur_label = "v0"
    cur_end = durations[0]
    for i in range(1, len(clips)):
        offset = max(0.0, cur_end - XFADE_SEC)
        next_label = f"xf{i}"
        filters.append(
            f"[{cur_label}][v{i}]xfade=transition=fade:duration={XFADE_SEC:.3f}:offset={offset:.3f}[{next_label}]"
        )
        cur_label = next_label
        cur_end = offset + durations[i]

    audio_idx = len(clips)
    filter_complex = ";".join(filters)
    cmd += [
        "-filter_complex",
        filter_complex,
        "-map",
        f"[{cur_label}]",
        "-map",
        f"{audio_idx}:a",
        "-c:v",
        "libx264",
        "-profile:v",
        "high",
        "-level",
        "4.1",
        "-preset",
        "slow",
        "-crf",
        "17",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "192k",
        "-shortest",
        "-movflags",
        "+faststart",
        str(out_mp4),
    ]
    subprocess.run(cmd, check=True)
    final_dur = probe_duration(out_mp4)
    size_mb = out_mp4.stat().st_size / (1024 * 1024)
    print(f"\n[SUCCESS] Final promo video ready: {out_mp4}")
    print(f"          Duration: {final_dur:.2f}s | Resolution: 1920x1080 @ 30fps | Size: {size_mb:.2f} MB")


def main() -> None:
    resolved = resolve_clips()
    clips = [p for _, p, _ in resolved]
    master_wav = SHOTS_DIR / "master_audio.wav"
    build_audio(clips, master_wav, crossfade_sec=XFADE_SEC)
    assemble(clips, master_wav, OUT_DIR / "QQ-safe-anti-recall-promo-1080p.mp4")


if __name__ == "__main__":
    main()
