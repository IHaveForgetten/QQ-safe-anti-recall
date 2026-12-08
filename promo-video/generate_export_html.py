"""
Extract the genuine HTML_TEMPLATE from `src-tauri/src/export.rs` and render a
realistic offline exported chat HTML file using synthetic demo messages and
the sample recalled photo. Zero real user data is ever touched.
"""

from __future__ import annotations

import base64
import json
import re
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXPORT_RS = ROOT / "src-tauri" / "src" / "export.rs"
PHOTO_PATH = ROOT / "promo-video" / "assets" / "recalled-photo.jpg"
OUT_HTML = ROOT / "promo-video" / "assets" / "exported-chat.html"


def extract_template() -> str:
    src = EXPORT_RS.read_text(encoding="utf-8")
    m = re.search(r'const HTML_TEMPLATE:\s*&str\s*=\s*r##"(.*?)"##;', src, re.DOTALL)
    if not m:
        raise RuntimeError("Could not locate HTML_TEMPLATE inside src-tauri/src/export.rs")
    return m.group(1)


def build_demo_events() -> list[dict]:
    now = int(time.time())
    # Align timestamps nicely to today afternoon
    t = now - 3600
    photo_b64 = base64.b64encode(PHOTO_PATH.read_bytes()).decode("ascii")
    photo_uri = f"data:image/jpeg;base64,{photo_b64}"

    events = [
        # 群聊：摸鱼俱乐部
        {
            "id": 1001,
            "account": "1483920615",
            "sessionKind": "group",
            "sessionId": "810293475",
            "sessionName": "摸鱼俱乐部",
            "senderId": "1155903827",
            "senderName": "苏晚",
            "senderIsSelf": False,
            "content": {"kind": "text", "text": "下周的版本发布时间定了没？我好提前排一下测试窗口"},
            "sentAt": t - 1800,
            "recalledAt": 0,
            "recallerId": None,
            "recallerName": None,
            "confidence": "exact",
            "tipText": None,
            "read": True,
            "recalled": False,
        },
        {
            "id": 1002,
            "account": "1483920615",
            "sessionKind": "group",
            "sessionId": "810293475",
            "sessionName": "摸鱼俱乐部",
            "senderId": "1483920615",
            "senderName": "我",
            "senderIsSelf": True,
            "content": {"kind": "text", "text": "周四晚发布 v0.1.0 安装包，已经跑过 123 项核心单测了"},
            "sentAt": t - 1720,
            "recalledAt": 0,
            "recallerId": None,
            "recallerName": None,
            "confidence": "exact",
            "tipText": None,
            "read": True,
            "recalled": False,
        },
        {
            "id": 106,
            "account": "1483920615",
            "sessionKind": "group",
            "sessionId": "810293475",
            "sessionName": "摸鱼俱乐部",
            "senderId": "2033184729",
            "senderName": "陈晓",
            "senderIsSelf": False,
            "content": {
                "kind": "text",
                "text": "下午的评审会改到三点半，会议室换成 5 楼东侧的那间，记得带上投影转接头",
            },
            "sentAt": t - 300,
            "recalledAt": t - 240,
            "recallerId": "2033184729",
            "recallerName": "陈晓",
            "confidence": "exact",
            "tipText": '"陈晓" 撤回了一条消息',
            "read": False,
            "recalled": True,
        },
        {
            "id": 1003,
            "account": "1483920615",
            "sessionKind": "group",
            "sessionId": "810293475",
            "sessionName": "摸鱼俱乐部",
            "senderId": "2033184729",
            "senderName": "陈晓",
            "senderIsSelf": False,
            "content": {"kind": "text", "text": "收到，我先去 5 楼占会议室"},
            "sentAt": t - 120,
            "recalledAt": 0,
            "recallerId": None,
            "recallerName": None,
            "confidence": "exact",
            "tipText": None,
            "read": True,
            "recalled": False,
        },
        # 私聊：林悦
        {
            "id": 1004,
            "account": "1483920615",
            "sessionKind": "private",
            "sessionId": "2741905583",
            "sessionName": "林悦",
            "senderId": "2741905583",
            "senderName": "林悦",
            "senderIsSelf": False,
            "content": {"kind": "text", "text": "刚刚在咖啡厅顺手画了一版架构草图，发你看看"},
            "sentAt": t - 2600,
            "recalledAt": 0,
            "recallerId": None,
            "recallerName": None,
            "confidence": "exact",
            "tipText": None,
            "read": True,
            "recalled": False,
        },
        {
            "id": 105,
            "account": "1483920615",
            "sessionKind": "private",
            "sessionId": "2741905583",
            "sessionName": "林悦",
            "senderId": "2741905583",
            "senderName": "林悦",
            "senderIsSelf": False,
            "content": {
                "kind": "image",
                "fileName": "IMG_20261125_142033.png",
                "localPath": "media/preview-image.png",
            },
            "sentAt": t - 2520,
            "recalledAt": t - 2460,
            "recallerId": "2741905583",
            "recallerName": "林悦",
            "confidence": "exact",
            "tipText": "对方撤回了一条消息",
            "read": False,
            "recalled": True,
            "imageData": photo_uri,
        },
        {
            "id": 1005,
            "account": "1483920615",
            "sessionKind": "private",
            "sessionId": "2741905583",
            "sessionName": "林悦",
            "senderId": "1483920615",
            "senderName": "我",
            "senderIsSelf": True,
            "content": {"kind": "text", "text": "看到了，原图已经留存下来了，晚点对齐接口"},
            "sentAt": t - 2400,
            "recalledAt": 0,
            "recallerId": None,
            "recallerName": None,
            "confidence": "exact",
            "tipText": None,
            "read": True,
            "recalled": False,
        },
        # 群聊：产品需求评审
        {
            "id": 104,
            "account": "1483920615",
            "sessionKind": "group",
            "sessionId": "690417732",
            "sessionName": "产品需求评审",
            "senderId": "3055120748",
            "senderName": "周明远",
            "senderIsSelf": False,
            "content": {
                "kind": "file",
                "fileName": "V2.3 需求文档-终版(3).xlsx",
                "size": 482130,
                "localPath": None,
            },
            "sentAt": t - 7200,
            "recalledAt": t - 7150,
            "recallerId": "1770020451",
            "recallerName": "群主",
            "confidence": "inferred",
            "tipText": "管理员撤回了周明远的一条消息",
            "read": True,
            "recalled": True,
        },
        {
            "id": 1006,
            "account": "1483920615",
            "sessionKind": "group",
            "sessionId": "690417732",
            "sessionName": "产品需求评审",
            "senderId": "3055120748",
            "senderName": "周明远",
            "senderIsSelf": False,
            "content": {"kind": "text", "text": "已重新上传修正预算表，按新口径走"},
            "sentAt": t - 7000,
            "recalledAt": 0,
            "recallerId": None,
            "recallerName": None,
            "confidence": "exact",
            "tipText": None,
            "read": True,
            "recalled": False,
        },
        # 私聊：爸爸
        {
            "id": 102,
            "account": "1483920615",
            "sessionKind": "private",
            "sessionId": "3391804276",
            "sessionName": "爸爸",
            "senderId": "3391804276",
            "senderName": "爸爸",
            "senderIsSelf": False,
            "content": {"kind": "text", "text": "周末回家吃饭吗，你妈炖了排骨"},
            "sentAt": t - 27 * 3600,
            "recalledAt": t - 27 * 3600 + 60,
            "recallerId": "3391804276",
            "recallerName": "爸爸",
            "confidence": "exact",
            "tipText": "对方撤回了一条消息",
            "read": True,
            "recalled": True,
        },
    ]
    return events


def main() -> None:
    tpl = extract_template()
    events = build_demo_events()
    recalled_count = sum(1 for e in events if e.get("recalled"))
    meta = f"2026-12-04 20:34 · {len(events)} 条消息 · {recalled_count} 条已撤回"
    payload = json.dumps(events, ensure_ascii=False).replace("<", "\\u003c")
    html = tpl.replace("__EXPORT_META__", meta).replace("__DATA__", payload)
    OUT_HTML.write_text(html, encoding="utf-8")
    print(f"Wrote {OUT_HTML} ({len(html):,} chars)")


if __name__ == "__main__":
    main()
