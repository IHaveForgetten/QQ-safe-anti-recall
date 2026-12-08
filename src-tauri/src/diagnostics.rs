//! Read-only diagnostics shown in the app. Everything here is masked or
//! structural: no chat text, keys or full account numbers leave this module.

use std::collections::BTreeMap;

use qq_safe_anti_recall_core::{
    cipher,
    model::{mask_id, AppStatus, ErrorEntry, SessionKind},
    paths::{self, AppPaths},
    schema,
    setup,
    snapshot::{self, NtDbPaths, SnapshotPaths, SnapshotState},
    model::Settings,
};
use serde::Serialize;

use crate::state::RuntimeStats;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub account: String,
    pub masked: String,
    pub db_path: String,
    pub db_bytes: u64,
    pub has_key: bool,
    pub enabled: bool,
    pub last_verified_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnView {
    pub name: String,
    pub declared: String,
    pub primary_key: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableView {
    pub name: String,
    pub kind: Option<SessionKind>,
    pub columns: Vec<ColumnView>,
    pub key_column: String,
    pub without_rowid: bool,
    pub rows: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsView {
    pub app_version: String,
    pub qq_dir: Option<String>,
    pub qq_launcher_version: Option<String>,
    pub qq_kernel_versions: Vec<String>,
    pub tencent_files_dir: String,
    pub accounts: Vec<AccountView>,
    pub key_forms: BTreeMap<String, Option<String>>,
    pub tables: Vec<TableView>,
    pub polls: u64,
    pub full_copies: u64,
    pub last_check_at: Option<i64>,
    pub last_check_ms: Option<u64>,
    pub recent_errors: Vec<ErrorEntry>,
}

/// IPC: building the view reads a snapshot, so keep it off the UI thread.
#[tauri::command]
pub async fn get_diagnostics(state: tauri::State<'_, crate::state::AppState>) -> crate::state::CmdResult<DiagnosticsView> {
    let paths = state.paths_snapshot();
    let settings = state.settings_snapshot();
    let status = state.status();
    let stats = state.stats_snapshot();
    tauri::async_runtime::spawn_blocking(move || build(&paths, &settings, &status, &stats))
        .await
        .map_err(crate::state::cmd_err)
}

pub fn build(paths: &AppPaths, settings: &Settings, status: &AppStatus, stats: &RuntimeStats) -> DiagnosticsView {
    let install = paths::find_qq_install();
    let all_accounts = setup::all_accounts(settings);
    let enabled_accounts: Vec<_> = all_accounts
        .iter()
        .filter(|a| setup::is_enabled(settings, &a.account))
        .cloned()
        .collect();
    let credentials = setup::load_credentials(paths);

    // Status is the monitor's view of the accounts; fall back to discovery if
    // the monitor has not reported yet.
    let account_views: Vec<AccountView> = if status.accounts.is_empty() {
        all_accounts
            .iter()
            .map(|a| AccountView {
                account: mask_id(&a.account),
                masked: mask_id(&a.account),
                db_path: a.db.display().to_string().replace(&a.account, &mask_id(&a.account)),
                db_bytes: a.db_bytes,
                has_key: credentials.contains_key(&a.account),
                enabled: setup::is_enabled(settings, &a.account),
                last_verified_at: None,
            })
            .collect()
    } else {
        status
            .accounts
            .iter()
            .map(|a| AccountView {
                account: a.masked.clone(),
                masked: a.masked.clone(),
                db_path: a.db_path.replace(&a.account, &a.masked),
                db_bytes: a.db_bytes,
                has_key: a.has_key,
                enabled: a.enabled,
                last_verified_at: a.last_verified_at,
            })
            .collect()
    };

    let key_forms: BTreeMap<String, Option<String>> = credentials
        .iter()
        .map(|(account, credential)| {
            let form = credential
                .form
                .and_then(|f| serde_json::to_value(f).ok())
                .and_then(|v| v.as_str().map(str::to_string));
            (mask_id(account), form)
        })
        .collect();

    DiagnosticsView {
        app_version: env!("CARGO_PKG_VERSION").into(),
        qq_dir: install.as_ref().map(|i| i.dir.display().to_string()),
        qq_launcher_version: install.as_ref().and_then(|i| i.launcher_version.clone()),
        qq_kernel_versions: install.map(|i| i.kernel_versions).unwrap_or_default(),
        tencent_files_dir: paths::tencent_files_root(settings.tencent_files_dir.as_deref().map(std::path::Path::new))
            .display()
            .to_string(),
        accounts: account_views,
        key_forms,
        tables: describe_tables(paths, &enabled_accounts, &credentials),
        polls: stats.polls,
        full_copies: stats.full_copies,
        last_check_at: status.last_check_at,
        last_check_ms: status.last_check_ms,
        recent_errors: status.recent_errors.clone(),
    }
}

/// A separate snapshot is used so the diagnostics view never competes with the
/// monitor's copy. No chat content is read: only `sqlite_master` and row counts.
fn describe_tables(
    paths: &AppPaths,
    accounts: &[qq_safe_anti_recall_core::paths::AccountDb],
    credentials: &std::collections::HashMap<String, cipher::DbCredential>,
) -> Vec<TableView> {
    let Some(account) = accounts.iter().find(|a| credentials.contains_key(&a.account)) else {
        return Vec::new();
    };
    let Some(credential) = credentials.get(&account.account) else {
        return Vec::new();
    };
    let dst = SnapshotPaths { db: paths.root.join("diagnostics").join("nt_msg.db") };
    let mut state = SnapshotState::default();
    if snapshot::refresh(&NtDbPaths { db: account.db.clone() }, &dst, false, &mut state).is_err() {
        return Vec::new();
    }
    let Ok((conn, _)) = cipher::open(&dst.db, credential) else {
        return Vec::new();
    };
    schema::describe_all(&conn)
        .into_iter()
        .map(|t| TableView {
            name: t.name,
            kind: t.kind,
            columns: t
                .columns
                .into_iter()
                .map(|c| ColumnView { name: c.name, declared: c.declared, primary_key: c.primary_key })
                .collect(),
            key_column: t.key_column,
            without_rowid: t.without_rowid,
            rows: t.rows,
        })
        .collect()
}
