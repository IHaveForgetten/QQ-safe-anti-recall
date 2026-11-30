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
    "40001", "40011", "40012", "40013", "40020", "40021", "40030", "40033", "40050", "40093",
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
    let sql = format!(
        "SELECT {} FROM {} WHERE {} ORDER BY {} DESC LIMIT ?2",
        select_list(table, true), q(&table.name), conversation_where(key), q(CURSOR_COLUMN)
    );
    collect_rows(conn, &sql, rusqlite::params![key, limit.clamp(1, MAX_WINDOW) as i64], table)
}

/// Rows of one conversation that arrived after `after`, oldest first.
/// Only new rows are read; the index on (40027, 40058) makes this an index seek.
pub fn conversation_since(conn: &Connection, table: &TableInfo, key: i64, after: i64, limit: usize) -> CoreResult<Vec<RawRow>> {
    let sql = format!(
        "SELECT {} FROM {} WHERE {} AND {} > ?2 ORDER BY {} ASC LIMIT ?3",
        select_list(table, true), q(&table.name), conversation_where(key), q(CURSOR_COLUMN), q(CURSOR_COLUMN)
    );
    collect_rows(conn, &sql, rusqlite::params![key, after, limit.clamp(1, MAX_WINDOW) as i64], table)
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
