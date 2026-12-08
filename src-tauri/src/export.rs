//! Export of archived revoked messages: Markdown, plain text, Excel (.xlsx)
//! and a self-contained interactive HTML chat view. No network, no plugins.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use qq_safe_anti_recall_core::{
    archive::RecallFilter,
    media::{base64_encode, image_mime},
    model::{Confidence, RecallEvent, RecalledContent, SessionKind},
    setup,
};
use tauri::State;

use crate::chat::{self, ChatFilter, ChatMessage, ExportScope};
use crate::state::{cmd_err, AppState, CmdResult};

/// Named formats accepted by the front end.
const FORMATS: [(&str, &str); 4] = [("md", "md"), ("txt", "txt"), ("xlsx", "xlsx"), ("html", "html")];

#[tauri::command]
pub fn export_recalls(
    state: State<'_, AppState>,
    format: String,
    filter: Option<RecallFilter>,
) -> CmdResult<String> {
    let Some((_, extension)) = FORMATS.iter().find(|(name, _)| *name == format) else {
        return Err("不支持的导出格式".into());
    };
    let app_paths = state.paths_snapshot();
    let archive = state.archive().map_err(cmd_err)?;
    let mut events = all_events(&archive, filter.unwrap_or_default())?;
    for event in &mut events {
        qq_safe_anti_recall_core::media::reanchor_content(&app_paths.root, &mut event.content);
    }
    // "Only record these people" also decides what may leave the app.
    if let Some(list) = &state.settings_snapshot().record_sessions {
        events.retain(|e| list.iter().any(|s| s == &qq_safe_anti_recall_core::model::session_key(e.session_kind, &e.session_id)));
    }

    // Every format may refer to `media/<name>`; HTML additionally embeds the
    // bytes so the single file stays viewable on its own.
    let dir = app_paths.root.join("exports");
    fs::create_dir_all(&dir).map_err(cmd_err)?;
    copy_media(&events, &dir.join("media"));

    let flags = vec![true; events.len()];
    let paths: Vec<Option<String>> = vec![None; events.len()];
    let bytes = render(format.as_str(), &events, &flags, &paths, &dir.join("media"))?;

    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let path: PathBuf = dir.join(format!("撤回记录-{stamp}.{extension}"));
    fs::write(&path, bytes).map_err(cmd_err)?;
    Ok(path.display().to_string())
}

/// One renderer for both scopes; `flags[i]` says whether `events[i]` was
/// revoked, `paths[i]` names an attachment copied into `exports/media/`.
fn render(
    format: &str,
    events: &[RecallEvent],
    flags: &[bool],
    paths: &[Option<String>],
    media_dir: &Path,
) -> CmdResult<Vec<u8>> {
    Ok(match format {
        "md" => markdown(events, flags).into_bytes(),
        "txt" => plain_text(events, flags).into_bytes(),
        "xlsx" => xlsx(events, flags),
        "html" => html_with(events, flags, paths, media_dir).into_bytes(),
        _ => return Err("不支持的导出格式".into()),
    })
}

/// Export the whole conversation history, not just revoke records.
#[tauri::command]
pub fn export_chat(
    state: State<'_, AppState>,
    format: String,
    filter: Option<ChatFilter>,
) -> CmdResult<String> {
    let Some((_, extension)) = FORMATS.iter().find(|(name, _)| *name == format) else {
        return Err("不支持的导出格式".into());
    };
    let filter = filter.unwrap_or_default();
    let app_paths = state.paths_snapshot();
    let archive = state.archive().map_err(cmd_err)?;
    let settings = state.settings_snapshot();
    let credentials = setup::load_credentials(&app_paths);

    let mut messages: Vec<ChatMessage> = Vec::new();
    for account in setup::enabled_accounts(&settings) {
        let Some(credential) = credentials.get(&account.account) else { continue };
        let snapshot = app_paths.snapshot_db(&account.account);
        let chunk = chat::read_chat(
            &account.account,
            &snapshot.db,
            &account.db,
            credential,
            &archive,
            &filter,
            &app_paths.root,
        )
        .map_err(cmd_err)?;
        messages.extend(chunk);
    }
    // "Only record these people" also decides what may leave the app.
    if let Some(list) = &settings.record_sessions {
        messages.retain(|m| list.iter().any(|s| s == &qq_safe_anti_recall_core::model::session_key(m.session_kind, &m.session_id)));
    }
    messages.sort_by(|a, b| a.sent_at.cmp(&b.sent_at).then(a.row_key.cmp(&b.row_key)));

    let dir = app_paths.root.join("exports");
    fs::create_dir_all(&dir).map_err(cmd_err)?;
    prepare_media(&mut messages, &dir.join("media"));

    let events: Vec<RecallEvent> = messages.iter().map(as_event).collect();
    let flags: Vec<bool> = messages.iter().map(|m| m.recalled).collect();
    let paths: Vec<Option<String>> = messages.iter().map(|m| m.media_name.clone()).collect();
    let bytes = render(format.as_str(), &events, &flags, &paths, &dir.join("media"))?;

    let label = if filter.scope == ExportScope::All { "全部聊天记录" } else { "撤回记录" };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let path: PathBuf = dir.join(format!("{label}-{stamp}.{extension}"));
    fs::write(&path, bytes).map_err(cmd_err)?;
    Ok(path.display().to_string())
}

/// Copy every attachment referenced by a chat message into `exports/media`
/// and give it a stable, collision-free name.
fn prepare_media(messages: &mut [ChatMessage], dir: &Path) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut used: HashMap<String, usize> = HashMap::new();
    for message in messages.iter_mut() {
        let Some(source) = message.media_path.as_deref() else { continue };
        let path = PathBuf::from(source);
        if !path.is_file() {
            continue;
        }
        let extension: String = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect::<String>()
            .to_ascii_lowercase();
        let extension = if extension.is_empty() { "bin".into() } else { extension };
        let stem = attachment_name(&message.content)
            .unwrap_or_else(|| format!("message-{}-{}", message.src_table.replace('_', "-"), message.row_key));
        let base = format!("{stem}.{extension}");
        let counter = used.entry(base.clone()).or_insert(0);
        let name = if *counter == 0 { base.clone() } else { format!("{stem}-{counter}.{extension}") };
        *counter += 1;
        if fs::copy(&path, dir.join(&name)).is_ok() {
            message.media_name = Some(name);
        }
    }
}

fn attachment_name(content: &RecalledContent) -> Option<String> {
    match content {
        RecalledContent::Image { file_name, .. }
        | RecalledContent::Video { file_name, .. }
        | RecalledContent::File { file_name, .. } => file_name.as_deref().and_then(|n| {
            let stem = n.rsplit_once('.').map(|(s, _)| s).unwrap_or(n);
            let base = stem.split('_').next().unwrap_or(stem);
            (base.len() == 32 && base.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| base.to_ascii_lowercase())
        }),
        _ => None,
    }
}

/// Reuse the existing renderers by projecting a chat line into their shape.
fn as_event(m: &ChatMessage) -> RecallEvent {
    RecallEvent {
        id: m.row_key.max(0),
        account: m.account.clone(),
        session_kind: m.session_kind,
        session_id: m.session_id.clone(),
        session_name: m.session_name.clone(),
        sender_id: m.sender_id.clone(),
        sender_name: m.sender_name.clone(),
        sender_is_self: m.sender_is_self,
        content: m.content.clone(),
        sent_at: m.sent_at,
        recalled_at: m.recalled_at.unwrap_or(0),
        recaller_id: None,
        recaller_name: m.recaller_name.clone(),
        confidence: if m.recalled { m.confidence } else { Confidence::Exact },
        tip_text: m.tip_text.clone(),
        read: true,
    }
}

/// `list_recalls` caps a single page at 5000 rows; walk pages for a full export.
fn all_events(
    archive: &qq_safe_anti_recall_core::archive::Archive,
    base: RecallFilter,
) -> CmdResult<Vec<RecallEvent>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    loop {
        let mut page = base.clone();
        page.limit = 5000;
        page.offset = offset;
        let batch = archive.list_recalls(&page).map_err(cmd_err)?;
        let count = batch.len();
        out.extend(batch);
        if count < 5000 {
            return Ok(out);
        }
        offset += count;
    }
}

/* ------------------------------------------------------------------------- */
/* Preserved images                                                          */
/* ------------------------------------------------------------------------- */

/// The durable copy carried by any attachment kind, if it still exists.
fn preserved_path(content: &RecalledContent) -> Option<&str> {
    match content {
        RecalledContent::Image { local_path: Some(p), .. }
        | RecalledContent::Video { local_path: Some(p), .. }
        | RecalledContent::File { local_path: Some(p), .. } => Some(p.as_str()),
        _ => None,
    }
}

fn is_picture_name(name: &str) -> bool {
    matches!(
        name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif")
    )
}

fn attachment_file_name(content: &RecalledContent) -> Option<&str> {
    match content {
        RecalledContent::Image { file_name, .. }
        | RecalledContent::Video { file_name, .. }
        | RecalledContent::File { file_name, .. } => file_name.as_deref(),
        _ => None,
    }
}

/// Stable name for any preserved attachment inside `exports/media/`.
fn media_name(e: &RecallEvent) -> Option<String> {
    let path = preserved_path(&e.content)?;
    let source = PathBuf::from(path);
    if !source.is_file() {
        return None;
    }
    let extension: String = source
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    let extension = if extension.is_empty() { "bin".into() } else { extension };
    let stem = attachment_file_name(&e.content)
        .and_then(|n| n.rsplit_once('.').map(|(s, _)| s))
        .and_then(|s| s.split('_').next())
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| format!("recall-{}", e.id));
    Some(format!("{stem}.{extension}"))
}

/// Put every preserved attachment next to the export so links work offline.
fn copy_media(events: &[RecallEvent], dir: &Path) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    for event in events {
        let (Some(name), Some(path)) = (media_name(event), preserved_path(&event.content)) else {
            continue;
        };
        let destination = dir.join(name);
        if !destination.is_file() {
            let _ = fs::copy(PathBuf::from(path), destination);
        }
    }
}

/* ------------------------------------------------------------------------- */
/* Shared helpers                                                            */
/* ------------------------------------------------------------------------- */

fn stamp(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into())
}

fn clock(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|| "—".into())
}

fn day(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "未知日期".into())
}

fn session(e: &RecallEvent) -> String {
    match &e.session_name {
        Some(name) if !name.trim().is_empty() => name.clone(),
        _ => match e.session_kind {
            SessionKind::Group => format!("群 {}", e.session_id),
            SessionKind::Private => format!("好友 {}", e.session_id),
        },
    }
}

fn kind_label(e: &RecallEvent) -> &'static str {
    match e.session_kind {
        SessionKind::Group => "群聊",
        SessionKind::Private => "私聊",
    }
}

fn confidence(e: &RecallEvent) -> &'static str {
    match e.confidence {
        qq_safe_anti_recall_core::model::Confidence::Exact => "精确匹配",
        qq_safe_anti_recall_core::model::Confidence::Inferred => "推测",
        qq_safe_anti_recall_core::model::Confidence::Unknown => "未能定位",
    }
}

fn content_kind(c: &RecalledContent) -> &'static str {
    match c {
        RecalledContent::Text { .. } => "文字消息",
        RecalledContent::Image { .. } => "图片",
        RecalledContent::Video { .. } => "视频",
        RecalledContent::File { .. } => "文件",
        RecalledContent::Sticker { .. } => "表情",
        RecalledContent::Other { .. } => "其他内容",
        RecalledContent::NotArchived { .. } => "内容未归档",
    }
}

fn content_text(c: &RecalledContent) -> String {
    match c {
        RecalledContent::Text { text } => text.clone(),
        RecalledContent::Image { file_name, .. } => format!("[图片] {}", file_name.as_deref().unwrap_or("")),
        RecalledContent::Video { file_name, .. } => format!("[视频] {}", file_name.as_deref().unwrap_or("")),
        RecalledContent::File { file_name, size, .. } => {
            let size = size.map(|n| format!(" · {}", format_bytes(n))).unwrap_or_default();
            format!("[文件] {}{size}", file_name.as_deref().unwrap_or("未命名文件"))
        }
        RecalledContent::Sticker { label } => format!("[表情] {}", label.as_deref().unwrap_or("")),
        RecalledContent::Other { label } => label.clone(),
        RecalledContent::NotArchived { tip_text } => {
            tip_text.clone().unwrap_or_else(|| "对方撤回了一条消息".into())
        }
    }
}

fn recaller(e: &RecallEvent) -> String {
    e.recaller_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "未知".into())
}

fn sender(e: &RecallEvent) -> String {
    e.sender_name.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "未知发送者".into())
}

fn format_bytes(n: i64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\n' && c != '\t' && c != '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/* ------------------------------------------------------------------------- */
/* Markdown                                                                  */
/* ------------------------------------------------------------------------- */

fn markdown(events: &[RecallEvent], flags: &[bool]) -> String {
    let mut out = String::new();
    out.push_str("# QQ-safe-anti-recall · 撤回消息记录\n\n");
    out.push_str(&format!(
        "> 导出时间：{}  ·  共 {} 条  ·  本机只读归档\n\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M"),
        events.len()
    ));
    let mut last_day = String::new();
    for (i, e) in events.iter().enumerate() {
        let recalled = flags.get(i).copied().unwrap_or(true);
        let d = day(if recalled { e.recalled_at } else { e.sent_at });
        if d != last_day {
            out.push_str(&format!("## {d}\n\n"));
            last_day = d;
        }
        out.push_str(&format!(
            "### {} · {} · {} · {}\n\n",
            clock(if recalled { e.recalled_at } else { e.sent_at }),
            session(e),
            sender(e),
            if recalled { "已撤回" } else { "正常" }
        ));
        if let Some(name) = media_name(e) {
            if is_picture_name(&name) {
                out.push_str(&format!("![被撤回的图片](media/{name})\n\n"));
            } else {
                // A pptx / markdown attachment is a link, not an inline image.
                out.push_str(&format!("[保全的附件：{name}](media/{name})\n\n"));
            }
        }
        out.push_str("> ");
        out.push_str(&content_text(&e.content).replace('\n', "\n> "));
        out.push_str("\n\n");
        out.push_str(&format!(
            "- 类型：{} / {}\n- 会话类型：{}\n- 发送时间：{}\n- 状态：{}\n",
            kind_label(e),
            content_kind(&e.content),
            session(e),
            stamp(e.sent_at),
            if recalled { "已撤回" } else { "正常" }
        ));
        if recalled {
            out.push_str(&format!(
                "- 撤回者：{}\n- 撤回时间：{}\n- 置信度：{}\n",
                recaller(e),
                stamp(e.recalled_at),
                confidence(e)
            ));
        }
        if let Some(tip) = &e.tip_text {
            if !tip.trim().is_empty() {
                out.push_str(&format!("- 原始提示：{}\n", tip.replace('\n', " ")));
            }
        }
        out.push_str("\n---\n\n");
    }
    out
}

/* ------------------------------------------------------------------------- */
/* Plain text                                                                */
/* ------------------------------------------------------------------------- */

fn plain_text(events: &[RecallEvent], flags: &[bool]) -> String {
    let mut out = String::new();
    out.push_str("QQ-safe-anti-recall · 撤回消息记录\n");
    out.push_str(&format!(
        "导出时间：{}\n共 {} 条 · 本机只读归档\n{}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M"),
        events.len(),
        "=".repeat(72)
    ));
    for (i, e) in events.iter().enumerate() {
        let recalled = flags.get(i).copied().unwrap_or(true);
        out.push_str(&format!(
            "{:>4}. [{}] {} / {} / {} / {}\n",
            i + 1,
            stamp(if recalled { e.recalled_at } else { e.sent_at }),
            kind_label(e),
            session(e),
            sender(e),
            if recalled { "已撤回" } else { "正常" }
        ));
        for line in content_text(&e.content).lines() {
            out.push_str(&format!("      原文：{line}\n"));
        }
        out.push_str(&format!(
            "      类型：{} · 发送于 {}{}\n",
            content_kind(&e.content),
            stamp(e.sent_at),
            media_name(e).map(|name| format!(" · 附件已保存：media/{name}")).unwrap_or_default()
        ));
        if recalled {
            out.push_str(&format!(
                "      撤回者：{} · 撤回于 {} · 置信度：{}\n",
                recaller(e),
                stamp(e.recalled_at),
                confidence(e)
            ));
        }
        out.push_str(&format!("{}\n", "-".repeat(72)));
    }
    out
}

/* ------------------------------------------------------------------------- */
/* Excel: a real .xlsx written as a stored (uncompressed) ZIP, no deps.     */
/* ------------------------------------------------------------------------- */

const HEADERS: [&str; 14] = [
    "序号", "发送时间", "会话类型", "会话", "发送者", "内容类型", "原文",
    "是否撤回", "撤回时间", "撤回者", "置信度", "原始提示", "状态", "附件",
];

fn xlsx(events: &[RecallEvent], flags: &[bool]) -> Vec<u8> {
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(events.len() + 1);
    rows.push(HEADERS.iter().map(|s| s.to_string()).collect());
    for (i, e) in events.iter().enumerate() {
        let recalled = flags.get(i).copied().unwrap_or(true);
        rows.push(vec![
            (i + 1).to_string(),
            stamp(e.sent_at),
            kind_label(e).to_string(),
            session(e),
            sender(e),
            content_kind(&e.content).to_string(),
            content_text(&e.content),
            if recalled { "是".into() } else { "否".into() },
            if recalled { stamp(e.recalled_at) } else { String::new() },
            if recalled { recaller(e) } else { String::new() },
            if recalled { confidence(e).to_string() } else { String::new() },
            e.tip_text.clone().unwrap_or_default(),
            if e.read { "已读".into() } else { "未读".into() },
            media_name(e).map(|name| format!("media/{name}")).unwrap_or_default(),
        ]);
    }

    let mut sheet = String::with_capacity(rows.len() * 400);
    sheet.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>");
    sheet.push_str("<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">");
    sheet.push_str("<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>");
    sheet.push_str("<cols><col min=\"1\" max=\"1\" width=\"6\" customWidth=\"1\"/><col min=\"2\" max=\"2\" width=\"20\" customWidth=\"1\"/><col min=\"3\" max=\"6\" width=\"18\" customWidth=\"1\"/><col min=\"7\" max=\"7\" width=\"60\" customWidth=\"1\"/><col min=\"8\" max=\"14\" width=\"18\" customWidth=\"1\"/></cols>");
    sheet.push_str("<sheetData>");
    for (r, row) in rows.iter().enumerate() {
        let row_num = r + 1;
        sheet.push_str(&format!("<row r=\"{row_num}\">"));
        for (c, value) in row.iter().enumerate() {
            let reference = format!("{}{row_num}", column_name(c));
            sheet.push_str(&format!(
                "<c r=\"{reference}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                xml_escape(value)
            ));
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData><autoFilter ref=\"A1:N1\"/></worksheet>");

    let entries: Vec<(&str, Vec<u8>)> = vec![
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes().to_vec()),
        ("_rels/.rels", ROOT_RELS.as_bytes().to_vec()),
        ("xl/workbook.xml", WORKBOOK_XML.as_bytes().to_vec()),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS.as_bytes().to_vec()),
        ("xl/styles.xml", STYLES_XML.as_bytes().to_vec()),
        ("xl/worksheets/sheet1.xml", sheet.into_bytes()),
    ];
    stored_zip(&entries)
}

fn column_name(index: usize) -> String {
    let mut n = index;
    let mut out = String::new();
    loop {
        out.insert(0, (b'A' + (n % 26) as u8) as char);
        if n < 26 {
            return out;
        }
        n = n / 26 - 1;
    }
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#;

const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

const WORKBOOK_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="撤回记录" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;

const WORKBOOK_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
<fills count="1"><fill><patternFill patternType="none"/></fill></fills>
<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut value = i as u32;
        for _ in 0..8 {
            value = if value & 1 == 1 { 0xEDB8_8320 ^ (value >> 1) } else { value >> 1 };
        }
        *slot = value;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc = table[((crc ^ *byte as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn stored_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0u32;
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let len = data.len() as u32;
        // Local file header.
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0x0021u16.to_le_bytes()); // date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra length
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);
        // Central directory entry.
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
        offset += 30 + name_bytes.len() as u32 + len;
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory.
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/* ------------------------------------------------------------------------- */
/* HTML: an offline chat-client-style view of the archive.                  */
/* ------------------------------------------------------------------------- */

fn html_with(events: &[RecallEvent], flags: &[bool], paths: &[Option<String>], media_dir: &Path) -> String {
    // Small pictures are embedded so a single HTML file stays viewable offline;
    // larger ones (and file/video thumbnails) use `media/<name>` next to it.
    // A budget keeps a full-history export from becoming hundreds of MB.
    let mut budget: usize = 24 * 1024 * 1024;
    let enriched: Vec<serde_json::Value> = events
        .iter()
        .enumerate()
        .map(|(i, event)| {
            let mut value = serde_json::to_value(event).unwrap_or_else(|_| serde_json::Value::Null);
            value["recalled"] = serde_json::Value::Bool(flags.get(i).copied().unwrap_or(true));

            let copied = paths.get(i).and_then(|p| p.as_deref()).map(|name| (media_dir.join(name), name.to_string()));
            let owned = preserved_path(&event.content).map(PathBuf::from);
            let file = copied.as_ref().map(|(p, _)| p.clone()).or(owned);
            if let Some(file) = file {
                let name = copied.as_ref().map(|(_, n)| n.clone());
                if let Ok(bytes) = fs::read(&file) {
                    let is_picture = matches!(
                        file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
                        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
                    );
                    if is_picture && bytes.len() <= 2 * 1024 * 1024 && bytes.len() <= budget {
                        budget -= bytes.len();
                        let mime = image_mime(&file);
                        value["imageData"] = serde_json::Value::String(format!(
                            "data:{mime};base64,{}",
                            base64_encode(&bytes)
                        ));
                    } else if let Some(name) = name {
                        let link = format!("media/{name}");
                        if is_picture {
                            value["imagePath"] = serde_json::Value::String(link);
                        } else {
                            // Documents must not be rendered as a broken <img>.
                            value["attachmentPath"] = serde_json::Value::String(link);
                        }
                    }
                }
            }
            value
        })
        .collect();
    let payload = serde_json::to_string(&enriched).unwrap_or_else(|_| "[]".into()).replace('<', "\\u003c");
    let revoked = flags.iter().filter(|f| **f).count();
    let meta = html_escape(&format!(
        "{} · {} 条消息 · {} 条已撤回",
        chrono::Local::now().format("%Y-%m-%d %H:%M"),
        events.len(),
        revoked
    ));
    // Replace the metadata first: chat text must never be mistaken for a token.
    HTML_TEMPLATE.replace("__EXPORT_META__", &meta).replace("__DATA__", &payload)
}

const HTML_TEMPLATE: &str = r##"<!doctype html>
<html lang="zh-CN" data-theme="light">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>QQ-safe-anti-recall · 撤回消息记录</title>
<style>
:root{
  --bg:#f6f6f3;--panel:#ffffff;--ink:#111111;--muted:#6b6b66;--line:#dcdcd6;
  --accent:#d7241d;--accent-ink:#ffffff;--bubble:#ffffff;--self:#d7241d;--self-ink:#ffffff;
  --chip:#efefe9;--shadow:0 1px 2px rgba(0,0,0,.06);
}
html[data-theme="dark"]{
  --bg:#0d0d0d;--panel:#151515;--ink:#f2f2ee;--muted:#9a9a94;--line:#2b2b2b;
  --accent:#ff4b3e;--accent-ink:#ffffff;--bubble:#1d1d1d;--self:#c8211b;--self-ink:#ffffff;
  --chip:#222222;--shadow:none;
}
*{box-sizing:border-box}
html,body{height:100%;margin:0}
body{background:var(--bg);color:var(--ink);font:13px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI","Helvetica Neue",Arial,"Noto Sans SC","Microsoft YaHei UI",sans-serif;-webkit-font-smoothing:antialiased}
button,input{font:inherit;color:inherit}
.app{display:grid;grid-template-columns:280px minmax(0,1fr);height:100vh}
.sidebar{display:flex;flex-direction:column;border-right:1px solid var(--line);background:var(--panel);min-width:0}
.brand{padding:20px;border-bottom:1px solid var(--line)}
.brand h1{margin:0;font-size:17px;font-weight:700;letter-spacing:-.03em}
.brand p{margin:4px 0 0;font-size:10px;font-weight:700;letter-spacing:.16em;text-transform:uppercase;color:var(--muted)}
.side-tools{padding:12px 16px;border-bottom:1px solid var(--line)}
.side-tools input,.head-actions input{width:100%;height:32px;padding:0 10px;border:1px solid var(--line);background:var(--bg);outline:none}
.side-tools input:focus,.head-actions input:focus{border-color:var(--accent)}
.sessions{flex:1;overflow-y:auto;padding:8px}
.session-item{display:flex;gap:10px;align-items:center;width:100%;padding:10px;border:0;border-left:2px solid transparent;background:none;text-align:left;cursor:pointer}
.session-item:hover{background:var(--chip)}
.session-item.active{background:var(--chip);border-left-color:var(--accent)}
.si-avatar{width:34px;height:34px;flex:0 0 34px;display:grid;place-items:center;color:#fff;font-weight:700;font-size:14px}
.si-main{min-width:0;flex:1}
.si-name{font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.si-preview{font-size:11px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.si-count{font:11px/1.4 monospace;color:var(--muted)}
.side-foot{padding:12px 20px;border-top:1px solid var(--line);font-size:11px;color:var(--muted)}
.chat{display:flex;flex-direction:column;min-width:0}
.chat-head{display:flex;align-items:center;gap:16px;padding:14px 24px;border-bottom:1px solid var(--line);background:var(--panel)}
.chat-head h2{margin:0;font-size:16px;font-weight:700;letter-spacing:-.02em;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.chat-head p{margin:2px 0 0;font-size:11px;color:var(--muted)}
.head-actions{margin-left:auto;display:flex;gap:8px;align-items:center}
.head-actions input{width:180px}
button.act{height:32px;padding:0 12px;border:1px solid var(--line);background:var(--panel);cursor:pointer;font-size:12px;font-weight:600}
button.act:hover{border-color:var(--accent);color:var(--accent)}
.messages{flex:1;overflow-y:auto;padding:24px 28px 40px}
.day-rule{display:flex;align-items:center;gap:12px;margin:22px 0 18px;font:10px/1 monospace;letter-spacing:.14em;color:var(--muted)}
.day-rule::before,.day-rule::after{content:"";height:1px;background:var(--line);flex:1}
.msg{display:flex;gap:10px;margin-bottom:18px;align-items:flex-start}
.msg.self{flex-direction:row-reverse}
.avatar{width:34px;height:34px;flex:0 0 34px;display:grid;place-items:center;color:#fff;font-weight:700;font-size:14px}
.msg-body{max-width:min(68%,560px);min-width:0}
.msg.self .msg-body{display:flex;flex-direction:column;align-items:flex-end}
.meta{font-size:11px;color:var(--muted);margin:0 0 4px;display:flex;gap:8px}
.bubble{padding:10px 13px;background:var(--bubble);border:1px solid var(--line);box-shadow:var(--shadow);white-space:pre-wrap;word-break:break-word;cursor:pointer}
.msg.self .bubble{background:var(--self);color:var(--self-ink);border-color:transparent}
.bubble.file{display:flex;gap:10px;align-items:center;font-weight:600}
.bubble.file .ico{width:28px;height:28px;display:grid;place-items:center;background:var(--chip);color:var(--ink);font-size:11px;font-weight:700}
.bubble.image{padding:4px;cursor:zoom-in}
.bubble.image img{display:block;max-width:min(100%,420px);max-height:300px;object-fit:contain}
.attach-thumb{width:48px;height:48px;object-fit:cover;flex:0 0 48px}
.attach-link{margin-left:auto;padding:4px 8px;border:1px solid var(--line);font-size:11px;font-weight:600;color:var(--accent);text-decoration:none;white-space:nowrap}
.attach-link:hover{background:var(--chip)}
.load-more{display:block;width:100%;margin:0 0 18px;padding:9px;border:1px solid var(--line);background:var(--panel);color:var(--muted);cursor:pointer;font-size:12px;font-weight:600}
.load-more:hover{border-color:var(--accent);color:var(--accent)}
.lightbox{display:none;position:fixed;inset:0;z-index:99;align-items:center;justify-content:center;padding:24px;background:rgba(0,0,0,.92);cursor:zoom-out}
.lightbox.open{display:flex}
.lightbox img{max-width:100%;max-height:100%;object-fit:contain}
.revoked{margin-top:5px;font-size:11px;color:var(--accent);font-weight:600}
.detail{display:none;margin-top:6px;padding:10px 12px;background:var(--chip);border-left:2px solid var(--accent);font:11px/1.7 monospace;color:var(--muted);white-space:pre-wrap;word-break:break-word}
.msg-body.open .detail{display:block}
mark{background:#ffe58a;color:#111;padding:0 1px}
.empty{padding:80px 20px;text-align:center;color:var(--muted)}
.chat-foot{padding:8px 24px;border-top:1px solid var(--line);background:var(--panel);font-size:11px;color:var(--muted);display:flex;gap:16px}
.chat-foot span:last-child{margin-left:auto}
::-webkit-scrollbar{width:8px;height:8px}
::-webkit-scrollbar-thumb{background:var(--line)}
@media (max-width:820px){.app{grid-template-columns:1fr}.sidebar{display:none}.head-actions input{width:120px}.msg-body{max-width:84%}}
</style>
</head>
<body>
<div class="app">
  <aside class="sidebar">
    <div class="brand"><h1>QQ-safe-anti-recall</h1><p>撤回消息记录</p></div>
    <div class="side-tools"><input id="sessionSearch" placeholder="搜索会话…" autocomplete="off"></div>
    <div class="sessions" id="sessions"></div>
    <div class="side-foot" id="sideFoot">__EXPORT_META__</div>
  </aside>
  <main class="chat">
    <header class="chat-head">
      <div style="min-width:0"><h2 id="chatTitle">全部会话</h2><p id="chatMeta"></p></div>
      <div class="head-actions">
        <input id="msgSearch" placeholder="搜索消息… (Ctrl+K)" autocomplete="off">
        <button class="act" id="themeBtn" type="button">深色</button>
      </div>
    </header>
    <div class="messages" id="messages"></div>
    <footer class="chat-foot"><span>QQ-safe-anti-recall · 本机只读归档</span><span id="footCount"></span><span>__EXPORT_META__</span></footer>
  </main>
</div>
<div class="lightbox" id="lightbox" title="点击关闭"><img id="lightboxImg" src="" alt="原图"></div>
<script id="payload" type="application/json">__DATA__</script>
<script>
(function(){
  var data=JSON.parse(document.getElementById('payload').textContent||'[]');
  var $=function(id){return document.getElementById(id)};
  var esc=function(s){return String(s==null?'':s).replace(/[&<>"']/g,function(c){return {'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]})};
  var hue=function(s){var h=0;for(var i=0;i<s.length;i++)h=(h*31+s.charCodeAt(i))>>>0;return h%360};
  var initial=function(s){var t=String(s||'?').trim();return t?t.charAt(0).toUpperCase():'?'};
  var avatar=function(s){var h=hue(s);return '<span class="avatar" style="background:hsl('+h+',42%,42%)">'+esc(initial(s))+'</span>'};
  var time=function(ts){if(!ts)return '—';var d=new Date(ts*1000);var p=function(n){return String(n).padStart(2,'0')};return p(d.getHours())+':'+p(d.getMinutes())};
  var full=function(ts){if(!ts)return '—';var d=new Date(ts*1000);var p=function(n){return String(n).padStart(2,'0')};return d.getFullYear()+'-'+p(d.getMonth()+1)+'-'+p(d.getDate())+' '+p(d.getHours())+':'+p(d.getMinutes())+':'+p(d.getSeconds())};
  var day=function(ts){var d=new Date((ts||0)*1000);var p=function(n){return String(n).padStart(2,'0')};return d.getFullYear()+'-'+p(d.getMonth()+1)+'-'+p(d.getDate())};
  var kindName={text:'文字消息',image:'图片',video:'视频',file:'文件',sticker:'表情',other:'其他内容',not_archived:'内容未归档'};
  var confName={exact:'精确匹配',inferred:'推测',unknown:'未能定位'};
  function content(c){
    if(!c)return {text:'',file:false};
    switch(c.kind){
      case 'text':return {text:c.text||'',file:false};
      case 'image':return {text:'[图片] '+(c.fileName||''),file:true,tag:'IMG'};
      case 'video':return {text:'[视频] '+(c.fileName||''),file:true,tag:'VID'};
      case 'file':return {text:'[文件] '+(c.fileName||'未命名文件'),file:true,tag:'FILE'};
      case 'sticker':return {text:'[表情] '+(c.label||''),file:true,tag:'STK'};
      case 'other':return {text:c.label||'',file:true,tag:'MSG'};
      default:return {text:c.tipText||'对方撤回了一条消息',file:false};
    }
  }
  function nameOf(e){return (e.sessionName&&e.sessionName.trim())||(e.sessionKind==='group'?'群 ':'好友 ')+e.sessionId}
  function senderOf(e){return (e.senderName&&e.senderName.trim())||'未知发送者'}
  var groups=new Map();
  data.forEach(function(e){var k=e.sessionId||'unknown';if(!groups.has(k))groups.set(k,[]);groups.get(k).push(e)});
  var current='__all__',query='',sessionQuery='',shown=200;

  function renderSessions(){
    var list=[];groups.forEach(function(items,id){list.push({id:id,items:items,name:nameOf(items[0]),last:Math.max.apply(null,items.map(function(e){return e.recalledAt||0}))})});
    list.sort(function(a,b){return b.last-a.last});
    var html='<div class="session-item'+(current==='__all__'?' active':'')+'" data-sid="__all__">'+avatar('全部')+'<div class="si-main"><div class="si-name">全部会话</div><div class="si-preview">查看所有撤回记录</div></div><div class="si-count">'+data.length+'</div></div>';
    list.forEach(function(g){
      if(sessionQuery&&g.name.toLowerCase().indexOf(sessionQuery)<0)return;
      var c=content(g.items[g.items.length-1].content);
      html+='<div class="session-item'+(current===g.id?' active':'')+'" data-sid="'+esc(g.id)+'">'+avatar(g.name)+'<div class="si-main"><div class="si-name">'+esc(g.name)+'</div><div class="si-preview">'+esc(c.text.slice(0,40))+'</div></div><div class="si-count">'+g.items.length+'</div></div>';
    });
    $('sessions').innerHTML=html;
    Array.prototype.forEach.call($('sessions').querySelectorAll('.session-item'),function(node){
      node.onclick=function(){current=node.getAttribute('data-sid');shown=200;renderSessions();renderMessages()};
    });
  }

  function highlight(text){
    var safe=esc(text);
    if(!query)return safe;
    try{var re=new RegExp('('+query.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')+')','gi');return safe.replace(re,'<mark>$1</mark>')}catch(e){return safe}
  }

  function renderMessages(){
    var items=current==='__all__'?data.slice():(groups.get(current)||[]).slice();
    items.sort(function(a,b){return (a.sentAt||a.recalledAt)-(b.sentAt||b.recalledAt)});
    if(query){var q=query.toLowerCase();items=items.filter(function(e){return content(e.content).text.toLowerCase().indexOf(q)>=0||senderOf(e).toLowerCase().indexOf(q)>=0||nameOf(e).toLowerCase().indexOf(q)>=0})}
    var revoked=items.filter(function(e){return e.recalled}).length;
    $('chatTitle').textContent=current==='__all__'?'全部会话':(groups.get(current)&&nameOf(groups.get(current)[0]))||'会话';
    $('chatMeta').textContent=items.length+' 条消息 · '+revoked+' 条已撤回 · '+(current==='__all__'?groups.size+' 个会话':'单会话视图');
    if(!items.length){$('messages').innerHTML='<div class="empty">没有匹配的记录</div>';$('footCount').textContent='显示 0 / '+data.length+' 条';return}
    var visible=items.slice(Math.max(0,items.length-shown));
    $('footCount').textContent='显示 '+visible.length+' / '+items.length+' 条（共 '+data.length+' 条）';
    var out='';
    if(items.length>visible.length){out+='<button class="load-more" id="loadMore" type="button">加载更早的消息（还有 '+(items.length-visible.length)+' 条）</button>'}
    var lastDay='';
    visible.forEach(function(e){
      var d=day(e.sentAt||e.recalledAt);
      if(d!==lastDay){out+='<div class="day-rule">'+esc(d)+'</div>';lastDay=d}
      var c=content(e.content),self=e.senderIsSelf,img=e.imageData||e.imagePath||'',att=e.attachmentPath||'';
      var isImage=e.content&&(e.content.kind==='image'||e.content.kind==='video');
      out+='<div class="msg'+(self?' self':'')+'">'+avatar(senderOf(e))+'<div class="msg-body">';
      out+='<div class="meta"><span>'+esc(senderOf(e))+'</span><span>'+esc(full(e.sentAt||e.recalledAt))+'</span></div>';
      if(img&&isImage){out+='<div class="bubble image" title="点击查看原图"><img src="'+esc(img)+'" alt="'+esc(c.text)+'"></div>'}
      else if(c.file){out+='<div class="bubble file">'+(img?'<img class="attach-thumb" src="'+esc(img)+'" alt="">':'<span class="ico">'+esc(c.tag||'FILE')+'</span>')+'<span>'+highlight(c.text)+'</span>'+(att?'<a class="attach-link" href="'+esc(att)+'" download>打开附件</a>':'')+'</div>'}
      else{out+='<div class="bubble">'+highlight(c.text)+'</div>'}
      if(e.recalled){out+='<div class="revoked">已撤回 · '+esc(time(e.recalledAt||e.sentAt))+' · '+esc((e.recallerName&&e.recallerName.trim())||'未知')+'</div>'}
      out+='<div class="detail">'+(e.recalled?'撤回时间：'+esc(full(e.recalledAt||e.sentAt))+'\n':'')+'内容类型：'+esc(kindName[e.content&&e.content.kind]||'未知')+'\n置信度：'+esc(confName[e.confidence]||'—')+'\n会话：'+esc(nameOf(e))+'\n原始提示：'+esc(e.tipText||'—')+'</div>';
      out+='</div></div>';
    });
    $('messages').innerHTML=out;
    var more=$('loadMore');
    if(more){more.onclick=function(){shown+=200;renderMessages()}}
    Array.prototype.forEach.call($('messages').querySelectorAll('.bubble'),function(node){
      node.onclick=function(){
        if(node.classList.contains('image')){
          var im=node.querySelector('img');
          $('lightboxImg').src=im?im.src:'';
          $('lightbox').classList.add('open');
        } else {node.parentNode.classList.toggle('open')}
      };
    });
  }
  $('lightbox').onclick=function(){this.classList.remove('open')};

  $('msgSearch').addEventListener('input',function(e){query=e.target.value.trim();renderMessages()});
  $('sessionSearch').addEventListener('input',function(e){sessionQuery=e.target.value.trim().toLowerCase();renderSessions()});
  $('themeBtn').addEventListener('click',function(){
    var dark=document.documentElement.getAttribute('data-theme')==='dark';
    document.documentElement.setAttribute('data-theme',dark?'light':'dark');
    $('themeBtn').textContent=dark?'深色':'浅色';
  });
  document.addEventListener('keydown',function(e){
    if(e.key==='Escape'){$('lightbox').classList.remove('open')}
    if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();$('msgSearch').focus()}
  });
  renderSessions();renderMessages();
})();
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use qq_safe_anti_recall_core::model::{Confidence, RecalledContent};

    fn sample() -> RecallEvent {
        RecallEvent {
            id: 7,
            account: "10001".into(),
            session_kind: SessionKind::Group,
            session_id: "837168207".into(),
            session_name: Some("测试群".into()),
            sender_id: "u_zhang".into(),
            sender_name: Some("张三".into()),
            sender_is_self: false,
            content: RecalledContent::Text { text: "报价 <未定> & 待确认".into() },
            sent_at: 1_700_000_000,
            recalled_at: 1_700_000_060,
            recaller_id: Some("u_zhang".into()),
            recaller_name: Some("张三".into()),
            confidence: Confidence::Exact,
            tip_text: Some("张三撤回了一条消息".into()),
            read: false,
        }
    }

    /// A real PNG shipped with the app, so the HTML sample renders an image.
    fn sample_png() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("icons").join("32x32.png")
    }

    fn samples() -> Vec<RecallEvent> {
        let mut own = sample();
        own.id = 8;
        own.session_kind = SessionKind::Private;
        own.session_id = "10086".into();
        own.session_name = Some("李四".into());
        own.sender_name = Some("我".into());
        own.sender_is_self = true;
        own.content = RecalledContent::Image {
            file_name: Some("0D8D65F90F37E886.png".into()),
            local_path: Some(sample_png().to_string_lossy().into_owned()),
        };
        own.sent_at = 1_700_000_120;
        own.recalled_at = 1_700_000_180;

        let mut later = sample();
        later.id = 9;
        later.sender_name = Some("王五".into());
        later.content = RecalledContent::Text { text: "周五之前发给对方确认".into() };
        later.sent_at = 1_700_000_300;
        later.recalled_at = 1_700_000_360;
        later.confidence = Confidence::Inferred;

        vec![sample(), own, later]
    }

    #[test]
    fn text_formats_include_the_original_message() {
        let flags = [true, true, true];
        let md = markdown(&samples(), &flags);
        assert!(md.contains("报价 <未定> & 待确认"));
        assert!(md.contains("![被撤回的图片](media/recall-8.png)"));
        assert!(md.contains("撤回者"));
        let txt = plain_text(&samples(), &flags);
        assert!(txt.contains("报价 <未定> & 待确认"));
        assert!(txt.contains("附件已保存：media/recall-8.png"));
    }

    #[test]
    fn ordinary_messages_are_not_marked_as_revoked() {
        let events = samples();
        let flags = [false, false, false];
        let md = markdown(&events, &flags);
        assert!(md.contains("正常"));
        assert!(!md.contains("撤回者："));
        let paths: Vec<Option<String>> = vec![None; events.len()];
        let out = html_with(&events, &flags, &paths, Path::new(""));
        assert!(out.contains("\"recalled\":false"));
        assert!(out.contains("已撤回")); // template still offers the label, but flags hide it
    }

    #[test]
    fn copy_media_writes_the_preserved_bytes() {
        let dir = std::env::temp_dir().join(format!("qq-safe-anti-recall-export-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("media");
        copy_media(&samples(), &target);
        let files: Vec<_> = std::fs::read_dir(&target).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name().to_string_lossy(), "recall-8.png");
        assert_eq!(std::fs::read(files[0].path()).unwrap(), std::fs::read(sample_png()).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes a sample to TEMP so the chat view can be inspected in a browser.
    #[test]
    fn html_embeds_escaped_data_without_leaving_tokens() {
        let events = samples();
        let flags = vec![true; events.len()];
        let paths: Vec<Option<String>> = vec![None; events.len()];
        let out = html_with(&events, &flags, &paths, Path::new(""));
        assert!(out.contains("sessionId"));
        assert!(out.contains("\\u003c"));
        assert!(out.contains("imageData"));
        assert!(out.contains("data:image/png;base64,"));
        assert!(out.contains("bubble image"));
        assert!(!out.contains("__DATA__"));
        assert!(!out.contains("__EXPORT_META__"));
        let path = std::env::temp_dir().join("qq-safe-anti-recall-export-check.html");
        std::fs::write(&path, &out).expect("sample html");
    }

    /// A stored ZIP must be self-consistent, otherwise Excel refuses the file.
    /// Also writes a sample to TEMP so an external Zip/Excel reader can check it.
    #[test]
    fn xlsx_is_a_well_formed_zip() {
        let bytes = xlsx(&samples(), &[true, true, true]);
        let marker = [0x50u8, 0x4b, 0x05, 0x06];
        let eocd = bytes.windows(4).rposition(|w| w == marker.as_slice()).expect("EOCD");
        let read_u16 = |at: usize| -> usize { u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize };
        let read_u32 = |at: usize| -> usize { u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize };

        let count = read_u16(eocd + 10);
        let cd_size = read_u32(eocd + 12);
        let cd_offset = read_u32(eocd + 16);
        assert_eq!(count, 6);
        assert_eq!(eocd, cd_offset + cd_size, "central directory must end at EOCD");

        let mut pos = cd_offset;
        let mut names = Vec::new();
        for _ in 0..count {
            assert_eq!(&bytes[pos..pos + 4], &[0x50, 0x4b, 0x01, 0x02], "central header");
            let crc = read_u32(pos + 16) as u32;
            let len = read_u32(pos + 24);
            let name_len = read_u16(pos + 28);
            let local = read_u32(pos + 42);
            let name = std::str::from_utf8(&bytes[pos + 46..pos + 46 + name_len]).unwrap().to_string();
            names.push(name.clone());

            assert_eq!(&bytes[local..local + 4], &[0x50, 0x4b, 0x03, 0x04], "local header");
            assert_eq!(read_u16(local + 26), name_len, "name length must match");
            let data_start = local + 30 + name_len;
            assert_eq!(crc32(&bytes[data_start..data_start + len]), crc, "CRC for {name}");
            pos += 46 + name_len;
        }
        assert_eq!(pos, eocd, "central directory must be contiguous");
        assert!(names.contains(&"xl/worksheets/sheet1.xml".to_string()));
        assert!(String::from_utf8_lossy(&bytes).contains("media/recall-8.png"), "image column");

        let path = std::env::temp_dir().join("qq-safe-anti-recall-export-check.xlsx");
        std::fs::write(&path, &bytes).expect("sample xlsx");
    }

    /// Opt-in smoke test against the real QQ snapshot on this machine.
    /// `QQSAFE_REAL_CHECK=1 cargo test -p qq-safe-anti-recall --lib export::tests::real_full_chat_export_smoke -- --nocapture`
    #[test]
    fn real_full_chat_export_smoke() {
        if std::env::var_os("QQSAFE_REAL_CHECK").is_none() {
            return;
        }
        let paths = qq_safe_anti_recall_core::paths::AppPaths::system().unwrap();
        let archive = qq_safe_anti_recall_core::archive::Archive::open_with_store(&paths.archive_db(), &paths.secrets()).unwrap();
        let settings = qq_safe_anti_recall_core::config::load(&paths.config_file());
        let credentials = qq_safe_anti_recall_core::setup::load_credentials(&paths);
        let filter = crate::chat::ChatFilter {
            scope: crate::chat::ExportScope::All,
            limit: 400,
            ..Default::default()
        };

        let mut messages = Vec::new();
        for account in qq_safe_anti_recall_core::setup::enabled_accounts(&settings) {
            let Some(credential) = credentials.get(&account.account) else { continue };
            let snapshot = paths.snapshot_db(&account.account);
            messages.extend(
                crate::chat::read_chat(
                    &account.account,
                    &snapshot.db,
                    &account.db,
                    credential,
                    &archive,
                    &filter,
                    &paths.root,
                )
                .unwrap(),
            );
        }
        assert!(!messages.is_empty(), "real snapshot produced no messages");
        println!("真实全量取样：{} 条消息，{} 条已撤回", messages.len(), messages.iter().filter(|m| m.recalled).count());

        let dir = std::env::temp_dir().join("qq-safe-anti-recall-full-export-check");
        let _ = std::fs::remove_dir_all(&dir);
        prepare_media(&mut messages, &dir.join("media"));
        println!("可附带附件：{} 条", messages.iter().filter(|m| m.media_name.is_some()).count());

        let events: Vec<RecallEvent> = messages.iter().map(as_event).collect();
        let flags: Vec<bool> = messages.iter().map(|m| m.recalled).collect();
        let names: Vec<Option<String>> = messages.iter().map(|m| m.media_name.clone()).collect();
        for format in ["md", "txt", "xlsx", "html"] {
            let bytes = render(format, &events, &flags, &names, &dir.join("media")).unwrap();
            println!("  {format}: {} bytes", bytes.len());
            assert!(bytes.len() > 200);
            std::fs::write(dir.join(format!("sample.{format}")), bytes).unwrap();
        }
        println!("样例目录：{}", dir.display());
    }
}
