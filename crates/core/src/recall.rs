//! Deciding that a message was revoked, and which message a notice refers to.
//!
//! Two independent signals are combined:
//!
//! 1. **A notice row** ("X 撤回了一条消息"). QQ deletes the revoked message
//!    from its table when it is revoked, so the notice is matched against the
//!    archive in order of certainty: by the reference it carries, by the
//!    message it embeds, by a row that vanished in the same instant, and
//!    finally by "the newest message of that sender" as a guess.
//! 2. **A known row goes away.** A message that was archived and then
//!    disappears from QQ's table, or loses its content, is treated as a second,
//!    weaker signal. The monitor confirms it with a fresh full snapshot before
//!    reporting, because a torn copy could look the same.

use crate::archive::{ArchivedMessage, Archive, NewRecall};
use crate::error::CoreResult;
use crate::model::Confidence;
use crate::parser::{ParsedMessage, Segment};
use crate::revoke::RevokeTip;

/// How many recent messages of a conversation are scanned for reference matches.
const REFERENCE_SCAN: usize = 5000;
/// References below this are too short to tell an id from a count or a timestamp.
const LARGE_ID: i64 = 1_000_000_000_000_000;

pub struct Resolution {
    pub message: Option<ArchivedMessage>,
    pub confidence: Confidence,
}

impl Resolution {
    fn nothing() -> Self {
        Self { message: None, confidence: Confidence::Unknown }
    }

    fn found(message: ArchivedMessage, confidence: Confidence) -> Self {
        Self { message: Some(message), confidence }
    }
}

/// Whether `m` is the message `tip` refers to, beyond doubt: the notice names
/// one of its identifiers. Public so diagnostics can replay a decision.
pub fn references_message(m: &ArchivedMessage, tip: &RevokeTip) -> bool {
    let refs: Vec<i64> = tip.references.iter().map(|(_, v)| *v).collect();
    if refs.is_empty() {
        return false;
    }
    if m.msg_id.is_some_and(|id| refs.contains(&id)) || m.content_ids.iter().any(|c| refs.contains(c)) {
        return true;
    }
    // Other numeric columns only count for ids long enough to be unmistakable.
    refs.iter().filter(|r| **r >= LARGE_ID).any(|r| m.numbers.values().any(|v| v == r))
}

fn from_the_sender(m: &ArchivedMessage, tip: &RevokeTip) -> bool {
    tip.target_uid.is_none() || m.sender_uid == tip.target_uid
}

/// An embedded segment that really is the revoked message, not just wording.
fn is_content(seg: &Segment) -> bool {
    match seg {
        Segment::Text { text } | Segment::Reply { text, .. } => !text.trim().is_empty(),
        Segment::Image { .. } | Segment::Video { .. } | Segment::File { .. } | Segment::Sticker { .. } | Segment::Voice { .. } => true,
        Segment::GrayTip { .. } | Segment::Other { .. } => false,
    }
}

/// Which archived message `tip` (read from `notice`) is about.
///
/// `gone` lists messages archived earlier whose rows disappeared from QQ's
/// table since the previous look.
pub fn resolve_tip(
    notice: &ParsedMessage,
    tip: &RevokeTip,
    archive: &Archive,
    gone: &[ArchivedMessage],
) -> CoreResult<Resolution> {
    let session = notice.session_id.clone().unwrap_or_default();
    let candidates = archive.recent_in_session(&notice.account, &notice.table, &session, REFERENCE_SCAN)?;

    // 1. The notice names an archived message.
    if !tip.references.is_empty() {
        if let Some(found) = candidates.iter().chain(gone.iter()).find(|m| references_message(m, tip)) {
            return Ok(Resolution::found(found.clone(), Confidence::Exact));
        }
    }

    // 2. The notice carries the revoked message itself.
    if let Some(revoked) = tip.embedded.as_ref().filter(|s| is_content(s)) {
        return Ok(Resolution::found(ArchivedMessage::from_notice(notice, tip, revoked), Confidence::Exact));
    }

    // 3. Exactly one message of this conversation vanished in the same instant.
    let in_session: Vec<&ArchivedMessage> =
        gone.iter().filter(|m| m.session_id == session && m.is_usable() && from_the_sender(m, tip)).collect();
    let [only] = in_session[..] else {
        // 4. Otherwise the newest message of that sender that is older than the notice.
        let notice_time = notice.timestamp.unwrap_or(i64::MAX);
        let already = archive.recalled_keys(&notice.account, &notice.table, &session)?;
        let inferred = candidates
            .iter()
            .filter(|m| m.sent_at <= notice_time && from_the_sender(m, tip) && !already.contains(&m.row_key))
            .max_by_key(|m| (m.sent_at, m.row_key))
            .cloned();
        return Ok(match inferred {
            Some(m) => Resolution::found(m, Confidence::Inferred),
            None => Resolution::nothing(),
        });
    };
    Ok(Resolution::found(only.clone(), Confidence::Inferred))
}

/// Build the record for a notice-driven revoke.
pub fn recall_from_notice(notice: &ParsedMessage, tip: &RevokeTip, resolution: Resolution, now: i64) -> NewRecall {
    NewRecall {
        account: notice.account.clone(),
        src_table: notice.table.clone(),
        notice_key: notice.row_key,
        message: resolution.message,
        kind: notice.kind,
        session_id: notice.session_id.clone().unwrap_or_default(),
        session_name: None,
        sender_id: tip.target_uid.clone(),
        sender_name: tip.target_name.clone(),
        recaller_id: tip.operator_uid.clone(),
        recaller_name: tip.operator_name.clone(),
        recalled_at: notice.timestamp.unwrap_or(now),
        confidence: resolution.confidence,
        tip_text: tip.tip_text.clone(),
    }
}

pub const VANISHED_TIP: &str = "消息已从消息库中移除，但没有找到对应的撤回提示";

/// Build the record for the second signal: a known row went blank or vanished.
pub fn recall_from_vanished(archived: &ArchivedMessage, now: i64) -> NewRecall {
    NewRecall {
        account: archived.account.clone(),
        src_table: archived.src_table.clone(),
        notice_key: -archived.row_key.max(1),
        message: Some(archived.clone()),
        kind: archived.kind,
        session_id: archived.session_id.clone(),
        session_name: None,
        sender_id: None,
        sender_name: None,
        recaller_id: None,
        recaller_name: None,
        recalled_at: now,
        confidence: Confidence::Inferred,
        tip_text: Some(VANISHED_TIP.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::RecallFilter;
    use crate::model::{RecalledContent, SessionKind};
    use std::collections::{BTreeMap, HashSet};

    fn archived(key: i64, sent_at: i64, extra: &[(&str, i64)], content_id: i64) -> ArchivedMessage {
        let mut numbers = BTreeMap::from([("40001".to_string(), 9000 + key)]);
        for (k, v) in extra {
            numbers.insert(k.to_string(), *v);
        }
        ArchivedMessage {
            account: "10001".into(),
            src_table: "group_msg_table".into(),
            row_key: key,
            msg_id: Some(9000 + key),
            is_outgoing: false,
            kind: SessionKind::Group,
            session_id: "200".into(),
            sender_uid: Some("u_zhang".into()),
            sender_number: Some("zhang".into()),
            sender_name: Some("zhang".into()),
            sent_at,
            content: RecalledContent::Text { text: format!("message {key}") },
            text: format!("message {key}"),
            numbers,
            content_ids: if content_id == 0 { Vec::new() } else { vec![content_id] },
            is_notice: false,
        }
    }

    fn notice(row_key: i64, ts: i64, session: &str) -> ParsedMessage {
        ParsedMessage {
            account: "10001".into(),
            table: "group_msg_table".into(),
            row_key,
            kind: SessionKind::Group,
            msg_id: Some(9000 + row_key),
            msg_type: Some(17),
            is_outgoing: false,
            sender_uid: None,
            sender_number: None,
            sender_card: None,
            session_id: Some(session.into()),
            session_number: Some(session.into()),
            timestamp: Some(ts),
            segments: Vec::new(),
            numbers: BTreeMap::new(),
            content_ids: Vec::new(),
            text_fields: Vec::new(),
        }
    }

    fn setup() -> (tempfile::TempDir, Archive) {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[3u8; 32]).unwrap();
        let messages = [
            archived(1, 100, &[("40002", 555)], 7_001_000_000_000_000_001),
            archived(2, 200, &[], 0),
            archived(3, 300, &[], 0),
        ];
        archive.upsert_messages(&messages, 400).unwrap();
        (dir, archive)
    }

    #[test]
    fn references_match_by_content_id_message_id_or_a_large_number() {
        let (_d, archive) = setup();
        let n = notice(10, 500, "200");
        let by_content_id = RevokeTip { references: vec![("contentid".into(), 7_001_000_000_000_000_001)], ..Default::default() };
        let r = resolve_tip(&n, &by_content_id, &archive, &[]).unwrap();
        assert_eq!((r.message.unwrap().row_key, r.confidence), (1, Confidence::Exact));

        let by_msg_id = RevokeTip { references: vec![("newmsgid".into(), 9003)], ..Default::default() };
        assert_eq!(resolve_tip(&n, &by_msg_id, &archive, &[]).unwrap().message.unwrap().row_key, 3);

        let by_other_column = RevokeTip { references: vec![("x".into(), 555)], ..Default::default() };
        // 555 is too short to be an unmistakable id, so it is not treated as a match
        assert_eq!(resolve_tip(&n, &by_other_column, &archive, &[]).unwrap().confidence, Confidence::Inferred);
    }

    #[test]
    fn without_reference_the_newest_earlier_message_is_guessed() {
        let (_d, archive) = setup();
        let n = notice(10, 500, "200");
        let tip = RevokeTip::default();
        let r = resolve_tip(&n, &tip, &archive, &[]).unwrap();
        assert_eq!((r.message.as_ref().unwrap().row_key, r.confidence), (3, Confidence::Inferred));

        // a second notice must not point at the message revoked a moment ago
        let rec = recall_from_notice(&n, &tip, r, 500);
        archive.insert_recall(&rec, 500).unwrap().unwrap();
        let r2 = resolve_tip(&notice(11, 600, "200"), &tip, &archive, &[]).unwrap();
        assert_eq!(r2.message.unwrap().row_key, 2);
    }

    #[test]
    fn a_message_that_vanished_in_the_same_instant_wins_over_the_guess() {
        let (_d, archive) = setup();
        let n = notice(10, 500, "200");
        let tip = RevokeTip::default();
        let gone = [archived(1, 100, &[], 0)];
        let r = resolve_tip(&n, &tip, &archive, &gone).unwrap();
        assert_eq!(r.message.unwrap().row_key, 1, "the vanished row, not the newest message");
        assert_eq!(r.confidence, Confidence::Inferred);
        // two vanished rows in the conversation: no basis to pick one
        let two = [archived(1, 100, &[], 0), archived(2, 200, &[], 0)];
        assert_eq!(resolve_tip(&n, &tip, &archive, &two).unwrap().message.unwrap().row_key, 3);
        // vanished rows of other conversations do not count
        let elsewhere = [ArchivedMessage { session_id: "999".into(), ..archived(1, 100, &[], 0) }];
        assert_eq!(resolve_tip(&n, &tip, &archive, &elsewhere).unwrap().message.unwrap().row_key, 3);
    }

    #[test]
    fn the_sender_named_by_the_notice_narrows_the_guess() {
        let (_d, archive) = setup();
        let mut other = archived(4, 400, &[], 0);
        other.sender_uid = Some("u_li".into());
        other.sender_name = Some("li".into());
        archive.upsert_messages(&[other], 500).unwrap();
        let n = notice(10, 500, "200");
        let tip = RevokeTip { target_uid: Some("u_zhang".into()), ..Default::default() };
        assert_eq!(resolve_tip(&n, &tip, &archive, &[]).unwrap().message.unwrap().row_key, 3);
    }

    #[test]
    fn the_message_carried_by_the_notice_is_used_when_nothing_was_archived() {
        let (_d, archive) = setup();
        let n = notice(10, 500, "555");
        let tip = RevokeTip {
            tip_text: Some("李四 撤回了一条消息".into()),
            operator_name: Some("李四".into()),
            target_uid: Some("u_zhang".into()),
            target_name: Some("张三".into()),
            target_time: Some(480),
            embedded: Some(Segment::File { file_name: Some("报价单.xlsx".into()), size: Some(2048) }),
            ..Default::default()
        };
        let r = resolve_tip(&n, &tip, &archive, &[]).unwrap();
        let m = r.message.clone().unwrap();
        assert_eq!(r.confidence, Confidence::Exact);
        assert_eq!(m.row_key, 0, "never archived, so there is no row to point at");
        assert_eq!(m.sender_name.as_deref(), Some("张三"));
        assert_eq!(m.sent_at, 480);
        assert!(matches!(m.content, RecalledContent::File { ref file_name, .. } if file_name.as_deref() == Some("报价单.xlsx")));

        let event = archive.insert_recall(&recall_from_notice(&n, &tip, r, 999), 999).unwrap().unwrap();
        assert_eq!(event.sender_name.as_deref(), Some("张三"));
        assert_eq!(event.recaller_name.as_deref(), Some("李四"));
    }

    #[test]
    fn notices_turn_into_records_with_their_confidence() {
        let (_d, archive) = setup();
        let n = notice(10, 500, "200");
        let tip = RevokeTip {
            tip_text: Some("zhang 撤回了一条消息".into()),
            operator_name: Some("zhang".into()),
            references: vec![("msgseq".into(), 555)],
            ..Default::default()
        };
        let rec = recall_from_notice(&n, &tip, resolve_tip(&n, &tip, &archive, &[]).unwrap(), 999);
        let event = archive.insert_recall(&rec, 999).unwrap().unwrap();
        assert_eq!(event.recaller_name.as_deref(), Some("zhang"));
        assert_eq!(event.recalled_at, 500);
        assert_eq!(event.tip_text.as_deref(), Some("zhang 撤回了一条消息"));

        // nothing archived for this conversation: still recorded, with what the notice said
        let orphan = notice(12, 700, "555");
        let tip = RevokeTip {
            target_uid: Some("u_zhang".into()),
            target_name: Some("张三".into()),
            tip_text: Some("李四 撤回了一条消息".into()),
            ..Default::default()
        };
        let rec = recall_from_notice(&orphan, &tip, resolve_tip(&orphan, &tip, &archive, &[]).unwrap(), 999);
        let event = archive.insert_recall(&rec, 999).unwrap().unwrap();
        assert_eq!(event.confidence, Confidence::Unknown);
        assert_eq!(event.sender_name.as_deref(), Some("张三"));
        assert!(matches!(event.content, RecalledContent::NotArchived { .. }));
    }

    #[test]
    fn vanished_records_use_negative_notice_keys_and_never_collide() {
        let (_d, archive) = setup();
        let m = archive.message_by_key("10001", "group_msg_table", 2).unwrap().unwrap();
        let rec = recall_from_vanished(&m, 800);
        assert_eq!(rec.notice_key, -2);
        assert_eq!(rec.confidence, Confidence::Inferred);
        let first = archive.insert_recall(&rec, 800).unwrap().unwrap();
        assert!(archive.insert_recall(&rec, 801).unwrap().is_none());
        assert_eq!(first.tip_text.as_deref(), Some(VANISHED_TIP));
        assert_eq!(first.session_kind, SessionKind::Group);
        assert_eq!(archive.list_recalls(&RecallFilter::default()).unwrap().len(), 1);
    }

    #[test]
    fn recalled_keys_are_listed_per_session() {
        let (_d, archive) = setup();
        let m = archive.message_by_key("10001", "group_msg_table", 1).unwrap().unwrap();
        archive.insert_recall(&recall_from_vanished(&m, 1), 1).unwrap().unwrap();
        assert_eq!(archive.recalled_keys("10001", "group_msg_table", "200").unwrap(), HashSet::from([1]));
        assert!(archive.recalled_keys("10001", "group_msg_table", "other").unwrap().is_empty());
    }
}
