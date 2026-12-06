//! Runtime introspection of NTQQ's message tables.
//!
//! Column names are bare numbers (`"40001"`, `"40800"`, ...) and have shifted
//! between QQ builds, so nothing here is hard-coded beyond a list of columns
//! known to be useful. Everything else is discovered with `PRAGMA` on each
//! snapshot, which keeps the tool working across minor QQ updates.

use std::collections::{BTreeMap, HashMap};

use rusqlite::{types::Value, Connection, OptionalExtension};
use serde::Serialize;

use crate::error::{CoreError, CoreResult};
use crate::model::SessionKind;

/// Columns worth reading into the archive, when present.
pub const KNOWN_COLUMNS: &[&str] = &[
    "40001", "40011", "40012", "40013", "40020", "40021", "40027", "40030", "40033", "40050", "40093",
    "40800",
];
pub const MAX_WINDOW: usize = 20_000;
/// Conversation key (group number, or a constant for private chats). It is the
/// leading column of several indexes.
pub const CONVERSATION_COLUMN: &str = "40027";
/// Per-conversation increasing message sequence, indexed as `(40027, 40003, ...)`.
/// Unlike the message id (`rowid`), this grows with new messages inside a
/// conversation, so a cursor read is an index seek. NOTE: `40058` also looks
/// monotonic at first glance but is not — recent rows never exceed its earlier
/// maximum, which stalls the cursor completely. Do not use it for incremental reads.
pub const CURSOR_COLUMN: &str = "40003";
/// Timestamp column, used only as a fallback when the cursor is unavailable.
pub const TIME_COLUMN: &str = "40050";

#[derive(Debug, Clone, Serialize)]
pub struct ColumnInfo {
    pub name: String,
    pub declared: String,
    pub primary_key: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableInfo {
    pub name: String,
    pub kind: SessionKind,
    pub columns: Vec<ColumnInfo>,
    /// What the tail window is ordered by: `rowid`, or the single integer primary key.
    pub key_column: String,
    pub without_rowid: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Cell::Int(v) => Some(*v),
            Cell::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Cell::Blob(b) => Some(b.as_slice()),
            Cell::Text(s) => Some(s.as_bytes()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RawRow {
    pub table: String,
    pub key: i64,
    pub cells: BTreeMap<String, Cell>,
}

fn q(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn kind_of(table: &str) -> Option<SessionKind> {
    if table.starts_with("group_msg_table") {
        Some(SessionKind::Group)
    } else if table.starts_with("c2c_msg_table") {
        Some(SessionKind::Private)
    } else {
        None
    }
}

fn table_columns(conn: &Connection, table: &str) -> CoreResult<Vec<ColumnInfo>> {
    let sql = format!("PRAGMA table_info({})", q(table));
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Schema(format!("读取表 {table} 的列失败：{e}")))?;
    let cols = stmt
        .query_map([], |row| {
            Ok(ColumnInfo {
                name: row.get(1)?,
                declared: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                primary_key: row.get::<_, i64>(5)? > 0,
            })
        })
        .map_err(|e| CoreError::Schema(format!("读取表 {table} 的列失败：{e}")))?;
    cols.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Schema(format!("读取表 {table} 的列失败：{e}")))
}

fn resolve_key(conn: &Connection, table: &str, columns: &[ColumnInfo]) -> CoreResult<(String, bool)> {
    // `LIMIT 0` validates names without reading a single row.
    if conn.prepare(&format!("SELECT rowid FROM {} LIMIT 0", q(table))).is_ok() {
        return Ok(("rowid".into(), false));
    }
    let pks: Vec<&ColumnInfo> = columns.iter().filter(|c| c.primary_key).collect();
    let [pk] = pks[..] else {
        return Err(CoreError::Schema(format!(
            "表 {table} 既没有 rowid 也没有单一主键，无法确定读取顺序"
        )));
    };
    if !pk.declared.eq_ignore_ascii_case("integer") {
        return Err(CoreError::Schema(format!(
            "表 {table} 的主键 {} 不是整数，无法按顺序读取",
            pk.name
        )));
    }
    Ok((pk.name.clone(), true))
}

/// Message tables present in the snapshot, sorted by name.
pub fn discover(conn: &Connection) -> CoreResult<Vec<TableInfo>> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .map_err(|e| CoreError::Schema(format!("读取表清单失败：{e}")))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| CoreError::Schema(format!("读取表清单失败：{e}")))?;
    let mut tables = Vec::new();
    for name in names {
        let name = name.map_err(|e| CoreError::Schema(format!("读取表清单失败：{e}")))?;
        let Some(kind) = kind_of(&name) else { continue };
        let columns = table_columns(conn, &name)?;
        if columns.is_empty() {
            continue;
        }
        let (key_column, without_rowid) = resolve_key(conn, &name, &columns)?;
        tables.push(TableInfo { name, kind, columns, key_column, without_rowid });
    }
    if tables.is_empty() {
        return Err(CoreError::Schema("数据库中没有找到消息表（c2c_msg_table / group_msg_table）".into()));
    }
    Ok(tables)
}

/// Every table with its row count estimate and column list; diagnostics only.
pub fn describe_all(conn: &Connection) -> Vec<TableDescription> {
    let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name") else {
        return Vec::new();
    };
    let Ok(names) = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
    else {
        return Vec::new();
    };
    names
        .into_iter()
        .map(|name| {
            let columns = table_columns(conn, &name).unwrap_or_default();
            let (key_column, without_rowid) = resolve_key(conn, &name, &columns).unwrap_or_default();
            let kind = kind_of(&name);
            // Row ids are message ids (huge, non-contiguous), so "largest id"
            // would be a nonsense row count; count the rows instead.
            let rows = if key_column.is_empty() {
                None
            } else if kind.is_some() {
                conn.query_row(&format!("SELECT count(*) FROM {}", q(&name)), [], |r| r.get::<_, i64>(0)).ok()
            } else {
                max_key(conn, &name, &key_column)
            };
            TableDescription { name, kind, columns, key_column, without_rowid, rows }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct TableDescription {
    pub name: String,
    pub kind: Option<SessionKind>,
    pub columns: Vec<ColumnInfo>,
    pub key_column: String,
    pub without_rowid: bool,
    /// Row count for message tables; largest key for the others.
    pub rows: Option<i64>,
}

/// Largest key in the table, or `None` when it cannot be determined.
pub fn max_key(conn: &Connection, table: &str, key_column: &str) -> Option<i64> {
    let sql = format!("SELECT max({}) FROM {}", q(key_column), q(table));
    conn.query_row(&sql, [], |row| row.get::<_, Option<i64>>(0)).ok().flatten()
}

/// How many further integer columns are read on top of `KNOWN_COLUMNS`.
const MAX_EXTRA_NUMERIC: usize = 16;

fn selected_columns(table: &TableInfo) -> Vec<String> {
    let mut cols: Vec<String> = table
        .columns
        .iter()
        .filter(|c| KNOWN_COLUMNS.contains(&c.name.as_str()))
        .map(|c| c.name.clone())
        .collect();
    // Which numeric column a revoke notice refers to by has changed between QQ
    // builds, so the other integers are carried along too. They are small, and
    // they let a notice be matched against archived rows without guessing.
    cols.extend(
        table
            .columns
            .iter()
            .filter(|c| !KNOWN_COLUMNS.contains(&c.name.as_str()) && c.declared.eq_ignore_ascii_case("INTEGER"))
            .take(MAX_EXTRA_NUMERIC)
            .map(|c| c.name.clone()),
    );
    if table.without_rowid && !cols.iter().any(|c| c == &table.key_column) {
        cols.push(table.key_column.clone());
    }
    cols
}

/// The newest `limit` rows of `table`, newest first.
///
/// Ordered along the table's own key, so SQLite walks the B-tree backwards
/// and touches only the pages that hold those rows.
pub fn tail_window(conn: &Connection, table: &TableInfo, limit: usize) -> CoreResult<Vec<RawRow>> {
    let limit = limit.clamp(1, MAX_WINDOW);
    let cols = selected_columns(table);
    let list = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    let sql = if table.without_rowid {
        format!("SELECT {} FROM {} ORDER BY {} DESC LIMIT ?", list, q(&table.name), q(&table.key_column))
    } else {
        format!("SELECT rowid AS __key{} FROM {} ORDER BY rowid DESC LIMIT ?", if list.is_empty() { String::new() } else { format!(", {list}") }, q(&table.name))
    };
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Schema(format!("读取表 {} 失败：{e}", table.name)))?;
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let rows = stmt
        .query_map([limit as i64], |row| {
            let mut cells = BTreeMap::new();
            for (i, name) in names.iter().enumerate() {
                cells.insert(name.clone(), to_cell(row.get::<_, Value>(i)?));
            }
            Ok(cells)
        })
        .map_err(|e| CoreError::Schema(format!("读取表 {} 失败：{e}", table.name)))?;
    let mut out = Vec::new();
    for cells in rows {
        let mut cells = cells.map_err(|e| CoreError::Schema(format!("读取表 {} 失败：{e}", table.name)))?;
        let key = if table.without_rowid {
            cells.get(&table.key_column).cloned()
        } else {
            cells.remove("__key")
        };
        let Some(Cell::Int(key)) = key else {
            return Err(CoreError::Schema(format!("表 {} 的行缺少可用的主键", table.name)));
        };
        out.push(RawRow { table: table.name.clone(), key, cells });
    }
    Ok(out)
}

fn to_cell(v: Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Integer(i) => Cell::Int(i),
        Value::Real(f) => Cell::Real(f),
        Value::Text(s) => Cell::Text(s),
        Value::Blob(b) => Cell::Blob(b),
    }
}

impl TableInfo {
    /// Whether the table has the columns needed for per-conversation cursors.
    pub fn has_cursor(&self) -> bool {
        self.columns.iter().any(|c| c.name == CONVERSATION_COLUMN)
            && self.columns.iter().any(|c| c.name == CURSOR_COLUMN)
    }
}

/// The arrival cursor carried by a row read through the incremental queries.
pub fn cursor_of(row: &RawRow) -> Option<i64> {
    row.cells.get("__cursor").and_then(Cell::as_i64)
}

fn collect_rows(conn: &Connection, sql: &str, params: impl rusqlite::Params, table: &TableInfo) -> CoreResult<Vec<RawRow>> {
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| CoreError::Schema(format!("读取表 {} 失败：{e}", table.name)))?;
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let rows = stmt
        .query_map(params, |row| {
            let mut cells = BTreeMap::new();
            for (i, name) in names.iter().enumerate() {
                cells.insert(name.clone(), to_cell(row.get::<_, Value>(i)?));
            }
            Ok(cells)
        })
        .map_err(|e| CoreError::Schema(format!("读取表 {} 失败：{e}", table.name)))?;
    let mut out = Vec::new();
    for cells in rows {
        let mut cells = cells.map_err(|e| CoreError::Schema(format!("读取表 {} 失败：{e}", table.name)))?;
        let Some(Cell::Int(key)) = cells.remove("__key") else {
            return Err(CoreError::Schema(format!("表 {} 的行缺少可用的行键", table.name)));
        };
        out.push(RawRow { table: table.name.clone(), key, cells });
    }
    Ok(out)
}

fn select_list(table: &TableInfo, with_cursor: bool) -> String {
    let cols = selected_columns(table);
    let list = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    let prefix = with_cursor
        .then(|| format!("{} AS __cursor, ", q(CURSOR_COLUMN)))
        .unwrap_or_default();
    format!("rowid AS __key, {prefix}{list}")
}

/// Same projection as `select_list`, but qualified for a joined query.
fn select_list_as(table: &TableInfo, with_cursor: bool, alias: &str) -> String {
    let cols = selected_columns(table);
    let list = cols
        .iter()
        .map(|c| format!("{alias}.{} AS {}", q(c), q(c)))
        .collect::<Vec<_>>()
        .join(", ");
    let prefix = with_cursor
        .then(|| format!("{alias}.{} AS __cursor, ", q(CURSOR_COLUMN)))
        .unwrap_or_default();
    format!("{alias}.rowid AS __key, {prefix}{list}")
}

/// All conversation keys of a table. `DISTINCT` on the leading index column is
/// an index scan: a few millisecond even for hundreds of thousands of rows.
pub fn conversation_keys(conn: &Connection, table: &TableInfo) -> CoreResult<Vec<i64>> {
    // DISTINCT on the leading index column: an index scan, not a table scan.
    let sql = format!(
        "SELECT DISTINCT {} FROM {} WHERE {} IS NOT NULL",
        q(CONVERSATION_COLUMN), q(&table.name), q(CONVERSATION_COLUMN)
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
    let mut keys = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
    drop(stmt);
    // A few system rows carry no conversation key; group them under 0 so they
    // are still read rather than silently ignored.
    let has_null_key = conn
        .query_row(
            &format!("SELECT 1 FROM {} WHERE {} IS NULL LIMIT 1", q(&table.name), q(CONVERSATION_COLUMN)),
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?
        .is_some();
    if has_null_key {
        keys.push(0);
    }
    Ok(keys)
}

/// Predicate for one conversation. Key 0 stands for rows without a conversation
/// key; the plain column form keeps the `(40027, 40058)` index usable otherwise.
fn conversation_where(key: i64) -> String {
    if key == 0 {
        format!("COALESCE({}, 0) = ?1", q(CONVERSATION_COLUMN))
    } else {
        format!("{} = ?1", q(CONVERSATION_COLUMN))
    }
}

/// Newest rows of one conversation, largest cursor first.
pub fn conversation_tail(conn: &Connection, table: &TableInfo, key: i64, limit: usize) -> CoreResult<Vec<RawRow>> {
    let limit = limit.clamp(1, MAX_WINDOW) as i64;
    if key == 0 {
        // `IS NULL` can use the composite index; COALESCE(40027, 0) forces a
        // full table scan on every poll.
        let sql = format!(
            "SELECT {} FROM {} WHERE {} IS NULL ORDER BY {} DESC LIMIT ?1",
            select_list(table, true), q(&table.name), q(CONVERSATION_COLUMN), q(CURSOR_COLUMN)
        );
        collect_rows(conn, &sql, rusqlite::params![limit], table)
    } else {
        let sql = format!(
            "SELECT {} FROM {} WHERE {} ORDER BY {} DESC LIMIT ?2",
            select_list(table, true), q(&table.name), conversation_where(key), q(CURSOR_COLUMN)
        );
        collect_rows(conn, &sql, rusqlite::params![key, limit], table)
    }
}

/// Rows of one conversation that arrived after `after`, oldest first.
/// Only new rows are read; the index on (40027, 40003) makes this an index seek.
pub fn conversation_since(conn: &Connection, table: &TableInfo, key: i64, after: i64, limit: usize) -> CoreResult<Vec<RawRow>> {
    let limit = limit.clamp(1, MAX_WINDOW) as i64;
    if key == 0 {
        let sql = format!(
            "SELECT {} FROM {} WHERE {} IS NULL AND {} > ?1 ORDER BY {} ASC LIMIT ?2",
            select_list(table, true), q(&table.name), q(CONVERSATION_COLUMN), q(CURSOR_COLUMN), q(CURSOR_COLUMN)
        );
        collect_rows(conn, &sql, rusqlite::params![after, limit], table)
    } else {
        let sql = format!(
            "SELECT {} FROM {} WHERE {} AND {} > ?2 ORDER BY {} ASC LIMIT ?3",
            select_list(table, true), q(&table.name), conversation_where(key), q(CURSOR_COLUMN), q(CURSOR_COLUMN)
        );
        collect_rows(conn, &sql, rusqlite::params![key, after, limit], table)
    }
}

/// One column as text, whatever its storage class.
fn cell_text(row: &rusqlite::Row, index: usize) -> rusqlite::Result<String> {
    Ok(match to_cell(row.get::<_, Value>(index)?) {
        Cell::Text(s) => s,
        Cell::Int(n) => n.to_string(),
        _ => String::new(),
    })
}

/// The names QQ itself keeps for its recent conversations, keyed by the `40021`
/// session id (a peer uid for a private chat, the group number for a group).
/// `40094` is the name shown in the chat list, `40093` the nickname and `40095`
/// an alias, so all three are returned and a search can match any of them.
/// Builds without this table simply yield nothing.
pub fn recent_contact_names(conn: &Connection) -> CoreResult<std::collections::HashMap<String, Vec<String>>> {
    let mut out: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    if conn.prepare("SELECT 1 FROM recent_contact_v3_table LIMIT 0").is_err() {
        return Ok(out);
    }
    let Ok(mut stmt) = conn.prepare("SELECT \"40021\", \"40094\", \"40093\", \"40095\" FROM recent_contact_v3_table") else {
        return Ok(out);
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((cell_text(r, 0)?, cell_text(r, 1)?, cell_text(r, 2)?, cell_text(r, 3)?))) else {
        return Ok(out);
    };
    for (id, shown, nick, alias) in rows.flatten() {
        if id.is_empty() {
            continue;
        }
        let entry = out.entry(id).or_default();
        for candidate in [shown, nick, alias] {
            let name = candidate.trim();
            if !name.is_empty() && !entry.iter().any(|n| n == name) {
                entry.push(name.to_string());
            }
        }
    }
    Ok(out)
}

/// One conversation as the settings picker needs it.
#[derive(Debug, Clone)]
pub struct ConversationActivity {
    /// The `40027` key the per-conversation cursor groups by.
    pub key: i64,
    /// The `40021` session id stored with every archived row.
    pub session_id: String,
    /// The `40030` session number: the other party's QQ number in a private
    /// chat, empty for a group.
    pub number: String,
    pub last_at: Option<i64>,
    pub rows: i64,
}

/// Every conversation of a table with its session id, newest timestamp and row
/// count. One grouped index scan; no row is decoded.
pub fn conversation_activity(conn: &Connection, table: &TableInfo) -> CoreResult<Vec<ConversationActivity>> {
    let has = |name: &str| table.columns.iter().any(|c| c.name == name);
    if !has(CONVERSATION_COLUMN) {
        return Ok(Vec::new());
    }
    let column_or_empty = |name: &str| if has(name) { q(name) } else { "''".to_string() };
    let session = column_or_empty(crate::parser::COL_SESSION_ID);
    let number = column_or_empty(crate::parser::COL_SESSION_NUMBER);
    let time = if has(TIME_COLUMN) { format!("max({})", q(TIME_COLUMN)) } else { "NULL".to_string() };
    let sql = format!(
        "SELECT {conv}, {session}, {number}, {time}, count(*) FROM {table} WHERE {conv} IS NOT NULL GROUP BY {conv}, {session}, {number}",
        conv = q(CONVERSATION_COLUMN),
        session = session,
        number = number,
        time = time,
        table = q(&table.name),
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ConversationActivity {
                key: r.get::<_, i64>(0)?,
                session_id: cell_text(r, 1)?,
                number: cell_text(r, 2)?,
                last_at: to_cell(r.get::<_, Value>(3)?).as_i64(),
                rows: r.get::<_, i64>(4)?,
            })
        })
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))
}

/// Display name carried by the newest incoming message of every conversation
/// (`40093`). QQ's message tables hold no roster, so this is the only name a
/// picker can show; conversations whose newest messages are all outgoing, or
/// that carry no card at all, simply have none.
pub fn conversation_names(conn: &Connection, table: &TableInfo) -> CoreResult<std::collections::HashMap<i64, String>> {
    let has = |name: &str| table.columns.iter().any(|c| c.name == name);
    if !(has(CONVERSATION_COLUMN)
        && has(CURSOR_COLUMN)
        && has(crate::parser::COL_SENDER_CARD)
        && has(crate::parser::COL_DIRECTION))
    {
        return Ok(std::collections::HashMap::new());
    }
    let sql = format!(
        "SELECT conv, card FROM (
             SELECT {conv} AS conv, {card} AS card,
                    ROW_NUMBER() OVER (PARTITION BY {conv} ORDER BY {cursor} DESC) AS rn
             FROM {table}
             WHERE {conv} IS NOT NULL AND {card} IS NOT NULL AND COALESCE({direction}, 0) != 1
         ) WHERE rn = 1",
        conv = q(CONVERSATION_COLUMN),
        card = q(crate::parser::COL_SENDER_CARD),
        cursor = q(CURSOR_COLUMN),
        direction = q(crate::parser::COL_DIRECTION),
        table = q(&table.name),
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
    let rows = stmt
        .query_map([], |r| {
            let card = match to_cell(r.get::<_, Value>(1)?) {
                Cell::Text(s) => s,
                Cell::Int(i) => i.to_string(),
                _ => String::new(),
            };
            Ok((r.get::<_, i64>(0)?, card))
        })
        .map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let (key, card) = row.map_err(|e| CoreError::Schema(format!("读取表 {} 的会话失败：{e}", table.name)))?;
        if !card.trim().is_empty() {
            out.insert(key, card);
        }
    }
    Ok(out)
}

/// New rows for many conversations in one statement.
///
/// Calling `conversation_since` once per conversation makes SQLite prepare and
/// seek hundreds of little statements on every poll. A JSON1 table-valued list
/// turns the same work into one indexed join; `ROW_NUMBER` keeps the existing
/// per-conversation cap without starving busy chats.
pub fn conversations_since(
    conn: &Connection,
    table: &TableInfo,
    wanted: &[(i64, i64)],
    limit: usize,
) -> CoreResult<Vec<RawRow>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let json = format!(
        "[{}]",
        wanted
            .iter()
            .map(|(key, after)| format!("[{key},{after}]"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let list = select_list_as(table, true, "t");
    let sql = format!(
        "WITH wanted(k, after) AS (
             SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]') FROM json_each(?1)
           ), ranked AS (
             SELECT {list},
                    ROW_NUMBER() OVER (PARTITION BY t.{conv} ORDER BY t.{cursor}) AS __rn
             FROM {table} t
             JOIN wanted w ON t.{conv} = w.k
             WHERE t.{cursor} > w.after
           )
           SELECT * FROM ranked WHERE __rn <= ?2 ORDER BY {conv}, {cursor}",
        conv = q(CONVERSATION_COLUMN),
        cursor = q(CURSOR_COLUMN),
        table = q(&table.name),
    );
    collect_rows(conn, &sql, rusqlite::params![json, limit.clamp(1, MAX_WINDOW) as i64], table)
}

/// Rows that are still present, by rowid. Used to tell a deleted row from one
/// that simply fell out of a window.
pub fn rows_by_keys(conn: &Connection, table: &TableInfo, keys: &[i64]) -> CoreResult<Vec<RawRow>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; keys.len()].join(", ");
    let sql = format!("SELECT {} FROM {} WHERE rowid IN ({marks})", select_list(table, false), q(&table.name));
    collect_rows(conn, &sql, rusqlite::params_from_iter(keys.iter().copied()), table)
}

/// For each rowid that still exists: whether it has a readable body, and its
/// outer type. QQ can rewrite a message row *in place* into a revoke notice,
/// keeping the same rowid, so presence alone is not enough.
/// Avoids transferring message bodies just to detect these changes.
pub fn row_state_by_keys(
    conn: &Connection,
    table: &TableInfo,
    keys: &[i64],
) -> CoreResult<HashMap<i64, (bool, Option<i64>)>> {
    let mut out = HashMap::new();
    for chunk in keys.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT rowid, length({}), {} FROM {} WHERE rowid IN ({marks})",
            q("40800"), q("40011"), q(&table.name)
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| CoreError::Schema(format!("检查表 {} 的行失败：{e}", table.name)))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?))
            })
            .map_err(|e| CoreError::Schema(format!("检查表 {} 的行失败：{e}", table.name)))?;
        for row in rows {
            let (key, len, kind) = row.map_err(|e| CoreError::Schema(format!("检查表 {} 的行失败：{e}", table.name)))?;
            out.insert(key, (len.unwrap_or(0) > 0, kind));
        }
    }
    Ok(out)
}

/// Fallback for tables without the cursor columns: newest rows by timestamp.
pub fn time_window(conn: &Connection, table: &TableInfo, limit: usize) -> CoreResult<Vec<RawRow>> {
    let sql = format!(
        "SELECT {} FROM {} ORDER BY {} DESC LIMIT ?1",
        select_list(table, false), q(&table.name), q(TIME_COLUMN)
    );
    collect_rows(conn, &sql, rusqlite::params![limit.clamp(1, MAX_WINDOW) as i64], table)
}

/// Every row of a message table, paged in stable rowid order.
///
/// The archive only keeps a small window for revoke detection, so a full chat
/// export has to read the snapshot itself — including history the monitor never
/// archived. Callers walk `offset` until a short page comes back.
pub fn all_rows(conn: &Connection, table: &TableInfo, limit: usize, offset: usize) -> CoreResult<Vec<RawRow>> {
    let sql = format!(
        "SELECT {} FROM {} ORDER BY rowid ASC LIMIT ?1 OFFSET ?2",
        select_list(table, false), q(&table.name)
    );
    collect_rows(conn, &sql, rusqlite::params![limit.clamp(1, MAX_WINDOW) as i64, offset as i64], table)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    #[test]
    fn discovers_only_message_tables() {
        let c = mem();
        c.execute_batch(
            r#"
            CREATE TABLE group_msg_table ("40001" INTEGER, "40800" BLOB, "x" TEXT);
            CREATE TABLE c2c_msg_table ("40001" INTEGER PRIMARY KEY, "40011" INTEGER);
            CREATE TABLE guild_msg_table ("a" INTEGER);
            CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT);
            "#,
        )
        .unwrap();
        let tables = discover(&c).unwrap();
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].name, "c2c_msg_table");
        assert!(matches!(tables[0].kind, SessionKind::Private));
        assert_eq!(tables[1].kind, SessionKind::Group);
        for t in &tables {
            assert_eq!(t.key_column, "rowid");
            assert!(!t.without_rowid);
        }
        assert_eq!(tables[1].columns.len(), 3);
    }

    #[test]
    fn without_rowid_table_uses_its_primary_key() {
        let c = mem();
        c.execute_batch(r#"CREATE TABLE c2c_msg_table ("40001" INTEGER PRIMARY KEY, "40800" BLOB) WITHOUT ROWID"#)
            .unwrap();
        let tables = discover(&c).unwrap();
        assert!(tables[0].without_rowid);
        assert_eq!(tables[0].key_column, "40001");
    }

    #[test]
    fn tail_window_returns_newest_rows_with_known_columns_only() {
        let c = mem();
        c.execute_batch(
            r#"
            CREATE TABLE group_msg_table ("40001" INTEGER, "40011" INTEGER, "40050" INTEGER, "40800" BLOB, "junk" TEXT);
            INSERT INTO group_msg_table VALUES (10, 2, 1000, x'0102', 'a'),
                                             (11, 2, 1001, NULL, 'b'),
                                             (12, 9, 1002, 'text body', 'c');
            "#,
        )
        .unwrap();
        let tables = discover(&c).unwrap();
        let rows = tail_window(&c, &tables[0], 2).unwrap();
        assert_eq!(rows.iter().map(|r| r.key).collect::<Vec<_>>(), vec![3, 2]);
        assert_eq!(rows[0].cells.get("40001").and_then(Cell::as_i64), Some(12));
        assert!(matches!(rows[0].cells.get("40800"), Some(Cell::Text(s)) if s == "text body"));
        assert!(rows[1].cells.get("40800").is_none() || matches!(rows[1].cells.get("40800"), Some(Cell::Null)));
        assert!(rows[0].cells.get("junk").is_none());
        assert_eq!(max_key(&c, "group_msg_table", "rowid"), Some(3));
    }

    #[test]
    fn many_conversations_are_read_in_one_indexed_join_with_a_per_chat_cap() {
        let c = mem();
        c.execute_batch(
            r#"
            CREATE TABLE group_msg_table (
              "40001" INTEGER, "40011" INTEGER, "40027" INTEGER,
              "40003" INTEGER, "40050" INTEGER, "40800" BLOB
            );
            CREATE INDEX group_msg_table_idx40027_40003 ON group_msg_table("40027", "40003");
            INSERT INTO group_msg_table VALUES
              (1, 2, 10, 1, 1000, x'01'),
              (2, 2, 10, 2, 1001, x'02'),
              (3, 2, 10, 3, 1002, x'03'),
              (4, 2, 20, 1, 1003, x'04'),
              (5, 2, 20, 2, 1004, x'05'),
              (6, 2, 30, 1, 1005, x'06');
            "#,
        )
        .unwrap();
        let tables = discover(&c).unwrap();
        let rows = conversations_since(&c, &tables[0], &[(10, 0), (20, 0), (30, 0)], 2).unwrap();
        assert_eq!(rows.iter().map(|r| r.key).collect::<Vec<_>>(), vec![1, 2, 4, 5, 6]);
        assert_eq!(rows[0].cells.get("40027").and_then(Cell::as_i64), Some(10));
        assert_eq!(cursor_of(&rows[0]), Some(1));

        let plan = c
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT * FROM {} WHERE \"40027\" = 10 AND \"40003\" > 0",
                q(&tables[0].name)
            ))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join(" | ");
        assert!(plan.contains("INDEX"), "query must use the composite index: {plan}");
    }

    #[test]
    fn without_rowid_tail_window_is_ordered_by_key() {
        let c = mem();
        c.execute_batch(
            r#"
            CREATE TABLE c2c_msg_table ("40001" INTEGER PRIMARY KEY, "40800" BLOB) WITHOUT ROWID;
            INSERT INTO c2c_msg_table VALUES (5, x'01'), (9, x'02'), (7, x'03');
            "#,
        )
        .unwrap();
        let tables = discover(&c).unwrap();
        let rows = tail_window(&c, &tables[0], 10).unwrap();
        assert_eq!(rows.iter().map(|r| r.key).collect::<Vec<_>>(), vec![9, 7, 5]);
        assert!(rows.iter().all(|r| r.cells.contains_key("40001")));
    }

    #[test]
    fn no_message_tables_is_an_error() {
        let c = mem();
        c.execute_batch("CREATE TABLE other (a INTEGER)").unwrap();
        assert!(matches!(discover(&c), Err(CoreError::Schema(_))));
    }

    #[test]
    fn describe_all_covers_every_table() {
        let c = mem();
        c.execute_batch("CREATE TABLE group_msg_table (\"40001\" INTEGER); INSERT INTO group_msg_table VALUES (1),(2); CREATE TABLE misc (a TEXT PRIMARY KEY) WITHOUT ROWID").unwrap();
        let all = describe_all(&c);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].rows, Some(2));
        assert_eq!(all[0].key_column, "rowid");
        assert!(all[1].key_column.is_empty());
        assert_eq!(all[1].rows, None);
    }
}
