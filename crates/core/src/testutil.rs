//! Helpers for building NTQQ-shaped encrypted databases in tests.
//!
//! Only compiled for tests (or with the `test-util` feature). Nothing here is
//! reachable from the application build.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::cipher::{DbCredential, PRAGMA_PAGE_SIZE, PRAGMAS_AFTER_KEY};
use crate::keyfind::NT_HEADER_SIZE;

pub const KEY_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub const SALT_HEX: &str = "9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";

/// The message table with the columns the parser knows about, plus the
/// per-conversation sequence (40027, 40003) NTQQ indexes for incremental reads.
pub const GROUP_TABLE: &str = r#"
    CREATE TABLE group_msg_table (
        "40001" INTEGER, "40011" INTEGER, "40013" INTEGER, "40020" TEXT, "40021" TEXT,
        "40030" TEXT, "40033" TEXT, "40050" INTEGER, "40093" TEXT, "40800" BLOB,
        "40027" INTEGER, "40003" INTEGER, "40058" INTEGER
    );
    CREATE INDEX group_msg_table_cursor ON group_msg_table("40027", "40003");"#;

/// An on-disk NTQQ database plus the unlocked original it is published from.
pub struct Fixture {
    /// Unprefixed, writable copy standing in for "QQ writing its database".
    pub raw: PathBuf,
    /// The header-prefixed file laid out like QQ's `nt_msg.db`.
    pub db: PathBuf,
    pub credential: DbCredential,
}

impl Fixture {
    pub fn new(dir: &Path, account: &str) -> Fixture {
        let fx = Fixture {
            raw: dir.join(format!("{account}-raw.db")),
            db: dir.join(account).join("nt_qq").join("nt_db").join("nt_msg.db"),
            credential: DbCredential {
                key_hex: KEY_HEX.into(),
                salt_hex: SALT_HEX.into(),
                form: Some(crate::cipher::KeyForm::RawKeySaltSha1),
            },
        };
        std::fs::create_dir_all(fx.db.parent().unwrap()).unwrap();
        drop(fx.open());
        fx
    }

    /// Open the unlocked original for writing, the way QQ's own process would.
    pub fn open(&self) -> Connection {
        let conn = Connection::open(&self.raw).unwrap();
        conn.execute_batch(PRAGMA_PAGE_SIZE).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA key = \"x'{}{}'\";",
            self.credential.key_hex, self.credential.salt_hex
        ))
        .unwrap();
        for p in PRAGMAS_AFTER_KEY {
            conn.execute_batch(p).unwrap();
        }
        // Keep everything in the main file: the tests republish it as a whole.
        conn.pragma_update(None, "journal_mode", "DELETE").unwrap();
        conn
    }

    /// Rewrite the published database from the original, header included.
    pub fn publish(&self) {
        let data = std::fs::read(&self.raw).unwrap();
        let mut out = vec![0xABu8; NT_HEADER_SIZE as usize];
        out.extend_from_slice(&data);
        std::fs::write(&self.db, out).unwrap();
    }
}

/// A one-segment text message body (`MsgBody` with one `MsgContent`).
pub fn text_body(text: &str) -> Vec<u8> {
    let mut seg = Vec::new();
    crate::proto::encode::f_varint(45002, 1, &mut seg);
    crate::proto::encode::f_bytes(45101, text.as_bytes(), &mut seg);
    let mut body = Vec::new();
    crate::proto::encode::f_bytes(40800, &seg, &mut body);
    body
}

/// A gray-tip row body carrying `text` (JSON or XML) in its text field.
pub fn tip_body(text: &str) -> Vec<u8> {
    let mut seg = Vec::new();
    crate::proto::encode::f_varint(45002, 8, &mut seg);
    crate::proto::encode::f_bytes(45101, text.as_bytes(), &mut seg);
    let mut body = Vec::new();
    crate::proto::encode::f_bytes(40800, &seg, &mut body);
    body
}

/// Insert a row with an explicit rowid and sequence. In NTQQ the rowid is the
/// message id (not time-ordered) while 40003 grows inside each conversation.
pub fn insert_row(
    conn: &Connection,
    rowid: i64,
    msg_type: i64,
    session: &str,
    sender: &str,
    sent_at: i64,
    cursor: i64,
    body: Option<&[u8]>,
) {
    let conversation = session.parse::<i64>().unwrap_or(1);
    conn.execute(
        "INSERT INTO group_msg_table
         (rowid, \"40001\", \"40003\", \"40011\", \"40013\", \"40020\", \"40021\", \"40030\", \"40033\", \"40050\", \"40093\", \"40800\", \"40027\", \"40058\")
         VALUES (?1, ?2, ?10, ?3, 0, ?4, ?5, ?5, ?6, ?7, ?6, ?8, ?9, ?10)",
        rusqlite::params![
            rowid, rowid, msg_type, format!("u_{sender}"), session, sender, sent_at, body,
            conversation, cursor
        ],
    )
    .unwrap();
}

pub fn insert_message(conn: &Connection, msg_id: i64, session: &str, sender: &str, sent_at: i64, body: Option<&[u8]>) {
    insert_row(conn, msg_id, 2, session, sender, sent_at, msg_id, body);
}

/// A one-segment text message that carries the content identifier `id` (45001).
pub fn text_body_with_id(text: &str, id: i64) -> Vec<u8> {
    let mut seg = Vec::new();
    crate::proto::encode::f_varint(45001, id, &mut seg);
    crate::proto::encode::f_varint(45002, 1, &mut seg);
    crate::proto::encode::f_bytes(45101, text.as_bytes(), &mut seg);
    let mut body = Vec::new();
    crate::proto::encode::f_bytes(40800, &seg, &mut body);
    body
}

/// A bare image segment, as `revoke_body` embeds it.
pub fn image_body(file_name: &str, id: i64) -> Vec<u8> {
    let mut seg = Vec::new();
    crate::proto::encode::f_varint(45001, id, &mut seg);
    crate::proto::encode::f_varint(45002, 2, &mut seg);
    crate::proto::encode::f_bytes(45402, file_name.as_bytes(), &mut seg);
    seg
}

/// A whole message body (`40800` wrapper) holding one image segment.
pub fn image_message_body(file_name: &str, id: i64) -> Vec<u8> {
    let mut body = Vec::new();
    crate::proto::encode::f_bytes(40800, &image_body(file_name, id), &mut body);
    body
}

/// One message row carrying several pictures, as QQ sends a multi-image pick.
pub fn multi_image_body(file_names: &[&str], first_id: i64) -> Vec<u8> {
    let mut body = Vec::new();
    for (index, name) in file_names.iter().enumerate() {
        crate::proto::encode::f_bytes(40800, &image_body(name, first_id + index as i64), &mut body);
    }
    body
}

/// A revoke notice as laid out on QQ 9.9.36: a gray tip with who revoked in
/// 47703 / 47705, whose message it was in 47704 / 47714, what it refers to in
/// 45001, when that was sent in 49155, the sentence in 47713, and sometimes
/// the revoked message itself in 47710.
#[allow(clippy::too_many_arguments)]
pub fn revoke_body(
    reference: i64,
    operator_uid: &str,
    operator_name: &str,
    target_uid: &str,
    target_name: &str,
    sent_at: i64,
    sentence: &str,
    embedded: Option<&[u8]>,
) -> Vec<u8> {
    use crate::proto::encode as e;
    let mut seg = Vec::new();
    e::f_varint(45001, reference, &mut seg);
    e::f_varint(45002, 8, &mut seg);
    e::f_bytes(47703, operator_uid.as_bytes(), &mut seg);
    e::f_bytes(47704, target_uid.as_bytes(), &mut seg);
    e::f_bytes(47705, operator_name.as_bytes(), &mut seg);
    if let Some(message) = embedded {
        e::f_bytes(47710, message, &mut seg);
    }
    e::f_bytes(47713, sentence.as_bytes(), &mut seg);
    e::f_bytes(47714, target_name.as_bytes(), &mut seg);
    e::f_varint(49155, sent_at, &mut seg);
    let mut body = Vec::new();
    e::f_bytes(40800, &seg, &mut body);
    body
}

pub fn insert_notice(conn: &Connection, msg_id: i64, session: &str, sent_at: i64, body: &[u8]) {
    insert_row(conn, msg_id, 17, session, "系统提示", sent_at, msg_id, Some(body));
}

/// A system notice row with the outer type QQ 9.9.36 uses (5).
pub fn insert_gray_tip(conn: &Connection, msg_id: i64, session: &str, sent_at: i64, body: &[u8]) {
    insert_row(conn, msg_id, 5, session, "系统提示", sent_at, msg_id, Some(body));
}
