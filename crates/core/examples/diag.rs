//! Masked diagnostics against the real QQ on this machine.
//!
//! Verifies the whole read chain end to end — find the key, copy a snapshot,
//! decrypt it, read the tables — and prints structure only: table and column
//! names, counts, protobuf field numbers, value *shapes* (digit counts, text
//! lengths). Message text, nicknames, account numbers and keys are never
//! printed. The only values shown verbatim are small type codes.
//!
//! Usage:
//!   cargo run -p qq-safe-anti-recall-core --example diag -- [--scan] [--tips N] [--rows N]
//!
//!   --scan    scan QQ's memory (read-only) for keys and store the verified ones
//!   --tips N  search the newest N rows for revoke notices and show their shape
//!   --rows N  how many newest rows to analyse per table (default 400)

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use qq_safe_anti_recall_core::cipher;
use qq_safe_anti_recall_core::keyfind::ScanProgress;
use qq_safe_anti_recall_core::model::mask_id;
use qq_safe_anti_recall_core::parser::{self, ParsedMessage};
use qq_safe_anti_recall_core::paths::{self, AppPaths};
use qq_safe_anti_recall_core::proto::{Message, WireValue};
use qq_safe_anti_recall_core::revoke;
use qq_safe_anti_recall_core::schema::{self, Cell, TableInfo};
use qq_safe_anti_recall_core::{config, setup, snapshot};
use rusqlite::types::Value;
use rusqlite::Connection;

/// Protobuf fields holding small type codes, safe to print as numbers.
const CODE_FIELDS: &[u32] = &[40010, 45002, 45003, 47702, 47711, 47712];
/// Table columns holding small type codes or flags.
const CODE_COLUMNS: &[&str] = &[
    "40011", "40012", "40013", "40027", "40040", "40041", "40005", "40006", "40058", "40060", "40083", "40084", "40008",
    "40009", "40026",
];

fn arg_value(args: &[String], name: &str) -> Option<usize> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok())
}

fn digits(n: i64) -> usize {
    n.unsigned_abs().to_string().len()
}

fn wire_shape(no: u32, v: &WireValue) -> String {
    match v {
        WireValue::Varint(n) if CODE_FIELDS.contains(&no) && n.unsigned_abs() < 1000 => format!("{no}={n}"),
        WireValue::Varint(n) => format!("{no}={}位", digits(*n)),
        WireValue::Fixed64(_) => format!("{no}=fixed64"),
        WireValue::Fixed32(_) => format!("{no}=fixed32"),
        WireValue::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => format!("{no}=文本{}字", s.chars().count()),
            Err(_) => format!("{no}=二进制{}字节", b.len()),
        },
    }
}

fn fields(msg: &Message) -> String {
    msg.iter().map(|(no, v)| wire_shape(*no, v)).collect::<Vec<_>>().join("  ")
}

/// The `MsgContent` segments of a row body.
fn segments(body: Option<&[u8]>) -> Vec<Message> {
    Message::decode(body.unwrap_or(&[]))
        .all(40800)
        .filter_map(|v| v.as_bytes().map(Message::decode))
        .collect()
}

fn cell_shape(name: &str, v: &Value) -> String {
    match v {
        Value::Null => format!("{name}:空"),
        Value::Integer(n) if CODE_COLUMNS.contains(&name) && n.unsigned_abs() < 1000 => format!("{name}:{n}"),
        Value::Integer(n) => format!("{name}:{}位", digits(*n)),
        Value::Real(_) => format!("{name}:实数"),
        Value::Text(s) => format!("{name}:文本{}字", s.chars().count()),
        Value::Blob(b) => format!("{name}:二进制{}字节", b.len()),
    }
}

/// Read every column of the newest `limit` rows.
fn full_rows(conn: &Connection, table: &str, limit: usize) -> rusqlite::Result<(Vec<String>, Vec<Vec<Value>>)> {
    let mut stmt = conn.prepare(&format!("SELECT rowid AS __rowid, * FROM \"{}\" ORDER BY rowid DESC LIMIT ?", table))?;
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let width = names.len();
    let rows = stmt
        .query_map([limit as i64], |row| {
            (0..width).map(|i| row.get::<_, Value>(i)).collect::<rusqlite::Result<Vec<_>>>()
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((names, rows))
}

fn col(names: &[String], row: &[Value], name: &str) -> Option<i64> {
    let i = names.iter().position(|n| n == name)?;
    match &row[i] {
        Value::Integer(v) => Some(*v),
        _ => None,
    }
}

fn body_of(names: &[String], row: &[Value]) -> Option<Vec<u8>> {
    let i = names.iter().position(|n| n == "40800")?;
    match &row[i] {
        Value::Blob(b) => Some(b.clone()),
        _ => None,
    }
}

fn hours_ago(ts: Option<i64>) -> String {
    ts.map(|t| format!("{:.1}", (qq_safe_anti_recall_core::poll::now_secs() - t).max(0) as f64 / 3600.0))
        .unwrap_or_else(|| "?".into())
}

/// Is the revoked message still in the table, and in what state?
fn describe_original(conn: &Connection, table: &str, reference: i64) {
    let sql = format!("SELECT \"40001\", \"40011\", length(\"40800\") FROM \"{}\" WHERE rowid = ?1", table);
    match conn.query_row(&sql, [reference], |r| {
        Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?))
    }) {
        Ok((id, kind, len)) => println!(
            "        原消息行: 仍在表中(行键即消息id={}, 40011={:?}, 正文字节={})",
            id == Some(reference),
            kind,
            len.unwrap_or(0)
        ),
        Err(rusqlite::Error::QueryReturnedNoRows) => println!("        原消息行: 已不在表中"),
        Err(e) => println!("        原消息行: 查询失败({})",
            e.to_string().chars().take(40).collect::<String>()),
    }
}

fn describe_indexes(conn: &Connection, table: &str) {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA index_list(\"{}\")", table)) else { return };
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    let described: Vec<String> = names
        .iter()
        .filter_map(|name| {
            let mut s = conn.prepare(&format!("PRAGMA index_info(\"{}\")", name.replace('"', ""))).ok()?;
            let cols: Vec<String> = s.query_map([], |r| r.get::<_, String>(2)).ok()?.flatten().collect();
            Some(format!("{name}({})", cols.join(",")))
        })
        .collect();
    println!("    索引: {}", described.join("  "));
}

fn analyse_table(conn: &Connection, account: &str, table: &TableInfo, row_depth: usize, tip_depth: usize) {
    println!("  -- 表 {} --", table.name);
    describe_indexes(conn, &table.name);

    let Ok(rows) = schema::tail_window(conn, table, row_depth) else {
        println!("    尾部读取失败");
        return;
    };
    let parsed: Vec<ParsedMessage> = rows.iter().map(|r| parser::parse_row(account, table, r)).collect();
    let mut types: BTreeMap<Option<i64>, usize> = BTreeMap::new();
    let mut empty_by_type: BTreeMap<Option<i64>, usize> = BTreeMap::new();
    let mut gray = 0;
    let mut notices = 0;
    for m in &parsed {
        *types.entry(m.msg_type).or_default() += 1;
        if m.is_empty_body() {
            *empty_by_type.entry(m.msg_type).or_default() += 1;
        }
        gray += m.has_gray_tip() as usize;
        notices += revoke::analyze(m).is_some() as usize;
    }
    println!(
        "    最近 {} 行: 40011 分布 {types:?}  其中空正文 {empty_by_type:?}  灰条段 {gray}  识别为撤回提示 {notices}",
        parsed.len()
    );

    let Ok((names, full)) = full_rows(conn, &table.name, tip_depth.max(row_depth)) else {
        println!("    全列读取失败");
        return;
    };
    let shape_of = |row: &Vec<Value>| row.iter().zip(&names).map(|(v, n)| cell_shape(n, v)).collect::<Vec<_>>().join(" ");

    // Ordinary messages: how each column looks, and how the body is laid out.
    for row in full.iter().filter(|r| col(&names, r, "40011") == Some(2)).take(2) {
        // Does a row's key double as its message id? That decides how a notice's
        // reference can be followed back to the message it revoked.
        println!(
            "    行键等于 40001: {}   行键等于 40002: {}",
            col(&names, row, "__rowid") == col(&names, row, "40001"),
            col(&names, row, "__rowid") == col(&names, row, "40002")
        );
        println!("    普通消息列形态: {}", shape_of(row));
        let segs = segments(body_of(&names, row).as_deref());
        // If a normal message names itself in 45001, then a notice's 45001
        // names the message it revoked.
        println!(
            "    段内 45001 等于本行 40001: {}",
            segs.iter().any(|s| s.varint(45001).is_some() && s.varint(45001) == col(&names, row, "40001"))
        );
        println!("    普通消息段: {}", segs.iter().map(fields).collect::<Vec<_>>().join(" | "));
    }

    // Rows without a readable body: placeholders left behind by something.
    let blanks: Vec<&Vec<Value>> = full
        .iter()
        .filter(|r| body_of(&names, r).map(|b| b.is_empty()).unwrap_or(true))
        .collect();
    println!("    空正文行共 {} 条，样例:", blanks.len());
    for row in blanks.iter().take(3) {
        println!("      {}", shape_of(row));
    }

    if tip_depth == 0 {
        return;
    }
    let mut found = 0;
    for row in &full {
        let Some(body) = body_of(&names, row) else { continue };
        let parsed_msg = parser::parse_row(account, table, &schema::RawRow {
            table: table.name.clone(),
            key: 0,
            cells: vec![("40800".to_string(), Cell::Blob(body.clone()))].into_iter().collect(),
        });
        let Some(tip) = revoke::analyze(&parsed_msg) else { continue };
        found += 1;
        if found > 8 {
            continue;
        }
        let own_id = col(&names, row, "40001");
        let segs = segments(Some(&body));
        println!(
            "    撤回提示 #{}: 40011={} 方向={} 距今 {} 小时  提示语{}字",
            found,
            col(&names, row, "40011").unwrap_or(-1),
            col(&names, row, "40013").unwrap_or(-1),
            hours_ago(col(&names, row, "40050")),
            tip.tip_text.as_ref().map(|t| t.chars().count()).unwrap_or(0)
        );
        for (i, seg) in segs.iter().enumerate() {
            println!("      段{}: {}", i + 1, fields(seg));
            // embedded sub-messages carry the richer forms of a notice
            for (no, v) in seg.iter() {
                let Some(bytes) = v.as_bytes() else { continue };
                if std::str::from_utf8(bytes).is_ok() || bytes.len() < 20 {
                    continue;
                }
                let nested = Message::decode(bytes);
                if !nested.truncated && !nested.is_empty() {
                    println!("        嵌套 {no}: {}", fields(&nested));
                }
            }
        }
        let reference = segs.iter().find_map(|s| s.varint(45001));
        println!("        45001 与本行 40001 相同: {}", reference.is_some() && reference == own_id);
        if let Some(reference) = reference {
            describe_original(conn, &table.name, reference);
            // Belt and braces: the reference may name another id column. This
            // scans the table once per notice, which is fine for diagnostics.
            for id_column in ["40001", "40002", "40006"] {
                let sql = format!("SELECT count(*) FROM \"{}\" WHERE \"{}\" = ?1", table.name, id_column);
                if let Ok(n) = conn.query_row(&sql, [reference], |r| r.get::<_, i64>(0)) {
                    println!("        按 {id_column} 全表查找引用值: {n} 行");
                }
            }
            // Are the type-1 / empty-body rows the remains of revoked messages?
            // Count them right around the moment of this notice.
            let near = full
                .iter()
                .filter(|r| col(&names, r, "40011") == Some(1) && body_of(&names, r).map(|b| b.is_empty()).unwrap_or(true))
                .filter(|r| match (col(&names, r, "40050"), col(&names, row, "40050")) {
                    (Some(a), Some(b)) => (a - b).abs() <= 3,
                    _ => false,
                })
                .count();
            println!("        提示出现前后 3 秒内的空正文行: {near} 条");
        }
    }
    println!("    最近 {} 行中共有撤回提示 {found} 条", full.len());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let want_scan = args.iter().any(|a| a == "--scan");
    let tip_depth = arg_value(&args, "--tips").unwrap_or(0);
    let row_depth = arg_value(&args, "--rows").unwrap_or(400).min(schema::MAX_WINDOW);

    let paths = AppPaths::system().expect("app data dir");
    paths.ensure_dirs().expect("create app data dir");
    let settings = config::load(&paths.config_file());
    let root = paths::tencent_files_root(settings.tencent_files_dir.as_deref().map(std::path::Path::new));

    println!("QQ-safe-anti-recall 诊断（已脱敏） v{}", qq_safe_anti_recall_core::version());
    match paths::find_qq_install() {
        Some(qq) => println!(
            "QQ: {}  内核 {:?}  启动器 {:?}",
            qq.dir.display(),
            qq.kernel_versions.last(),
            qq.launcher_version
        ),
        None => println!("QQ: 注册表中未找到安装信息"),
    }
    println!("数据目录: {}", root.display());
    let accounts = setup::enabled_accounts(&settings);
    println!("账号: {} 个", accounts.len());
    for a in &accounts {
        println!(
            "  - {}  消息库 {} 字节  最近写入 {:?}",
            mask_id(&a.account),
            a.db_bytes,
            a.modified.and_then(|m| m.elapsed().ok()).map(|d| d.as_secs())
        );
    }

    if want_scan {
        println!("\n== 只读扫描密钥 ==");
        let last = Arc::new(std::sync::Mutex::new(0u8));
        let cancel = AtomicBool::new(false);
        let started = std::time::Instant::now();
        let report = match setup::scan_and_store(&paths, &settings, &cancel, |p: ScanProgress| {
            let percent = if p.bytes_total > 0 { (p.bytes_done * 100 / p.bytes_total) as u8 } else { 0 };
            let mut guard = last.lock().unwrap_or_else(|e| e.into_inner());
            if percent / 10 > *guard / 10 {
                *guard = percent;
                println!("  扫描 {percent}%  进程 {}/{}", p.process_index + 1, p.process_count);
            }
        }) {
            Ok(r) => r,
            Err(e) => {
                println!("扫描失败: {e}");
                return;
            }
        };
        println!(
            "  内存扫描 {} 毫秒，{} 个进程，{} 字节；连同验证共 {} 毫秒",
            report.elapsed_ms,
            report.processes_scanned,
            report.bytes_scanned,
            started.elapsed().as_millis()
        );
        for a in &report.accounts {
            // Details can embed file paths; keep the account number masked.
            let detail = a.detail.as_deref().unwrap_or("").replace(&a.account, &a.masked);
            println!("  - {}  {:?}  形态 {:?}  {}", a.masked, a.outcome, a.form, detail);
        }
        for e in &report.scan_errors {
            println!("  ! {e}");
        }
    }

    let credentials = setup::load_credentials(&paths);
    for account in &accounts {
        let masked = mask_id(&account.account);
        println!("\n== 账号 {masked} ==");
        let Some(credential) = credentials.get(&account.account) else {
            println!("  没有可用密钥（加 --scan 提取）");
            continue;
        };
        let snapshot_path = paths.snapshot_db(&account.account);
        let mut state = snapshot::SnapshotState::default();
        let started = std::time::Instant::now();
        if let Err(e) = snapshot::refresh(
            &snapshot::NtDbPaths { db: account.db.clone() },
            &snapshot_path,
            false,
            &mut state,
        ) {
            println!("  快照失败: {}", mask_error(&e, &account.account));
            continue;
        }
        let (conn, used) = match cipher::open(&snapshot_path.db, credential) {
            Ok(ok) => ok,
            Err(e) => {
                println!("  解密失败: {}", mask_error(&e, &account.account));
                continue;
            }
        };
        println!(
            "  解密成功，密钥形态 {:?}，快照 {} 毫秒",
            used.form,
            started.elapsed().as_millis()
        );

        for t in schema::describe_all(&conn) {
            if t.kind.is_none() {
                continue;
            }
            println!(
                "  表 {}  约 {} 行  排序列 {}{}",
                t.name,
                t.rows.unwrap_or(0),
                t.key_column,
                if t.without_rowid { "  WITHOUT ROWID" } else { "" }
            );
        }
        let other_tables = schema::describe_all(&conn).iter().filter(|t| t.kind.is_none()).count();
        println!("  （另有 {other_tables} 张非消息表，已省略）");

        let Ok(tables) = schema::discover(&conn) else {
            println!("  没有识别到消息表");
            continue;
        };
        for table in &tables {
            analyse_table(&conn, &account.account, table, row_depth, tip_depth);
        }
    }
}

/// Error text may embed file paths; keep the account number masked.
fn mask_error(error: &qq_safe_anti_recall_core::CoreError, account: &str) -> String {
    error.to_string().replace(account, &mask_id(account))
}
