//! Recognises revoke notices ("X 撤回了一条消息") and what they refer to.
//!
//! A notice is either an XML blob (`<sysmsg type="revokemsg">…`), a JSON blob
//! (`{"appID":"com.tencent.qq.notify.revokedmsg",…}`) or, on some builds, a
//! plain gray-tip string. The exact field layout has changed between QQ
//! versions, so this module is deliberately shape-agnostic: it looks at every
//! text the row carries and pulls out
//!
//! - the human-readable sentence (`replacemsg`, `replace`, …),
//! - who revoked (protobuf 47703/47705, or JSON keys mentioning the operator),
//! - every numeric reference that could identify the revoked message
//!   (`newmsgid`, `msgseq`, `msseq`, `random`, …).
//!
//! False positives matter: a chat message saying "撤回了也没用" is not a
//! notice. Therefore a bare "撤回" only counts on rows that are already system
//! notices; structured markers such as `revokemsg` count on any row.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value as Json;

use crate::parser::{ParsedMessage, Segment};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RevokeTip {
    /// e.g. `"张三" 撤回了一条消息`
    pub tip_text: Option<String>,
    pub operator_uid: Option<String>,
    pub operator_name: Option<String>,
    /// Whose message was revoked, when the notice says so (protobuf 47704 / 47714).
    pub target_uid: Option<String>,
    pub target_name: Option<String>,
    /// When the revoked message was sent, when the notice says so (protobuf 49155).
    pub target_time: Option<i64>,
    /// `(name, value)` pairs that may identify the revoked message.
    pub references: Vec<(String, i64)>,
    /// The revoked message itself, for notices that carry it (protobuf 47710).
    pub embedded: Option<Segment>,
}

static RE_REPLACE_XML: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<replacemsg>\s*(?:<!\[CDATA\[)?\s*(.*?)\s*(?:\]\]>)?\s*</replacemsg\s*>").unwrap()
});
static RE_XML_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    // A numeric leaf element, e.g. `<newmsgid>123456</newmsgid>`. (The regex
    // engine has no backreferences, so the closing tag itself is not checked.)
    Regex::new(r"(?is)<([a-z_][a-z0-9_]*)>\s*(-?\d{3,})\s*</").unwrap()
});

/// JSON keys (lower-case, substring match) that read like the notice sentence.
const TIP_KEYS: &[&str] = &["replace", "replacemsg", "tip", "content", "title", "wording", "name", "text"];
/// Key fragments that mark a number as a message reference rather than a count or timestamp.
const REF_KEYS: &[&str] = &["msgid", "msgseq", "msseq", "newseq", "shrand", "rand", "msguid"];

fn looks_structured(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with('{') || t.starts_with('[') || t.starts_with('<')
}

fn has_strong_marker(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("revokemsg") || l.contains("revokedmsg") || l.contains("notify.revoke")
}

fn nonempty(s: String) -> Option<String> {
    if s.trim().is_empty() { None } else { Some(s.trim().to_string()) }
}

fn is_ref_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    REF_KEYS.iter().any(|f| k.contains(f))
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("<![CDATA[", "")
        .replace("]]>", "")
        .replace("&amp;", "&")
}

/// When you revoke your own message, QQ often leaves 47713 (the sentence)
/// empty and instead puts the revoked message itself into 47710, alongside
/// both the operator's and the original sender's uids. That combination is
/// specific enough to count as a revoke notice without the word "撤回".
fn has_embedded_revoke(msg: &ParsedMessage) -> bool {
    msg.segments.iter().any(|seg| match seg {
        Segment::GrayTip { embedded: Some(inner), actor_uid, target_uid, .. } => {
            actor_uid.is_some() && target_uid.is_some() && !matches!(inner.as_ref(), Segment::GrayTip { .. })
        }
        _ => false,
    })
}

/// Parse JSON, tolerating the common "JSON inside a JSON string" escaping.
fn parse_json_lenient(s: &str, depth: u8) -> Option<Json> {
    if depth == 0 {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Json>(s) {
        return Some(v);
    }
    if s.contains("\\\"") {
        return serde_json::from_str::<Json>(&s.replace("\\\"", "\"")).ok();
    }
    None
}

#[derive(Default)]
struct JsonScan {
    numbers: Vec<(String, i64)>,
    /// Key and value of every string that mentions revoking.
    sentences: Vec<(String, String)>,
}

impl JsonScan {
    fn walk(&mut self, v: &Json, key: &str, depth: u8) {
        match v {
            Json::Object(map) => {
                for (k, val) in map {
                    self.walk(val, k, depth);
                }
            }
            Json::Array(items) => {
                for val in items {
                    self.walk(val, key, depth);
                }
            }
            Json::Number(n) => {
                if let Some(i) = n.as_i64() {
                    self.numbers.push((key.to_string(), i));
                }
            }
            Json::String(s) => {
                if let Ok(i) = s.trim().parse::<i64>() {
                    self.numbers.push((key.to_string(), i));
                } else if s.contains("撤回") {
                    self.sentences.push((key.to_string(), s.clone()));
                } else if looks_structured(s) && depth > 0 {
                    if let Some(inner) = parse_json_lenient(s, 1) {
                        self.walk(&inner, key, depth - 1);
                    }
                }
            }
            _ => {}
        }
    }
}

/// `Some` when `msg` is a revoke notice, with everything we could read from it.
pub fn analyze(msg: &ParsedMessage) -> Option<RevokeTip> {
    let mut candidates: Vec<&str> = msg.text_fields.iter().map(String::as_str).collect();
    for seg in &msg.segments {
        match seg {
            Segment::Text { text } | Segment::Reply { text, .. } => candidates.push(text),
            Segment::GrayTip { text, xml, embedded, .. } => {
                candidates.extend(text.as_deref());
                candidates.extend(xml.as_deref());
                if let Some(Segment::GrayTip { text: Some(t), .. }) = embedded.as_deref() {
                    candidates.push(t);
                }
            }
            _ => {}
        }
    }
    candidates.dedup();

    let strong = candidates.iter().any(|c| has_strong_marker(c));
    let weak = msg.looks_like_system_notice() && candidates.iter().any(|c| c.contains("撤回"));
    let structured = msg.looks_like_system_notice() && has_embedded_revoke(msg);
    if !strong && !weak && !structured {
        return None;
    }

    let mut tip = RevokeTip::default();
    let mut gray_sentence: Option<String> = None;
    let mut embedded_sentence: Option<String> = None;
    for seg in &msg.segments {
        if let Segment::GrayTip { text, actor_uid, actor_name, target_uid, target_name, reference, embedded, event_time, .. } = seg {
            tip.operator_uid = tip.operator_uid.or_else(|| actor_uid.clone());
            tip.operator_name = tip.operator_name.or_else(|| actor_name.clone());
            tip.target_uid = tip.target_uid.or_else(|| target_uid.clone());
            tip.target_name = tip.target_name.or_else(|| target_name.clone());
            if tip.target_time.is_none() {
                tip.target_time = *event_time;
            }
            if let Some(id) = reference {
                tip.references.push(("contentid".to_string(), *id));
            }
            gray_sentence = gray_sentence.or_else(|| text.clone());
            if let Some(inner) = embedded {
                match inner.as_ref() {
                    // Wording wrapped as a notice is not the revoked message.
                    Segment::GrayTip { text, .. } => embedded_sentence = embedded_sentence.or_else(|| text.clone()),
                    other => tip.embedded = tip.embedded.or_else(|| Some(other.clone())),
                }
            }
        }
    }

    let mut xml_sentence = None;
    let mut json_sentences: Vec<(String, String)> = Vec::new();
    let mut operator_names: Vec<String> = Vec::new();
    for c in candidates.iter().filter(|c| looks_structured(c)) {
        let t = c.trim();
        if t.starts_with('<') {
            if xml_sentence.is_none() {
                xml_sentence = RE_REPLACE_XML.captures(t).and_then(|m| m.get(1)).map(|m| unescape_xml(m.as_str()));
            }
            for cap in RE_XML_NUMBER.captures_iter(t) {
                let (Some(tag), Some(num)) = (cap.get(1), cap.get(2)) else { continue };
                if is_ref_key(tag.as_str()) {
                    if let Ok(n) = num.as_str().parse::<i64>() {
                        tip.references.push((tag.as_str().to_ascii_lowercase(), n));
                    }
                }
            }
        } else if let Some(v) = parse_json_lenient(t, 2) {
            let mut scan = JsonScan::default();
            scan.walk(&v, "", 2);
            for (k, n) in scan.numbers {
                if is_ref_key(&k) {
                    tip.references.push((k.to_ascii_lowercase(), n));
                }
            }
            let k = scan_key(&v);
            if let Some(name) = k {
                operator_names.push(name);
            }
            json_sentences.extend(scan.sentences);
        }
    }
    tip.references.dedup();

    if tip.operator_name.is_none() {
        tip.operator_name = operator_names.into_iter().find_map(nonempty);
    }
    tip.tip_text = xml_sentence
        .and_then(nonempty)
        .or_else(|| pick_sentence(&json_sentences))
        .or_else(|| nonempty(gray_sentence.unwrap_or_default()))
        .or_else(|| embedded_sentence.and_then(nonempty))
        .or_else(|| candidates.iter().find(|c| !looks_structured(c) && c.contains("撤回")).and_then(|c| nonempty(c.to_string())))
        .or_else(|| tip.operator_name.clone().map(|name| format!("{name} 撤回了一条消息")));
    Some(tip)
}

/// The first string under a key that mentions the operator and a name.
fn scan_key(v: &Json) -> Option<String> {
    match v {
        Json::Object(map) => {
            for (k, val) in map {
                let kl = k.to_ascii_lowercase();
                let looks_right = kl.contains("operator") && (kl.contains("nick") || kl.contains("name"));
                if looks_right {
                    if let Json::String(s) = val {
                        return Some(s.clone());
                    }
                }
                if let Some(found) = scan_key(val) {
                    return Some(found);
                }
            }
            None
        }
        Json::Array(items) => items.iter().find_map(scan_key),
        _ => None,
    }
}

fn pick_sentence(sentences: &[(String, String)]) -> Option<String> {
    let ranked = |k: &str| TIP_KEYS.iter().position(|t| k.to_ascii_lowercase().contains(t)).unwrap_or(usize::MAX);
    sentences
        .iter()
        .min_by_key(|(k, v)| (ranked(k), v.len()))
        .and_then(|(_, v)| nonempty(v.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(msg_type: Option<i64>, text_fields: &[&str], segments: Vec<Segment>) -> ParsedMessage {
        ParsedMessage {
            account: "10001".into(),
            table: "group_msg_table".into(),
            row_key: 1,
            kind: crate::model::SessionKind::Group,
            msg_id: Some(1),
            msg_type,
            is_outgoing: false,
            sender_uid: None,
            sender_number: None,
            sender_card: None,
            session_id: Some("100".into()),
            session_number: Some("100".into()),
            timestamp: Some(1),
            segments,
            numbers: Default::default(),
            content_ids: Vec::new(),
            text_fields: text_fields.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn gray_tip(text: &str, actor: Option<&str>) -> Segment {
        Segment::GrayTip {
            text: Some(text.to_string()),
            xml: None,
            actor_uid: actor.map(str::to_string),
            actor_name: None,
            target_uid: None,
            target_name: None,
            reference: None,
            embedded: None,
            event_time: None,
        }
    }

    /// Revoking your own message on 9.9.36 leaves 47713 empty; the revoked
    /// message itself is in 47710 and both uids are present.
    #[test]
    fn own_revoke_without_a_sentence_is_recognised_by_its_embedded_message() {
        let seg = Segment::GrayTip {
            text: None,
            xml: None,
            actor_uid: Some("u_self".into()),
            actor_name: Some("我".into()),
            target_uid: Some("u_peer".into()),
            target_name: None,
            reference: Some(770_001),
            embedded: Some(Box::new(Segment::Text { text: "刚发的".into() })),
            event_time: None,
        };
        let tip = analyze(&message(Some(5), &[], vec![seg])).unwrap();
        assert!(matches!(tip.embedded, Some(Segment::Text { .. })));
        assert_eq!(tip.references, vec![("contentid".to_string(), 770_001)]);
        assert_eq!(tip.tip_text.as_deref(), Some("我 撤回了一条消息"));
    }

    /// A social gray tip with only one person is not a revoke, even if it
    /// carries an embedded text.
    #[test]
    fn a_tip_with_only_one_person_is_not_a_revoke() {
        let seg = Segment::GrayTip {
            text: Some("拍了拍".into()),
            xml: None,
            actor_uid: Some("u_a".into()),
            actor_name: Some("甲".into()),
            target_uid: None,
            target_name: None,
            reference: Some(770_002),
            embedded: Some(Box::new(Segment::Text { text: "你好".into() })),
            event_time: None,
        };
        assert!(analyze(&message(Some(5), &[], vec![seg])).is_none());
    }

    #[test]
    fn current_layout_yields_sentence_people_and_the_revoked_message() {
        // The shape observed on QQ 9.9.36: a type-5 row whose gray-tip segment
        // holds the sentence, both members, a reference and the message itself.
        let revoked = Segment::Text { text: "周五之前交".into() };
        let seg = Segment::GrayTip {
            text: Some("李四撤回了一条消息".into()),
            xml: None,
            actor_uid: Some("u_op".into()),
            actor_name: Some("李四".into()),
            target_uid: Some("u_zhang".into()),
            target_name: Some("张三".into()),
            reference: Some(7_001_000_000_000_000_001),
            embedded: Some(Box::new(revoked.clone())),
            event_time: Some(1_700_000_000),
        };
        let tip = analyze(&message(Some(5), &[], vec![seg])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("李四撤回了一条消息"));
        assert_eq!(tip.operator_uid.as_deref(), Some("u_op"));
        assert_eq!(tip.operator_name.as_deref(), Some("李四"));
        assert_eq!(tip.target_uid.as_deref(), Some("u_zhang"));
        assert_eq!(tip.target_name.as_deref(), Some("张三"));
        assert_eq!(tip.target_time, Some(1_700_000_000));
        assert_eq!(tip.references, vec![("contentid".to_string(), 7_001_000_000_000_000_001)]);
        assert_eq!(tip.embedded, Some(revoked));
    }

    #[test]
    fn wording_wrapped_as_a_nested_notice_is_not_the_revoked_message() {
        let inner = Segment::GrayTip {
            text: Some("王五撤回了一条消息".into()),
            xml: None,
            actor_uid: None,
            actor_name: None,
            target_uid: None,
            target_name: None,
            reference: None,
            embedded: None,
            event_time: None,
        };
        let outer = Segment::GrayTip {
            text: None,
            xml: None,
            actor_uid: None,
            actor_name: None,
            target_uid: None,
            target_name: None,
            reference: None,
            embedded: Some(Box::new(inner)),
            event_time: None,
        };
        let tip = analyze(&message(Some(5), &[], vec![outer])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("王五撤回了一条消息"));
        assert!(tip.embedded.is_none());
    }

    #[test]
    fn a_notice_without_the_word_is_left_alone() {
        // "X 加入了群聊" has the same fields as a revoke; only the wording tells them apart.
        let seg = Segment::GrayTip {
            text: Some("李四 加入了群聊".into()),
            actor_uid: Some("u_op".into()),
            actor_name: Some("李四".into()),
            reference: Some(7_001_000_000_000_000_002),
            xml: None,
            target_uid: None,
            target_name: None,
            embedded: None,
            event_time: None,
        };
        assert!(analyze(&message(Some(5), &[], vec![seg])).is_none());
    }

    #[test]
    fn xml_notice_yields_sentence_and_references() {
        let xml = r#"<sysmsg type="revokemsg"><revokemsg><session type="group" uin="100" shmsgseq="77"/><newmsgid>1234567890123456789</newmsgid><msgseq>4567</msgseq><replacemsg><![CDATA["张三" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>"#;
        let tip = analyze(&message(Some(17), &[xml], vec![gray_tip(xml, Some("u_op"))])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("\"张三\" 撤回了一条消息"));
        assert_eq!(tip.operator_uid.as_deref(), Some("u_op"));
        assert!(tip.references.contains(&("newmsgid".to_string(), 1234567890123456789)));
        assert!(tip.references.contains(&("msgseq".to_string(), 4567)));
    }

    #[test]
    fn json_notice_yields_sentence_operator_and_references() {
        let json = r#"{"appID":"com.tencent.qq.notify.revokedmsg","msgSeq":456789,"newMsgSeq":456789,"operatorNick":"李四","replace":"\"李四\" 撤回了一条消息"}"#;
        let tip = analyze(&message(Some(2), &[json], vec![])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("\"李四\" 撤回了一条消息"));
        assert_eq!(tip.operator_name.as_deref(), Some("李四"));
        assert_eq!(tip.references.len(), 2);
    }

    #[test]
    fn escaped_json_string_is_parsed() {
        let json = r#"{\"appID\":\"com.tencent.multimsg.revokedmsg\",\"msg\":[{\"newMsgSeq\":88,\"replace\":\"王五 撤回了一条消息\"}]}"#;
        let tip = analyze(&message(Some(17), &[json], vec![])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("王五 撤回了一条消息"));
        assert!(tip.references.contains(&("newmsgseq".to_string(), 88)));
    }

    #[test]
    fn plain_chat_text_with_the_word_is_not_a_notice() {
        assert!(analyze(&message(Some(2), &[], vec![Segment::Text { text: "撤回了也没用，我都看到了".into() }])).is_none());
        assert!(analyze(&message(Some(2), &["我刚才撤回了一条消息"], vec![])).is_none());
    }

    #[test]
    fn plain_gray_tip_counts_but_structured_text_in_chat_does_not() {
        let tip = analyze(&message(Some(17), &[], vec![gray_tip("王五 撤回了一条消息", None)])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("王五 撤回了一条消息"));
        assert!(tip.references.is_empty());
    }

    #[test]
    fn unrelated_notices_are_ignored() {
        let json = r#"{"appID":"com.tencent.qq.notify.sysmsg","text":"张三 加入了群聊"}"#;
        assert!(analyze(&message(Some(17), &[json], vec![gray_tip(json, None)])).is_none());
    }

    #[test]
    fn xml_entities_are_unescaped() {
        let xml = r#"<sysmsg type="revokemsg"><revokemsg><newmsgid>123456</newmsgid><replacemsg>Tom &amp; Jerry 撤回了一条消息</replacemsg></revokemsg></sysmsg>"#;
        let tip = analyze(&message(Some(17), &[xml], vec![])).unwrap();
        assert_eq!(tip.tip_text.as_deref(), Some("Tom & Jerry 撤回了一条消息"));
        assert_eq!(tip.references, vec![("newmsgid".to_string(), 123456)]);
    }
}
