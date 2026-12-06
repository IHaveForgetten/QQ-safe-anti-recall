//! Turns raw table rows into structured messages.
//!
//! The row's `40800` column is `MsgBody { repeated MsgContent content = 40800 }`,
//! protobuf without a published schema. Each `MsgContent` carries a content
//! type in field `45002` plus type-specific fields. Unknown content types are
//! kept as [`Segment::Other`] so nothing is silently dropped.
//!
//! Besides the typed segments, every text-like protobuf field is collected
//! verbatim into `text_fields`: system notices such as "X 撤回了一条消息" have
//! moved between fields across QQ builds, and revoke detection must not depend
//! on knowing exactly which one is in fashion.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::model::{RecalledContent, SessionKind};
use crate::proto::{Message, WireValue};
use crate::schema::{Cell, RawRow, TableInfo};

// Column names as stored by NTQQ.
pub const COL_MSG_ID: &str = "40001";
pub const COL_MSG_TYPE: &str = "40011";
pub const COL_SUB_TYPE: &str = "40012";
pub const COL_DIRECTION: &str = "40013";
pub const COL_SENDER_UID: &str = "40020";
pub const COL_SESSION_ID: &str = "40021";
pub const COL_SESSION_NUMBER: &str = "40030";
pub const COL_SENDER_NUMBER: &str = "40033";
pub const COL_TIMESTAMP: &str = "40050";
pub const COL_SENDER_CARD: &str = "40093";
pub const COL_BODY: &str = "40800";

// Protobuf field numbers inside one MsgContent.
const SEGMENT: u32 = 40800;
const C_TYPE: u32 = 45002;
const C_TEXT: u32 = 45101;
const C_FILE_NAME: u32 = 45402;
const C_FILE_SIZE: u32 = 45405;
const C_DURATION: u32 = 45410;
const C_LOCAL_PATH: u32 = 45812;
const C_FALLBACK_TEXT: u32 = 45815;
const C_FACE_TEXT: u32 = 47602;
const C_REPLY_SUMMARY: u32 = 47413;
const C_GRAY_XML: u32 = 48214;
const C_REFERENCE: u32 = 45001;
const C_EVENT_TIME: u32 = 49155;
const C_ACTOR_UID: u32 = 47703;
const C_TARGET_UID: u32 = 47704;
const C_ACTOR_NICK: u32 = 47705;
const C_ACTOR_REMARK: u32 = 47706;
const C_EMBEDDED: u32 = 47710;
const C_TIP_SENTENCE: u32 = 47713;
const C_TARGET_NICK: u32 = 47714;
const C_TARGET_REMARK: u32 = 47715;

// Content types (field 45002).
pub const T_TEXT: i64 = 1;
pub const T_IMAGE: i64 = 2;
pub const T_FILE: i64 = 3;
pub const T_VOICE: i64 = 4;
pub const T_VIDEO: i64 = 5;
pub const T_STICKER: i64 = 6;
pub const T_REPLY: i64 = 7;
pub const T_GRAY_TIP: i64 = 8;

/// Outer message type (column 40011) used for system notices.
pub const SYSTEM_MSG_TYPE: i64 = 17;

const MAX_TEXT_FIELDS: usize = 96;
const MAX_TEXT_FIELD_LEN: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Segment {
    Text {
        text: String,
    },
    Image {
        file_name: Option<String>,
        local_path: Option<String>,
    },
    Video {
        file_name: Option<String>,
    },
    File {
        file_name: Option<String>,
        size: Option<i64>,
    },
    Sticker {
        label: Option<String>,
    },
    Voice {
        duration: Option<i64>,
    },
    Reply {
        text: String,
        summary: Option<String>,
    },
    /// A system notice row ("X 撤回了一条消息", "Y 加入了群聊", …).
    GrayTip {
        /// The sentence shown in the chat, field 47713. Empty when the notice
        /// carries its text inside `embedded` instead.
        text: Option<String>,
        xml: Option<String>,
        /// Who triggered the notice (field 47703) and their display name (47705 / 47706).
        actor_uid: Option<String>,
        actor_name: Option<String>,
        /// Whom the notice is about (field 47704) and their display name (47714 / 47715).
        /// For a revoke this is the sender of the revoked message.
        target_uid: Option<String>,
        target_name: Option<String>,
        /// What the notice points at (field 45001). This is an id of its own,
        /// not the row's message id; archived messages keep theirs so a notice
        /// can be matched against them.
        reference: Option<i64>,
        /// A message embedded in the notice (field 47710). For revokes this is
        /// the revoked message itself.
        embedded: Option<Box<Segment>>,
        /// When the thing happened, field 49155.
        event_time: Option<i64>,
    },
    Other {
        content_type: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParsedMessage {
    /// Account folder the row came from (set by the caller, not read from QQ).
    pub account: String,
    pub table: String,
    pub row_key: i64,
    pub kind: SessionKind,
    pub msg_id: Option<i64>,
    pub msg_type: Option<i64>,
    pub is_outgoing: bool,
    pub sender_uid: Option<String>,
    pub sender_number: Option<String>,
    pub sender_card: Option<String>,
    pub session_id: Option<String>,
    pub session_number: Option<String>,
    pub timestamp: Option<i64>,
    pub segments: Vec<Segment>,
    /// Every numeric column of the row; used to match revoke references later.
    pub numbers: BTreeMap<String, i64>,
    /// The 45001 identifiers carried by this message's own content.
    pub content_ids: Vec<i64>,
    /// All text-like protobuf strings in the body, verbatim.
    pub text_fields: Vec<String>,
}

fn positive(v: Option<i64>) -> Option<i64> {
    v.filter(|x| *x > 0)
}

fn nonempty(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.trim().is_empty())
}

fn decode_segment(m: &Message) -> Segment {
    let ct = m.varint(C_TYPE).unwrap_or(0);
    let text = m.text(C_TEXT);
    let file_name = nonempty(m.text(C_FILE_NAME));
    match ct {
        T_TEXT => Segment::Text { text: text.unwrap_or_default() },
        T_IMAGE => Segment::Image {
            file_name,
            local_path: nonempty(m.text(C_LOCAL_PATH)),
        },
        T_FILE => Segment::File {
            file_name,
            size: positive(m.varint(C_FILE_SIZE)),
        },
        T_VOICE => Segment::Voice { duration: positive(m.varint(C_DURATION)) },
        T_VIDEO => Segment::Video { file_name },
        T_STICKER => Segment::Sticker {
            label: nonempty(m.text(C_FACE_TEXT)).or_else(|| {
                m.all(C_FALLBACK_TEXT)
                    .filter_map(wire_text)
                    .find(|s| !s.is_empty())
            }),
        },
        T_REPLY => Segment::Reply {
            text: text.unwrap_or_default(),
            summary: nonempty(m.text(C_REPLY_SUMMARY)),
        },
        T_GRAY_TIP => Segment::GrayTip {
            // JSON-style tips keep their payload in 45101 instead of 47713.
            text: nonempty(m.text(C_TIP_SENTENCE)).or(nonempty(text)),
            xml: nonempty(m.text(C_GRAY_XML)),
            actor_uid: nonempty(m.text(C_ACTOR_UID)),
            actor_name: nonempty(m.text(C_ACTOR_NICK)).or_else(|| nonempty(m.text(C_ACTOR_REMARK))),
            target_uid: nonempty(m.text(C_TARGET_UID)),
            target_name: nonempty(m.text(C_TARGET_NICK)).or_else(|| nonempty(m.text(C_TARGET_REMARK))),
            reference: positive(m.varint(C_REFERENCE)),
            embedded: m.bytes(C_EMBEDDED).map(|b| Box::new(decode_segment(&Message::decode(b)))),
            event_time: positive(m.varint(C_EVENT_TIME)),
        },
        _ => match nonempty(text) {
            Some(text) => Segment::Text { text },
            None => Segment::Other { content_type: ct },
        },
    }
}

fn decode_segments(body: Option<&[u8]>) -> Vec<Segment> {
    let Some(body) = body.filter(|b| !b.is_empty()) else {
        return Vec::new();
    };
    Message::decode(body)
        .all(SEGMENT)
        .filter_map(|v| match v {
            WireValue::Bytes(b) => Some(decode_segment(&Message::decode(b))),
            _ => None,
        })
        .collect()
}

fn is_text_like(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_TEXT_FIELD_LEN || bytes.is_empty() {
        return false;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.chars().all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')),
        Err(_) => false,
    }
}

fn push_text(out: &mut Vec<String>, bytes: &[u8]) {
    if out.len() < MAX_TEXT_FIELDS && is_text_like(bytes) {
        if let Ok(s) = std::str::from_utf8(bytes) {
            out.push(s.to_string());
        }
    }
}

/// Collect text-like fields from each MsgContent and, when a field is itself
/// an embedded message, from that message's own fields one level down.
fn collect_text_fields(body: Option<&[u8]>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(body) = body.filter(|b| !b.is_empty()) else {
        return out;
    };
    for seg in Message::decode(body).all(SEGMENT).filter_map(WireValue::as_bytes) {
        for (_, v) in Message::decode(seg).iter() {
            let WireValue::Bytes(b) = v else { continue };
            push_text(&mut out, b);
            if is_text_like(b) {
                continue;
            }
            // Text can be valid protobuf by accident, so only descend into
            // non-text fields that parse completely.
            let nested = Message::decode(b);
            if !nested.truncated && !nested.is_empty() {
                for (_, v2) in nested.iter() {
                    if let WireValue::Bytes(b2) = v2 {
                        push_text(&mut out, b2);
                    }
                }
            }
        }
    }
    out
}

fn wire_text(v: &WireValue) -> Option<String> {
    match v {
        WireValue::Bytes(b) if is_text_like(b) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    }
}

/// The 45001 identifiers of a message's own content segments.
fn content_ids(body: Option<&[u8]>) -> Vec<i64> {
    let Some(body) = body.filter(|b| !b.is_empty()) else {
        return Vec::new();
    };
    Message::decode(body)
        .all(SEGMENT)
        .filter_map(WireValue::as_bytes)
        .filter_map(|seg| Message::decode(seg).varint(C_REFERENCE))
        .filter(|id| *id > 0)
        .collect()
}

impl ParsedMessage {
    /// `true` when the row has no readable content at all.
    pub fn is_empty_body(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn has_gray_tip(&self) -> bool {
        self.segments.iter().any(|s| matches!(s, Segment::GrayTip { .. }))
    }

    /// Cheap pre-filter; revoke detection still scans every new row.
    pub fn looks_like_system_notice(&self) -> bool {
        self.has_gray_tip() || self.msg_type == Some(SYSTEM_MSG_TYPE)
    }

    /// Concatenated text of all text-bearing segments.
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for s in &self.segments {
            match s {
                Segment::Text { text } | Segment::Reply { text, .. } => out.push_str(text),
                _ => {}
            }
        }
        out.trim().to_string()
    }

    fn primary(&self) -> Option<&Segment> {
        self.segments
            .iter()
            .find(|s| !matches!(s, Segment::Reply { text, .. } if text.is_empty()))
    }

    /// Content for display and for the archive.
    pub fn to_content(&self) -> RecalledContent {
        let text = self.text_content();
        if !text.is_empty() {
            return RecalledContent::Text { text };
        }
        self.primary().map(Segment::to_content).unwrap_or(RecalledContent::Other { label: UNREADABLE_LABEL.into() })
    }
}

impl Segment {
    /// This one segment as display content.
    pub fn to_content(&self) -> RecalledContent {
        match self {
            Segment::Text { text } => RecalledContent::Text { text: text.clone() },
            Segment::Reply { text, .. } if !text.trim().is_empty() => RecalledContent::Text { text: text.clone() },
            Segment::Image { file_name, local_path } => RecalledContent::Image {
                file_name: file_name.clone(),
                local_path: local_path.clone(),
            },
            Segment::Video { file_name } => RecalledContent::Video {
                file_name: file_name.clone(),
                local_path: None,
            },
            Segment::File { file_name, size } => RecalledContent::File {
                file_name: file_name.clone(),
                size: *size,
                local_path: None,
            },
            Segment::Sticker { label } => RecalledContent::Sticker { label: label.clone() },
            Segment::Voice { .. } => RecalledContent::Other { label: "[语音消息]".into() },
            Segment::GrayTip { .. } => RecalledContent::Other { label: "[系统提示]".into() },
            Segment::Reply { .. } => RecalledContent::Other { label: UNREADABLE_LABEL.into() },
            Segment::Other { content_type } => RecalledContent::Other { label: format!("[消息类型 {content_type}]") },
        }
    }
}

/// Placeholder shown when a row's content cannot be read.
pub const UNREADABLE_LABEL: &str = "[无法识别的内容]";

fn cell_i64(row: &RawRow, col: &str) -> Option<i64> {
    row.cells.get(col).and_then(Cell::as_i64)
}

fn cell_string(row: &RawRow, col: &str) -> Option<String> {
    match row.cells.get(col) {
        Some(Cell::Text(s)) => Some(s.clone()),
        Some(Cell::Int(i)) => Some(i.to_string()),
        Some(Cell::Blob(b)) => std::str::from_utf8(b).ok().map(str::to_string),
        _ => None,
    }
}

pub fn parse_row(account: &str, table: &TableInfo, row: &RawRow) -> ParsedMessage {
    let body = row.cells.get(COL_BODY).and_then(Cell::as_bytes);
    let msg_type = cell_i64(row, COL_MSG_TYPE);
    let segments = decode_segments(body);
    let content_ids = content_ids(body);
    let text_fields = collect_text_fields(body);
    let numbers = row
        .cells
        .iter()
        .filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n)))
        .collect();
    ParsedMessage {
        account: account.to_string(),
        table: table.name.clone(),
        row_key: row.key,
        kind: table.kind,
        msg_id: cell_i64(row, COL_MSG_ID),
        msg_type,
        is_outgoing: cell_i64(row, COL_DIRECTION) == Some(1),
        sender_uid: cell_string(row, COL_SENDER_UID),
        sender_number: cell_string(row, COL_SENDER_NUMBER),
        sender_card: cell_string(row, COL_SENDER_CARD),
        session_id: cell_string(row, COL_SESSION_ID),
        session_number: cell_string(row, COL_SESSION_NUMBER),
        timestamp: cell_i64(row, COL_TIMESTAMP),
        segments,
        numbers,
        content_ids,
        text_fields,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::encode;

    fn seg(fields: &[(u32, WireValue)]) -> Vec<u8> {
        let mut out = Vec::new();
        encode::push(&mut out, fields);
        out
    }

    fn body(segments: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for s in segments {
            encode::f_bytes(SEGMENT, s, &mut out);
        }
        out
    }

    fn varint(no: u32, v: i64) -> (u32, WireValue) {
        (no, WireValue::Varint(v))
    }

    fn text(no: u32, v: &str) -> (u32, WireValue) {
        (no, WireValue::Bytes(v.as_bytes().to_vec()))
    }

    fn row_with(cells: &[(&str, Cell)]) -> RawRow {
        RawRow {
            table: "group_msg_table".into(),
            key: 42,
            cells: cells.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
        }
    }

    fn table_info() -> TableInfo {
        TableInfo {
            name: "group_msg_table".into(),
            kind: SessionKind::Group,
            columns: Vec::new(),
            key_column: "rowid".into(),
            without_rowid: false,
        }
    }

    #[test]
    fn decodes_common_segment_types() {
        let cases: Vec<(Vec<u8>, Vec<Segment>)> = vec![
            (
                body(&[seg(&[varint(C_TYPE, T_TEXT), text(C_TEXT, "你好，世界")])]),
                vec![Segment::Text { text: "你好，世界".into() }],
            ),
            (
                body(&[seg(&[
                    varint(C_TYPE, T_IMAGE),
                    // 45411 / 45412: width and height
                    varint(45411, 1080),
                    varint(45412, 720),
                    text(C_FILE_NAME, "a.jpg"),
                    text(C_LOCAL_PATH, r"C:\x\a.jpg"),
                ])]),
                vec![Segment::Image {
                    file_name: Some("a.jpg".into()),
                    local_path: Some(r"C:\x\a.jpg".into()),
                }],
            ),
            (
                body(&[seg(&[varint(C_TYPE, T_FILE), text(C_FILE_NAME, "报告.pdf"), varint(C_FILE_SIZE, 1024)])]),
                vec![Segment::File { file_name: Some("报告.pdf".into()), size: Some(1024) }],
            ),
            (
                body(&[seg(&[varint(C_TYPE, T_STICKER), text(C_FACE_TEXT, "/汪汪")])]),
                vec![Segment::Sticker { label: Some("/汪汪".into()) }],
            ),
            // unknown content type with text is kept as text, not dropped
            (
                body(&[seg(&[varint(C_TYPE, 44), text(C_TEXT, "新类型")])]),
                vec![Segment::Text { text: "新类型".into() }],
            ),
            (
                body(&[seg(&[varint(C_TYPE, 44)])]),
                vec![Segment::Other { content_type: 44 }],
            ),
        ];
        for (bytes, expected) in cases {
            assert_eq!(decode_segments(Some(&bytes)), expected);
        }
        assert!(decode_segments(None).is_empty());
        assert!(decode_segments(Some(&[])).is_empty());
    }

    #[test]
    fn reply_message_combines_quote_and_text() {
        let bytes = body(&[
            seg(&[varint(C_TYPE, T_REPLY), varint(47402, 12345), text(C_REPLY_SUMMARY, "被引用的话")]),
            seg(&[varint(C_TYPE, T_TEXT), text(C_TEXT, "回复内容")]),
        ]);
        let segments = decode_segments(Some(&bytes));
        assert_eq!(segments.len(), 2);
        let cells = vec![
            ("40011", Cell::Int(9)),
            ("40013", Cell::Int(1)),
            ("40800", Cell::Blob(bytes)),
        ];
        let m = parse_row("10001", &table_info(), &row_with(&cells));
        assert!(m.is_outgoing);
        assert_eq!(m.text_content(), "回复内容");
        assert_eq!(m.to_content(), RecalledContent::Text { text: "回复内容".into() });
    }

    #[test]
    fn empty_body_means_placeholder() {
        for body_cell in [Cell::Null, Cell::Blob(Vec::new())] {
            let m = parse_row("10001", &table_info(), &row_with(&[("40011", Cell::Int(1)), ("40800", body_cell)]));
            assert!(m.is_empty_body());
            assert!(m.text_fields.is_empty());
            assert!(!m.has_gray_tip());
            assert_eq!(m.to_content(), RecalledContent::Other { label: "[无法识别的内容]".into() });
        }
    }

    #[test]
    fn row_columns_are_mapped() {
        let m = parse_row(
            "10001",
            &table_info(),
            &row_with(&[
                ("40001", Cell::Int(7_637_455_716_438_164_227)),
                ("40011", Cell::Int(2)),
                ("40013", Cell::Int(0)),
                ("40020", Cell::Text("u_abc".into())),
                ("40033", Cell::Text("12345".into())),
                ("40021", Cell::Text("987654".into())),
                ("40050", Cell::Int(1_700_000_000)),
                ("40093", Cell::Text("群名片".into())),
                ("40012", Cell::Int(0)),
            ]),
        );
        assert_eq!(m.row_key, 42);
        assert!(!m.is_outgoing);
        assert_eq!(m.sender_uid.as_deref(), Some("u_abc"));
        assert_eq!(m.sender_card.as_deref(), Some("群名片"));
        assert_eq!(m.session_id.as_deref(), Some("987654"));
        assert_eq!(m.timestamp, Some(1_700_000_000));
        assert_eq!(m.numbers.get("40001"), Some(&7_637_455_716_438_164_227));
        assert!(m.numbers.contains_key("40012"));
    }

    #[test]
    fn media_content_summary() {
        let bytes = body(&[seg(&[varint(C_TYPE, T_FILE), text(C_FILE_NAME, "x.zip"), varint(C_FILE_SIZE, 9)])]);
        let m = parse_row("10001", &table_info(), &row_with(&[("40800", Cell::Blob(bytes))]));
        assert_eq!(
            m.to_content(),
            RecalledContent::File { file_name: Some("x.zip".into()), size: Some(9), local_path: None }
        );
    }

    #[test]
    fn text_fields_collect_nested_notices() {
        let notice = r#"{"appID":"com.tencent.qq.notify.revokedmsg","msgSeq":123456}"#;
        let mut inner = Vec::new();
        encode::f_bytes(45101, notice.as_bytes(), &mut inner);
        let mut outer = seg(&[varint(C_TYPE, T_GRAY_TIP)]);
        encode::f_bytes(47710, &inner, &mut outer);
        let bytes = body(&[outer]);
        let fields = collect_text_fields(Some(&bytes));
        assert!(fields.iter().any(|f| f == notice), "{fields:?}");
    }
}
