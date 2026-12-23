#[cfg(test)]
mod e2e;
mod import;
mod secret;
mod sftp;
mod ssh;
mod store;

use serde::{Deserialize, Serialize};
use ssh::{CmdError, CmdResult, ConnectRequest, PaneEvent};
use std::path::PathBuf;
use std::sync::Arc;
use store::{SessionInfo, SessionInput, Store};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

pub struct AppState {
    pub store: Arc<Store>,
    pub prompts: Arc<ssh::HostKeyPrompts>,
    pub creds: ssh::CredCache,
    pub attempts: ssh::Attempts,
    pub panes: Arc<ssh::Panes>,
    pub sftp: sftp::SftpConns,
    pub portable: bool,
}

impl AppState {
    pub fn panes_arc(&self) -> Arc<ssh::Panes> {
        self.panes.clone()
    }
}

/// Portable mode: if `portable.flag` sits next to TAC.exe, all data lives in `<exe dir>\data`.
fn data_dir() -> (PathBuf, bool) {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable.flag").exists() {
                return (dir.join("data"), true);
            }
        }
    }
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    (base.join("HackNyang").join("TAC"), false)
}

// ---------------------------------------------------------------- app / settings

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: String,
    portable: bool,
    secrets_supported: bool,
    platform: &'static str,
    home: String,
}

#[tauri::command]
fn app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        portable: state.portable,
        secrets_supported: secret::is_supported(),
        platform: std::env::consts::OS,
        home: dirs::home_dir().map(|h| h.to_string_lossy().to_string()).unwrap_or_default(),
    }
}

/// Opens the data folder in the file manager. The path itself is never sent to the UI (it holds the account name).
#[tauri::command]
fn open_data_dir(state: State<'_, AppState>) -> CmdResult<()> {
    let dir = state.store.data_dir.clone();
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(&dir).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&dir).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&dir).spawn();
    r.map(|_| ()).map_err(|_| CmdError::new("OPEN_FAILED", "데이터 폴더를 열 수 없습니다"))
}

#[tauri::command]
fn settings_get(state: State<'_, AppState>, key: String) -> CmdResult<Option<String>> {
    Ok(state.store.get_setting(&key)?)
}

#[tauri::command]
fn settings_set(state: State<'_, AppState>, key: String, value: String) -> CmdResult<()> {
    if key.len() > 64 || value.len() > 1_000_000 {
        return Err(CmdError::new("BAD_REQUEST", "설정 값이 너무 큽니다"));
    }
    Ok(state.store.set_setting(&key, &value)?)
}

// ---------------------------------------------------------------- sessions

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionsPayload {
    sessions: Vec<SessionInfo>,
    groups: Vec<String>,
}

#[tauri::command]
fn sessions_list(state: State<'_, AppState>) -> CmdResult<SessionsPayload> {
    Ok(SessionsPayload { sessions: state.store.list_sessions()?, groups: state.store.list_groups()? })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveResult {
    id: String,
    warning: Option<String>,
}

fn validate_session(s: &SessionInput) -> CmdResult<()> {
    if s.host.trim().is_empty() {
        return Err(CmdError::new("BAD_REQUEST", "호스트를 입력하세요"));
    }
    if s.host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CmdError::new("BAD_REQUEST", "호스트에 공백을 넣을 수 없습니다"));
    }
    if s.port == 0 {
        return Err(CmdError::new("BAD_REQUEST", "포트 번호가 올바르지 않습니다"));
    }
    if s.auth != "password" && s.auth != "key" {
        return Err(CmdError::new("BAD_REQUEST", "인증 방식이 올바르지 않습니다"));
    }
    Ok(())
}

#[tauri::command]
fn session_save(state: State<'_, AppState>, input: SessionInput) -> CmdResult<SaveResult> {
    validate_session(&input)?;
    let mut warning = None;
    let mut blob = |v: &Option<String>| -> Option<Option<Vec<u8>>> {
        match v {
            None => None,
            Some(s) if s.is_empty() => Some(None),
            Some(s) => match secret::protect_str(s) {
                Ok(b) => Some(Some(b)),
                Err(e) => {
                    warning = Some(e.to_string());
                    None
                }
            },
        }
    };
    let pw = blob(&input.password);
    let pp = blob(&input.passphrase);
    if pw.is_some() || pp.is_some() {
        state.creds.forget(input.username.trim(), input.host.trim(), input.port);
    }
    let id = state.store.save_session(&input, pw, pp)?;
    Ok(SaveResult { id, warning })
}

#[tauri::command]
fn session_delete(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    Ok(state.store.delete_session(&id)?)
}

#[tauri::command]
fn session_duplicate(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    Ok(state.store.duplicate_session(&id)?)
}

#[tauri::command]
fn session_move(state: State<'_, AppState>, id: String, group: String) -> CmdResult<()> {
    Ok(state.store.move_session(&id, &group)?)
}

#[tauri::command]
fn session_forget_password(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    Ok(state.store.clear_password(&id)?)
}

#[tauri::command]
fn group_create(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    Ok(state.store.create_group(&name)?)
}

#[tauri::command]
fn group_rename(state: State<'_, AppState>, old: String, new: String) -> CmdResult<()> {
    Ok(state.store.rename_group(&old, &new)?)
}

#[tauri::command]
fn group_delete(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    Ok(state.store.delete_group(&name)?)
}

#[tauri::command]
fn known_hosts_list(state: State<'_, AppState>) -> CmdResult<Vec<store::KnownHost>> {
    Ok(state.store.list_known_hosts()?)
}

#[tauri::command]
fn known_host_forget(state: State<'_, AppState>, host: String, port: u16) -> CmdResult<()> {
    Ok(state.store.forget_host(&host, port)?)
}

// ---------------------------------------------------------------- terminal

#[tauri::command]
async fn ssh_open(
    state: State<'_, AppState>,
    pane_id: String,
    req: ConnectRequest,
    cols: u32,
    rows: u32,
    on_data: Channel<InvokeResponseBody>,
    on_event: Channel<PaneEvent>,
) -> CmdResult<ssh::OpenResult> {
    ssh::open_pane(&state, pane_id, req, cols, rows, on_data, on_event).await
}

#[tauri::command]
async fn ssh_write(state: State<'_, AppState>, pane_id: String, data: String) -> CmdResult<()> {
    ssh::write_pane(&state, &pane_id, data.as_bytes()).await
}

#[tauri::command]
async fn ssh_resize(state: State<'_, AppState>, pane_id: String, cols: u32, rows: u32) -> CmdResult<()> {
    ssh::resize_pane(&state, &pane_id, cols, rows).await
}

#[tauri::command]
async fn ssh_close(state: State<'_, AppState>, pane_id: String) -> CmdResult<()> {
    ssh::close_pane(&state, &pane_id).await;
    Ok(())
}

#[tauri::command]
fn hostkey_answer(state: State<'_, AppState>, request_id: String, accept: bool) {
    state.prompts.answer(&request_id, accept);
}

// ---------------------------------------------------------------- sftp

#[tauri::command]
async fn sftp_open(
    state: State<'_, AppState>,
    sftp_id: String,
    req: ConnectRequest,
    start_path: Option<String>,
    on_event: Channel<PaneEvent>,
) -> CmdResult<sftp::SftpOpenResult> {
    sftp::open(&state, sftp_id, req, start_path, on_event).await
}

#[tauri::command]
async fn sftp_close(state: State<'_, AppState>, sftp_id: String) -> CmdResult<()> {
    sftp::close(&state, &sftp_id).await;
    Ok(())
}

#[tauri::command]
async fn sftp_list(state: State<'_, AppState>, sftp_id: String, path: String) -> CmdResult<Vec<sftp::Entry>> {
    sftp::list(&state, &sftp_id, &path).await
}

#[tauri::command]
async fn sftp_mkdir(state: State<'_, AppState>, sftp_id: String, path: String) -> CmdResult<()> {
    sftp::mkdir(&state, &sftp_id, &path).await
}

#[tauri::command]
async fn sftp_rename(state: State<'_, AppState>, sftp_id: String, from: String, to: String) -> CmdResult<()> {
    sftp::rename(&state, &sftp_id, &from, &to).await
}

#[tauri::command]
async fn sftp_remove(state: State<'_, AppState>, sftp_id: String, paths: Vec<String>) -> CmdResult<()> {
    sftp::remove(&state, &sftp_id, paths).await
}

#[tauri::command]
async fn sftp_transfer(
    state: State<'_, AppState>,
    sftp_id: String,
    transfer_id: String,
    direction: String,
    items: Vec<sftp::TransferItem>,
    overwrite: bool,
    on_event: Channel<sftp::TransferEvent>,
) -> CmdResult<()> {
    if direction != "upload" && direction != "download" {
        return Err(CmdError::new("BAD_REQUEST", "잘못된 전송 방향"));
    }
    sftp::transfer(&state, sftp_id, transfer_id, direction, items, overwrite, on_event).await
}

#[tauri::command]
fn sftp_cancel(state: State<'_, AppState>, transfer_id: String) {
    sftp::cancel(&state, &transfer_id);
}

#[tauri::command]
async fn local_list(path: String) -> CmdResult<Vec<sftp::Entry>> {
    tauri::async_runtime::spawn_blocking(move || sftp::local_list(&path))
        .await
        .map_err(|e| CmdError::new("ERROR", e.to_string()))?
}

#[tauri::command]
fn local_roots() -> Vec<String> {
    sftp::local_roots()
}

#[tauri::command]
fn local_mkdir(path: String) -> CmdResult<()> {
    std::fs::create_dir(&path).map_err(|e| CmdError::new("LOCAL_ERROR", format!("폴더 만들기 실패: {e}")))
}

#[tauri::command]
fn local_rename(from: String, to: String) -> CmdResult<()> {
    if std::path::Path::new(&to).exists() {
        return Err(CmdError::new("EXISTS", "같은 이름이 이미 있습니다"));
    }
    std::fs::rename(&from, &to).map_err(|e| CmdError::new("LOCAL_ERROR", format!("이름 바꾸기 실패: {e}")))
}

#[tauri::command]
async fn local_remove(paths: Vec<String>) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || sftp::local_remove(paths))
        .await
        .map_err(|e| CmdError::new("ERROR", e.to_string()))?
}

// ---------------------------------------------------------------- import

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportDefaults {
    xshell: Vec<String>,
    ssh_config: Option<String>,
}

#[tauri::command]
fn import_defaults() -> ImportDefaults {
    ImportDefaults {
        xshell: import::default_xshell_dirs().iter().map(|p| p.to_string_lossy().to_string()).collect(),
        ssh_config: import::default_ssh_config().map(|p| p.to_string_lossy().to_string()),
    }
}

#[tauri::command]
async fn import_scan(kind: String, path: String) -> CmdResult<import::ImportPreview> {
    let p = PathBuf::from(&path);
    match kind.as_str() {
        "xshell" => {
            if !p.is_dir() {
                return Err(CmdError::new("NOT_FOUND", "Xshell 세션 폴더를 찾을 수 없습니다"));
            }
            Ok(import::scan_xshell(&p))
        }
        "openssh" => {
            let bytes = std::fs::read(&p)
                .map_err(|e| CmdError::new("NOT_FOUND", format!("config 파일을 읽을 수 없습니다: {e}")))?;
            Ok(import::parse_ssh_config(&import::decode_text(&bytes), &path))
        }
        _ => Err(CmdError::new("BAD_REQUEST", "알 수 없는 형식")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportApplyItem {
    name: String,
    host: String,
    port: u16,
    username: String,
    auth: String,
    key_path: Option<String>,
    group: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportResult {
    added: usize,
    skipped: usize,
    /// "name: reason" for entries that could not be imported
    failed: Vec<String>,
}

#[tauri::command]
fn import_apply(state: State<'_, AppState>, items: Vec<ImportApplyItem>, skip_duplicates: bool) -> CmdResult<ImportResult> {
    apply_import(&state.store, items, skip_duplicates)
}

/// Adds every valid entry. One bad entry is reported by name and does not stop the others.
fn apply_import(store: &Store, items: Vec<ImportApplyItem>, skip_duplicates: bool) -> CmdResult<ImportResult> {
    let existing = store.list_sessions()?;
    let mut res = ImportResult { added: 0, skipped: 0, failed: vec![] };
    for it in items {
        let dup = existing.iter().any(|s| {
            s.host.eq_ignore_ascii_case(&it.host) && s.port == it.port && s.username == it.username
        });
        if dup && skip_duplicates {
            res.skipped += 1;
            continue;
        }
        let input = SessionInput {
            id: None,
            name: it.name,
            host: it.host,
            port: it.port,
            username: it.username,
            auth: it.auth,
            key_path: it.key_path,
            group: it.group,
            description: String::new(),
            password: None,
            passphrase: None,
        };
        match validate_session(&input).and_then(|()| Ok(store.save_session(&input, None, None)?)) {
            Ok(_) => res.added += 1,
            Err(e) => res.failed.push(format!("{}: {}", input.name, e.message)),
        }
    }
    Ok(res)
}

// ---------------------------------------------------------------- entry

/// Quitting now would cut transfers off half-way and leave `.tacpart` files on the server.
fn ask_before_quitting(window: tauri::WebviewWindow, running: usize) {
    let w = window.clone();
    window
        .dialog()
        .message(format!("전송 {running}개가 진행 중입니다. 종료하면 취소됩니다."))
        .title("HackNyang TAC 종료")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("취소하고 종료".into(), "계속 전송".into()))
        .parent(&window)
        .show(move |quit| {
            if quit {
                quit_after_cleanup(w);
            }
        });
}

/// The window goes away at once; deleting the half-written files can take a while on a slow link.
fn quit_after_cleanup(window: tauri::WebviewWindow) {
    let _ = window.hide();
    tauri::async_runtime::spawn(async move {
        sftp::close_all(&window.state::<AppState>()).await;
        let _ = window.destroy();
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let (dir, portable) = data_dir();
    let store = Arc::new(Store::open(&dir).expect("cannot open TAC data directory"));
    let state = AppState {
        store,
        prompts: Arc::new(ssh::HostKeyPrompts::default()),
        creds: ssh::CredCache::default(),
        attempts: ssh::Attempts::default(),
        panes: Arc::new(ssh::Panes::default()),
        sftp: sftp::SftpConns::default(),
        portable,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(state)
        .setup(move |app| {
            let mut b = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
                .title("HackNyang TAC")
                .inner_size(1280.0, 800.0)
                .min_inner_size(720.0, 420.0)
                .visible(true)
                // HTML5 drag & drop is used for tabs and SFTP panels
                .disable_drag_drop_handler();
            if portable {
                // keep WebView2 profile next to the exe as well
                b = b.data_directory(dir.join("webview"));
            }
            let window = b.build()?;
            let w = window.clone();
            window.on_window_event(move |e| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                    let running = sftp::running_transfers(&w.state::<AppState>());
                    if running > 0 {
                        api.prevent_close();
                        ask_before_quitting(w.clone(), running);
                    } else if sftp::cleaning_up(&w.state::<AppState>()) {
                        api.prevent_close();
                        quit_after_cleanup(w.clone());
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            open_data_dir,
            settings_get,
            settings_set,
            sessions_list,
            session_save,
            session_delete,
            session_duplicate,
            session_move,
            session_forget_password,
            group_create,
            group_rename,
            group_delete,
            known_hosts_list,
            known_host_forget,
            ssh_open,
            ssh_write,
            ssh_resize,
            ssh_close,
            hostkey_answer,
            sftp_open,
            sftp_close,
            sftp_list,
            sftp_mkdir,
            sftp_rename,
            sftp_remove,
            sftp_transfer,
            sftp_cancel,
            local_list,
            local_roots,
            local_mkdir,
            local_rename,
            local_remove,
            import_defaults,
            import_scan,
            import_apply,
        ])
        .run(tauri::generate_context!())
        .expect("error while running HackNyang TAC");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_entry_does_not_stop_the_import() {
        let dir = std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()));
        let store = Store::open(&dir).unwrap();
        let item = |name: &str, host: &str| ImportApplyItem {
            name: name.into(),
            host: host.into(),
            port: 22,
            username: "u".into(),
            auth: "password".into(),
            key_path: None,
            group: String::new(),
        };
        let r = apply_import(&store, vec![item("bad", "10.0.0.2 x"), item("good", "10.0.0.3")], true).unwrap();
        assert_eq!((r.added, r.skipped), (1, 0));
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].starts_with("bad: "), "{:?}", r.failed);
        assert_eq!(store.list_sessions().unwrap()[0].name, "good");
        std::fs::remove_dir_all(dir).ok();
    }

    /// Windows Notepad and PowerShell write UTF-8 with a BOM or UTF-16: the first Host must not get lost.
    #[test]
    fn ssh_config_file_with_bom_keeps_the_first_host() {
        let path = std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()));
        let cfg = "Host first\n  HostName 10.0.0.1\nHost second\n  HostName 10.0.0.2\n";
        let utf8: Vec<u8> = [0xEF, 0xBB, 0xBF].into_iter().chain(cfg.bytes()).collect();
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(cfg.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        for bytes in [utf8, utf16] {
            std::fs::write(&path, bytes).unwrap();
            let p = tauri::async_runtime::block_on(import_scan("openssh".into(), path.to_string_lossy().into())).unwrap();
            assert_eq!(p.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        }
        std::fs::remove_file(path).ok();
    }
}
