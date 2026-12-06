//! Live diagnosis for "a message was revoked but nothing happened".
//!
//! Takes a private snapshot (separate from the one the running app uses),
//! looks at the newest rows of every message table, replays exactly the
//! decision the monitor makes for each revoke notice, and shows what the
//! archive holds. Prints structure only: times, types, counts and booleans —
//! never message text, names or account numbers.
//!
//! Usage:
//!   cargo run -p qq-safe-anti-recall-core --example probe -- [--rows N] [--show N]
//!
//!   --rows N   how many newest rows to read per table (default 400)
//!   --show N   how many of them to print (default 25)
//!   --layout   instead, report indexes and how row ids relate to time

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use qq_safe_anti_recall_core::archive::{Archive, ArchivedMessage, RecallFilter};
use qq_safe_anti_recall_core::cipher;
use qq_safe_anti_recall_core::model::{mask_id, RecalledContent, SessionKind};
use qq_safe_anti_recall_core::parser::{self, ParsedMessage, Segment};
use qq_safe_anti_recall_core::paths::AppPaths;
use qq_safe_anti_recall_core::poll::now_secs;
use qq_safe_anti_recall_core::proto;
use qq_safe_anti_recall_core::revoke;
use qq_safe_anti_recall_core::schema;
use qq_safe_anti_recall_core::setup;
use qq_safe_anti_recall_core::snapshot::{self, NtDbPaths, SnapshotPaths, SnapshotState};
use qq_safe_anti_recall_core::{config, recall};

fn arg(args: &[String], name: &str, default: usize) -> usize {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Relative time, so rows can be matched against what the user just did.
fn ago(timestamp: Option<i64>, now: i64) -> String {
    match timestamp {
        Some(t) if now >= t => match now - t {
            s if s < 120 => format!("{s} 秒前"),
            s if s < 7200 => format!("{} 分钟前", s / 60),
            s => format!("{} 小时前", s / 3600),
        },
        Some(t) => format!("{} 秒后", t - now),
        None => "无时间".into(),
    }
}

/// Segment category only; never the payload.
fn segment_kind(seg: &Segment) -> &'static str {
    match seg {
        Segment::Text { .. } => "文本",
        Segment::Image { .. } => "图片",
        Segment::Video { .. } => "视频",
        Segment::File { .. } => "文件",
        Segment::Sticker { .. } => "表情",
        Segment::Voice { .. } => "语音",
        Segment::Reply { .. } => "引用",
        Segment::GrayTip { .. } => "灰条",
        Segment::Other { .. } => "其他",
    }
}

fn content_kind(c: &RecalledContent) -> &'static str {
    match c {
        RecalledContent::Text { .. } => "文本",
        RecalledContent::Image { .. } => "图片",
        RecalledContent::Video { .. } => "视频",
        RecalledContent::File { .. } => "文件",
        RecalledContent::Sticker { .. } => "表情",
        RecalledContent::Other { .. } => "其他",
        RecalledContent::NotArchived { .. } => "未归档",
    }
}

/// Last digits of a row key: enough to tell rows apart, meaningless on their own.
fn tail(key: i64) -> i64 {
    key.rem_euclid(1_000_000)
}

fn direction(m: &ParsedMessage) -> &'static str {
    match m.numbers.get("40013") {
        Some(1) => "发出",
        Some(0) => "收到",
        _ => "未知",
    }
}

/// How the monitor arrived at the message it picked, in words.
fn explain(found: &ArchivedMessage, tip: &revoke::RevokeTip, gone: &[ArchivedMessage]) -> String {
    if found.row_key == 0 {
        "来自提示内嵌的原文".to_string()
    } else if gone.iter().any(|g| g.row_key == found.row_key) {
        format!("归档中已消失的那一行（行键末6位 {}）", tail(found.row_key))
    } else if recall::references_message(found, tip) {
        format!("按引用命中的归档消息（行键末6位 {}）", tail(found.row_key))
    } else {
        format!("按“最近一条”推测的归档消息（行键末6位 {}）", tail(found.row_key))
    }
}

fn report_archive(archive: &Archive, show_n: usize, now: i64) {
    match archive.counts() {
        Ok((messages, recalls)) => println!("归档库：消息 {messages} 条，撤回记录 {recalls} 条"),
        Err(e) => println!("归档库统计失败：{e}"),
    }

    // End-to-end evidence that image bytes were copied and their paths stored.
    let kept = |c: &RecalledContent| matches!(c, RecalledContent::Image { local_path: Some(p), .. } if !p.is_empty());
    let archived = archive.recent_messages(5_000).unwrap_or_default();
    let images = archived.iter().filter(|m| matches!(m.content, RecalledContent::Image { .. })).count();
    println!(
        "归档图片：{images} 条，其中 {} 条已保全原图",
        archived.iter().filter(|m| kept(&m.content)).count()
    );
    let events = archive.list_recalls(&RecallFilter { limit: 5_000, ..Default::default() }).unwrap_or_default();
    let recall_images = events.iter().filter(|e| matches!(e.content, RecalledContent::Image { .. })).count();
    println!(
        "撤回记录里的图片：{recall_images} 条，其中 {} 条已保全原图",
        events.iter().filter(|e| kept(&e.content)).count()
    );

    let recent: Vec<ArchivedMessage> = archive.recent_messages(show_n).unwrap_or_default();
    println!("\n最近归档的 {} 条消息（不显示内容）：", recent.len());
    for m in &recent {
        let has_recall = archive.recall_exists_for_message(&m.account, &m.src_table, m.row_key).unwrap_or(false);
        println!(
            "  {} 表={:<15} 行键末6位={:<6} 发送于 {:<9} 灰条={} 空正文={} 含“撤回”={} 已有撤回记录={has_recall}",
            mask_id(&m.account),
            m.src_table,
            tail(m.row_key),
            ago(Some(m.sent_at), now),
            m.is_notice,
            m.is_empty(),
            m.text.contains("撤回")
        );
    }

    let recalls = archive.list_recalls(&RecallFilter { limit: 10, ..Default::default() }).unwrap_or_default();
    println!("\n最近的撤回记录（{} 条）：", recalls.len());
    for r in &recalls {
        println!(
            "  #{} 撤回于 {:<9} 会话={:?} 置信度={:?} 内容={} 有发送者名={} 有撤回者名={} 提示语={}字",
            r.id,
            ago(Some(r.recalled_at), now),
            r.session_kind,
            r.confidence,
            content_kind(&r.content),
            r.sender_name.is_some(),
            r.recaller_name.is_some(),
            r.tip_text.as_ref().map(|t| t.chars().count()).unwrap_or(0)
        );
    }
}

/// Quote a table name for SQL. Names come from `sqlite_master`.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Newest rows by timestamp, next to the newest by row id.
fn report_newest_by_time(conn: &rusqlite::Connection, table: &schema::TableInfo, rows_n: usize, now: i64) {
    let table = ident(&table.name);
    let sql = format!("SELECT rowid, \"40011\", \"40050\" FROM {table} ORDER BY \"40050\" DESC LIMIT 5");
    let Ok(mut stmt) = conn.prepare(&sql) else { return };
    let rows: Vec<(i64, Option<i64>, Option<i64>)> = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?)))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    if rows.is_empty() {
        return;
    }
    print!("  按时间戳排序的最新几行：");
    for (key, kind, at) in &rows {
        print!("(类型 {:?}，{}，行键末6位 {}) ", kind, ago(*at, now), tail(*key));
    }
    println!();
    let recent: i64 = conn
        .query_row(&format!("SELECT count(*) FROM {table} WHERE \"40050\" > ?1"), [now - 3600], |r| r.get(0))
        .unwrap_or(0);
    let in_window: i64 = conn
        .query_row(
            &format!("SELECT count(*) FROM (SELECT rowid, \"40050\" FROM {table} ORDER BY rowid DESC LIMIT ?1) WHERE \"40050\" > ?2"),
            [rows_n as i64, now - 3600],
            |r| r.get(0),
        )
        .unwrap_or(0);
    println!("  最近一小时共有 {recent} 行；其中落在“最大 rowid 的前 {rows_n} 行”窗口里的只有 {in_window} 行");
}

fn plan(conn: &rusqlite::Connection, label: &str, sql: &str) {
    let Ok(mut stmt) = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")) else { return };
    let rows: Vec<String> = stmt.query_map([], |r| r.get::<_, String>(3)).map(|rows| rows.flatten().collect()).unwrap_or_default();
    println!("    {label}: {}", rows.join(" | "));
}

fn timed<T>(label: &str, run: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let out = run();
    println!("    {label}: {} 毫秒", started.elapsed().as_millis());
    out
}

fn one(conn: &rusqlite::Connection, sql: &str, params: &[i64]) -> i64 {
    conn.query_row(sql, rusqlite::params_from_iter(params.iter()), |r| r.get::<_, i64>(0)).unwrap_or(-1)
}

/// Indexes, and whether row ids can stand in for time in this table.
fn report_layout(conn: &rusqlite::Connection, table: &schema::TableInfo, now: i64) {
    let t = ident(&table.name);
    let hour_ago = now - 3600;
    println!("\n  -- 表 {}：索引与 id 分布 --", table.name);

    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA index_list({t})")) else { return };
    let index_names: Vec<String> = stmt.query_map([], |r| r.get::<_, String>(1)).map(|rows| rows.flatten().collect()).unwrap_or_default();
    drop(stmt);
    for name in &index_names {
        let columns: Vec<String> = conn
            .prepare(&format!("PRAGMA index_info({})", ident(name)))
            .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(2))?.collect())
            .unwrap_or_default();
        if !columns.is_empty() {
            println!("    索引 {}({})", name.replace(&table.name, "…"), columns.join(","));
        }
    }

    let rows_hour = one(conn, &format!("SELECT count(*) FROM {t} WHERE \"40050\" > ?1"), &[hour_ago]);
    let sessions_hour = one(conn, &format!("SELECT count(DISTINCT \"40027\") FROM {t} WHERE \"40050\" > ?1"), &[hour_ago]);
    let pairs_hour = one(conn, &format!("SELECT count(*) FROM (SELECT DISTINCT \"40027\", \"40021\" FROM {t} WHERE \"40050\" > ?1)"), &[hour_ago]);
    let keys_all = one(conn, &format!("SELECT count(DISTINCT \"40027\") FROM {t}"), &[] as &[i64]);
    println!("    最近一小时 {rows_hour} 行，分布在 {sessions_hour} 个 40027 值下（(40027,40021) 组合 {pairs_hour} 个）；全表共 {keys_all} 个 40027 值");
    if rows_hour <= 0 {
        return;
    }

    // Does a larger row id mean a newer row, inside one 40027 value?
    let mut violations = 0i64;
    let mut checked = 0usize;
    let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT \"40027\", min(rowid), min(\"40050\") FROM {t} WHERE \"40050\" > ?1 GROUP BY \"40027\""
    )) else { return };
    let groups: Vec<(i64, i64, i64)> = stmt
        .query_map([hour_ago], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    drop(stmt);
    for (key, min_rowid, min_ts) in groups.iter().take(60) {
        checked += 1;
        violations += one(
            conn,
            &format!("SELECT count(*) FROM {t} WHERE \"40027\" = ?1 AND \"40050\" < ?2 AND rowid > ?3"),
            &[*key, *min_ts, *min_rowid],
        );
    }
    println!("    同一 40027 值下“rowid 更大 = 时间更新”的检查：检查 {checked} 个值，违反 {violations} 行");

    // What would queries that follow time or conversation cost?
    plan(conn, "按时间倒序", &format!("SELECT rowid FROM {t} ORDER BY \"40050\" DESC LIMIT 400"));
    let n = timed("按时间倒序取 400 行耗时", || one(conn, &format!("SELECT count(*) FROM (SELECT rowid FROM {t} ORDER BY \"40050\" DESC LIMIT 400)"), &[] as &[i64]));
    println!("      取到 {n} 行");
    let since = now - 30;
    plan(conn, "只取最近一段时间", &format!("SELECT rowid FROM {t} WHERE \"40050\" >= {since} ORDER BY \"40050\" DESC LIMIT 400"));
    let n = timed("按时间范围取行耗时", || one(conn, &format!("SELECT count(*) FROM (SELECT rowid FROM {t} WHERE \"40050\" >= ?1 ORDER BY \"40050\" DESC LIMIT 400)"), &[since]));
    println!("      取到 {n} 行");
    let Some((key, min_rowid, _)) = groups.first().copied() else { return };
    plan(conn, "按会话取新行", &format!("SELECT rowid FROM {t} WHERE \"40027\" = {key} AND rowid > {min_rowid} ORDER BY rowid DESC LIMIT 50"));
    let n = timed("按会话取新行耗时", || one(conn, &format!("SELECT count(*) FROM (SELECT rowid FROM {t} WHERE \"40027\" = ?1 AND rowid > ?2 ORDER BY rowid DESC LIMIT 50)"), &[key, 0]));
    println!("      取到 {n} 行");
    plan(conn, "各会话最大 rowid", &format!("SELECT \"40027\", max(rowid) FROM {t} GROUP BY \"40027\""));
    let n = timed("各会话最大 rowid 耗时", || one(conn, &format!("SELECT count(*) FROM (SELECT \"40027\", max(rowid) FROM {t} GROUP BY \"40027\")"), &[] as &[i64]));
    println!("      得到 {n} 组");
}

/// Rows of one conversation, newest first by time. Groups are keyed by the
/// numeric 40027 (indexed); private chats by the text 40021.
fn rows_of_conversation(conn: &rusqlite::Connection, table: &schema::TableInfo, msg: &ParsedMessage, limit: i64) -> Vec<schema::RawRow> {
    let t = ident(&table.name);
    if table.kind == SessionKind::Group {
        let Some(key) = msg.numbers.get("40027").copied() else { return Vec::new() };
        load(conn, table, &format!("SELECT rowid AS __key, * FROM {t} WHERE \"40027\" = ?1 ORDER BY \"40050\" DESC LIMIT ?2"), rusqlite::params![key, limit])
    } else {
        let Some(session) = msg.session_id.clone() else { return Vec::new() };
        load(conn, table, &format!("SELECT rowid AS __key, * FROM {t} WHERE CAST(\"40021\" AS TEXT) = ?1 ORDER BY \"40050\" DESC LIMIT ?2"), rusqlite::params![session, limit])
    }
}

/// Length of a number in digits, 0 for `None`.
fn digits(v: Option<i64>) -> usize {
    v.map(|n| n.unsigned_abs().to_string().len()).unwrap_or(0)
}

/// What kind of value a column holds, from the newest rows: the most common
/// digit count, and how it relates to the timestamp column.
fn report_columns(rows: &[ParsedMessage]) {
    for col in ["40002", "40003", "40058", "40027"] {
        let mut lengths: Vec<usize> = rows.iter().map(|m| digits(m.numbers.get(col).copied())).collect();
        lengths.sort_unstable();
        let mode = lengths.get(lengths.len() / 2).copied().unwrap_or(0);
        println!("    列 {col}：最新 {} 行中位位数 {mode}", rows.len());
    }
    let near = rows.iter().filter(|m| match (m.numbers.get("40058"), m.timestamp) {
        (Some(a), Some(b)) => (a - b).abs() <= 5,
        _ => false,
    }).count();
    println!("    40058 与时间列 40050 相差不超过 5 秒的行：{near}/{}", rows.len());
}

/// Is "larger key means newer row" true inside every conversation?
const SEGMENT: u32 = 40800;
/// Fields holding small type codes; their values are safe to print as numbers.
const CODE_FIELDS: &[u32] = &[40010, 45002, 45003, 47702, 47711, 47712];

/// Field-level layout of one content segment: numbers, sizes and type codes only.
fn segment_fields(seg: &proto::Message) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (no, v) in seg.iter() {
        let shape = match v {
            proto::WireValue::Varint(n) if CODE_FIELDS.contains(no) && n.unsigned_abs() < 1000 => format!("{no}={n}"),
            proto::WireValue::Varint(n) => format!("{no}={}位", n.unsigned_abs().to_string().len()),
            proto::WireValue::Fixed64(_) => format!("{no}=fixed64"),
            proto::WireValue::Fixed32(_) => format!("{no}=fixed32"),
            proto::WireValue::Bytes(b) => match std::str::from_utf8(b) {
                Ok(s) => format!("{no}=文本{}字", s.chars().count()),
                Err(_) => format!("{no}=二进制{}字节", b.len()),
            },
        };
        parts.push(shape);
        // A notice keeps the revoked message, if at all, one level down in 47710.
        if let (47710, proto::WireValue::Bytes(b)) = (*no, v) {
            if std::str::from_utf8(b).is_err() {
                let inner = proto::Message::decode(b);
                if !inner.is_empty() {
                    parts.push(format!("[47710 内嵌: {}]", segment_fields(&inner)));
                }
            }
        }
    }
    parts.join(" ")
}

/// Look through the QQ picture cache (by month/Ori|Thumb) for a file name
/// carried by a message. Returns relative labels and sizes, never contents.
fn find_cache(pic: &Path, name: &str) -> Vec<(String, u64)> {
    if name.is_empty() || !pic.is_dir() {
        return Vec::new();
    }
    // The database stores an upper-case MD5, the cache uses lower-case.
    let lower = name.to_ascii_lowercase();
    let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
    let mut out = Vec::new();
    let Ok(months) = std::fs::read_dir(pic) else { return out };
    for month in months.flatten() {
        for sub in ["Ori", "Thumb"] {
            let Ok(entries) = std::fs::read_dir(month.path().join(sub)) else { continue };
            for entry in entries.flatten() {
                let f = entry.file_name().to_string_lossy().into_owned();
                let f_lower = f.to_ascii_lowercase();
                if f_lower == lower || f_lower.starts_with(stem) {
                    let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push((format!("{sub}/{f}"), len));
                    if out.len() >= 4 {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// Can image messages be located on disk before QQ revokes them?
fn report_media(conn: &rusqlite::Connection, table: &schema::TableInfo, account: &str, now: i64) {
    let rows = rows_since(conn, table, now - 14 * 86400, 400);
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let pic = PathBuf::from(home)
        .join("Documents")
        .join("Tencent Files")
        .join(account)
        .join("nt_qq")
        .join("nt_data")
        .join("Pic");
    println!("  表 {}：图片缓存根存在={}", table.name, pic.is_dir());
    let (mut total, mut with_path, mut path_exists, mut matched, mut shown) = (0, 0, 0, 0, 0);
    for row in &rows {
        let m = parser::parse_row(account, table, row);
        for seg in &m.segments {
            let Segment::Image { file_name, local_path } = seg else { continue };
            total += 1;
            let name = file_name.as_deref().unwrap_or("");
            let lp = local_path.as_deref();
            if lp.is_some() {
                with_path += 1;
            }
            if lp.map(Path::new).is_some_and(|p| p.is_file()) {
                path_exists += 1;
            }
            let hits = find_cache(&pic, name);
            if !hits.is_empty() {
                matched += 1;
            }
            if shown < 6 {
                let prefix: String = name.chars().take(8).collect();
                let path_shape = lp
                    .map(|p| format!("{}字符/{}", p.len(), if p.contains(':') { "绝对" } else { "相对" }))
                    .unwrap_or_else(|| "无".into());
                let hit_text = hits
                    .iter()
                    .map(|(label, len)| format!("{label}:{len}B"))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!(
                    "    图片 #{}：文件名 {} 字符 / 前缀 {}，本地路径 {}，缓存命中 [{}]",
                    shown + 1, name.len(), prefix, path_shape, hit_text
                );
                shown += 1;
            }
        }
    }
    println!(
        "  最近两周图片段 {total} 个：有本地路径 {with_path}，路径文件仍存在 {path_exists}，缓存目录可匹配 {matched}"
    );
}

/// Field structure of every row from the last few minutes, to see what the
/// user's own actions leave behind. No content is printed.
fn report_recent_fields(conn: &rusqlite::Connection, table: &schema::TableInfo, account: &str, since: i64, now: i64) {
    let rows = rows_since(conn, table, since, 80);
    println!("  最近 {} 分钟内的 {} 行（字段结构，不含内容）：", (now - since) / 60, rows.len());
    for row in rows.iter().rev() {
        let m = parser::parse_row(account, table, row);
        let segments: Vec<String> = match row.cells.get("40800") {
            Some(schema::Cell::Blob(body)) => proto::Message::decode(body)
                .all(SEGMENT)
                .filter_map(|v| v.as_bytes())
                .map(|b| segment_fields(&proto::Message::decode(b)))
                .collect(),
            _ => vec!["（无正文）".to_string()],
        };
        println!(
            "    行键末6位={:<6} 类型 {:<2} {} {:<10} | {}",
            tail(m.row_key),
            m.msg_type.map(|t| t.to_string()).unwrap_or_else(|| "无".into()),
            direction(&m),
            ago(m.timestamp, now),
            segments.join(" ‖ ")
        );
    }
}

/// The newest rows of every conversation, by the per-conversation 40058 cursor.
fn report_newest_per_conversation(conn: &rusqlite::Connection, table: &schema::TableInfo, account: &str, per: i64, since: i64, now: i64) {
    let t = ident(&table.name);
    let Ok(mut stmt) = conn.prepare(&format!("SELECT DISTINCT \"40027\" FROM {t}")) else { return };
    let conversations: Vec<i64> = stmt.query_map([], |r| r.get::<_, i64>(0)).map(|rows| rows.flatten().collect()).unwrap_or_default();
    drop(stmt);
    let (mut shown, mut notices) = (0usize, 0usize);
    for key in &conversations {
        let rows = load(
            conn,
            table,
            &format!("SELECT rowid AS __key, * FROM {t} WHERE \"40027\" = ?1 ORDER BY \"40058\" DESC LIMIT ?2"),
            rusqlite::params![key, per],
        );
        for row in rows {
            let m = parser::parse_row(account, table, &row);
            if m.timestamp.is_none_or(|ts| ts < since) {
                continue;
            }
            shown += 1;
            let is_notice = revoke::analyze(&m).is_some();
            notices += is_notice as usize;
            println!(
                "    类型 {:<2} {} {:<10} 段={:?} 含“撤回”={} 识别为撤回提示={is_notice}",
                m.msg_type.map(|t| t.to_string()).unwrap_or_else(|| "无".into()),
                direction(&m),
                ago(m.timestamp, now),
                m.segments.iter().map(segment_kind).collect::<Vec<_>>(),
                m.text_fields.iter().any(|s| s.contains("撤回"))
            );
        }
    }
    println!("    {} 个会话；最近一段时间内有 {shown} 行，其中被识别为撤回提示的 {notices} 行", conversations.len());
}

/// What the recall the user just did left behind in the table.
fn report_recalls(archive: &Archive, conn: &rusqlite::Connection, account: &str, table: &schema::TableInfo, recent: &[ParsedMessage], now: i64) {
    let mut by_content_id: HashMap<i64, &ParsedMessage> = HashMap::new();
    for m in recent {
        for id in &m.content_ids {
            by_content_id.entry(*id).or_insert(m);
        }
    }
    let archived: Vec<ArchivedMessage> = archive.recent_messages(5000).unwrap_or_default();
    let mut shown = 0;
    for m in recent.iter().rev() {
        let Some(tip) = revoke::analyze(m) else { continue };
        if shown >= 6 {
            break;
        }
        shown += 1;
        let refs: Vec<i64> = tip.references.iter().map(|(_, v)| *v).collect();
        println!(
            "  撤回提示（{}，{}，类型 {:?}）：引用 {} 个，内嵌原文={}，有撤回者名={}，有原发送者名={}，提示语={}字",
            ago(m.timestamp, now),
            direction(m),
            m.msg_type,
            refs.len(),
            tip.embedded.as_ref().map(segment_kind).unwrap_or("无"),
            tip.operator_name.is_some(),
            tip.target_name.is_some(),
            tip.tip_text.as_ref().map(|t| t.chars().count()).unwrap_or(0)
        );
        let conversation: Vec<ParsedMessage> =
            rows_of_conversation(conn, table, m, 20000).iter().map(|r| parser::parse_row(account, table, r)).collect();
        for r in &refs {
            // The notice carries its own 45001, so never match it against itself.
            let found = by_content_id
                .get(r)
                .copied()
                .filter(|f| f.row_key != m.row_key)
                .or_else(|| conversation.iter().find(|c| c.row_key != m.row_key && c.content_ids.contains(r)));
            match found {
                Some(found) => println!(
                    "    引用能对上会话内另一行的内容标识：原消息仍在表中（{}，类型 {:?}，方向 {}）",
                    ago(found.timestamp, now), found.msg_type, direction(found)
                ),
                None => println!("    引用对不上会话内其它任何一行（共对照 {} 行）：原消息已不在表中", conversation.len()),
            }
            if let Some(kept) = archived.iter().find(|a| a.content_ids.contains(r)) {
                println!("      归档里留有原消息（发送于 {}）", ago(Some(kept.sent_at), now));
            } else {
                println!("      归档里没有原消息");
            }
        }
        // What the monitor would record for this notice, end to end.
        match recall::resolve_tip(m, &tip, archive, &[]) {
            Ok(resolution) => println!(
                "    实际判定：置信度 {:?}，内容 {}，能定位到消息 {}",
                resolution.confidence,
                resolution.message.as_ref().map(|x| content_kind(&x.content)).unwrap_or("无"),
                resolution.message.is_some()
            ),
            Err(e) => println!("    实际判定出错：{e}"),
        }
    }
    if shown == 0 {
        println!("  这段时间里没有识别到撤回提示");
    }
}

fn secs_ago(timestamp: Option<i64>, now: i64) -> String {
    match timestamp {
        Some(t) => format!("{} 秒前", now - t),
        None => "无时间".into(),
    }
}

/// Field structure of every row in a time window, with the ordinary incoming
/// text and images folded into a count. Used to see what one specific action
/// (a message sent and revoked) leaves behind.
fn report_window(conn: &rusqlite::Connection, table: &schema::TableInfo, account: &str, window: (i64, i64), now: i64) {
    let t = ident(&table.name);
    let (since, until) = (now - window.0 * 60, now - window.1 * 60);
    let rows = load(
        conn,
        table,
        &format!("SELECT rowid AS __key, * FROM {t} WHERE \"40050\" >= ?1 AND \"40050\" <= ?2 ORDER BY \"40050\""),
        rusqlite::params![since, until],
    );
    println!("\n  -- 表 {}：{} 到 {} 分钟前，共 {} 行 --", table.name, window.0, window.1, rows.len());
    let mut folded = 0usize;
    for row in rows {
        let m = parser::parse_row(account, table, &row);
        let ordinary_incoming = m.msg_type == Some(2)
            && m.numbers.get("40013") == Some(&0)
            && m.segments.iter().all(|s| matches!(s, Segment::Text { .. } | Segment::Image { .. }));
        if ordinary_incoming {
            folded += 1;
            continue;
        }
        let segments: Vec<String> = match row.cells.get("40800") {
            Some(schema::Cell::Blob(body)) => proto::Message::decode(body)
                .all(SEGMENT)
                .filter_map(|v| v.as_bytes())
                .map(|b| segment_fields(&proto::Message::decode(b)))
                .collect(),
            _ => vec!["（无正文）".to_string()],
        };
        println!(
            "    行键末6位={:<6} 类型 {:<2} 40013={:?} {} 40058={}位 | {}",
            tail(m.row_key),
            m.msg_type.map(|t| t.to_string()).unwrap_or_else(|| "无".into()),
            m.numbers.get("40013"),
            secs_ago(m.timestamp, now),
            digits(m.numbers.get("40058").copied()),
            segments.join(" ‖ ")
        );
    }
    println!("    另有 {folded} 条普通的收到消息（文本、图片）未逐条列出");
}

fn report_deep(archive: &Archive, conn: &rusqlite::Connection, account: &str, table: &schema::TableInfo, now: i64) {
    let t = ident(&table.name);
    let odd = one(conn, &format!("SELECT count(*) FROM {t} WHERE \"40050\" IS NULL OR \"40050\" <= 0"), &[]);
    let future = one(conn, &format!("SELECT count(*) FROM {t} WHERE \"40050\" > ?1"), &[now + 3600]);
    println!("\n  -- 表 {}：时间列为空或非正的行 {odd} 行，时间在未来的行 {future} 行 --", table.name);

    println!("  每个会话按 40058 倒序取最新 4 行（只列出最近两小时内的）：");
    report_newest_per_conversation(conn, table, account, 4, now - 2 * 3600, now);

    let recent: Vec<ParsedMessage> = rows_since(conn, table, now - 24 * 3600, 5000).iter().rev().map(|r| parser::parse_row(account, table, r)).collect();
    println!("\n  按时间取最近 24 小时共 {} 行；列位数：", recent.len());
    report_columns(&recent);
    report_recalls(archive, conn, account, table, &recent, now);

    println!();
    report_recent_fields(conn, table, account, now - 20 * 60, now);
}

fn load(conn: &rusqlite::Connection, table: &schema::TableInfo, sql: &str, params: impl rusqlite::Params) -> Vec<schema::RawRow> {
    let Ok(mut stmt) = conn.prepare(sql) else { return Vec::new() };
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let Ok(rows) = stmt.query_map(params, |row| {
        let mut cells = std::collections::BTreeMap::new();
        let mut key = 0i64;
        for (i, name) in names.iter().enumerate() {
            let value: rusqlite::types::Value = row.get(i)?;
            match (name.as_str(), value) {
                ("__key", rusqlite::types::Value::Integer(k)) => key = k,
                (_, other) => {
                    cells.insert(name.clone(), to_cell(other));
                }
            }
        }
        Ok((key, cells))
    }) else { return Vec::new() };
    rows.flatten().map(|(key, cells)| schema::RawRow { table: table.name.clone(), key, cells }).collect()
}

fn to_cell(v: rusqlite::types::Value) -> schema::Cell {
    use rusqlite::types::Value;
    match v {
        Value::Null => schema::Cell::Null,
        Value::Integer(i) => schema::Cell::Int(i),
        Value::Real(f) => schema::Cell::Real(f),
        Value::Text(s) => schema::Cell::Text(s),
        Value::Blob(b) => schema::Cell::Blob(b),
    }
}

/// Newest rows by timestamp.
fn rows_since(conn: &rusqlite::Connection, table: &schema::TableInfo, since: i64, limit: i64) -> Vec<schema::RawRow> {
    let t = ident(&table.name);
    load(conn, table, &format!("SELECT rowid AS __key, * FROM {t} WHERE \"40050\" >= ?1 ORDER BY \"40050\" DESC LIMIT ?2"), rusqlite::params![since, limit])
}

fn report_table(archive: &Archive, conn: &rusqlite::Connection, account: &str, table: &schema::TableInfo, rows_n: usize, show_n: usize, now: i64) {
    // The monitor reads "the newest rows" as "the largest row ids". That is only
    // right when ids grow with time, so check that assumption against the
    // timestamps first.
    report_newest_by_time(conn, table, rows_n, now);

    let Ok(rows) = schema::tail_window(conn, table, rows_n) else {
        println!("  表 {}：读取失败", table.name);
        return;
    };
    // Oldest first, as the monitor sees them.
    let parsed: Vec<ParsedMessage> = rows.iter().rev().map(|r| parser::parse_row(account, table, r)).collect();
    let keys: HashSet<i64> = parsed.iter().map(|m| m.row_key).collect();
    let (lo, hi) = (keys.iter().min().copied().unwrap_or(0), keys.iter().max().copied().unwrap_or(0));

    // Archived messages that are no longer in the table, within this window's range.
    let gone: Vec<ArchivedMessage> = archive
        .recent_messages(5000)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.src_table == table.name && lo <= m.row_key && m.row_key <= hi && !keys.contains(&m.row_key) && m.is_usable())
        .collect();

    // Which row carries which content id: tells whether a notice can still find its message.
    let mut by_content_id: HashMap<i64, i64> = HashMap::new();
    for m in &parsed {
        for id in &m.content_ids {
            by_content_id.entry(*id).or_insert(m.row_key);
        }
    }

    let kind = if table.kind == SessionKind::Group { "群聊" } else { "私聊" };
    println!("\n  -- 表 {}（{kind}）：最近 {} 行；此范围内已归档但现已不在表中的行 {} 条 --", table.name, parsed.len(), gone.len());

    let mut notices = 0;
    for m in parsed.iter().rev().take(show_n) {
        let kinds: Vec<&str> = m.segments.iter().map(segment_kind).collect();
        println!(
            "  行键末6位={:<6} 类型={:<2} {} {:<9} 段={kinds:?} 空正文={} 含“撤回”={}",
            tail(m.row_key),
            m.msg_type.map(|t| t.to_string()).unwrap_or_else(|| "无".into()),
            direction(m),
            ago(m.timestamp, now),
            m.is_empty_body(),
            m.text_fields.iter().any(|t| t.contains("撤回"))
        );

        let Some(tip) = revoke::analyze(m) else { continue };
        notices += 1;
        let refs: Vec<i64> = tip.references.iter().map(|(_, v)| *v).collect();
        println!(
            "    ↳ 识别为撤回提示：引用 {} 个（{}位） 内嵌原文={} 有撤回者名={} 有原发送者名={} 提示语={}字",
            refs.len(),
            refs.first().map(|v| v.unsigned_abs().to_string().len()).unwrap_or(0),
            tip.embedded.as_ref().map(segment_kind).unwrap_or("无"),
            tip.operator_name.is_some(),
            tip.target_name.is_some(),
            tip.tip_text.as_ref().map(|t| t.chars().count()).unwrap_or(0)
        );
        for r in &refs {
            match by_content_id.get(r) {
                Some(key) => println!("    引用指向本表仍在的行（行键末6位 {}）：原消息没有被删除", tail(*key)),
                None => println!("    引用在最近 {} 行里找不到对应的内容标识：原消息已不在表中", parsed.len()),
            }
        }
        // The very decision the monitor would make.
        match recall::resolve_tip(m, &tip, archive, &gone) {
            Ok(resolution) => {
                let outcome = resolution.message.as_ref().map(|found| explain(found, &tip, &gone));
                println!(
                    "    程序判定：置信度 {:?}，定位结果 {}",
                    resolution.confidence,
                    outcome.unwrap_or_else(|| "无（将记为“内容未归档”）".into())
                );
            }
            Err(e) => println!("    程序判定出错：{e}"),
        }
    }
    if notices == 0 {
        println!("    （最近 {show_n} 行里没有识别到撤回提示）");
    }
}

/// Compare what the running monitor's snapshot sees with a fresh independent
/// copy. This isolates incremental page sync from everything else.
fn report_snapshot(conn: &rusqlite::Connection, label: &str, now: i64) {
    let Ok(tables) = schema::discover(conn) else {
        println!("{label}：没有识别到消息表");
        return;
    };
    for table in tables {
        let t = ident(&table.name);
        let sql = format!("SELECT count(*), max(\"40050\") FROM {t} WHERE \"40050\" > ?1");
        let (n, newest) = conn
            .query_row(&sql, [now - 900], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?)))
            .unwrap_or((-1, None));
        println!("{label} 表 {:<16}：最近 15 分钟 {n} 行，最新一行 {}", table.name, ago(newest, now));
    }
}

/// Is `40058` really greater for newer rows? If not, the incremental cursor
/// stalls forever and the monitor stops seeing anything.
fn report_cursor(conn: &rusqlite::Connection, table: &schema::TableInfo, now: i64, column: &str) {
    let t = ident(&table.name);
    let col = ident(column);
    let boundary = now - 900;
    let Ok(keys) = schema::conversation_keys(conn, table) else { return };
    let (mut total_new, mut covered, mut stuck) = (0i64, 0i64, 0usize);
    for key in keys {
        let pred = if key == 0 {
            "COALESCE(\"40027\", 0) = ?1".to_string()
        } else {
            "\"40027\" = ?1".to_string()
        };
        let old_max: Option<i64> = conn
            .query_row(
                &format!("SELECT max({col}) FROM {t} WHERE {pred} AND \"40050\" <= ?2"),
                [key, boundary],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        let fresh: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {t} WHERE {pred} AND \"40050\" > ?2"), [key, boundary], |r| r.get(0))
            .unwrap_or(0);
        let over = match old_max {
            Some(m) => conn
                .query_row(
                    &format!("SELECT count(*) FROM {t} WHERE {pred} AND \"40050\" > ?2 AND {col} > ?3"),
                    [key, boundary, m],
                    |r| r.get(0),
                )
                .unwrap_or(0),
            None => fresh,
        };
        total_new += fresh;
        covered += over;
        if over < fresh {
            stuck += 1;
        }
    }
    println!(
        "表 {:<16} 列 {:<6}：最近 15 分钟 {total_new} 行，其中该列大于此前最大值的 {covered} 行；{stuck} 个会话有覆盖不到的新行",
        table.name, column
    );
}

/// How expensive is a time-based scan that only reads rowid + timestamp?
fn report_scan_cost(conn: &rusqlite::Connection, table: &schema::TableInfo, now: i64) {
    let t = ident(&table.name);
    let since = now - 3600;
    let started = std::time::Instant::now();
    let n: i64 = conn
        .query_row(&format!("SELECT count(*) FROM {t} WHERE \"40050\" >= ?1"), [since], |r| r.get(0))
        .unwrap_or(-1);
    println!("表 {} 按时间计数：{n} 行，{} 毫秒", table.name, started.elapsed().as_millis());

    let started = std::time::Instant::now();
    let rows = conn
        .prepare(&format!("SELECT rowid, \"40050\" FROM {t} WHERE \"40050\" >= ?1"))
        .and_then(|mut s| {
            s.query_map([since], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap_or_default();
    println!("表 {} 按时间取行键：{} 行，{} 毫秒", table.name, rows.len(), started.elapsed().as_millis());
}

/// Replay exactly what the monitor will do after priming: cursor = the
/// largest 40003 among older rows, minus the small backtrack.
fn report_replay(conn: &rusqlite::Connection, table: &schema::TableInfo, now: i64) {
    let boundary = now - 900;
    let t = ident(&table.name);
    let Ok(keys) = schema::conversation_keys(conn, table) else { return };
    let (mut total, mut covered, mut errors) = (0i64, 0i64, 0usize);
    for key in keys {
        let pred = if key == 0 {
            "COALESCE(\"40027\", 0) = ?1".to_string()
        } else {
            "\"40027\" = ?1".to_string()
        };
        let Some(old_max) = conn
            .query_row(
                &format!("SELECT max(\"40003\") FROM {t} WHERE {pred} AND \"40050\" <= ?2"),
                [key, boundary],
                |r| r.get::<_, Option<i64>>(0),
            )
            .ok()
            .flatten()
        else { continue };
        let fresh: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {t} WHERE {pred} AND \"40050\" > ?2"), [key, boundary], |r| r.get(0))
            .unwrap_or(0);
        total += fresh;
        match schema::conversation_since(conn, table, key, old_max.saturating_sub(8), 800) {
            Ok(rows) => {
                covered += rows
                    .iter()
                    .filter(|r| r.cells.get("40050").and_then(|c| c.as_i64()).unwrap_or(0) > boundary)
                    .count() as i64;
            }
            Err(e) => {
                errors += 1;
                println!("  会话查询失败：{e}");
            }
        }
    }
    println!("表 {:<16}：模拟新游标取回 {covered}/{total} 行最近 15 分钟的新行，失败 {errors} 个会话", table.name);
}

/// How big is a full chat export, and what content shapes does it contain?
fn report_chat_full(conn: &rusqlite::Connection, account: &str, table: &schema::TableInfo) {
    let t = ident(&table.name);
    let total: i64 = conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0)).unwrap_or(0);
    let started = std::time::Instant::now();
    let mut shapes: HashMap<String, usize> = HashMap::new();
    let mut read = 0usize;
    let page = 5_000;
    loop {
        let rows = schema::all_rows(conn, table, page, read).unwrap_or_default();
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let content = parser::parse_row(account, table, row).to_content();
            let label = match content {
                RecalledContent::Text { .. } => "text",
                RecalledContent::Image { .. } => "image",
                RecalledContent::Video { .. } => "video",
                RecalledContent::File { .. } => "file",
                RecalledContent::Sticker { .. } => "sticker",
                RecalledContent::Other { .. } => "other",
                RecalledContent::NotArchived { .. } => "not_archived",
            };
            *shapes.entry(label.into()).or_default() += 1;
        }
        read += rows.len();
        if rows.len() < page || read >= 20_000 {
            break;
        }
    }
    println!("表 {:<16} 共 {total} 行；取样 {read} 行耗时 {} 毫秒；类型 {:?}", table.name, started.elapsed().as_millis(), shapes);
}

/// Time the real monitor path in a private archive/snapshot. The first pass is
/// startup priming, the second is a normal changed poll, the third is the full
/// confirmation copy used when rows disappear.
fn report_poll_cost(
    paths: &AppPaths,
    accounts: &[qq_safe_anti_recall_core::paths::AccountDb],
    credentials: &HashMap<String, cipher::DbCredential>,
) {
    let root = paths.root.join("diagnostics").join("poll-bench");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let archive = Archive::open(&root.join("archive.db"), &[7u8; 32]).unwrap();
    for account in accounts {
        let Some(credential) = credentials.get(&account.account) else { continue };
        println!("\n==== 轮询基准：账号 {} ====", mask_id(&account.account));
        let mut rt = qq_safe_anti_recall_core::poll::AccountRuntime::new(
            account.clone(),
            SnapshotPaths { db: root.join("nt_msg.db") },
            Some(credential.clone()),
            &root,
        );
        for pass in 0..3 {
            if pass == 1 {
                std::thread::sleep(std::time::Duration::from_secs(4));
            }
            let started = std::time::Instant::now();
            let result = qq_safe_anti_recall_core::poll::poll_account(&mut rt, &archive, pass == 2, now_secs());
            match result {
                Ok(r) => {
                    println!(
                        "  pass={} wall={}ms total={}ms changed={} full={} new={} gone={} recalls={} | snapshot={}ms open={}ms rows={}ms archive={}ms gone_check={}ms tables={}ms",
                        pass + 1,
                        started.elapsed().as_millis(),
                        r.elapsed_ms,
                        r.changed,
                        r.full_copy,
                        r.new_messages,
                        r.gone.len(),
                        r.recalls.len(),
                        r.snapshot_ms,
                        r.open_ms,
                        r.rows_ms,
                        r.archive_ms,
                        r.gone_ms,
                        r.tables_ms,
                    );
                    if pass == 0 {
                        let (conn, _) = cipher::open(&root.join("nt_msg.db"), credential).unwrap();
                        for table in schema::discover(&conn).unwrap() {
                            let t = std::time::Instant::now();
                            let keys = schema::conversation_keys(&conn, &table).unwrap();
                            let keys_ms = t.elapsed().as_millis();
                            let sql = format!(
                                "SELECT \"40027\", max(\"40003\") FROM {} WHERE \"40027\" IS NOT NULL GROUP BY \"40027\"",
                                ident(&table.name)
                            );
                            let mut stmt = conn.prepare(&sql).unwrap();
                            let wanted: Vec<(i64, i64)> = stmt
                                .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?.saturating_sub(8))))
                                .unwrap()
                                .map(|r| r.unwrap())
                                .collect();
                            drop(stmt);
                            let t = std::time::Instant::now();
                            let rows = schema::conversations_since(&conn, &table, &wanted, 800).unwrap();
                            println!(
                                "    query {}: keys={} ({}ms), wanted={}, join_rows={} ({}ms)",
                                table.name,
                                keys.len(),
                                keys_ms,
                                wanted.len(),
                                rows.len(),
                                t.elapsed().as_millis()
                            );
                        }
                    }
                }
                Err(e) => println!("  pass={} failed: {e}", pass + 1),
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rows_n = arg(&args, "--rows", 400).min(schema::MAX_WINDOW);
    let show_n = arg(&args, "--show", 25);
    let layout_only = args.iter().any(|a| a == "--layout");
    let deep_only = args.iter().any(|a| a == "--deep");
    // `--window A B`: rows from A minutes ago down to B minutes ago.
    let window: Option<(i64, i64)> = args
        .iter()
        .position(|a| a == "--window")
        .and_then(|i| args.get(i + 1).zip(args.get(i + 2)))
        .and_then(|(a, b)| a.parse::<i64>().ok().zip(b.parse::<i64>().ok()));
    let now = now_secs();

    let paths = AppPaths::system().expect("app data directory");
    let settings = config::load(&paths.config_file());
    let accounts = setup::enabled_accounts(&settings);
    let credentials = setup::load_credentials(&paths);

    let archive = match Archive::open_with_store(&paths.archive_db(), &paths.secrets()) {
        Ok(a) => a,
        Err(e) => {
            println!("无法打开归档库：{e}");
            return;
        }
    };
    report_archive(&archive, show_n, now);

    if args.iter().any(|a| a == "--sessions") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            let monitor = paths.snapshot_db(&account.account);
            if !monitor.db.is_file() {
                println!("账号 {} 还没有监控快照", mask_id(&account.account));
                continue;
            }
            match qq_safe_anti_recall_core::sessions::list_sessions(&monitor.db, credential) {
                Ok(list) => {
                    println!("账号 {} 共 {} 个会话（最多列 20 个）", mask_id(&account.account), list.len());
                    for s in list.iter().take(20) {
                        println!(
                            "  {} 尾号={} QQ号={} 名称={} 名称长度={:?} 别名数={} 行数={} 最近={:?}",
                            if s.kind == SessionKind::Group { "群聊" } else { "私聊" },
                            tail(s.session_id.parse::<i64>().unwrap_or(0)),
                            tail(s.number.parse::<i64>().unwrap_or(0)),
                            if s.name.is_some() { "有" } else { "无" },
                            s.name.as_ref().map(|n| n.chars().count()),
                            s.aliases.len(),
                            s.rows,
                            s.last_at,
                        );
                    }
                }
                Err(e) => println!("  读取失败：{e}"),
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--session-columns") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            let monitor = paths.snapshot_db(&account.account);
            let Ok((conn, _)) = cipher::open(&monitor.db, credential) else {
                println!("账号 {} 的监控快照打不开", mask_id(&account.account));
                continue;
            };
            for table in schema::discover(&conn).unwrap_or_default() {
                println!("== 账号 {} 表 {} ({:?})", mask_id(&account.account), table.name, table.kind);
                let sql = format!(
                    "SELECT \"40021\", \"40030\", \"40020\", \"40033\", \"40093\", \"40013\" FROM {} WHERE \"40027\" IS NOT NULL GROUP BY \"40027\" LIMIT 4",
                    table.name
                );
                let Ok(mut stmt) = conn.prepare(&sql) else { continue };
                let rows = stmt.query_map([], |r| {
                    let text = |i: usize| -> String {
                        match r.get::<_, rusqlite::types::Value>(i) {
                            Ok(rusqlite::types::Value::Text(s)) => s,
                            Ok(rusqlite::types::Value::Integer(n)) => n.to_string(),
                            _ => String::new(),
                        }
                    };
                    Ok((text(0), text(1), text(2), text(3), text(4), text(5)))
                });
                let describe = |v: &str| {
                    let numeric = !v.is_empty() && v.chars().all(|c| c.is_ascii_digit());
                    let tail: String = v.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
                    format!("{}/len{}/…{}", if numeric { "数字" } else { "文本" }, v.chars().count(), tail)
                };
                if let Ok(rows) = rows {
                    for (a, b, c, d, e, f) in rows.flatten() {
                        println!(
                            "  40021={} 40030={} 40020={} 40033={} 40093={} 方向={}",
                            describe(&a),
                            describe(&b),
                            describe(&c),
                            describe(&d),
                            describe(&e),
                            f
                        );
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--tables") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            let monitor = paths.snapshot_db(&account.account);
            let Ok((conn, _)) = cipher::open(&monitor.db, credential) else {
                println!("账号 {} 的监控快照打不开", mask_id(&account.account));
                continue;
            };
            println!("== 账号 {}", mask_id(&account.account));
            for table in schema::describe_all(&conn) {
                let cols: Vec<String> = table.columns.iter().map(|c| c.name.clone()).collect();
                println!(
                    "  {}  行数={:?}  列数={}  列={}",
                    table.name,
                    table.rows,
                    cols.len(),
                    cols.join(",")
                );
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--recent-contacts") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            let monitor = paths.snapshot_db(&account.account);
            let Ok((conn, _)) = cipher::open(&monitor.db, credential) else {
                println!("账号 {} 的监控快照打不开", mask_id(&account.account));
                continue;
            };
            println!("== 账号 {}", mask_id(&account.account));
            let cols = [
                "40010", "40027", "40021", "40030", "40020", "40033", "40050", "40093", "40094", "40095", "40096", "40051",
                "41102", "40056", "40041", "40092", "40091", "40055",
            ];
            let list = cols.map(|c| format!("\"{c}\"")).join(", ");
            let sql = format!("SELECT {list} FROM recent_contact_v3_table LIMIT 5");
            let Ok(mut stmt) = conn.prepare(&sql) else {
                println!("  没有 recent_contact_v3_table");
                continue;
            };
            let rows = stmt.query_map([], |r| {
                let mut out = Vec::new();
                for i in 0..cols.len() {
                    let v = match r.get::<_, rusqlite::types::Value>(i) {
                        Ok(rusqlite::types::Value::Text(s)) => s,
                        Ok(rusqlite::types::Value::Integer(n)) => n.to_string(),
                        _ => String::new(),
                    };
                    out.push(v);
                }
                Ok(out)
            });
            let describe = |v: &str| {
                let numeric = !v.is_empty() && v.chars().all(|c| c.is_ascii_digit());
                let cjk = v.chars().any(|c| c as u32 > 0x2E80);
                let tail: String = v.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
                format!("{}/len{}/{}/…{}", if numeric { "数字" } else { "文本" }, v.chars().count(), if cjk { "含中文" } else { "无中文" }, tail)
            };
            if let Ok(rows) = rows {
                for values in rows.flatten() {
                    println!("  --- 一行 ---");
                    for (i, v) in values.iter().enumerate() {
                        println!("    {} = {}", cols[i], describe(v));
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--bench-poll") {
        report_poll_cost(&paths, &accounts, &credentials);
        return;
    }

    // A private snapshot: the running app must not be disturbed.
    let dst = SnapshotPaths { db: paths.root.join("diagnostics").join("nt_msg.db") };
    let mut state = SnapshotState::default();

    if args.iter().any(|a| a == "--cost") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            if let Err(e) = snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
                println!("快照复制失败：{e}");
                continue;
            }
            if let Ok((conn, _)) = qq_safe_anti_recall_core::cipher::open(&dst.db, credential) {
                if let Ok(tables) = schema::discover(&conn) {
                    for table in tables {
                        report_scan_cost(&conn, &table, now);
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--chat") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            if let Err(e) = snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
                println!("快照复制失败：{e}");
                continue;
            }
            if let Ok((conn, _)) = cipher::open(&dst.db, credential) {
                if let Ok(tables) = schema::discover(&conn) {
                    for table in &tables {
                        report_chat_full(&conn, &account.account, table);
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--media") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            if let Err(e) = snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
                println!("快照复制失败：{e}");
                continue;
            }
            if let Ok((conn, _)) = qq_safe_anti_recall_core::cipher::open(&dst.db, credential) {
                if let Ok(tables) = schema::discover(&conn) {
                    for table in &tables {
                        report_media(&conn, table, &account.account, now);
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--replay") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            if let Err(e) = snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
                println!("快照复制失败：{e}");
                continue;
            }
            if let Ok((conn, _)) = qq_safe_anti_recall_core::cipher::open(&dst.db, credential) {
                if let Ok(tables) = schema::discover(&conn) {
                    for table in &tables {
                        report_replay(&conn, table, now);
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--cursor") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            if let Err(e) = snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
                println!("快照复制失败：{e}");
                continue;
            }
            if let Ok((conn, _)) = qq_safe_anti_recall_core::cipher::open(&dst.db, credential) {
                if let Ok(tables) = schema::discover(&conn) {
                    for table in &tables {
                        for col in ["40058", "40003", "40002", "40050"] {
                            report_cursor(&conn, table, now, col);
                        }
                    }
                }
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--snap") {
        for account in &accounts {
            let Some(credential) = credentials.get(&account.account) else { continue };
            // Open the monitor's own snapshot as-is, without refreshing it.
            let monitor = paths.snapshot_db(&account.account);
            match qq_safe_anti_recall_core::cipher::open(&monitor.db, credential) {
                Ok((conn, _)) => report_snapshot(&conn, "监控快照", now),
                Err(e) => println!("监控快照打不开：{e}"),
            }
            // Then a freshly copied, independent snapshot of the same source.
            match snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
                Ok(_) => match qq_safe_anti_recall_core::cipher::open(&dst.db, credential) {
                    Ok((conn, _)) => report_snapshot(&conn, "独立快照", now),
                    Err(e) => println!("独立快照打不开：{e}"),
                },
                Err(e) => println!("独立快照复制失败：{e}"),
            }
        }
        return;
    }

    for account in &accounts {
        let Some(credential) = credentials.get(&account.account) else {
            println!("\n账号 {}：没有可用密钥", mask_id(&account.account));
            continue;
        };
        println!("\n==== 账号 {} ====", mask_id(&account.account));
        if let Err(e) = snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, true, &mut state) {
            println!("  快照失败：{e}");
            continue;
        }
        let Ok((conn, used)) = cipher::open(&dst.db, credential) else {
            println!("  解密失败");
            continue;
        };
        println!("  解密成功，密钥形态 {:?}", used.form);
        let Ok(tables) = schema::discover(&conn) else {
            println!("  没有识别到消息表");
            continue;
        };
        for table in &tables {
            if let Some(window) = window {
                report_window(&conn, table, &account.account, window, now);
            } else if layout_only {
                report_layout(&conn, table, now);
            } else if deep_only {
                report_deep(&archive, &conn, &account.account, table, now);
            } else {
                report_table(&archive, &conn, &account.account, table, rows_n, show_n, now);
            }
        }
    }
}
