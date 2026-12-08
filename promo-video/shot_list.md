# QQ-safe-anti-recall 宣传片实拍补拍与替换清单（混合模式）

当前成片 `promo-video/output/QQ-safe-anti-recall-promo-1080p.mp4` 已通过真实 Chrome 渲染运行项目前端、真实离线导出 HTML 聊天页与真实终端测试录屏剪辑完成。

由于运行环境隔离与隐私保护限制，若您希望把样片中的特定演示镜头进一步替换为**您本人真机桌面上的真实 QQ + `qq-safe-anti-recall.exe` 实拍 / 相机实拍画面**，只需按下方同名规则把 `.mp4` 放入 `promo-video/real_shots/`，再执行一行命令即可自动重新裁切、对齐音轨并重出成片。

---

## 一、优先推荐补拍的 3 个镜头

| 目标文件名（放入 `promo-video/real_shots/`） | 当前样片内容 | 建议实拍内容（真机更有说服力） | 建议时长 |
| :--- | :--- | :--- | :--- |
| **`shot_02_toast_desktop.mp4`**（最推荐） | 模拟 QQ 对话框 + 真实 `QQ-safe-anti-recall` `?window=toast` 弹窗 | 打开一个脱敏小号 QQ 对话框与真实运行中的 `qq-safe-anti-recall.exe`，用小号发一条测试消息并 3 秒后撤回，录制桌面右下角**真实弹窗弹出 → 鼠标悬停变「已暂停」→ 点击跳转主窗口**的完整一镜到底 | `7–10 秒` |
| **`shot_01_intro.mp4`**（可选实景） | Swiss 风格开场痛点大字版 | 手机/相机实拍电脑屏幕一角：朋友发来消息突然显示「对方撤回了一条消息」，切特写镜头或轻轻推镜 | `4–6 秒` |
| **`shot_04_timeline.mp4`**（可选真机） | 真实前端时间线 + 样本图灯箱交互 | 录制真实 `qq-safe-anti-recall.exe` 主窗口时间线操作：按群聊/私聊筛选、搜索、点开真实保全的原图灯箱、收起侧栏 | `10–12 秒` |

其余镜头（`shot_03_wizard` 向导扫码、`shot_05_export` 离线 HTML 聊天导出、`shot_06_settings_launcher` 设置/指定人记录与启动器、`shot_07_terminal` 核心单测、`shot_08_outro` 片尾）已直接采自项目真实代码与 UI，通常无需重拍。

---

## 二、真机录屏与隐私脱敏注意事项

1. **防泄露脱敏**
   - 建议使用**小号 / 临时测试群**发测试消息并撤回，不要录到真实好友头像、真实 QQ 号与真实聊天列表。
   - 若要展示 `qq-safe-anti-recall.exe`「撤回时间线」或「诊断页」，注意系统内置的账号脱敏为 `148******`，但撤回记录里的会话名和发送者名会原样显示。
2. **推荐录屏参数**
   - 分辨率：**1920×1080**（或等比 16:9，如 2560×1440），帧率 **30 fps** 或 **60 fps**，关闭 Windows 夜间模式/护眼黄屏。
   - 工具：OBS Studio（「显示器采集」或「窗口采集」）或系统自带 **Win + Alt + R**（Xbox Game Bar）。
   - 若用相机拍屏幕：固定三脚架、关闭房间顶灯防反光、对焦锁死、适当降低显示器亮度到 65% 左右防频闪。

---

## 三、一键替换为最终成片

将补拍好的 MP4（文件名需与上表一致，如 `promo-video/real_shots/shot_02_toast_desktop.mp4`）放到 `promo-video/real_shots/` 目录后，在项目根目录运行：

```powershell
python .\promo-video\build_video.py
```

脚本会自动：
1. 优先选用 `promo-video/real_shots/` 中的实拍镜头（自动等比缩放/裁切到 `1920×1080 @ 30fps` 并统一编码格式）；
2. 未提供实拍的镜头继续沿用 `promo-video/shots/` 中真实的程序录屏；
3. 按最新各段精确时长重新生成配乐与节奏点；
4. 输出更新后的成片：`promo-video/output/QQ-safe-anti-recall-promo-1080p.mp4`。
