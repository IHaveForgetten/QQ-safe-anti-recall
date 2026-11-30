---
name: qq-plus-antirecall
overview: 从零搭建 Windows 版 NTQQ 的被动式防撤回工具「QQ-plus」：Rust/Tauri 桌面应用，常驻托盘，只读快照本机 nt_msg.db 并增量比对，有消息被撤回时弹窗提醒，并可查看/搜索历史撤回记录。全程不修改 QQ 文件、不注入进程、不联网。
design:
  architecture:
    framework: react
    component: shadcn
  styleKeywords:
    - 沉稳可信
    - 石墨深色
    - 薄荷青主色
    - 琥珀强调
    - 圆角卡片
    - 轻量动效
    - 深浅色自适应
  fontSystem:
    fontFamily: Noto Sans
    heading:
      size: 20px
      weight: 600
    subheading:
      size: 15px
      weight: 500
    body:
      size: 14px
      weight: 400
  colorSystem:
    primary:
      - "#0D9488"
      - "#14B8A6"
      - "#F59E0B"
    background:
      - "#F6F7F9"
      - "#FFFFFF"
      - "#0F1115"
      - "#181B21"
    text:
      - "#171A1F"
      - "#5B6472"
      - "#ECEEF1"
      - "#9AA3B2"
    functional:
      - "#16A34A"
      - "#DC2626"
      - "#D97706"
      - "#2563EB"
todos:
  - id: setup-toolchain
    content: 安装 VS Build Tools、Rustup、Perl、NASM，配置镜像并验证 Rust 编译链（需授权）
    status: completed
  - id: scaffold-decrypt-smoke
    content: 创建 Tauri 与 React 工作区，打通 SQLCipher 编译与合成加密库解密冒烟测试
    status: completed
    dependencies:
      - setup-toolchain
  - id: core-read-pipeline
    content: 实现只读取密钥、快照复制、多形态解密、表结构自省与正文解析，用脱敏诊断在本机验证
    status: completed
    dependencies:
      - scaffold-decrypt-smoke
  - id: archive-monitor-recall
    content: 实现加密归档、低频轮询监控与多信号撤回检测，并在本机校准撤回提示解析
    status: completed
    dependencies:
      - core-read-pipeline
  - id: desktop-ui-tray
    content: 完成向导、撤回时间线、设置、诊断页，接入托盘、提醒窗口与前后端通信
    status: completed
    dependencies:
      - archive-monitor-recall
  - id: ui-visual-verify
    content: 使用 [skill:agent-browser] 截图验收各页面并修正视觉与交互问题
    status: completed
    dependencies:
      - desktop-ui-tray
  - id: package-e2e-accept
    content: 补齐单元测试与 README，构建安装包，配合真实撤回完成端到端验收
    status: completed
    dependencies:
      - ui-visual-verify
      - archive-monitor-recall
---

## 用户需求

- 原始请求：制作一款 QQ 防撤回工具，要求不会封号。
- 用户已确认的三项选择：
- 实现方式：被动读取本地数据库并做快照比对，不修改、不注入 QQ；撤回内容在外置窗口与托盘提醒中查看，不留在聊天窗口内。
- 界面形式：桌面窗口 + 系统托盘通知，后台常驻，撤回时弹窗提醒，可查看和搜索历史撤回记录。
- 技术栈：Rust（Tauri）。
- 范围与边界：
- 仅支持 Windows 版 QQ 9.x（NTQQ），仅用于本人设备与本人账号。
- 工具安装之前的历史消息不回溯；对方撤回时尚未被工具记录到的消息，显示“内容未归档”并保留撤回提示。
- 不发送消息、不操作 QQ、不联网、不做任何账号登录行为。
- 补充约束：
- 任何第三方工具都无法承诺绝对不封号；本产品以“零侵入”为设计目标，消除客户端文件被改动、进程被篡改、异常登录会话三类已知检测面，并在首次运行与设置页如实说明剩余的理论风险。
- 密钥、聊天内容只保存在本机并加密存储；日志与诊断信息不得包含聊天原文、密钥和完整号码。

## 产品概述

QQ-plus 是一个常驻系统托盘的桌面工具。它在后台持续留意本机 QQ 消息库的变化，把新到的消息预先留存到本机加密归档中；当有人撤回消息时，立即弹出提醒，并在主窗口的“撤回时间线”中留下可回看的记录。全程对 QQ 本体只读，不改动 QQ 的任何文件与进程。

## 核心功能

- 首次运行向导：自动检测 QQ 与账号，一键完成初始化，并展示零侵入说明。
- 后台监控：QQ 有新消息时才工作，空闲时几乎不占用资源；可一键暂停或恢复。
- 撤回提醒：撤回发生时在托盘上方弹出提醒卡片，显示会话、发送者与被撤回的原文；点击可打开主窗口。
- 撤回时间线：按日期分组展示撤回记录，支持关键词搜索、群聊/私聊筛选、未读筛选、复制、标记已读、删除。
- 设置：开机自启、关闭窗口即最小化到托盘、提醒开关与免打扰、监控账号、检查间隔、未撤回消息保留天数、清空归档。
- 诊断：展示 QQ 版本、账号发现、密钥状态、表结构与运行统计，可导出脱敏报告，便于 QQ 升级后快速适配。
- 托盘与状态：托盘图标与菜单（显示窗口、暂停/恢复、退出），主窗口底部状态栏实时显示监控状态、上次检查时间与已归档条数。

## 一、技术栈选型

| 层 | 选型 | 理由 |
| --- | --- | --- |
| 桌面壳 | Tauri 2（Rust） | 用户指定 Rust；安装包小、内存占用低；系统托盘、多窗口、开机自启、单实例均有官方支持；本机已有 WebView2 运行时 152 |
| 核心逻辑 | Rust 独立 crate `qqplus-core` | 与 Tauri 解耦，可单独单测与命令行诊断；`windows` crate 调用 ToolHelp / 内存查询 / DPAPI |
| 加密库读取 | rusqlite + `bundled-sqlcipher-vendored-openssl` | SQLCipher 4 与 NTQQ 同源；静态链接，发布时不需要额外 DLL |
| 本地归档 | 同一份 rusqlite/SQLCipher | 归档库本身加密，密钥由 DPAPI 保护 |
| 前端 | React + TypeScript + Vite + Tailwind CSS v4 + shadcn/ui | 与 Tauri 官方模板一致；基础控件成熟，时间线卡片与提醒窗用自定义样式 |
| 其他 | serde / serde_json、chrono、regex(bytes)、tracing + tracing-appender | 序列化、时间、字节流正则、滚动日志 |
| 打包 | tauri-bundler NSIS，目标 x64 | QQ 为 64 位进程，读取其内存要求本程序同为 x64 |


未选 Python / C# / Electron：Python 的 SQLCipher 在 Windows 需要额外二进制依赖且分发体积大；C# 是环境安装受阻时的备选；Electron 体积与内存占用高。

## 二、实现方案

### 2.1 总体思路

工具不触碰 QQ 的安装目录、进程与网络，只做三件事：一次性的只读内存扫描拿到消息库密钥；持续地把 QQ 的消息库文件“读一份副本”出来；在自己的副本上解密、比对、留存。撤回发生时，QQ 原库里的内容即使被清空，副本里先前留存的内容仍然可用。

### 2.2 已核实的文件格式事实（实现依据，均需在本机 QQ 9.9.36 上复核）

- 路径：`Documents\Tencent Files\{账号目录}\nt_qq\nt_db\nt_msg.db`，本机三个账号目录均符合 `*\nt_qq\nt_db\nt_msg.db`；活跃账号库 167,773,184 字节，WAL 约 1.2 MB。程序按通配规则发现账号，不依赖目录名。
- 文件布局：1024 字节自定义头 + 标准 SQLCipher 库。本机三个库的大小均等于“4096 的整数倍 + 1024”。
- 打开参数与顺序（顺序错误会解密失败）：

```
PRAGMA cipher_page_size = 4096;                  -- 必须在 key 之前
PRAGMA key = "x'{64位hex密钥}{32位hex盐}'";
PRAGMA kdf_iter = 4000;
PRAGMA cipher_hmac_algorithm = HMAC_SHA1;         -- 默认 SHA512 打不开
PRAGMA cipher_kdf_algorithm = PBKDF2_HMAC_SHA512;
```

- 密钥形态需探测四种并记住命中的那种：A 原始密钥加盐；B 仅原始密钥；C 口令形态加完整参数；D 原始密钥加盐加 HMAC_SHA1（参考项目在 9.9.35 上命中 D）。判定标准：`SELECT count(*) FROM sqlite_master` 成功。
- 表：`c2c_msg_table`、`group_msg_table`，列名为数字字符串，须用 `PRAGMA table_info` 运行时自省。已验证的列含义：`40001` 消息 id、`40011` 外层类型、`40013` 方向、`40020` 发送者 uid、`40021` 会话 id、`40030` 会话号码、`40033` 发送者号码、`40050` 时间戳、`40093` 群昵称、`40800` 正文。
- 正文 `40800` 为 Protobuf：`MsgBody { repeated MsgContent content = 40800; }`；`45002` 为内容类型（1 文本、2 图片、3 文件、5 视频、6 表情、7 引用、8 灰条系统提示、其余降级保留）；`45101` 文本；`47703` 撤回场景为撤回者 uid；`47713` 撤回提示后缀；`48214` 灰条 XML。
- 最新消息可能只在 `-wal` 中，必须连同 WAL 一起处理；`-shm` 不复制。
- 来源：开源项目 q957506633/qq-nt-export（MIT）与 QQBackup/nt_msg_db_util（GPL-3.0）的公开文档。只参考格式事实，代码全部原创，不复制 GPL 代码。

### 2.3 密钥提取（一次性、只读、与 QQ 小版本无关）

- QQ 登录后，凭据以字符串 `x'{64位hex}{32位hex}'` 驻留在 QQ 主进程内存。
- 用户点击“提取密钥”后：枚举 QQ.exe 进程，优先扫描加载了 `wrapper.node` 的主进程；以 `PROCESS_QUERY_INFORMATION | PROCESS_VM_READ` 打开；`VirtualQueryEx` 遍历状态为 MEM_COMMIT 且保护属性可读的区域（排除 PAGE_GUARD）；按 16 MB 分块 `ReadProcessMemory`，块间保留 128 字节重叠；字节正则匹配凭据串。
- 交叉验证：库文件第 1024 至 1048 字节即盐值，候选凭据的盐与之一致才确认，无需执行密钥派生。
- 结果经 DPAPI 加密后按账号缓存到 `%LOCALAPPDATA%\QQ-plus\`，之后重启 QQ 或本工具都不再读取内存。访问被拒时提示“以管理员身份运行一次”。
- 代码层硬约束：访问掩码常量只含查询与读取两位，并以单测断言；不出现写内存、远程线程、调试附加等任何调用。

### 2.4 快照复制（对 QQ 数据文件的唯一接触方式）

- 位置：`%LOCALAPPDATA%\QQ-plus\snapshot\`。
- 每轮流程：

1. 读源 WAL 头 32 字节取盐（第 16 至 24 字节），并记录源文件大小与修改时间。
2. 首次运行、WAL 不存在、或盐与上次不同（WAL 已重启）时：复制主库并剥离前 1024 字节；复制前后比对源文件大小与修改时间，变化则重试，上限 3 次。
3. 复制 WAL 为副本的 `-wal`，删除副本的 `-shm`；复读副本 WAL 的盐，与预期不一致则回到第 2 步。
4. 以 `mode=ro` 打开副本并解密，查询后关闭。只读打开不会触发 checkpoint，副本主文件不会被改写。

- 这样副本始终是“某次 WAL 重启后的主库 + 同一代 WAL 的前缀”，不会出现页版本混杂。
- 主库仅在 WAL 重启时才重新复制（约 160 MB，SSD 不到 1 秒）；其余轮次只复制约 1 MB 的 WAL。

### 2.5 轮询与增量读取

- 每 500 毫秒检查一次 WAL 的大小与修改时间，有变化才触发一轮；两轮之间最小间隔可配置，默认 2 秒。
- 每轮对每张消息表读取尾部窗口：按 rowid（若为 WITHOUT ROWID 则按主键）倒序取 300 行；若窗口全为新行则扩大窗口，直到出现已知行。
- 首次运行只从尾部开始，不回溯全部历史；每张表的列由运行时自省得到，只读取存在的列。
- 线程优先级设为低于正常；连续出错时指数退避（2 秒到 60 秒），恢复后自动回到正常节奏。

### 2.6 撤回检测（多信号）

- 主信号：尾部窗口出现新的灰条行（内容类型 8 或外层类型 17），且文本、XML 或 JSON 含撤回特征（`revokemsg`、`revoke`、“撤回”）。解析其中被撤回消息的引用 id，在归档中定位原消息，置信度为“精确”；解析不到 id 时回退为“同会话中最近一条已归档消息”，置信度为“推测”。
- 次信号：尾部窗口内已归档的行正文变为空或行消失。先强制全量刷新快照并复查，仍然如此才判定，避免快照不一致造成误报。
- 原消息早于工具安装、未被归档时，记录提示文案并标注“内容未归档”。
- 撤回提示的精确结构尚未核实，实施时在本机做结构性采样校准，采样只输出字段号与标签名，不输出聊天内容。

### 2.7 归档库

- 自建 SQLCipher 加密库，随机主密钥经 DPAPI 保护。
- 表：`messages`（消息留痕）、`recalls`（撤回记录）、`sessions`（会话名称缓存）、`kv`（游标与元数据）。
- 未撤回消息默认保留 30 天，可配置；撤回记录保留至用户删除；设置页提供一键清空。

### 2.8 桌面壳与通知

- 主窗口 960×640，启动时隐藏，初始化完成后显示；关闭窗口即隐藏到托盘；单实例；开机自启为可选开关（写入当前用户启动项）。
- 托盘：图标、悬浮提示显示监控状态，菜单含“显示主窗口 / 暂停或恢复监控 / 退出”，左键单击显示主窗口。
- 提醒：自绘提醒窗口（无边框、置顶、不进任务栏、不抢焦点），定位在托盘附近的工作区，多条提醒纵向堆叠，约 6 秒自动消失，悬停暂停倒计时，点击打开主窗口并定位到对应记录。
- 前后端通信命令：`get_status`、`start_monitor`、`stop_monitor`、`scan_key`、`list_recalls`、`mark_read`、`delete_recall`、`get_settings`、`update_settings`、`clear_archive`、`run_diagnostics`；事件：`recall:new`、`status:changed`。
- 运行状态：空闲、待提取密钥、就绪、监控中、已暂停、异常。

### 2.9 性能与资源

- 空闲时只有一个 500 毫秒一次的文件属性检查，CPU 接近 0。
- 每轮工作：复制约 1 MB WAL 加两次索引范围查询，预期 50 毫秒以内。
- 内存扫描为一次性操作，峰值约一个 16 MB 分块加匹配开销，预计数秒完成并显示进度。
- 进程常驻内存预计 80 MB 左右，主要是 WebView。

### 2.10 安全与封号风险控制

- 不修改 QQ 安装目录任何文件；不注入、不 Hook、不写进程内存、不使用调试接口；不联网、不做协议登录。
- 对 QQ 数据只做字节级只读复制；绝不用 SQLite 打开 QQ 原库，不加锁、不写入、不重命名、不删除 `Tencent Files` 下任何内容。
- 所有产物都在 `%LOCALAPPDATA%\QQ-plus\`；除可选的开机自启外不写注册表。
- 日志与诊断不含聊天原文、密钥、完整号码；号码显示时保留前三位。
- 在首次运行向导与设置页如实说明：本方案消除的是三类已知检测面，无法承诺绝对不封号。

## 三、架构设计

```mermaid
flowchart TB
    subgraph QQ["QQ（只读，不触碰）"]
        P["QQ.exe 进程内存"]
        F["nt_msg.db / -wal"]
    end

    subgraph CORE["qqplus-core（Rust 纯逻辑库）"]
        K["keyfind 密钥提取"]
        S["snapshot 快照复制"]
        C["cipher 解密与形态探测"]
        SC["schema 表结构自省"]
        PR["proto / parser 正文解析"]
        M["monitor 轮询"]
        R["recall 撤回判定"]
        A["archive 加密归档"]
    end

    subgraph SHELL["Tauri 壳"]
        T["tray 托盘"]
        W["toast 提醒窗口"]
        CM["commands IPC 命令"]
        ST["state 状态与线程"]
    end

    subgraph UI["React 前端"]
        P1["向导"]
        P2["撤回时间线"]
        P3["设置"]
        P4["诊断"]
    end

    P -- "一次性只读扫描" --> K
    F -- "只读字节复制" --> S
    K --> C
    S --> C
    C --> SC --> PR
    M --> S
    PR --> R --> A
    R -- "recall:new" --> ST
    ST --> W
    ST --> T
    P1 --> CM
    P2 --> CM
    P3 --> CM
    P4 --> CM
    CM --> ST
    ST --> M
    ST --> A
```

数据流：WAL 变化触发一轮：刷新快照，解密打开副本，读取尾部窗口，新行写入归档，灰条或内容消失触发撤回判定，写入撤回记录并发送事件，壳层弹提醒并通知前端刷新。

## 四、目录结构

工作区 `e:/WorkSpace/QQ-plus` 当前为空，以下文件全部新建。

```
QQ-plus/
├─ package.json                      # [NEW] 前端脚本与依赖：vite、react、@tauri-apps/api、tailwindcss
├─ vite.config.ts                    # [NEW] 固定开发端口并 strictPort，供 Tauri devUrl 使用
├─ index.html                        # [NEW] 页面入口
├─ tsconfig.json                     # [NEW] TypeScript 配置
├─ components.json                   # [NEW] shadcn/ui 配置
├─ src/                              # [NEW] React 前端
│  ├─ main.tsx                       # [NEW] 挂载入口与全局样式
│  ├─ App.tsx                        # [NEW] 页面切换（时间线/设置/诊断）、向导判断、全局状态
│  ├─ lib/api.ts                     # [NEW] invoke 与事件监听封装，带类型的接口定义
│  ├─ lib/bridge.ts                  # [NEW] 浏览器预览用的接口模拟层，供界面截图验收
│  ├─ lib/format.ts                  # [NEW] 时间、号码脱敏、内容摘要
│  ├─ components/ui/                 # [NEW] shadcn/ui 生成的基础控件
│  ├─ components/TopNav.tsx          # [NEW] 顶部导航与监控状态胶囊
│  ├─ components/StatusBar.tsx       # [NEW] 底部状态栏
│  ├─ components/RecallCard.tsx      # [NEW] 撤回记录卡片与展开详情
│  ├─ pages/Wizard.tsx               # [NEW] 首次运行向导
│  ├─ pages/Timeline.tsx             # [NEW] 撤回时间线
│  ├─ pages/Settings.tsx             # [NEW] 设置
│  ├─ pages/Diagnostics.tsx          # [NEW] 诊断
│  ├─ pages/Toast.tsx                # [NEW] 提醒窗口页面
│  └─ styles/app.css                 # [NEW] 主题变量、时间线卡片与提醒窗样式、动效
├─ src-tauri/                        # [NEW] Tauri 2 壳
│  ├─ Cargo.toml                     # [NEW] 依赖 tauri（tray-icon、image-png）、插件、qqplus-core、windows
│  ├─ tauri.conf.json                # [NEW] 主窗口与提醒窗口配置、NSIS 打包、应用标识
│  ├─ capabilities/default.json      # [NEW] 窗口权限：core:default、autostart、opener
│  ├─ icons/                         # [NEW] 应用图标与托盘图标
│  └─ src/
│     ├─ main.rs                     # [NEW] 程序入口
│     ├─ lib.rs                      # [NEW] 注册插件、状态、命令，创建托盘
│     ├─ commands.rs                 # [NEW] 全部 IPC 命令实现
│     ├─ state.rs                    # [NEW] 应用状态、监控线程、命令通道、状态广播
│     ├─ tray.rs                     # [NEW] 托盘图标、菜单、悬浮提示
│     └─ toast_window.rs             # [NEW] 提醒窗口：定位、堆叠、定时消失、点击聚焦
├─ crates/core/                      # [NEW] qqplus-core，不依赖 Tauri
│  ├─ Cargo.toml                     # [NEW] rusqlite（SQLCipher）、windows、serde、regex、chrono
│  ├─ examples/diag.rs               # [NEW] 脱敏诊断：对本机真实库验证全链路，只输出结构信息
│  ├─ tests/fixture.rs               # [NEW] 合成加密库夹具与端到端测试
│  └─ src/
│     ├─ lib.rs                      # [NEW] 模块导出
│     ├─ error.rs                    # [NEW] 错误类型，附用户可读的处理建议
│     ├─ paths.rs                    # [NEW] 账号发现、QQ 版本与安装路径探测、应用数据目录
│     ├─ keyfind.rs                  # [NEW] 只读内存扫描与盐值交叉验证
│     ├─ secret.rs                   # [NEW] DPAPI 加解密与密钥缓存
│     ├─ snapshot.rs                 # [NEW] 快照复制、头部剥离、WAL 盐校验与重试
│     ├─ cipher.rs                   # [NEW] SQLCipher 打开与多密钥形态探测
│     ├─ schema.rs                   # [NEW] 表结构自省与尾部窗口查询
│     ├─ proto.rs                    # [NEW] 极简 Protobuf wire 解码
│     ├─ model.rs                    # [NEW] 核心数据契约
│     ├─ parser.rs                   # [NEW] 正文解析、灰条与撤回提示解析
│     ├─ recall.rs                   # [NEW] 多信号撤回判定
│     ├─ archive.rs                  # [NEW] 加密归档库读写与过期清理
│     ├─ monitor.rs                  # [NEW] 轮询循环、变化检测、退避
│     └─ config.rs                   # [NEW] 用户设置读写
├─ README.md                         # [NEW] 原理、安全边界、使用说明、常见问题
└─ .gitignore                        # [NEW] 排除构建产物与本地配置
```

## 五、关键代码结构

核心数据契约，前后端共用同一份语义：

```rust
// crates/core/src/model.rs
pub enum MonitorState { Idle, NeedKey, Ready, Monitoring, Paused, Error }

pub enum SessionKind { Group, Private }
pub enum Confidence { Exact, Inferred, Unknown }

pub enum RecalledContent {
    Text(String),
    Image { file_name: Option<String>, local_path: Option<String> },
    Video { file_name: Option<String> },
    File { file_name: Option<String>, size: Option<i64> },
    Sticker { label: Option<String> },
    Other { label: String },
}

pub struct RecallEvent {
    pub id: i64,
    pub session_kind: SessionKind,
    pub session_id: String,
    pub session_name: Option<String>,
    pub sender_id: String,
    pub sender_name: Option<String>,
    pub content: RecalledContent,
    pub sent_at: i64,
    pub recalled_at: i64,
    pub recaller_id: Option<String>,
    pub confidence: Confidence,
    pub tip_text: Option<String>,
}
```

对 QQ 数据的唯一接触点，只允许只读复制：

```rust
// crates/core/src/snapshot.rs
pub struct NtDbPaths { pub db: PathBuf, pub wal: PathBuf }

pub struct SnapshotPaths { pub db: PathBuf, pub wal: PathBuf }

pub struct RefreshReport {
    pub full_copy: bool,        // 本轮是否重新复制了主库
    pub retries: u32,           // 一致性重试次数
    pub wal_bytes: u64,
}

/// 刷新副本。force_full 为 true 时强制重新复制主库。
/// 本模块只允许以只读方式打开源文件，禁止任何写入、加锁与重命名。
pub fn refresh(src: &NtDbPaths, dst: &SnapshotPaths, force_full: bool)
    -> Result<RefreshReport, CoreError>;
```

## 六、实施注意事项

- 只读保证：`keyfind` 的访问掩码与 `snapshot` 的打开方式各加一条单测断言；代码评审时确认 `crates/core` 内不存在写内存、远程线程、调试附加、以 SQLite 打开原库的调用。
- 一致性：快照复制前后比对源文件大小与修改时间，复制后核对副本 WAL 盐；次信号判定前强制全量刷新并复查。
- 性能：只在 WAL 变化时工作；尾部窗口固定 300 行并可按需扩大；归档写入按批提交；单次打开副本后立即关闭。
- 日志：使用 tracing 输出到 `%LOCALAPPDATA%\QQ-plus\logs\`，按大小滚动；只记录状态、耗时、错误类别与计数，不记录聊天原文、密钥和完整号码。
- 错误处理：所有错误归一为 `CoreError`，带用户可读建议；监控线程出错退避并把状态广播到界面，绝不让后台线程 panic 导致退出。
- 影响范围：所有产物位于 `%LOCALAPPDATA%\QQ-plus\`；不改动 QQ 目录、不改系统配置；卸载时提供“清除全部数据”。
- 分发：固定 x64 构建；SQLCipher 与 OpenSSL 静态链接；国内网络下配置 crates 与 npm 镜像。

## 七、环境准备（需用户授权，会改动系统）

本机当前缺少以下组件，第一步需要安装：

- Visual Studio 2022 Build Tools，勾选“使用 C++ 的桌面开发”与 Windows SDK，约 3 到 6 GB，需要管理员权限。
- Rustup（stable，msvc 工具链）。
- Strawberry Perl 与 NASM，用于从源码编译 OpenSSL。
- 可选：配置 rsproxy 或清华 crates 镜像、npmmirror，加速依赖下载。
备选：若不希望安装上述组件，可改用 C#（.NET 8 + WPF），只需 .NET SDK 与预编译 SQLCipher；请在该步骤前告知。

## 八、测试与验收

- 单元测试：Protobuf 编解码往返；灰条与撤回提示解析（合成 XML 与 JSON 样本）；尾部窗口差分；头部剥离；按 NTQQ 参数生成的加密夹具端到端解密；访问掩码断言；DPAPI 往返（仅 Windows）。
- 本机集成：运行脱敏诊断，确认 9.9.36 上密钥命中、解密成功、表与列可读、尾部窗口可查；过程中 QQ 保持正常运行。此为继续或调整方案的检查点。
- 端到端验收：

1. 安装包可安装并启动，托盘常驻，关闭窗口不退出。
2. 一键提取密钥成功；之后重启 QQ 与本工具不再读取内存。
3. 用另一个账号发送并撤回消息，在一个检查间隔加 2 秒内弹出提醒，时间线出现完整记录。
4. 工具运行前后 QQ 安装目录文件哈希一致。
5. 本工具进程没有任何网络连接。
6. 搜索、筛选、标记已读、删除、清空归档、暂停与恢复均可用。

## 九、风险与对策

- QQ 9.9.36 与参考项目的 9.9.35 可能存在差异：多密钥形态探测、运行时表结构自省、诊断页与脱敏报告。
- 撤回灰条精确结构未核实：多模式解析加回退规则，并在本机采样校准。
- 原消息被撤回后内容可能被清空：采用先归档后比对，不依赖原库保留内容。
- 读取其他进程内存可能触发个别安全软件提示：仅由用户手动触发一次，并在界面提前说明。
- 环境安装体量大且需管理员权限：在计划中显式告知，并提供 C# 备选。
- OpenSSL 源码编译依赖 Perl 与 NASM：备选为安装预编译 OpenSSL 并指定目录，改用非内置 OpenSSL 的特性。
- 昵称与群名解析需要额外的库：作为后续增强，本期未解析时显示号码，不阻塞主线。

## 设计定位

桌面工具，Windows 平台，窗口 960×640。整体气质：沉稳、可信、安静。深色石墨底与薄荷青主色传达“安全、留存”，琥珀色只用于“被撤回”这一核心信息。界面以信息密度适中的卡片和清晰的分组层级为主，避免装饰性噪音。支持跟随系统深浅色。

## 页面规划（共 5 屏）

### 屏 1：首次运行向导（窗口 720×520）

- 顶部品牌栏：产品名、步骤指示（检测 QQ、提取密钥、完成），当前步骤高亮。
- 安全说明卡：三条承诺（不改 QQ 文件、不注入进程、不联网），下方细字说明无法承诺绝对不封号。
- 环境检测区：QQ 版本、程序路径、发现账号数（号码脱敏），每项带状态点与说明。
- 提取密钥区：主按钮“一键提取密钥”，点击后显示扫描进度；成功或失败原因与建议就地展示。
- 底部操作栏：上一步、下一步、完成；完成后显示“监控已开启”并可打开主窗口。

### 屏 2：撤回时间线（主页面）

- 顶部导航栏：产品标识、页面切换（时间线、设置、诊断）、监控状态胶囊（可点击暂停或恢复）、搜索框。
- 筛选行：全部/群聊/私聊分段控件，未读开关，会话下拉。
- 时间线列表：按日期分组且日期标签吸顶；卡片含会话名与类型徽标、发送者、原文引用块或媒体占位、撤回时间与撤回者、置信度标签；悬停显示复制、标记已读、删除；点击展开详情。
- 底部状态栏：当前账号（脱敏）、密钥状态、上次检查时间、已归档条数、版本号。

### 屏 3：设置

- 顶部导航栏：与时间线一致。
- 通用区：开机自启、关闭窗口即最小化到托盘。
- 监控区：账号选择、检查间隔滑块、启动后自动开始监控。
- 提醒区：启用提醒、免打扰时段、是否在提醒中显示原文。
- 数据区：未撤回消息保留天数、清空归档（二次确认）、打开数据目录。
- 关于与安全区：版本、原理说明、重新提取密钥；底部状态栏同上。

### 屏 4：诊断

- 顶部导航栏：与时间线一致。
- 环境区：QQ 版本与路径、本工具版本、系统版本。
- 账号与密钥区：账号列表（脱敏）、库路径、密钥状态、命中形态、最近校验时间。
- 表结构区：表名、列名、行数，只读结构信息。
- 运行统计区：上次检查耗时、快照刷新次数、近期错误列表。
- 操作区：复制脱敏报告、导出 JSON、重新检测；底部状态栏同上。

### 屏 5：提醒窗口（360×120）

- 会话名与发送者一行，类型徽标在其左。
- 被撤回原文两行省略，媒体消息显示类型与文件名。
- 底部细字显示撤回时间，细进度条表示剩余 6 秒；悬停暂停，点击打开主窗口。

## Agent Extensions

### Skill

- **agent-browser**
- 用途：前端界面完成后，在 Vite 开发页面上通过接口模拟层打开向导、时间线、设置、诊断与提醒窗，截图检查布局、深浅色、空状态与交互反馈。
- 预期结果：得到各页面截图并据此修正视觉与交互问题；它不连接 Tauri 壳，真实数据链路由端到端验收覆盖。