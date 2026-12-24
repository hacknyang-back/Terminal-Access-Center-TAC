//! SFTP file manager core.
//!
//! An SFTP view uses its own SSH connection (not the terminal's), so a large transfer
//! never delays keystrokes in the terminal tab it was opened from.

use crate::remote::{is_link, rjoin, Folder, OpenFile, Remote, CHANGED, MAX_ENTRIES, NOT_IN_CHARSET, NOT_OUR_LINK, TYPE_BITS};
use crate::ssh::{self, CmdError, CmdResult, ConnectRequest, PaneEvent};
use crate::AppState;
use parking_lot::Mutex as PMutex;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::future::Future;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::ipc::Channel;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::RwLock;

pub struct SftpConn {
    r: Remote,
    handle: ssh::SshHandle,
    /// the server's host key, to tell the same file in two tabs (also if one says "localhost" and one "127.0.0.1")
    server: String,
    lister: tokio::sync::Mutex<ssh::Lister>,
    /// where each folder really was when it was listed, by the path that the user sees
    seen: PMutex<HashMap<String, String>>,
    /// held (shared) by every running transfer, so `close` can wait until they cleaned up
    busy: Arc<RwLock<()>>,
    consent: Consent,
}

/// What TAC cannot know or prevent on some servers, the user has to decide. Asked before anything happens, and once in
/// a tab for each topic.
struct Consent {
    events: Channel<PaneEvent>,
    questions: Arc<ssh::Questions>,
    /// set when the tab is closed: running transfers stop, and nobody is there to answer
    closing: AtomicBool,
    /// what the user chose, by topic
    agreed: tokio::sync::Mutex<HashMap<&'static str, String>>,
}

impl Consent {
    fn new(events: Channel<PaneEvent>, questions: Arc<ssh::Questions>) -> Self {
        Self { events, questions, closing: AtomicBool::new(false), agreed: Default::default() }
    }

    async fn get(&self, topic: &'static str, path: &str) -> CmdResult<String> {
        // held while the question is open: two transfers in one tab do not ask the same thing twice
        let mut agreed = self.agreed.lock().await;
        if let Some(answer) = agreed.get(topic) {
            return Ok(answer.clone());
        }
        let stop = Stop { cancel: &self.closing, closing: &self.closing };
        let answer = stop.or(async { self.questions.ask(&self.events, topic, path).await.ok_or_else(cancelled) }).await?;
        agreed.insert(topic, answer.clone());
        Ok(answer)
    }

    /// Before something is written or deleted in a folder that somebody else could exchange at any moment, on a server
    /// where TAC cannot hold on to it.
    async fn folder(&self, r: &Remote, folder: &Folder) -> CmdResult<()> {
        if r.unguarded(folder) {
            self.get("folder", &folder.path).await?;
        }
        Ok(())
    }
}

impl SftpConn {
    /// Tells "the server is gone" (reconnect helps) apart from an ordinary error (it does not).
    fn check<T>(&self, r: CmdResult<T>) -> CmdResult<T> {
        r.map_err(|e| {
            let gone = e.message.ends_with("session closed") || e.message.ends_with("sender dropped");
            if matches!(e.code, "SFTP_ERROR" | "WRITE_FAILED") && (gone || self.handle.is_closed()) {
                return CmdError::new("NOT_CONNECTED", "서버와의 연결이 끊어졌습니다. 다시 연결하세요.");
            }
            e
        })
    }

    /// The folder that the user sees as `path`. If that is another one by now (somebody put a link there), nothing may
    /// be written or deleted in it.
    async fn folder(&self, op: &str, path: &str) -> CmdResult<Folder> {
        let f = self.r.folder(path).await.map_err(|e| map_err(op, e))?;
        if self.seen.lock().get(path).is_some_and(|seen| *seen != f.path) {
            return Err(map_err(op, crate::remote::changed(path)));
        }
        Ok(f)
    }

    /// The folder that holds `path`, and the name in it.
    async fn split<'a>(&self, op: &str, path: &'a str) -> CmdResult<(Folder, &'a str)> {
        let path = path.trim_end_matches('/');
        let name = path.rsplit('/').next().unwrap_or("");
        if name.is_empty() || name == "." || name == ".." {
            return Err(CmdError::new("BAD_REQUEST", format!("{op}: 이름이 올바르지 않습니다")));
        }
        let folder = self.folder(op, parent(path)).await?;
        self.consent.folder(&self.r, &folder).await?;
        Ok((folder, name))
    }
}

/// Server replies later than this count as an error. A dead connection is noticed earlier by the SSH keepalive (about
/// one minute); this has to leave room for slow links, where a reply waits behind everything queued before it.
const REPLY_TIMEOUT_SECS: u64 = 120;

#[derive(Default)]
pub struct SftpConns {
    map: PMutex<HashMap<String, Arc<SftpConn>>>,
    cancels: PMutex<HashMap<String, Arc<AtomicBool>>>,
    /// held (shared) by every transfer in every tab until its half-written file is gone
    working: Arc<RwLock<()>>,
    /// files that are being written to at this moment: closing the tab or the app waits for them
    finishing: Arc<AtomicUsize>,
    /// one at a time may write into a file, whatever tab it comes from
    writing: PMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl SftpConns {
    fn get(&self, id: &str) -> CmdResult<Arc<SftpConn>> {
        self.map
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| CmdError::new("NOT_CONNECTED", "SFTP 연결이 없습니다. 다시 연결하세요."))
    }
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: Option<u64>,
    pub perm: Option<String>,
    pub hidden: bool,
    /// the name a remote file gets on this PC, if that is another one
    pub local_name: Option<String>,
}

fn map_err(op: &str, e: impl std::fmt::Display) -> CmdError {
    let s = e.to_string();
    let lower = s.to_lowercase();
    if s.contains(CHANGED) {
        CmdError::new("CHANGED", format!("{op}: {s}"))
    } else if s.contains(NOT_OUR_LINK) {
        CmdError::new("UNSAFE_LINK", format!("{op}: {s}"))
    } else if s.contains(NOT_IN_CHARSET) {
        CmdError::new("BAD_NAME", format!("{op}: {NOT_IN_CHARSET}"))
    } else if lower.contains("permission") {
        CmdError::new("PERMISSION_DENIED", format!("{op}: 권한이 없습니다"))
    } else if lower.contains("no such file") || lower.contains("not found") {
        CmdError::new("NOT_FOUND", format!("{op}: 파일 또는 폴더가 없습니다"))
    } else {
        CmdError::new("SFTP_ERROR", format!("{op}: {s}"))
    }
}

/// A file that was opened but cannot be written: the disk or quota is full, so the next files would fail as well.
fn write_err(op: &str, e: impl std::fmt::Display) -> CmdError {
    CmdError::new("WRITE_FAILED", format!("{op}: 쓸 수 없습니다. 디스크 공간을 확인하세요 ({e})"))
}

fn perm_string(mode: u32, is_dir: bool, is_link: bool) -> String {
    let t = if is_link { 'l' } else if is_dir { 'd' } else { '-' };
    let mut s = String::with_capacity(10);
    s.push(t);
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

/// Control characters, invisible characters, and characters that turn the direction of the text around them: with those, "fdp.exe" can look
/// like "exe.pdf". The user interface has the same list (`plain` in api.ts).
pub fn misleading(c: char) -> bool {
    c.is_control() || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Reject remote names that would escape the target local folder or are invalid on Windows.
pub fn safe_local_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!("안전하지 않은 파일 이름: {name:?}"));
    }
    let mut n: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || misleading(c) { '_' } else { c })
        .collect();
    // Windows strips trailing dots/spaces
    while n.ends_with('.') || n.ends_with(' ') {
        n.pop();
        n.push('_');
        break;
    }
    let stem = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
        "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        n = format!("_{n}");
    }
    Ok(n)
}

// ---------------------------------------------------------------- connection

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpOpenResult {
    pub home: String,
    pub start: String,
    pub host: String,
    pub username: String,
}

pub async fn open(
    state: &AppState,
    sftp_id: String,
    req: ConnectRequest,
    start_path: Option<String>,
    on_event: Channel<PaneEvent>,
) -> CmdResult<SftpOpenResult> {
    let request_id = ssh::new_request_id();
    let work = open_session(state, &request_id, &req, start_path, on_event);
    let keep = |(conn, result): (SftpConn, SftpOpenResult)| {
        state.sftp.map.lock().insert(sftp_id.clone(), Arc::new(conn));
        result
    };
    let opened = state.attempts.run(&sftp_id, work, keep).await;
    if opened.is_err() {
        state.prompts.answer(&request_id, false); // a host-key question of a cancelled attempt is void
    }
    opened
}

async fn open_session(
    state: &AppState,
    request_id: &str,
    req: &ConnectRequest,
    start_path: Option<String>,
    on_event: Channel<PaneEvent>,
) -> CmdResult<(SftpConn, SftpOpenResult)> {
    let target = ssh::resolve(state, req)?;
    let ssh::Connected { handle, resolved } = ssh::connect(state, target, Some(on_event.clone()), request_id.to_string()).await?;
    let _ = ssh::maybe_save_password(state, &resolved, req);
    let ch = handle
        .channel_open_session()
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("SFTP 채널을 열 수 없습니다: {e}")))?;
    ch.request_subsystem(true, "sftp")
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("SFTP 서브시스템 요청 실패: {e}")))?;
    let r = Remote::new(ch.into_stream(), REPLY_TIMEOUT_SECS, resolved.charset)
        .await
        .map_err(|e| CmdError::new("SFTP_ERROR", format!("SFTP 초기화 실패: {e}")))?;
    let home = r.real_path(".").await.unwrap_or_else(|_| "/".into());
    // Start in the terminal's current directory if we know it and it exists; else home.
    let mut start = home.clone();
    if let Some(p) = start_path.filter(|p| !p.is_empty()) {
        let p = if p == "~" {
            home.clone()
        } else if let Some(rest) = p.strip_prefix("~/") {
            rjoin(&home, rest)
        } else {
            p
        };
        if let Ok(m) = r.stat(&p).await {
            if m.file_type().is_dir() {
                start = p;
            }
        }
    }
    let host = resolved.host.to_lowercase();
    let server = match state.store.known_host(&host, resolved.port) {
        Ok(Some(known)) => known.fingerprint,
        _ => format!("{host}:{}", resolved.port),
    };
    let conn = SftpConn { r, handle, server, lister: Default::default(), seen: Default::default(), busy: Default::default(), consent: Consent::new(on_event, state.questions.clone()) };
    Ok((conn, SftpOpenResult { home, start, host: resolved.host, username: resolved.username }))
}

pub async fn close(state: &AppState, sftp_id: &str) {
    state.attempts.cancel(sftp_id); // still connecting: give up now
    let c = state.sftp.map.lock().remove(sftp_id);
    if let Some(c) = c {
        shut(&c, &state.sftp.finishing).await;
    }
}

/// How long closing a tab or the app waits for half-written files to be deleted. The delete request waits behind up to
/// 2 MB that is already on its way: 30 s are enough down to about 0.6 Mbps.
const CLEANUP_LIMIT: Duration = Duration::from_secs(30);

/// Lets running transfers stop and delete their half-written files while the connection is still up, then closes it.
async fn shut(c: &SftpConn, finishing: &AtomicUsize) {
    c.consent.closing.store(true, Ordering::SeqCst);
    cleaned_up(&c.busy, finishing).await;
    c.r.close();
}

/// Waits until no transfer holds `busy` any more, but not for ever. A file on the server that is being written into
/// would be broken for good, so that is waited for: it ends, or the keepalive notices that the server is gone.
async fn cleaned_up(busy: &RwLock<()>, finishing: &AtomicUsize) {
    while tokio::time::timeout(CLEANUP_LIMIT, busy.write()).await.is_err() && finishing.load(Ordering::SeqCst) > 0 {}
}

/// Transfers that are under way right now, in all tabs.
pub fn running_transfers(state: &AppState) -> usize {
    state.sftp.cancels.lock().len()
}

/// A cancelled transfer (perhaps of a closed tab) is still deleting its half-written file.
pub fn cleaning_up(state: &AppState) -> bool {
    state.sftp.working.try_write().is_err()
}

/// Before the app quits: stop every transfer and let it delete its half-written file.
pub async fn close_all(state: &AppState) {
    let conns: Vec<_> = state.sftp.map.lock().drain().map(|(_, c)| c).collect();
    let shutting: Vec<_> = conns.into_iter().map(|c| tokio::spawn({
        let finishing = state.sftp.finishing.clone();
        async move { shut(&c, &finishing).await }
    })).collect();
    // tabs that were closed a moment ago are no longer in the map, but their transfers are still counted here
    cleaned_up(&state.sftp.working, &state.sftp.finishing).await;
    for s in shutting {
        let _ = s.await;
    }
}

// ---------------------------------------------------------------- remote ops

pub async fn list(state: &AppState, sftp_id: &str, path: &str) -> CmdResult<Vec<Entry>> {
    let c = state.sftp.get(sftp_id)?;
    let (entries, way) = tokio::join!(c.r.list(path), c.r.walk(path));
    let entries = c.check(entries.map_err(|e| map_err("목록 읽기", e)))?;
    if let Ok(way) = way {
        c.seen.lock().insert(path.to_string(), way.path);
    }
    let mut out = Vec::with_capacity(entries.len());
    for (name, md) in entries {
        let is_link = is_link(&md);
        let mut is_dir = md.file_type().is_dir();
        let full = rjoin(path, &name);
        if is_link {
            // Show where a link points to (dir or file) without following it for transfers.
            if let Ok(t) = c.r.stat(&full).await {
                is_dir = t.file_type().is_dir();
            }
        }
        out.push(Entry {
            hidden: name.starts_with('.'),
            local_name: safe_local_name(&name).ok().filter(|n| *n != name),
            name,
            path: full,
            is_dir,
            is_link,
            size: md.size.unwrap_or(0),
            mtime: md.mtime.map(|m| m as u64),
            perm: md.permissions.map(|p| perm_string(p, is_dir, is_link)),
        });
    }
    Ok(out)
}

pub async fn mkdir(state: &AppState, sftp_id: &str, path: &str) -> CmdResult<()> {
    const OP: &str = "폴더 만들기";
    let c = state.sftp.get(sftp_id)?;
    let (f, name) = c.check(c.split(OP, path).await)?;
    c.check(c.r.mkdir(&f.join(name)).await.map_err(|e| map_err(OP, e)))
}

pub async fn rename(state: &AppState, sftp_id: &str, from: &str, to: &str) -> CmdResult<()> {
    const OP: &str = "이름 바꾸기";
    let c = state.sftp.get(sftp_id)?;
    let (f, old) = c.check(c.split(OP, from).await)?;
    let new = to.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    if parent(from) != parent(to) || new.is_empty() || new == "." || new == ".." {
        return Err(CmdError::new("BAD_REQUEST", format!("{OP}: 이름이 올바르지 않습니다")));
    }
    if c.r.lstat(&f.join(new)).await.is_ok() || c.r.stat(&f.join(new)).await.is_ok() {
        return Err(CmdError::new("EXISTS", "같은 이름이 이미 있습니다"));
    }
    c.check(c.r.rename(&f.join(old), &f.join(new)).await.map_err(|e| map_err(OP, e)))
}

pub async fn remove(state: &AppState, sftp_id: &str, paths: Vec<String>) -> CmdResult<()> {
    let c = state.sftp.get(sftp_id)?;
    for p in paths {
        let (f, name) = c.check(c.split("삭제", &p).await)?;
        c.check(remove_entry(&c.r, &c.consent, f, name).await)?;
    }
    Ok(())
}

/// Deletes a file, a link or a folder with everything in it. Links are deleted, never followed: not even one that
/// somebody puts in the place of a folder after we have seen that it is a folder.
async fn remove_entry(r: &Remote, consent: &Consent, folder: Folder, name: &str) -> CmdResult<()> {
    let md = r.lstat(&folder.join(name)).await.map_err(|e| map_err("삭제", e))?;
    if !md.file_type().is_dir() {
        return r.remove_file(&folder.join(name)).await.map_err(|e| map_err("파일 삭제", e));
    }
    enum Step {
        /// a folder in `0`, not looked at yet
        Empty(Arc<Folder>, String, FileAttributes),
        /// the same folder once everything in it is gone
        Remove(Arc<Folder>, String),
    }
    // a stack instead of async recursion
    let mut stack = vec![Step::Empty(Arc::new(folder), name.to_string(), md)];
    while let Some(step) = stack.pop() {
        let (outer, name, md) = match step {
            Step::Remove(outer, name) => {
                r.remove_dir(&outer.join(&name)).await.map_err(|e| map_err(&format!("폴더 삭제 {}", outer.show(&name)), e))?;
                continue;
            }
            Step::Empty(outer, name, md) => (outer, name, md),
        };
        let op = format!("삭제 {}", outer.show(&name));
        let inner = Arc::new(r.enter(&outer, &name, md).await.map_err(|e| map_err(&op, e))?);
        consent.folder(r, &inner).await?;
        stack.push(Step::Remove(outer, name));
        r.still_there(&inner).await.map_err(|e| map_err(&op, e))?;
        let entries = r.list(inner.at()).await.map_err(|e| map_err(&op, e))?;
        r.still_there(&inner).await.map_err(|e| map_err(&op, e))?;
        for (n, md) in entries {
            if n.contains('/') {
                return Err(CmdError::new("UNSAFE_NAME", format!("{op}: 서버가 보낸 이름이 올바르지 않습니다: {n:?}")));
            }
            if md.file_type().is_dir() {
                stack.push(Step::Empty(inner.clone(), n, md));
            } else {
                r.remove_file(&inner.join(&n)).await.map_err(|e| map_err(&format!("파일 삭제 {}", inner.show(&n)), e))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- local ops

pub fn local_list(path: &str) -> CmdResult<Vec<Entry>> {
    let rd = std::fs::read_dir(path).map_err(|e| map_err("로컬 목록 읽기", e))?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(lmd) = e.path().symlink_metadata() else { continue };
        let is_link = lmd.file_type().is_symlink();
        let md = if is_link { e.path().metadata().unwrap_or(lmd.clone()) } else { lmd.clone() };
        #[cfg(windows)]
        let hidden = {
            use std::os::windows::fs::MetadataExt;
            name.starts_with('.') || (lmd.file_attributes() & 0x2) != 0
        };
        #[cfg(not(windows))]
        let hidden = name.starts_with('.');
        out.push(Entry {
            name,
            path: e.path().to_string_lossy().to_string(),
            is_dir: md.is_dir(),
            is_link,
            size: if md.is_dir() { 0 } else { md.len() },
            mtime: md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
            perm: None,
            hidden,
            local_name: None,
        });
    }
    Ok(out)
}

pub fn local_roots() -> Vec<String> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z')
            .map(|c| format!("{}:\\", c as char))
            .filter(|d| Path::new(d).exists())
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec!["/".into()]
    }
}

pub fn local_remove(paths: Vec<String>) -> CmdResult<()> {
    for p in paths {
        let pb = PathBuf::from(&p);
        let md = pb.symlink_metadata().map_err(|e| map_err("삭제", e))?;
        if md.is_dir() {
            std::fs::remove_dir_all(&pb).map_err(|e| map_err("폴더 삭제", e))?;
        } else {
            std::fs::remove_file(&pb).map_err(|e| map_err("파일 삭제", e))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- transfers

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferItem {
    /// source path (local path for upload, remote path for download)
    pub src: String,
    /// destination directory
    pub dest_dir: String,
    /// Replace what is there already, also inside a folder. Only for names that the user was shown and agreed to:
    /// everything else that exists is skipped.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Serialize, Clone)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TransferEvent {
    #[serde(rename_all = "camelCase")]
    Progress { file: String, bytes: u64, total: u64, file_bytes: u64, file_total: u64, speed: f64 },
    #[serde(rename_all = "camelCase")]
    FileDone { file: String },
    #[serde(rename_all = "camelCase")]
    Skipped { file: String, reason: String },
    /// this file or folder could not be transferred; the rest goes on
    #[serde(rename_all = "camelCase")]
    Failed { file: String, error: String },
    /// it was transferred, but the user has to know something about it
    #[serde(rename_all = "camelCase")]
    Note { file: String, text: String },
    #[serde(rename_all = "camelCase")]
    Finished { ok: bool, cancelled: bool, error: Option<String>, bytes: u64, seconds: f64 },
}

struct Job {
    src: String,
    dest: String,
    size: u64,
    is_dir: bool,
    overwrite: bool,
}

/// Something that could not be transferred. One unreadable file must not stop a whole folder.
struct Failure {
    file: String,
    error: CmdError,
}

/// Errors that end the transfer: the user stopped it, the server is gone, the disk is full or a file was left broken.
fn is_final(e: &CmdError) -> bool {
    matches!(e.code, "CANCELLED" | "NOT_CONNECTED" | "WRITE_FAILED" | "HALF_WRITTEN")
}

struct Progress<'a> {
    ch: &'a Channel<TransferEvent>,
    total: u64,
    done: u64,
    start: Instant,
    last_emit: Instant,
    /// remote files of an upload that did not finish: the half-written one, a second name of the old one
    leftover: &'a mut Vec<Leftover>,
    /// the user knows that this drive cannot mark downloads
    unmarked: bool,
}

/// A name that a transfer made for itself. Nothing is lost when it is deleted: as soon as it is (or may be) the only
/// name of something that the user wants to keep, it must no longer be in `Progress::leftover`.
#[derive(Clone)]
struct Leftover {
    folder: Arc<Folder>,
    name: String,
}

impl Leftover {
    async fn remove(&self, r: &Remote) -> Result<(), SftpError> {
        r.remove_file(&self.folder.join(&self.name)).await
    }
}

impl Progress<'_> {
    fn tick(&mut self, file: &str, fb: u64, ft: u64, force: bool) {
        if force || self.last_emit.elapsed() >= Duration::from_millis(150) {
            self.last_emit = Instant::now();
            let secs = self.start.elapsed().as_secs_f64().max(0.001);
            let _ = self.ch.send(TransferEvent::Progress {
                file: file.to_string(),
                bytes: self.done,
                total: self.total,
                file_bytes: fb,
                file_total: ft,
                speed: self.done as f64 / secs,
            });
        }
    }
}

pub fn cancel(state: &AppState, transfer_id: &str) {
    if let Some(f) = state.sftp.cancels.lock().get(transfer_id) {
        f.store(true, Ordering::SeqCst);
    }
}

const CHUNK: usize = 256 * 1024;

fn cancelled() -> CmdError {
    CmdError::new("CANCELLED", "취소됨")
}

/// The user pressed "cancel" or closed the tab.
struct Stop<'a> {
    cancel: &'a AtomicBool,
    closing: &'a AtomicBool,
}

impl Stop<'_> {
    fn requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || self.closing.load(Ordering::SeqCst)
    }

    /// Runs one step of a transfer, but gives up on it when the transfer is stopped (the server may be stuck).
    async fn or<T>(&self, step: impl Future<Output = CmdResult<T>>) -> CmdResult<T> {
        let requested = async {
            while !self.requested() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            biased;
            r = step => r,
            _ = requested => Err(cancelled()),
        }
    }
}

/// direction: "upload" | "download"
pub async fn transfer(
    state: &AppState,
    sftp_id: String,
    transfer_id: String,
    direction: String,
    items: Vec<TransferItem>,
    on_event: Channel<TransferEvent>,
) -> CmdResult<()> {
    let c = state.sftp.get(&sftp_id)?;
    let busy = (state.sftp.working.clone().read_owned().await, c.busy.clone().read_owned().await);
    let flag = Arc::new(AtomicBool::new(false));
    state.sftp.cancels.lock().insert(transfer_id.clone(), flag.clone());
    let stop = Stop { cancel: &flag, closing: &c.consent.closing };
    let upload = direction == "upload";
    let start = Instant::now();
    let mut leftover: Vec<Leftover> = Vec::new();

    let result: CmdResult<u64> = async {
        // 1) plan: expand directories (symlinked dirs are not followed)
        let mut jobs = Vec::new();
        let mut failures: Vec<Failure> = Vec::new();
        for it in &items {
            if upload {
                plan_local(it, &mut jobs, &mut failures, &on_event);
            } else {
                c.check(plan_remote(&c, it, &mut jobs, &mut failures, &on_event, &stop).await)?;
            }
        }
        for f in &failures {
            let _ = on_event.send(TransferEvent::Failed { file: f.file.clone(), error: f.error.message.clone() });
        }
        let total = jobs.iter().map(|j| j.size).sum();
        let mut pr = Progress { ch: &on_event, total, done: 0, start, last_emit: Instant::now(), leftover: &mut leftover, unmarked: false };

        // 2) run
        let mut up = Uploads { r: &c.r, server: &c.server, conns: &state.sftp, stop: &stop, folders: HashMap::new(), start: Vec::new(), shell: Shell::Ssh(&c), consent: &c.consent };
        if upload {
            for it in &items {
                let dir = parent(&rjoin(&it.dest_dir, "x")).to_string();
                if !up.folders.contains_key(&dir) {
                    let f = c.check(stop.or(c.folder("업로드", &it.dest_dir)).await)?;
                    stop.or(c.consent.folder(&c.r, &f)).await?;
                    up.start.push(dir.clone());
                    up.folders.insert(dir, Arc::new(f));
                }
            }
        }
        let mut dead: Vec<String> = Vec::new(); // folders that could not be made: do not report every file in them
        for j in &jobs {
            if stop.requested() {
                return Err(cancelled());
            }
            if dead.iter().any(|d| Path::new(&j.dest).starts_with(d)) {
                pr.done += j.size;
                continue;
            }
            let before = pr.done;
            if upload {
                up.forget_folders(j);
            }
            let r = c.check(if upload {
                up.job(j, &mut pr).await
            } else {
                download_job(&c.r, j, &stop, &mut pr).await
            });
            match r {
                Ok(()) => {}
                Err(e) if is_final(&e) => return Err(e),
                Err(error) => {
                    for tmp in pr.leftover.clone() {
                        stop.or(async { Ok(tmp.remove(&c.r).await) }).await?.ok(); // cancelled: deleted below
                    }
                    pr.leftover.clear();
                    pr.done = before + j.size; // keep the bar moving for the files that follow
                    let _ = on_event.send(TransferEvent::Failed { file: j.src.clone(), error: error.message.clone() });
                    failures.push(Failure { file: j.src.clone(), error });
                    if j.is_dir {
                        dead.push(j.dest.clone());
                    }
                }
            }
        }
        match failures.len() {
            0 => Ok(pr.done),
            1 => Err(failures.remove(0).error),
            n => Err(CmdError::new(failures[0].error.code, format!("{n}개 실패. {}", failures[0].error.message))),
        }
    }
    .await;

    // Never leave half files behind. On a slow link the request waits behind the data that is already on its way, so
    // the user does not have to: "cancelled" shows after a second, while closing the tab or the app waits for `busy`.
    let cleanup = tokio::spawn(async move {
        for tmp in leftover {
            let _ = tmp.remove(&c.r).await;
        }
        drop(busy);
    });
    let _ = tokio::time::timeout(Duration::from_secs(1), cleanup).await;
    state.sftp.cancels.lock().remove(&transfer_id);
    let secs = start.elapsed().as_secs_f64();
    match result {
        Ok(bytes) => {
            let _ = on_event.send(TransferEvent::Finished { ok: true, cancelled: false, error: None, bytes, seconds: secs });
            Ok(())
        }
        Err(e) => {
            let cancelled = e.code == "CANCELLED";
            let _ = on_event.send(TransferEvent::Finished {
                ok: false,
                cancelled,
                error: Some(e.message.clone()),
                bytes: 0,
                seconds: secs,
            });
            Err(e)
        }
    }
}

fn plan_local(it: &TransferItem, jobs: &mut Vec<Job>, failures: &mut Vec<Failure>, ev: &Channel<TransferEvent>) {
    let overwrite = it.overwrite;
    let root = PathBuf::from(&it.src);
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut stack = vec![(root, rjoin(&it.dest_dir, &name))];
    while let Some((p, dest)) = stack.pop() {
        let file = p.to_string_lossy().to_string();
        let md = match p.symlink_metadata() {
            Ok(md) => md,
            Err(e) => {
                failures.push(Failure { error: map_err(&file, e), file });
                continue;
            }
        };
        if md.file_type().is_symlink() {
            match p.metadata() {
                Ok(t) if t.is_file() => jobs.push(Job { src: file, dest, size: t.len(), is_dir: false, overwrite }),
                _ => {
                    let _ = ev.send(TransferEvent::Skipped { file, reason: "심볼릭 링크 폴더는 따라가지 않음".into() });
                }
            }
        } else if md.is_dir() {
            let mut children: Vec<_> = match std::fs::read_dir(&p) {
                Ok(rd) => rd.flatten().collect(),
                Err(e) => {
                    failures.push(Failure { error: map_err(&format!("폴더 읽기 {file}"), e), file });
                    continue;
                }
            };
            jobs.push(Job { src: file, dest: dest.clone(), size: 0, is_dir: true, overwrite });
            children.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
            for e in children {
                let n = e.file_name().to_string_lossy().to_string();
                stack.push((e.path(), rjoin(&dest, &n)));
            }
        } else {
            jobs.push(Job { src: file, dest, size: md.len(), is_dir: false, overwrite });
        }
    }
}

async fn plan_remote(
    c: &SftpConn,
    it: &TransferItem,
    jobs: &mut Vec<Job>,
    failures: &mut Vec<Failure>,
    ev: &Channel<TransferEvent>,
    stop: &Stop<'_>,
) -> CmdResult<()> {
    let (r, src, overwrite) = (&c.r, &it.src, it.overwrite);
    let name = src.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    let local_name = match safe_local_name(&name) {
        Ok(n) => n,
        Err(m) => {
            failures.push(Failure { file: src.to_string(), error: CmdError::new("UNSAFE_NAME", m) });
            return Ok(());
        }
    };
    let mut stack = vec![(src.to_string(), PathBuf::from(&it.dest_dir).join(local_name))];
    while let Some((p, dest)) = stack.pop() {
        if jobs.len() + stack.len() > 2 * MAX_ENTRIES {
            // a server can invent folders in folders for ever
            return Err(CmdError::new("WRITE_FAILED", format!("{src}: 항목이 너무 많아 멈췄습니다")));
        }
        let step = async { r.lstat(&p).await.map_err(|e| map_err(&p, e)) };
        let lmd = match c.check(stop.or(step).await) {
            Ok(md) => md,
            Err(e) if is_final(&e) => return Err(e),
            Err(error) => {
                failures.push(Failure { file: p, error });
                continue;
            }
        };
        let ft = lmd.file_type();
        if ft.is_symlink() {
            match stop.or(async { r.stat(&p).await.map_err(|e| map_err(&p, e)) }).await {
                Err(e) if is_final(&e) => return Err(e),
                Ok(t) if t.file_type().is_file() => {
                    jobs.push(Job { src: p, dest: dest.to_string_lossy().into(), size: t.size.unwrap_or(0), is_dir: false, overwrite })
                }
                _ => {
                    let _ = ev.send(TransferEvent::Skipped { file: p, reason: "심볼릭 링크 폴더는 따라가지 않음".into() });
                }
            }
        } else if ft.is_dir() {
            let step = async { r.list(&p).await.map_err(|e| map_err(&format!("폴더 읽기 {p}"), e)) };
            let rd = match c.check(stop.or(step).await) {
                Ok(rd) => rd,
                Err(e) if is_final(&e) => return Err(e),
                Err(error) => {
                    failures.push(Failure { file: p, error });
                    continue;
                }
            };
            jobs.push(Job { src: p.clone(), dest: dest.to_string_lossy().into(), size: 0, is_dir: true, overwrite });
            let mut kids = Vec::new();
            for (n, _) in rd {
                match safe_local_name(&n) {
                    Ok(ln) => kids.push((rjoin(&p, &n), dest.join(ln))),
                    Err(m) => {
                        let _ = ev.send(TransferEvent::Skipped { file: rjoin(&p, &n), reason: m });
                    }
                }
            }
            kids.sort_by(|a, b| b.0.cmp(&a.0));
            stack.extend(kids);
        } else if ft.is_file() {
            jobs.push(Job { src: p, dest: dest.to_string_lossy().into(), size: lmd.size.unwrap_or(0), is_dir: false, overwrite });
        } else {
            let _ = ev.send(TransferEvent::Skipped { file: p, reason: "일반 파일이 아님".into() });
        }
    }
    Ok(())
}

fn part_name(dest: &str, sep: char) -> String {
    match dest.rfind(sep) {
        Some(i) => format!("{}.{}.tacpart", &dest[..=i], &dest[i + 1..]),
        None => format!(".{dest}.tacpart"),
    }
}

/// Every transfer writes to a temporary file of its own. With a shared name, data of a cancelled upload that is still
/// on its way would end up in the file that a second upload just finished.
fn new_part_name(dest: &str, sep: char) -> String {
    let (dir, name) = dest.split_at(dest.rfind(sep).map_or(0, |i| i + 1));
    let mut cut = name.len().min(200); // file names are limited to 255 bytes
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    part_name(&format!("{dir}{}.{}", &name[..cut], &uuid::Uuid::new_v4().simple().to_string()[..8]), sep)
}

/// What is at the destination now: nothing, or a folder / a file.
enum Existing {
    None,
    Dir,
    File,
}

/// A folder where a file should go (or the other way round) is refused before anything is written.
fn conflict(j: &Job, there: &Existing) -> Option<CmdError> {
    match (j.is_dir, there) {
        (false, Existing::Dir) => Some(CmdError::new("EXISTS", format!("{}: 같은 이름의 폴더가 이미 있습니다", j.dest))),
        (true, Existing::File) => Some(CmdError::new("EXISTS", format!("{}: 같은 이름의 파일이 이미 있습니다", j.dest))),
        _ => None,
    }
}

fn skip_existing(j: &Job, pr: &mut Progress<'_>) {
    pr.done += j.size;
    let _ = pr.ch.send(TransferEvent::Skipped { file: j.dest.clone(), reason: "이미 있음".into() });
}

/// Everything an upload needs to know besides the file itself.
struct Uploads<'a> {
    r: &'a Remote,
    server: &'a str,
    conns: &'a SftpConns,
    stop: &'a Stop<'a>,
    /// the folders of this transfer, by their path as the user sees it
    folders: HashMap<String, Arc<Folder>>,
    /// those among them that the user chose
    start: Vec<String>,
    shell: Shell<'a>,
    consent: &'a Consent,
}

/// Where an upload really goes.
struct Target {
    folder: Arc<Folder>,
    name: String,
    /// what is there now
    old: Option<FileAttributes>,
}

/// How a file gets its new content.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// there was none: the temporary file gets the name
    New,
    /// The temporary file takes its place in one step, with the same mode, owner and group: whoever reads the file gets
    /// the old or the new content, never a mixture.
    Swap,
    /// Written into the existing file, because a new one would lose its access control list. SFTP can neither show nor
    /// set such lists.
    Into,
}

/// Does a file have an access control list?
#[derive(Clone, Copy, PartialEq, Debug)]
enum Acl {
    No,
    Yes,
    Unknown,
}

/// Who can tell: `ls`, if the account may run commands. SFTP itself says nothing about it.
enum Shell<'a> {
    Ssh(&'a Arc<SftpConn>),
    #[cfg(test)]
    Says(Box<dyn Fn(&str) -> Acl + Send + Sync + 'a>),
}

impl Shell<'_> {
    /// `path` is only looked at. If somebody exchanges the file at that moment, the answer is about another file; who
    /// can do that can replace the file anyway.
    async fn acl(&self, path: &str) -> Acl {
        let c = match self {
            Shell::Ssh(c) => (*c).clone(),
            #[cfg(test)]
            Shell::Says(acl) => return acl(path),
        };
        let path = path.to_string();
        // in a task of its own: if the transfer is cancelled, the answer still has to be taken
        let line = tokio::spawn(async move { c.lister.lock().await.ask(&c.handle, &path, c.r.charset()).await }).await;
        line.ok().flatten().map_or(Acl::Unknown, |l| acl_in(&l))
    }
}

/// File systems on which `ls` shows every list there is. Others have lists that it does not know: NFSv4 and Windows
/// shares keep theirs on the other computer, and FUSE can be anything. A new kind that is missing here only costs a
/// question.
const PLAIN_LISTS: [&str; 24] = [
    "bcachefs", "btrfs", "ceph", "ecryptfs", "exfat", "ext2", "ext3", "ext4", "f2fs", "gfs2", "hfsplus", "jfs", "lustre", "msdos", "nfs", "nilfs2",
    "ocfs2", "overlay", "ramfs", "reiserfs", "tmpfs", "ubifs", "vfat", "xfs",
];

/// Reads a line such as "-rw-r-----+ ext4": the character behind the mode is a "+" if there is a list ("." is only an
/// SELinux label, "@" on macOS hides whether there is a list), then comes the file system. Servers whose `df` does not
/// tell it (BSD, macOS) have an `ls` that knows the lists of all their file systems.
fn acl_in(line: &str) -> Acl {
    let mode = line.as_bytes();
    if mode.len() < 11 || mode[0] != b'-' || !mode[1..10].iter().all(|c| b"rwxsStT-".contains(c)) {
        return Acl::Unknown;
    }
    let system = String::from_utf8_lossy(&mode[11..]).trim().to_string();
    match mode[10] {
        b' ' | b'.' if !system.is_empty() && !PLAIN_LISTS.contains(&&system[..]) => Acl::Unknown,
        b' ' | b'.' => Acl::No,
        b'+' => Acl::Yes,
        _ => Acl::Unknown,
    }
}

/// With an access control list, the group bits are not what the group may do but the most that anybody on the list may
/// do. A new file with the same bits but no list would give the group more than it had. Not if everybody has as much.
fn may_widen(mode: u32) -> bool {
    (mode & 0o070) >> 3 & !mode & 0o007 != 0
}

impl Uploads<'_> {
    /// A transfer works through one folder after the other: those it is done with are not kept open.
    fn forget_folders(&mut self, next: &Job) {
        let dir = parent(&next.dest);
        let holds = |p: &str| dir.strip_prefix(p.trim_end_matches('/')).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        let start = &self.start;
        self.folders.retain(|p, _| start.contains(p) || holds(p));
    }

    async fn job(&mut self, j: &Job, pr: &mut Progress<'_>) -> CmdResult<()> {
        let op = format!("{} {}", if j.is_dir { "폴더 만들기" } else { "업로드" }, j.dest);
        let folder = self.folders.get(parent(&j.dest)).cloned().ok_or_else(|| CmdError::new("NOT_FOUND", format!("{op}: 폴더가 없습니다")))?;
        let name = j.dest.rsplit('/').next().unwrap_or("").to_string();
        let at = folder.join(&name);
        // both at once: on a slow link every round trip counts when a folder has many small files
        let (stat, link) = self.stop.or(async { Ok(tokio::join!(self.r.stat(&at), self.r.lstat(&at))) }).await?;
        let there = match &stat {
            Ok(m) if m.file_type().is_dir() => Existing::Dir,
            Ok(_) => Existing::File,
            Err(_) => Existing::None,
        };
        if let Some(e) = conflict(j, &there) {
            return Err(e);
        }
        if j.is_dir {
            let f = self.stop.or(self.dir(&op, folder, name, link)).await?;
            self.stop.or(self.consent.folder(self.r, &f)).await?;
            self.folders.insert(j.dest.clone(), Arc::new(f));
            return Ok(());
        }
        if matches!(there, Existing::File) && !j.overwrite {
            skip_existing(j, pr);
            return Ok(());
        }
        let to = self.stop.or(real_dest(self.r, folder, name, stat.ok(), link)).await?;
        self.stop.or(self.consent.folder(self.r, &to.folder)).await?; // a link may have led somewhere else
        self.file(j, to, pr).await?;
        let _ = pr.ch.send(TransferEvent::FileDone { file: j.dest.clone() });
        Ok(())
    }

    /// Makes the folder `name` if there is none.
    async fn dir(&self, op: &str, folder: Arc<Folder>, name: String, link: Result<FileAttributes, SftpError>) -> CmdResult<Folder> {
        let (r, err) = (self.r, |e| map_err(op, e));
        let md = match link {
            Ok(md) if is_link(&md) => {
                let to = real_dest(r, folder, name, None, Ok(md)).await?;
                let Some(md) = to.old.filter(|md| md.file_type().is_dir()) else {
                    return Err(CmdError::new("NOT_FOUND", format!("{op}: 링크가 가리키는 폴더가 없습니다")));
                };
                return r.enter(&to.folder, &to.name, md).await.map_err(err);
            }
            Ok(md) => md,
            Err(_) => {
                let at = folder.join(&name);
                r.still_there(&folder).await.map_err(err)?;
                if let Err(e) = r.mkdir(&at).await {
                    // it is fine if the server only failed to tell that the folder exists
                    if !r.stat(&at).await.is_ok_and(|m| m.file_type().is_dir()) {
                        return Err(err(e));
                    }
                }
                match r.lstat(&at).await {
                    Ok(md) if is_link(&md) => return Err(err(crate::remote::changed(&folder.show(&name)))),
                    Ok(md) => md,
                    Err(SftpError::Status(_)) => r.stat(&at).await.map_err(err)?,
                    Err(e) => return Err(err(e)),
                }
            }
        };
        r.enter(&folder, &name, md).await.map_err(err)
    }

    /// Uploads to a temporary file next to the target. Only when everything is on the server the target gets it.
    async fn file(&self, j: &Job, to: Target, pr: &mut Progress<'_>) -> CmdResult<()> {
        let (r, stop, folder) = (self.r, self.stop, &to.folder);
        let (at, real) = (folder.join(&to.name), folder.show(&to.name));
        let op = if real == j.dest { format!("업로드 {real}") } else { format!("업로드 {} (실제 위치 {real})", j.dest) };
        let err = |e: SftpError| map_err(&op, e);
        let mut src = tokio::fs::File::open(&j.src).await.map_err(|e| map_err(&j.src, e))?;
        let tmp_name = new_part_name(&to.name, '/');
        let tmp = folder.join(&tmp_name);

        *pr.leftover = vec![Leftover { folder: folder.clone(), name: tmp_name.clone() }]; // deleted unless we get to the end
        let prepare = async {
            if let Some(old) = &to.old {
                if old.permissions.is_some_and(|p| !matches!(p & TYPE_BITS, 0 | 0o100000)) {
                    return Err(CmdError::new("EXISTS", format!("{op}: 일반 파일이 아니라서 덮어쓰지 않습니다")));
                }
                refuse_shared(r, folder, old, &op).await?;
            }
            r.still_there(folder).await.map_err(err)?;
            let Some(old) = &to.old else {
                return Ok((create_remote(r, &tmp, None).await.map_err(err)?, How::New, Acl::No));
            };
            // Can we write into the existing file? Only asked: it is closed again, because Linux does not start a
            // program while somebody has it open for writing.
            let (acl, into) = tokio::join!(self.shell.acl(&real), r.open(&at, OpenFlags::WRITE, None));
            let writable = match into {
                Ok(_) => true,
                Err(SftpError::Status(_)) => false,
                Err(e) => return Err(err(e)),
            };
            let mode = old.permissions.unwrap_or(0);
            // From the start nobody may open it who may not read the old one. Not simply private: some servers never
            // change a mode again.
            let first = if acl == Acl::No { safe_mode(mode, false) } else { 0o600 };
            let file = create_remote(r, &tmp, old.permissions.map(|_| first)).await.map_err(err)?;
            let acl = match acl {
                // A folder can have a list that every new file in it gets. The old file has none, so it stays.
                Acl::No => self.shell.acl(&folder.show(&tmp_name)).await,
                acl => acl,
            };
            let into = match acl {
                Acl::No => false,
                Acl::Yes => true,
                // Nobody can tell. If the server can copy by itself, or a lost list would widen the rights, there is
                // nothing to think about; otherwise it is twice the time against a list that may be there.
                Acl::Unknown => writable && r.copies || may_widen(mode) || self.consent.get("acl", &real).await? != "replace",
            };
            if !into {
                return Ok((create_replacement(r, &tmp, file, old, &op).await?, How::Swap, acl));
            }
            if !writable {
                return Err(CmdError::new(
                    "NOT_REPLACED",
                    format!("{op}: 서버가 이 파일에 쓰는 것을 허락하지 않습니다(쓰기 권한이 없거나 실행 중). 새 파일로 바꾸면 권한이 달라질 수 있어 덮어쓰지 않았습니다"),
                ));
            }
            keep_private(r, &file, &tmp, old, &op).await?;
            Ok((file, How::Into, acl))
        };
        let asked = Instant::now();
        let (file, how, acl) = stop.or(prepare).await?;
        stop.or(async { r.still_there(folder).await.map_err(err) }).await?; // nothing has been sent so far
        let again = how == How::Into && !r.copies;
        if again {
            pr.total += j.size; // the data goes over the network twice
        }
        let sent = stop
            .or(async {
                let n = send(&mut src, r, &file, j, &op, pr, Some(stop)).await?;
                Ok((n, file))
            })
            .await;
        let (size, file) = match sent {
            Ok(x) => x,
            Err(e) => {
                if again {
                    pr.total -= j.size;
                }
                return Err(e);
            }
        };
        stop.or(async { r.still_there(folder).await.map_err(err) }).await?;

        match how {
            How::New => {
                let step = async {
                    file.close().await.map_err(|e| write_err(&op, e))?;
                    let e = match r.rename(&tmp, &at).await {
                        Ok(()) => return Ok(()),
                        Err(e @ SftpError::Status(_)) => e,
                        Err(e) => return Err(err(e)), // no answer: it may have worked
                    };
                    match r.lstat(&at).await {
                        Ok(_) => return Err(CmdError::new("EXISTS", format!("{op}: 올리는 사이에 같은 이름이 생겼습니다"))),
                        Err(SftpError::Status(_)) => {}
                        Err(e) => return Err(err(e)),
                    }
                    // some file systems cannot do it the careful way
                    match r.replace(&tmp, &at).await {
                        Ok(true) => Ok(()),
                        _ => Err(err(e)),
                    }
                };
                stop.or(step).await?;
            }
            How::Swap => {
                // a long upload leaves time to give the file a list
                if asked.elapsed() > Duration::from_secs(1) && stop.or(async { Ok(self.shell.acl(&real).await) }).await? == Acl::Yes {
                    return Err(changed_meanwhile(&op));
                }
                self.swap(&to, &tmp_name, file, acl, &op, pr).await?;
            }
            How::Into => {
                self.write_into(j, &to, &tmp_name, file, &mut src, size, &op, pr).await?;
                if again {
                    // what counts at the end is the size of the file
                    pr.total -= j.size;
                    pr.done = pr.done.saturating_sub(size);
                }
            }
        }
        pr.leftover.clear();
        pr.tick(&j.dest, size, j.size, true);
        Ok(())
    }

    /// Puts the temporary file `f` in the place of the old one, whose mode it got before the data. If somebody changed
    /// the mode or the owner since then, or gave the file an access control list, that counts.
    ///
    /// The old file is never deleted while the new one is not in its place. An answer that does not come says nothing
    /// about whether the server did it: then nothing is deleted at all, and the message says where everything is.
    async fn swap(&self, to: &Target, tmp_name: &str, f: OpenFile, acl: Acl, op: &str, pr: &mut Progress<'_>) -> CmdResult<()> {
        let (r, stop, folder) = (self.r, self.stop, &to.folder);
        let err = |e: SftpError| map_err(op, e);
        let name = |name: &str| Leftover { folder: folder.clone(), name: name.to_string() };
        let (at, tmp) = (folder.join(&to.name), folder.join(tmp_name));
        // Same mode for the new file as for `now`. Bits are taken away first: never more than either of the two allows.
        let follow = async |now: &FileAttributes| -> Result<(), SftpError> {
            let Some(mode) = now.permissions else { return Ok(()) };
            let mine = f.stat().await?;
            f.set(only_mode(mine.permissions.unwrap_or(0) & mode & 0o777)).await?;
            take_owner(&f, now, &mine).await;
            f.set(only_mode(safe_mode(mode, f.stat().await?.gid == now.gid))).await
        };
        let ask = async |path: &str| match r.lstat(path).await {
            Err(SftpError::Status(_)) => r.stat(path).await,
            // may be a link without saying so, and its mode says nothing
            Ok(md) if md.permissions.is_some_and(|p| p & TYPE_BITS == 0) => r.stat(path).await,
            md => md,
        };
        // A second name for the old file, for the question after it lost the first one: has it got a list by now?
        let second = new_part_name(&to.name, '/');
        if acl == Acl::No {
            pr.leftover.push(name(&second));
        }
        let look = async {
            let link = async { if acl == Acl::No { r.link(&at, &folder.join(&second)).await } else { Ok(false) } };
            // the old file stays open, so that it can still be asked when its name is gone
            let (linked, now, old) = tokio::join!(link, ask(&at), r.open(&at, OpenFlags::READ, None));
            if let (Ok(now), Some(before)) = (&now, &to.old) {
                if now.permissions.is_some_and(|p| p & TYPE_BITS != 0 && p & TYPE_BITS != 0o100000) {
                    return Err(err(crate::remote::changed(&folder.show(&to.name))));
                }
                if rights(now) != rights(before) {
                    follow(now).await.map_err(|_| changed_meanwhile(op))?;
                }
            }
            Ok((linked.map_err(err)?, now.ok(), old.ok()))
        };
        let (linked, now, old) = stop.or(look).await?;
        if stop.requested() {
            return Err(cancelled());
        }

        // From here on it cannot be cancelled: every step needs to know how the one before ended.
        self.conns.finishing.fetch_add(1, Ordering::SeqCst);
        let _finishing = Finishing(&self.conns.finishing);
        let done = match r.replace(&tmp, &at).await {
            Err(SftpError::Status(_)) => false,
            // No answer: it may have been done or not. Either way the old or the new file is there under its name, and
            // the names that are deleted now are only second ones.
            done => done.map_err(err)?,
        };
        if done {
            pr.leftover.retain(|l| l.name != tmp_name);
            // The mode or the list may have come after we asked and before the new file was there. The old file knows.
            let last = async { if let Some(old) = &old { old.stat().await.ok() } else { None } };
            let list = async { if linked { self.shell.acl(&folder.show(&second)).await } else { Acl::No } };
            let (last, list) = tokio::join!(last, list);
            if list != Acl::No {
                let Err(e) = r.replace(&folder.join(&second), &at).await else {
                    pr.leftover.clear();
                    return Err(changed_meanwhile(op));
                };
                pr.leftover.clear(); // this may be the only place where the list still is
                return Err(CmdError::new(
                    "MODE_NOT_KEPT",
                    format!("{op}: 올렸지만, 마지막 순간에 바뀐 권한(접근 제어 목록)을 옮기지 못했습니다. 파일의 권한을 확인하세요. 옛 파일은 서버의 {}에 있습니다 ({e})", folder.show(&second)),
                ));
            }
            if let Some((now, last)) = now.zip(last) {
                if rights(&last) != rights(&now) {
                    follow(&last).await.map_err(|e| {
                        CmdError::new("MODE_NOT_KEPT", format!("{op}: 올렸지만, 마지막 순간에 바뀐 권한을 옮기지 못했습니다. 파일의 권한을 확인하세요 ({e})"))
                    })?;
                }
            }
            let gone = async { if linked { self.tidy(name(&second), pr).await } };
            let (closed, _) = tokio::join!(f.close(), gone);
            return closed.map_err(|e| write_err(op, e));
        }

        // Server without posix-rename: the old file makes room under another name, and is deleted last.
        drop(old);
        f.close().await.map_err(|e| write_err(op, e))?;
        if linked && matches!(r.remove_file(&folder.join(&second)).await, Err(e) if !matches!(e, SftpError::Status(_))) {
            return Err(err(SftpError::Timeout));
        }
        r.stat(&tmp).await.map_err(|e| map_err(&format!("임시 파일 {tmp_name}"), e))?;
        let aside_name = new_part_name(&to.name, '/');
        let aside = folder.join(&aside_name);
        let unclear = |e: SftpError| {
            let (real, old, new) = (folder.show(&to.name), folder.show(&aside_name), folder.show(tmp_name));
            CmdError::new("HALF_WRITTEN", format!("{op}: 바꾸는 중에 멈췄습니다. 아무것도 지우지 않았습니다. {real}이(가) 없으면 옛 파일은 서버의 {old}에, 새 내용은 {new}에 있습니다 ({e})"))
        };
        match r.rename(&at, &aside).await {
            Ok(()) => {}
            Err(e @ SftpError::Status(_)) => return Err(err(e)), // refused: the old file is where it was
            Err(e) => {
                pr.leftover.clear();
                return Err(unclear(e));
            }
        }
        pr.leftover.clear(); // the only copy of the new content, until it has its name
        if let Err(e) = r.rename(&tmp, &at).await {
            if matches!(e, SftpError::Status(_)) && r.rename(&aside, &at).await.is_ok() {
                pr.leftover.push(name(tmp_name));
                return Err(err(e));
            }
            return Err(unclear(e));
        }
        let list = async { if acl == Acl::No { self.shell.acl(&folder.show(&aside_name)).await } else { Acl::No } };
        let (last, list) = tokio::join!(ask(&aside), list);
        let moved = now.zip(last.ok()).is_some_and(|(now, last)| rights(&last) != rights(&now));
        if moved || list != Acl::No {
            // the same way back
            let back = async {
                r.rename(&at, &tmp).await?;
                r.rename(&aside, &at).await
            };
            back.await.map_err(unclear)?;
            pr.leftover.push(name(tmp_name));
            return Err(changed_meanwhile(op));
        }
        self.tidy(name(&aside_name), pr).await;
        Ok(())
    }

    /// Deletes a file that is no longer needed. The upload is done: if this fails, the user has to know, but no more.
    async fn tidy(&self, file: Leftover, pr: &Progress<'_>) {
        if let Err(e) = file.remove(self.r).await {
            let text = format!("임시 파일을 지우지 못했습니다. 직접 지우세요 ({e})");
            let _ = pr.ch.send(TransferEvent::Note { file: file.folder.show(&file.name), text });
        }
    }

    /// Writes the new content into the existing file. It stays the same file, so its access control list, owner and mode
    /// stay too. The complete temporary file is on the server already, in case this is interrupted.
    #[allow(clippy::too_many_arguments)]
    async fn write_into(
        &self,
        j: &Job,
        to: &Target,
        tmp_name: &str,
        tmp: OpenFile,
        src: &mut tokio::fs::File,
        size: u64,
        op: &str,
        pr: &mut Progress<'_>,
    ) -> CmdResult<()> {
        let (r, folder) = (self.r, &to.folder);
        let (at, real) = (folder.join(&to.name), folder.show(&to.name));
        let err = |e: SftpError| map_err(op, e);
        // two uploads of the same file from two tabs must not end up mixed
        let key = format!("{}{real}", self.server);
        let lock = self.conns.writing.lock().entry(key).or_default().clone();
        let _one = self.stop.or(async { Ok(lock.lock().await) }).await?;

        let old = to.old.clone().unwrap_or_default();
        let exact = folder.exposes(&old, r.whoami(folder.at()).await);
        let open = async |flags| if exact { r.open_exactly(&at, &real, flags).await } else { r.open(&at, flags, None).await };
        let ready = async {
            let file = open(OpenFlags::WRITE).await.map_err(err)?;
            let now = same_file(r, &file, &at, &real).await.map_err(err)?;
            let grows = size.saturating_sub(now.size.unwrap_or(0));
            if r.free_space(folder.at()).await.is_some_and(|free| free < grows) {
                return Err(CmdError::new("WRITE_FAILED", format!("{op}: 서버의 디스크 공간이 모자랍니다")));
            }
            Ok((file, now))
        };
        let (mut file, now) = self.stop.or(ready).await?;
        if self.stop.requested() {
            return Err(cancelled());
        }

        // From here on it cannot be cancelled: the old content is going. The temporary file is kept if anything fails.
        self.conns.finishing.fetch_add(1, Ordering::SeqCst);
        let _finishing = Finishing(&self.conns.finishing);
        pr.leftover.clear();
        let write = async {
            if now.size.is_none_or(|s| s > size) {
                match file.set(FileAttributes { size: Some(size), ..FileAttributes::empty() }).await {
                    Ok(()) => {}
                    Err(SftpError::Status(_)) => file = open(OpenFlags::WRITE | OpenFlags::TRUNCATE).await?, // no SETSTAT here
                    Err(e) => return Err(e),
                }
            }
            if r.copies {
                const PART: u64 = 64 * 1024 * 1024; // so that every answer comes soon
                for offset in (0..size).step_by(PART as usize) {
                    r.copy(&tmp, &file, offset, PART.min(size - offset)).await?;
                }
                r.writer(&file).finish().await?;
            } else {
                src.rewind().await?;
                let mut src = (&mut *src).take(size); // a log file may have grown in the meantime
                send(&mut src, r, &file, j, op, pr, None).await.map_err(|e| SftpError::IO(e.message))?;
            }
            match file.stat().await {
                Ok(md) if md.size.is_some_and(|s| s != size) => return Err(SftpError::IO("크기가 다릅니다".into())),
                Ok(_) | Err(SftpError::Status(_)) => {}
                Err(e) => return Err(e),
            }
            // If somebody put another file in its place meanwhile (`sed -i`), all this went into the one that is gone.
            same_file(r, &file, &at, &real).await?;
            file.close().await
        };
        if let Err(e) = write.await {
            let kept = folder.show(tmp_name);
            return Err(CmdError::new("HALF_WRITTEN", format!("{op}: 덮어쓰는 중에 멈췄습니다. 파일이 온전하지 않을 수 있습니다. 새 내용은 서버의 {kept}에 모두 있습니다 ({e})")));
        }
        drop(tmp);
        self.tidy(Leftover { folder: folder.clone(), name: tmp_name.to_string() }, pr).await;
        Ok(())
    }
}

struct Finishing<'a>(&'a AtomicUsize);
impl Drop for Finishing<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Sends the local file. Returns how much that was.
async fn send(src: &mut (impl AsyncRead + Unpin), r: &Remote, to: &OpenFile, j: &Job, op: &str, pr: &mut Progress<'_>, stop: Option<&Stop<'_>>) -> CmdResult<u64> {
    let mut out = r.writer(to);
    let mut buf = vec![0u8; CHUNK];
    let mut sent = 0u64;
    loop {
        if stop.is_some_and(|s| s.requested()) {
            return Err(cancelled());
        }
        let n = src.read(&mut buf).await.map_err(|e| map_err(&j.src, e))?;
        if n == 0 {
            break;
        }
        out.write(&buf[..n]).await.map_err(|e| write_err(op, e))?;
        sent += n as u64;
        pr.done += n as u64;
        pr.tick(&j.dest, sent, j.size, false);
    }
    out.finish().await.map_err(|e| write_err(op, e))?;
    Ok(sent)
}

/// Checks that the open file is the one that is at this path right now. Tried again a few times, because a log file may
/// grow between the two questions.
async fn same_file(r: &Remote, file: &OpenFile, at: &str, real: &str) -> Result<FileAttributes, SftpError> {
    let known = |md: &FileAttributes| (md.uid, md.gid, md.permissions, md.size, md.mtime);
    for _ in 0..5 {
        let (open, path) = tokio::join!(file.stat(), r.lstat(at));
        let path = match path {
            Ok(md) if md.permissions.is_some_and(|p| p & TYPE_BITS == 0) => r.stat(at).await, // may be a link without saying so
            path => path,
        };
        match (open, path) {
            (Ok(a), Ok(b)) if known(&a) == known(&b) => return Ok(a),
            (Ok(_), Ok(_)) => {}
            (Err(SftpError::Status(_)), other) | (other, Err(SftpError::Status(_))) => return other.or_else(|e| match e {
                SftpError::Status(_) => Ok(FileAttributes::empty()), // the server tells nothing at all
                e => Err(e),
            }),
            (Err(e), _) | (_, Err(e)) => return Err(e),
        }
    }
    Err(crate::remote::changed(real))
}

/// In a folder like /tmp anybody can put a file and wait for somebody to write a secret into it. The kernel refuses
/// that to `cp` and shells as well (`fs.protected_regular`).
async fn refuse_shared(r: &Remote, folder: &Folder, old: &FileAttributes, op: &str) -> CmdResult<()> {
    let mode = folder.attrs.permissions.unwrap_or(0);
    let (Some(owner), Some(of_folder)) = (old.uid, folder.attrs.uid) else { return Ok(()) };
    if mode & 0o1000 == 0 || mode & 0o022 == 0 || owner == of_folder || r.whoami(folder.at()).await == Some(owner) {
        return Ok(());
    }
    Err(CmdError::new("NOT_OURS", format!("{op}: 여러 사람이 쓰는 폴더에 있는 다른 사용자의 파일이라 덮어쓰지 않습니다. 지우고 다시 올리세요")))
}

fn changed_meanwhile(op: &str) -> CmdError {
    CmdError::new("CHANGED", format!("{op}: 올리는 사이에 이 파일의 권한이나 소유자가 바뀌어 덮어쓰지 않았습니다. 다시 시도하세요"))
}

/// Tries to give `f` the owner and group of `old`. Only root may give files away, but a member may pass a file to the
/// group. Returns whether anything may have changed.
async fn take_owner(f: &OpenFile, old: &FileAttributes, now: &FileAttributes) -> bool {
    let (Some(uid), Some(gid), Some(me)) = (old.uid, old.gid, now.uid) else { return false };
    let own = |uid| FileAttributes { uid: Some(uid), gid: Some(gid), ..FileAttributes::empty() };
    (now.uid, now.gid) != (old.uid, old.gid) && (f.set(own(uid)).await.is_ok() || f.set(own(me)).await.is_ok())
}

/// Who may do what with a file, as far as SFTP tells.
fn rights(md: &FileAttributes) -> (Option<u32>, Option<u32>, Option<u32>) {
    (md.uid, md.gid, md.permissions.map(|p| p & 0o7777))
}

async fn download_job(r: &Remote, j: &Job, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let there = match Path::new(&j.dest) {
        p if p.is_dir() => Existing::Dir,
        p if p.exists() => Existing::File,
        _ => Existing::None,
    };
    if let Some(e) = conflict(j, &there) {
        return Err(e);
    }
    if j.is_dir {
        return std::fs::create_dir_all(&j.dest).map_err(|e| map_err(&format!("폴더 만들기 {}", j.dest), e));
    }
    if matches!(there, Existing::File) && !j.overwrite {
        skip_existing(j, pr);
        return Ok(());
    }
    download_file(r, j, stop, pr).await?;
    let _ = pr.ch.send(TransferEvent::FileDone { file: j.dest.clone() });
    Ok(())
}

/// Links are only followed if root or the user made them. Otherwise anybody who can write to a folder could choose
/// where an upload by somebody else (perhaps root) ends up. The kernel has the same rule for shared folders.
async fn trust_link(r: &Remote, link: &FileAttributes, folder: &Folder, name: &str) -> CmdResult<()> {
    if let Some(owner) = link.uid {
        if owner == 0 || r.whoami(folder.at()).await == Some(owner) {
            return Ok(());
        }
    }
    Err(CmdError::new("UNSAFE_LINK", format!("{}: {NOT_OUR_LINK}", folder.show(name))))
}

/// The file or folder that an upload to `name` really means, and what it is now. `stat` and `link` are the server's
/// answers to STAT and LSTAT.
async fn real_dest(
    r: &Remote,
    mut folder: Arc<Folder>,
    mut name: String,
    mut stat: Option<FileAttributes>,
    mut link: Result<FileAttributes, SftpError>,
) -> CmdResult<Target> {
    for _ in 0..40 {
        let op = format!("업로드 {}", folder.show(&name));
        let old = match link {
            Ok(md) if is_link(&md) => {
                trust_link(r, &md, &folder, &name).await?;
                let to = r.read_link(&folder.join(&name)).await.map_err(|e| map_err(&op, e))?;
                let to = if to.starts_with('/') { to } else { rjoin(&folder.path, &to) };
                let to = to.trim_end_matches('/');
                let last = to.rsplit('/').next().unwrap_or("");
                // "..", "." and "/" name a folder without saying where it is
                let to = if matches!(last, "" | "." | "..") { r.walk_own(to).await.map_err(|e| map_err(&op, e))?.path } else { to.to_string() };
                let last = to.rsplit('/').next().unwrap_or("").to_string();
                folder = Arc::new(r.folder_through_link(parent(&to)).await.map_err(|e| map_err(&op, e))?);
                name = if last.is_empty() { ".".into() } else { last };
                stat = None; // was about the first path; the link may lead somewhere else by now
                link = r.lstat(&folder.join(&name)).await;
                continue;
            }
            // without a file type it may be a link: STAT knows the mode of what is behind it
            Ok(md) if md.permissions.is_some_and(|p| p & TYPE_BITS == 0) => stat.or(Some(md)),
            Ok(md) => Some(md),
            // nothing there, or a server that does not know LSTAT: then STAT is all we have
            Err(SftpError::Status(_)) => stat,
            Err(e) => return Err(map_err(&op, e)),
        };
        return Ok(Target { folder, name, old });
    }
    Err(CmdError::new("SFTP_ERROR", format!("{}: 심볼릭 링크가 너무 많이 이어집니다", folder.show(&name))))
}

fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => ".",
    }
}

fn only_mode(mode: u32) -> FileAttributes {
    FileAttributes { permissions: Some(mode), ..FileAttributes::empty() }
}

/// Creates the temporary file. It must not exist yet: an existing file or link of that name is never written to.
async fn create_remote(r: &Remote, path: &str, mode: Option<u32>) -> Result<OpenFile, SftpError> {
    let read = if r.copies { OpenFlags::READ } else { OpenFlags::empty() }; // for the server's own copy
    r.open(path, OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE | read, mode).await
}

/// Empty if the server does not tell.
async fn fstat(r: &Remote, f: &OpenFile, path: &str) -> Result<FileAttributes, SftpError> {
    let told = |r: Result<FileAttributes, SftpError>| match r {
        Err(SftpError::Status(_)) => Ok(None),
        r => r.map(Some),
    };
    if let Some(md) = told(f.stat().await)? {
        return Ok(md);
    }
    Ok(told(r.lstat(path).await)?.unwrap_or_default())
}

fn not_kept(op: &str, mode: u32) -> CmdError {
    CmdError::new("MODE_NOT_KEPT", format!("{op}: 서버가 원래 권한({mode:o})을 유지해 주지 않아 덮어쓰지 않았습니다"))
}

/// The temporary file holds the new content for a while: nobody may read it who cannot read the old one.
async fn keep_private(r: &Remote, f: &OpenFile, path: &str, old: &FileAttributes, op: &str) -> CmdResult<()> {
    let Some(mode) = old.permissions.map(|m| m & 0o777) else { return Ok(()) }; // the server does not tell modes
    let open_to_others = async || Ok::<_, SftpError>(fstat(r, f, path).await?.permissions.unwrap_or(0o777) & 0o077 & !mode != 0);
    let err = |e| map_err(op, e);
    if !open_to_others().await.map_err(err)? {
        return Ok(());
    }
    match f.set(only_mode(0o600)).await {
        Err(e @ (SftpError::Timeout | SftpError::UnexpectedBehavior(_) | SftpError::IO(_))) => return Err(err(e)),
        _ if open_to_others().await.map_err(err)? => Err(not_kept(op, mode)),
        _ => Ok(()),
    }
}

/// Prepares `f`, the new empty file at `path`, to take the place of `old`: the same mode, and the same owner and group
/// as far as the server lets us. Settled before any data, and through the open handle: by name, somebody else who can
/// write to the folder could swap the file for a link and have the mode of another file changed.
async fn create_replacement(r: &Remote, path: &str, f: OpenFile, old: &FileAttributes, op: &str) -> CmdResult<OpenFile> {
    let err = |e: SftpError| map_err(op, e);
    let Some(old_mode) = old.permissions else { return Ok(f) }; // the server does not tell modes
    let mut now = fstat(r, &f, path).await.map_err(err)?;
    if take_owner(&f, old, &now).await {
        now = fstat(r, &f, path).await.map_err(err)?;
    }
    let mode = safe_mode(old_mode, now.gid == old.gid);
    match f.set(only_mode(mode)).await {
        Ok(()) => return Ok(f),
        Err(SftpError::Status(_)) if now.permissions.unwrap_or(0o600) & 0o777 == mode => return Ok(f),
        Err(SftpError::Status(_)) => {}
        Err(e) => return Err(err(e)),
    }
    // this server does not change modes: ask for the right one when creating the file
    let f = if r.remove_file(path).await.is_ok() {
        drop(f);
        create_remote(r, path, Some(mode)).await.map_err(err)?
    } else {
        f
    };
    let got = fstat(r, &f, path).await.map_err(err)?.permissions.unwrap_or(0o777); // unknown: expect the worst
    if got & 0o077 & !mode != 0 {
        return Err(not_kept(op, mode));
    }
    Ok(f)
}

/// The mode of `old` for its replacement. Set-uid and set-gid are dropped, as after any write. If the group could not be
/// kept, the new group must not get what the old one was allowed.
fn safe_mode(old: u32, same_group: bool) -> u32 {
    let mode = old & 0o777;
    if same_group {
        mode
    } else {
        mode & (!0o070 | (mode & 0o007) << 3)
    }
}

#[cfg(test)]
pub async fn create_through(state: &AppState, sftp_id: &str, path: &str) -> CmdResult<()> {
    let c = state.sftp.get(sftp_id)?;
    let made = create_remote(&c.r, path, None).await;
    made.map(|_| ()).map_err(|e| map_err("만들기", e))
}

/// The mark that browsers leave on downloads ("Mark of the Web"): Windows warns before it runs such a file, and Office
/// opens it protected. Where it came from is not written down: everybody who gets the file could read the address of
/// the server.
#[cfg(windows)]
fn mark_as_foreign(path: &str) -> std::io::Result<()> {
    std::fs::write(format!("{path}:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\n")
}
#[cfg(not(windows))]
fn mark_as_foreign(_: &str) -> std::io::Result<()> {
    Ok(())
}

async fn download_file(r: &Remote, j: &Job, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let op = format!("다운로드 {}", j.src);
    let src = stop.or(async { r.open(&j.src, OpenFlags::READ, None).await.map_err(|e| map_err(&op, e)) }).await?;
    let mut src = r.reader(src);
    let sep = std::path::MAIN_SEPARATOR;
    let tmp = new_part_name(&j.dest, sep);
    let mut dst = tokio::fs::File::create_new(&tmp).await.map_err(|e| map_err(&j.dest, e))?;
    // before there is anything in it: no program finds the file without the mark
    if mark_as_foreign(&tmp).is_err() && !std::mem::replace(&mut pr.unmarked, true) {
        let text = "이 드라이브(FAT, exFAT 등)에는 인터넷에서 받은 파일이라는 표시를 남길 수 없습니다. Windows가 경고하지 않으니 실행 파일은 출처를 확인하고 여세요";
        let _ = pr.ch.send(TransferEvent::Note { file: j.dest.clone(), text: text.into() });
    }
    let mut fb = 0u64;
    let mut res: CmdResult<()> = stop
        .or(async {
            loop {
                if stop.requested() {
                    return Err(cancelled());
                }
                let Some(data) = src.next().await.map_err(|e| map_err(&op, e))? else { break };
                dst.write_all(&data).await.map_err(|e| write_err(&j.dest, e))?;
                fb += data.len() as u64;
                pr.done += data.len() as u64;
                pr.tick(&j.dest, fb, j.size, false);
            }
            dst.flush().await.map_err(|e| write_err(&j.dest, e))?;
            Ok(())
        })
        .await;
    drop(dst);
    drop(src); // closes the remote handle without waiting for the reply
    // a long download leaves time for another program to save a file under this name, and nobody was asked about that one
    if res.is_ok() && !j.overwrite && Path::new(&j.dest).symlink_metadata().is_ok() {
        res = Err(CmdError::new("EXISTS", format!("{op}: 내려받는 사이에 같은 이름이 생겼습니다")));
    }
    if res.is_ok() {
        // replaces an existing file in one step: if it fails, the old file is still there
        res = tokio::fs::rename(&tmp, &j.dest).await.map_err(|e| map_err(&format!("저장 {}", j.dest), e));
    }
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    pr.tick(&j.dest, fb, j.size, true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mode_of_a_replaced_file() {
        assert_eq!(safe_mode(0o100640, true), 0o640);
        assert_eq!(safe_mode(0o104755, true), 0o755, "set-uid must not move to a new file");
        assert_eq!(safe_mode(0o100660, false), 0o600, "another group must not get what the old one had");
        assert_eq!(safe_mode(0o100754, false), 0o744);
        assert_eq!(safe_mode(0o100644, false), 0o644);
    }
    #[test]
    fn a_full_disk_ends_the_transfer() {
        assert!(is_final(&write_err("a", std::io::Error::from(std::io::ErrorKind::StorageFull))));
        assert!(!is_final(&map_err("a", "Permission denied"))); // one unreadable file does not
    }
    #[test]
    fn temporary_names_are_unique_and_short_enough() {
        let (a, b) = (new_part_name("/home/u/a.iso", '/'), new_part_name("/home/u/a.iso", '/'));
        assert_ne!(a, b);
        assert!(a.starts_with("/home/u/.a.iso.") && a.ends_with(".tacpart"), "{a}");
        let long = new_part_name(&format!("/d/{}", "가".repeat(85)), '/');
        assert!(long.len() - "/d/".len() <= 255, "{long}");
    }
    #[test]
    fn names() {
        assert!(safe_local_name("..").is_err());
        assert!(safe_local_name("a/b").is_err());
        assert!(safe_local_name("a\\b").is_err());
        assert_eq!(safe_local_name("CON").unwrap(), "_CON");
        assert_eq!(safe_local_name("nul.txt").unwrap(), "_nul.txt");
        assert_eq!(safe_local_name("a:b?.txt").unwrap(), "a_b_.txt");
        assert_eq!(safe_local_name("trail.").unwrap(), "trail_");
        assert_eq!(safe_local_name("한글 파일.txt").unwrap(), "한글 파일.txt");
        assert_eq!(safe_local_name("invoice\u{202e}fdp.exe").unwrap(), "invoice_fdp.exe");
        assert_eq!(safe_local_name("a\nb\u{7f}\u{9b}c\u{2066}").unwrap(), "a_b__c_");
        assert_eq!(part_name("/home/u/a.iso", '/'), "/home/u/.a.iso.tacpart");
        assert_eq!(perm_string(0o755, true, false), "drwxr-xr-x");
    }
}

/// Uploads against an in-memory SFTP server with the habits of servers other than OpenSSH. It has no SETSTAT: changing
/// mode or owner by name is a mistake (somebody could swap the file), and the tests notice.
#[cfg(test)]
mod other_servers {
    use super::*;
    use crate::charset::Charset;
    use futures_util::future::join_all;
    use russh_sftp::extensions::{HardlinkExtension, PosixRenameExtension};
    use russh_sftp::protocol::{Attrs, Data, File, Handle, Name, Packet, SftpHandle, SftpString, Status, StatusCode, Version};
    use tokio::io::DuplexStream;

    #[derive(Clone, Copy, Default)]
    struct Habits {
        /// how it writes file names
        charset: Charset,
        /// how a missing file is reported (default: "no such file")
        missing: Option<StatusCode>,
        no_lstat: bool,
        no_type_bits: bool,
        no_modes: bool,
        no_uids: bool,
        no_fstat: bool,
        refuses_setstat: bool,
        refuses_remove: bool,
        /// new files always get this mode
        fixed_mode: Option<u32>,
        /// somebody deletes the temporary file at the end
        loses_part: bool,
        /// the target of a link disappears as soon as the link was read
        target_vanishes: bool,
        /// existing files cannot be opened for writing, like a program that is running
        busy: bool,
        /// somebody makes a private file of the target while the upload runs
        chmods_target: bool,
        /// the answer to "does the file have an access control list?" (default: what is true)
        acl: Option<Acl>,
        /// knows posix-rename
        posix: bool,
        /// can give a file a second name
        links: bool,
        /// somebody gives the target an access control list just before it is replaced
        lists_target: bool,
        /// the same with a private mode
        chmods_last: bool,
        /// this many times it refuses to give a file the name of the target
        refuses_name: usize,
        /// the target cannot get another name
        refuses_move: bool,
        /// what goes wrong on the way
        line: Line,
        /// what the user answers to every question ("": cancels)
        answer: &'static str,
    }

    /// The nth message to or from the server is held up for longer than TAC waits for an answer, or it is the last one
    /// before the connection is gone.
    #[derive(Clone, Copy, Default, Debug)]
    struct Line {
        to_server: Option<usize>,
        to_client: Option<usize>,
        cut: bool,
    }

    async fn carry(mut from: impl AsyncRead + Unpin, mut to: impl tokio::io::AsyncWrite + Unpin, nth: Option<usize>, cut: bool) {
        for i in 0.. {
            let Ok(len) = from.read_u32().await else { return };
            let mut p = vec![0; len as usize];
            if from.read_exact(&mut p).await.is_err() {
                return;
            }
            if nth == Some(i) {
                if cut {
                    return std::future::pending().await;
                }
                tokio::time::sleep(Duration::from_millis(1500)).await;
            }
            if to.write_u32(len).await.is_err() || to.write_all(&p).await.is_err() {
                return;
            }
        }
    }

    fn line(l: Line) -> (DuplexStream, DuplexStream) {
        let ((here, a), (b, there)) = (tokio::io::duplex(1 << 20), tokio::io::duplex(1 << 20));
        let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
        tokio::spawn(carry(ar, bw, l.to_server, l.cut));
        tokio::spawn(carry(br, aw, l.to_client, l.cut));
        (here, there)
    }

    const FILE: u32 = 0o100000;
    const DIR: u32 = 0o040000;
    const LINK: u32 = 0o120000;
    /// who is logged in
    const ME: u32 = 1000;
    const OTHER: u32 = 2000;

    #[derive(Clone, Debug, PartialEq)]
    struct Node {
        mode: u32,
        uid: u32,
        gid: u32,
        /// content, or where a link leads
        data: Vec<u8>,
        /// has an access control list
        acl: bool,
    }
    fn node(mode: u32, uid: u32, data: &str) -> Node {
        Node { mode, uid, gid: uid, data: data.into(), acl: false }
    }

    type Files = Arc<PMutex<HashMap<String, Node>>>;

    struct Server {
        files: Files,
        h: Habits,
        /// the second name of the target (copies here: the server keeps them the same)
        second: Option<String>,
    }

    impl Server {
        /// The server keeps its names in its own character set; the tests look at them as text.
        fn path(&self, p: SftpString) -> String {
            let text = self.h.charset.text(&p);
            assert_eq!(self.h.charset.name(&text).as_deref(), Some(&p[..]), "not in this server's character set: {p:?}");
            text
        }
        fn missing(&self) -> StatusCode {
            self.h.missing.unwrap_or(StatusCode::NoSuchFile)
        }
        fn attrs(&self, id: u32, path: &str, follow: bool) -> Result<Attrs, StatusCode> {
            let files = self.files.lock();
            let mut n = files.get(path).ok_or(self.missing())?;
            while follow && n.mode & TYPE_BITS == LINK {
                n = files.get(std::str::from_utf8(&n.data).unwrap()).ok_or(self.missing())?;
            }
            let mut attrs = FileAttributes::empty();
            attrs.size = Some(n.data.len() as u64);
            if !self.h.no_modes {
                attrs.permissions = Some(if self.h.no_type_bits { n.mode & 0o7777 } else { n.mode });
            }
            if !self.h.no_uids {
                (attrs.uid, attrs.gid) = (Some(n.uid), Some(n.gid));
            }
            Ok(Attrs { id, attrs })
        }
        /// `from` gets the name `to`. What others do at the last moment happens now.
        fn give_name(&mut self, id: u32, from: &str, to: &str, replace: bool) -> Result<Status, StatusCode> {
            let mut files = self.files.lock();
            if from == "/f" || to == "/f" {
                let (lists, chmods) = (std::mem::take(&mut self.h.lists_target), std::mem::take(&mut self.h.chmods_last));
                for name in ["/f"].into_iter().chain(self.second.as_deref()) {
                    if let Some(n) = files.get_mut(name) {
                        n.acl |= lists;
                        if chmods {
                            n.mode = FILE | 0o600;
                        }
                    }
                }
            }
            if from == "/f" && self.h.refuses_move {
                return Err(StatusCode::PermissionDenied);
            }
            if to == "/f" && self.h.refuses_name > 0 {
                self.h.refuses_name -= 1;
                return Err(StatusCode::PermissionDenied);
            }
            if !replace && files.contains_key(to) {
                return Err(StatusCode::Failure);
            }
            let f = files.remove(from).ok_or(StatusCode::NoSuchFile)?;
            files.insert(to.to_string(), f);
            ok(id)
        }
    }

    fn ok(id: u32) -> Result<Status, StatusCode> {
        Ok(Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() })
    }
    fn name(h: &SftpHandle) -> String {
        String::from_utf8(h.as_ref().to_vec()).unwrap()
    }

    impl russh_sftp::server::Handler for Server {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
            let mut v = Version::new();
            for (known, name) in [(self.h.posix, "posix-rename@openssh.com"), (self.h.links, "hardlink@openssh.com")] {
                if known {
                    v.extensions.insert(name.into(), "1".into());
                }
            }
            Ok(v)
        }
        async fn extended(&mut self, id: u32, request: String, data: Vec<u8>) -> Result<Packet, StatusCode> {
            let mut data = data.into();
            match &request[..] {
                "posix-rename@openssh.com" => {
                    let p: PosixRenameExtension = russh_sftp::de::from_bytes(&mut data).unwrap();
                    self.give_name(id, &self.path(p.oldpath), &self.path(p.newpath), true).map(Packet::Status)
                }
                "hardlink@openssh.com" => {
                    let l: HardlinkExtension = russh_sftp::de::from_bytes(&mut data).unwrap();
                    let (old, new) = (self.path(l.oldpath), self.path(l.newpath));
                    let mut files = self.files.lock();
                    let n = files.get(&old).cloned().ok_or(StatusCode::NoSuchFile)?;
                    files.insert(new.clone(), n);
                    self.second = Some(new);
                    ok(id).map(Packet::Status)
                }
                _ => Err(StatusCode::OpUnsupported),
            }
        }
        async fn open(&mut self, id: u32, path: SftpString, flags: OpenFlags, attrs: FileAttributes) -> Result<Handle, StatusCode> {
            let path = self.path(path);
            let mut files = self.files.lock();
            if !flags.contains(OpenFlags::CREATE) {
                // the target itself, or a folder that is held open
                let mut path = path.strip_suffix("/.").unwrap_or(&path).to_string();
                let n = loop {
                    let n = files.get_mut(&path).ok_or(StatusCode::NoSuchFile)?;
                    if n.mode & TYPE_BITS != LINK {
                        break files.get_mut(&path).unwrap();
                    }
                    path = String::from_utf8(n.data.clone()).unwrap();
                };
                if flags.contains(OpenFlags::WRITE) {
                    assert!(self.h.refuses_setstat || !flags.contains(OpenFlags::TRUNCATE), "the size is set through the handle");
                    if self.h.busy || n.mode & 0o200 == 0 {
                        return Err(StatusCode::Failure);
                    }
                    if flags.contains(OpenFlags::TRUNCATE) {
                        n.data.clear();
                    }
                }
                return Ok(Handle { id, handle: SftpHandle::from(&path) });
            }
            assert!(flags.contains(OpenFlags::EXCLUDE), "a new file must really be new");
            if files.contains_key(&path) {
                return Err(StatusCode::Failure);
            }
            let mode = self.h.fixed_mode.or(attrs.permissions).unwrap_or(0o644);
            files.insert(path.clone(), node(FILE | mode, ME, ""));
            Ok(Handle { id, handle: SftpHandle::from(&path) })
        }
        async fn close(&mut self, id: u32, h: SftpHandle) -> Result<Status, StatusCode> {
            if self.h.loses_part && name(&h).ends_with(".tacpart") {
                self.files.lock().remove(&name(&h));
            }
            ok(id)
        }
        async fn write(&mut self, id: u32, h: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
            let mut files = self.files.lock();
            let f = &mut files.get_mut(&name(&h)).ok_or(StatusCode::Failure)?.data;
            f.resize(f.len().max(offset as usize + data.len()), 0);
            f[offset as usize..offset as usize + data.len()].copy_from_slice(&data);
            if self.h.chmods_target && name(&h).ends_with(".tacpart") {
                files.get_mut("/f").unwrap().mode = FILE | 0o600;
            }
            ok(id)
        }
        async fn read(&mut self, _: u32, _: SftpHandle, _: u64, _: u32) -> Result<Data, StatusCode> {
            Err(StatusCode::Eof)
        }
        async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            let path = self.path(path);
            self.attrs(id, &path, true)
        }
        async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            let path = self.path(path);
            if self.h.no_lstat {
                return Err(StatusCode::OpUnsupported);
            }
            self.attrs(id, &path, false)
        }
        async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
            let path = self.path(path);
            let mut files = self.files.lock();
            let to = String::from_utf8(files.get(&path).ok_or(StatusCode::NoSuchFile)?.data.clone()).unwrap();
            if self.h.target_vanishes {
                files.remove(&to);
            }
            Ok(Name { id, files: vec![File::dummy(self.h.charset.name(&to).unwrap().into_owned())] })
        }
        async fn fstat(&mut self, id: u32, h: SftpHandle) -> Result<Attrs, StatusCode> {
            if self.h.no_fstat {
                return Err(StatusCode::OpUnsupported);
            }
            self.attrs(id, &name(&h), false)
        }
        async fn fsetstat(&mut self, id: u32, h: SftpHandle, attrs: FileAttributes) -> Result<Status, StatusCode> {
            if self.h.refuses_setstat || attrs.uid.is_some_and(|u| u != ME) {
                return Err(StatusCode::PermissionDenied);
            }
            let mut files = self.files.lock();
            let n = files.get_mut(&name(&h)).ok_or(StatusCode::Failure)?;
            if let Some(s) = attrs.size {
                n.data.resize(s as usize, 0);
            }
            if let Some(m) = attrs.permissions {
                n.mode = FILE | m;
            }
            if let Some(g) = attrs.gid {
                if g != ME && g != 50 {
                    return Err(StatusCode::PermissionDenied); // not a member
                }
                n.gid = g;
            }
            ok(id)
        }
        async fn mkdir(&mut self, id: u32, path: SftpString, _: FileAttributes) -> Result<Status, StatusCode> {
            let path = self.path(path);
            self.files.lock().insert(path, node(DIR | 0o755, ME, ""));
            ok(id)
        }
        async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
            let path = self.path(path);
            if self.h.refuses_remove && path.ends_with(".tacpart") {
                return Err(StatusCode::PermissionDenied);
            }
            self.files.lock().remove(&path).ok_or(StatusCode::NoSuchFile)?;
            ok(id)
        }
        async fn rename(&mut self, id: u32, from: SftpString, to: SftpString) -> Result<Status, StatusCode> {
            let (from, to) = (self.path(from), self.path(to));
            self.give_name(id, &from, &to, false)
        }
    }

    /// Sends "." this many hundred times before the one real entry of a folder.
    struct Dots(usize, &'static [u8]);
    impl russh_sftp::server::Handler for Dots {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn opendir(&mut self, id: u32, _: SftpString) -> Result<Handle, StatusCode> {
            Ok(Handle { id, handle: "d".to_string().into() })
        }
        async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
            ok(id)
        }
        async fn readdir(&mut self, id: u32, _: SftpHandle) -> Result<Name, StatusCode> {
            let files = match self.0 {
                0 => return Err(StatusCode::Eof),
                1 => vec![File::dummy(self.1)],
                _ => vec![File::dummy("."); 100],
            };
            self.0 -= 1;
            Ok(Name { id, files })
        }
    }
    async fn list_dots(n: usize) -> Result<Vec<String>, russh_sftp::client::error::Error> {
        list_names(n, b"real.txt", Charset::Utf8).await
    }
    async fn list_names(n: usize, real: &'static [u8], charset: Charset) -> Result<Vec<String>, russh_sftp::client::error::Error> {
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, Dots(n, real)).await;
        let r = Remote::new(here, 10, charset).await.unwrap();
        Ok(r.list("/").await?.into_iter().map(|(n, _)| n).collect())
    }

    /// The mock server checks that every name it gets is in its character set, and keeps it as text.
    #[tokio::test]
    async fn file_names_of_a_server_with_euc_kr() {
        assert_eq!(list_names(1, b"\xc7\xd1\xb1\xdb.txt", Charset::EucKr).await.unwrap(), ["한글.txt"]);
        // a name that is not EUC-KR is shown as well as it goes
        assert_eq!(list_names(1, b"\xc7\xff\xffa", Charset::EucKr).await.unwrap(), ["\u{fffd}\u{fffd}a"]);
        for posix in [true, false] {
            let h = Habits { charset: Charset::EucKr, posix, links: posix, ..Default::default() };
            let start = [("/폴더", node(DIR | 0o755, ME, "")), ("/폴더/보고서.txt", node(FILE | 0o640, ME, "old")), ("/링크", node(LINK | 0o777, ME, "/폴더/보고서.txt"))];
            for dest in ["/폴더/보고서.txt", "/링크"] {
                let (r, files, _) = run_twice(h, &start, dest, false, 1).await;
                r.unwrap();
                assert_eq!((&files["/폴더/보고서.txt"].data[..], files["/폴더/보고서.txt"].mode & 0o777), (&b"new"[..], 0o640), "{dest}");
                assert_eq!(files.len(), 3);
            }
            // EUC-KR has no such character: refused, not written under another name
            let (r, files, _) = run_twice(h, &start, "/폴더/🐱.txt", false, 1).await;
            assert_eq!((r.unwrap_err().code, files.len()), ("BAD_NAME", 3));
            let (r, files, _) = run_twice(h, &start, "/폴더/🐱", true, 1).await;
            assert_eq!((r.unwrap_err().code, files.len()), ("BAD_NAME", 3));
        }
    }

    /// Up to 1.2.1 each "." took a bit of the stack: a server could end TAC with all its tabs by sending many.
    #[tokio::test]
    async fn a_folder_full_of_dots_is_listed() {
        assert_eq!(list_dots(1000).await.unwrap(), ["real.txt"]);
        assert!(list_dots(usize::MAX).await.is_err(), "and one without an end is given up");
    }

    /// Every path is a link to a very long one.
    struct LongLinks(usize);
    impl russh_sftp::server::Handler for LongLinks {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            Ok(Attrs { id, attrs: only_mode(if path.ends_with(b"l") { LINK | 0o777 } else { DIR | 0o755 }) })
        }
        async fn readlink(&mut self, id: u32, _: SftpString) -> Result<Name, StatusCode> {
            Ok(Name { id, files: vec![File::dummy("a/".repeat(self.0) + "l")] })
        }
    }

    /// A long made-up link must not cost gigabytes of memory, and many of them must not either.
    #[tokio::test]
    async fn links_to_endless_paths_are_given_up() {
        for n in [1500, 100_000] {
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, LongLinks(n)).await;
            let e = Remote::new(here, 10, Charset::Utf8).await.unwrap().walk("/l").await.err().unwrap();
            assert!(e.to_string().contains("너무 깁니다"), "{n}: {e}");
        }
    }

    #[test]
    fn what_ls_says_about_access_control_lists() {
        for (line, acl) in [
            ("-rw-r--r--  ext4", Acl::No),
            ("-rwsr-xr-t. xfs", Acl::No),
            ("-rw-r-----+ ext4", Acl::Yes),
            ("-rw-r-----+ nfs4", Acl::Yes),
            ("-rw-r-----@ ", Acl::Unknown),
            ("lrwxrwxrwx  ext4", Acl::Unknown),
            ("-rw-r--r--  ", Acl::No), // `df` of another system
            // `ls` shows no list there, although the file can have one
            ("-rw-r--r--  nfs4", Acl::Unknown),
            ("-rwxr-xr-x  cifs", Acl::Unknown),
            ("-rw-r--r--  fuse.sshfs", Acl::Unknown),
            ("-rw-r--r--  zfs", Acl::Unknown),
            ("ls: cannot access 'f'", Acl::Unknown),
            ("-rw-r--r--", Acl::Unknown),
            ("", Acl::Unknown),
        ] {
            assert_eq!(acl_in(line), acl, "{line}");
        }
    }

    /// Uploads "new" (or a folder) to `dest` on a server that holds `start`. Returns the result and what is there after.
    async fn run(h: Habits, start: &[(&str, Node)], dest: &str, is_dir: bool) -> (CmdResult<()>, HashMap<String, Node>) {
        let (r, files, _) = run_twice(h, start, dest, is_dir, 1).await;
        (r, files)
    }

    /// A tab in which the user answers every question at once. Also returns what was asked, with the path.
    fn consent(answer: &'static str) -> (Consent, Arc<PMutex<Vec<String>>>) {
        let (questions, asked) = (Arc::new(ssh::Questions::default()), Arc::new(PMutex::new(Vec::new())));
        let (q, a) = (questions.clone(), asked.clone());
        let events = Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(ev) = body else { panic!() };
            let ev: serde_json::Value = serde_json::from_str(&ev).unwrap();
            assert_eq!(ev["type"], "question");
            a.lock().push(format!("{} {}", ev["topic"].as_str().unwrap(), ev["path"].as_str().unwrap()));
            q.answer(ev["requestId"].as_str().unwrap(), answer.into());
            Ok(())
        });
        (Consent::new(events, questions), asked)
    }

    /// The same, `times` times in one tab. Also returns the questions to the user.
    async fn run_twice(h: Habits, start: &[(&str, Node)], dest: &str, is_dir: bool, times: usize) -> (CmdResult<()>, HashMap<String, Node>, Vec<String>) {
        let files: Files = Arc::new(PMutex::new(start.iter().map(|(p, n)| (p.to_string(), n.clone())).collect()));
        let (here, there) = line(h.line);
        russh_sftp::server::run(there, Server { files: files.clone(), h, second: None }).await;
        let trouble = h.line.to_server.or(h.line.to_client).is_some();
        let r = Remote::new(here, if trouble { 1 } else { 10 }, h.charset).await.unwrap();
        let src = std::env::temp_dir().join(format!("tac-up-{}", uuid::Uuid::new_v4()));
        std::fs::write(&src, "new").unwrap();
        let j = Job { src: src.to_string_lossy().into(), dest: dest.into(), size: 3, is_dir, overwrite: true };
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let ch = Channel::new(|_| Ok(()));
        let mut leftover = Vec::new();
        let mut pr = Progress { ch: &ch, total: 3, done: 0, start: Instant::now(), last_emit: Instant::now(), leftover: &mut leftover, unmarked: false };
        let (conns, stop) = (SftpConns::default(), Stop { cancel: &cancel, closing: &closing });
        let dir = parent(dest).to_string();
        let shell = Shell::Says(Box::new(|path| match (h.acl, files.lock().get(path)) {
            (Some(acl), _) => acl,
            (_, None) => Acl::Unknown,
            (_, Some(n)) => if n.acl { Acl::Yes } else { Acl::No },
        }));
        let (consent, asked) = consent(h.answer);
        let remote = r;
        let r = match remote.folder(&dir).await {
            Ok(f) => {
                let folders = HashMap::from([(dir.clone(), Arc::new(f))]);
                let mut up = Uploads { r: &remote, server: "", conns: &conns, stop: &stop, folders, start: vec![], shell, consent: &consent };
                let mut r = Ok(());
                for _ in 0..times {
                    r = r.and(up.job(&j, &mut pr).await);
                    for l in std::mem::take(pr.leftover) {
                        let _ = l.remove(&remote).await; // as `transfer` does
                    }
                }
                r
            }
            Err(e) => Err(map_err("", e)),
        };
        assert_eq!(conns.finishing.load(Ordering::SeqCst), 0);
        if trouble {
            tokio::time::sleep(Duration::from_millis(1700)).await; // what the server does late counts as well
        }
        std::fs::remove_file(src).unwrap();
        let files = files.lock().clone();
        if r.is_ok() && !trouble {
            assert!(h.refuses_remove || !files.keys().any(|k| k.ends_with(".tacpart")), "temporary file left: {:?}", files.keys());
        }
        let asked = asked.lock().clone();
        (r, files, asked)
    }

    /// Uploads over /f, which has mode `old` (None: does not exist).
    async fn upload(h: Habits, old: Option<u32>) -> (CmdResult<()>, Option<(String, u32)>) {
        let start: Vec<_> = old.map(|m| ("/f", node(FILE | m, ME, "old"))).into_iter().collect();
        let (r, files) = run(h, &start, "/f", false).await;
        (r, files.get("/f").map(|n| (String::from_utf8(n.data.clone()).unwrap(), n.mode & 0o7777)))
    }

    #[tokio::test]
    async fn uploads_work_and_keep_the_mode() {
        let d = Habits::default;
        for (what, h) in [
            ("plain", d()),
            ("missing file is a general failure", Habits { missing: Some(StatusCode::Failure), ..d() }),
            ("no lstat", Habits { no_lstat: true, ..d() }),
            ("modes without file type", Habits { no_type_bits: true, ..d() }),
            ("no fstat", Habits { no_fstat: true, no_uids: true, ..d() }),
            ("no uids", Habits { no_uids: true, ..d() }),
            ("refuses setstat", Habits { refuses_setstat: true, ..d() }),
        ] {
            let (r, f) = upload(h, None).await;
            assert!(r.is_ok(), "{what}, new file: {r:?}");
            assert_eq!(f, Some(("new".into(), 0o644)), "{what}");
            for mode in [0o600, 0o644, 0o755] {
                let (r, f) = upload(h, Some(mode)).await;
                assert!(r.is_ok(), "{what}, over {mode:o}: {r:?}");
                assert_eq!(f, Some(("new".into(), mode)), "{what}");
            }
        }
        // no modes at all: nothing to keep, but the file must not become private either
        assert_eq!(upload(Habits { no_modes: true, ..d() }, Some(0o644)).await.1, Some(("new".into(), 0o644)));
        // neither setstat nor remove: overwriting works
        let h = Habits { refuses_setstat: true, refuses_remove: true, ..d() };
        assert_eq!(upload(h, Some(0o644)).await.1, Some(("new".into(), 0o644)));
        // the new content is shorter, longer, or there is none
        for old in ["", "ol", "a much longer text than the new one"] {
            let list = Habits { acl: Some(Acl::Yes), ..d() };
            for h in [d(), Habits { refuses_setstat: true, ..d() }, list, Habits { refuses_setstat: true, ..list }] {
                let (r, files) = run(h, &[("/f", node(FILE | 0o644, ME, old))], "/f", false).await;
                r.unwrap();
                assert_eq!(files["/f"], node(FILE | 0o644, ME, "new"), "over {old:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_private_file_is_not_replaced_by_a_public_one() {
        let h = Habits { refuses_setstat: true, fixed_mode: Some(0o644), ..Default::default() };
        let (r, f) = upload(h, Some(0o600)).await;
        assert_eq!(r.unwrap_err().code, "MODE_NOT_KEPT");
        assert_eq!(f, Some(("old".into(), 0o600)));
        assert!(upload(h, Some(0o644)).await.0.is_ok());
        let (r, f) = upload(Habits { no_fstat: true, ..h }, Some(0o600)).await;
        assert_eq!(r.unwrap_err().code, "MODE_NOT_KEPT");
        assert_eq!(f, Some(("old".into(), 0o600)));
        // a link that the server does not call a link has mode 777: that says nothing about the file behind it
        let start = [("/f", node(LINK | 0o777, ME, "/real")), ("/real", node(FILE | 0o600, ME, "old"))];
        let (r, files) = run(Habits { no_type_bits: true, ..Default::default() }, &start, "/f", false).await;
        r.unwrap();
        assert_eq!(files["/f"].mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn group_is_kept_or_loses_its_rights() {
        let of_group = |gid| [("/f", Node { gid, ..node(FILE | 0o660, OTHER, "old") })];
        let (r, files) = run(Habits::default(), &of_group(50), "/f", false).await;
        r.unwrap();
        assert_eq!((files["/f"].gid, files["/f"].mode & 0o777), (50, 0o660), "a member keeps the group");
        let (r, files) = run(Habits::default(), &of_group(60), "/f", false).await;
        r.unwrap();
        assert_eq!((files["/f"].gid, files["/f"].mode & 0o777), (ME, 0o600), "another group gets nothing");
    }

    /// A file with an access control list, or one that may have one, gets the new content instead of making room for a
    /// new file. So it keeps what belongs to it, also what SFTP does not show.
    #[tokio::test]
    async fn a_file_with_an_access_control_list_stays_the_same_file() {
        for (gid, mode) in [(50, 0o660), (60, 0o660), (60, 0o640)] {
            for acl in [Acl::Yes, Acl::Unknown] {
                let old = Node { gid, ..node(FILE | mode, OTHER, "old") };
                let (r, files) = run(Habits { acl: Some(acl), ..Default::default() }, &[("/f", old.clone())], "/f", false).await;
                r.unwrap();
                assert_eq!(files["/f"], Node { data: "new".into(), ..old });
            }
        }
    }

    /// Up to 1.3.0 a file got replaced if nobody could tell whether it has a list and the server cannot copy by itself.
    #[tokio::test]
    async fn the_user_decides_about_a_list_that_may_be_there() {
        let start = [("/f", node(FILE | 0o644, ME, "old"))];
        // a list that nobody told us about; the mock keeps it with the file
        let hidden = [("/f", Node { acl: true, ..start[0].1.clone() })];
        let h = Habits { acl: Some(Acl::Unknown), ..Default::default() };
        let (r, files, asked) = run_twice(Habits { answer: "keep", ..h }, &hidden, "/f", false, 2).await;
        r.unwrap();
        assert_eq!(files["/f"], Node { data: "new".into(), ..hidden[0].1.clone() }, "the list is still there");
        assert_eq!(asked, ["acl /f"], "asked once in a tab");
        let (r, files, _) = run_twice(Habits { answer: "replace", ..h }, &hidden, "/f", false, 1).await;
        r.unwrap();
        assert_eq!(files["/f"], node(FILE | 0o644, ME, "new"));
        let (r, files, asked) = run_twice(h, &hidden, "/f", false, 2).await;
        assert_eq!(r.unwrap_err().code, "CANCELLED");
        assert_eq!(files, HashMap::from([("/f".to_string(), hidden[0].1.clone())]));
        assert_eq!(asked.len(), 2, "a refusal does not count for the next time");
        // cannot be written to, and the user wants to keep the list: nothing happens
        let (r, files, _) = run_twice(Habits { answer: "keep", busy: true, ..h }, &hidden, "/f", false, 1).await;
        assert_eq!(r.unwrap_err().code, "NOT_REPLACED");
        assert_eq!(files["/f"], hidden[0].1);
        // known, or a new file: no question
        for (h, start) in [(Habits::default(), &start[..]), (h, &[][..])] {
            let (r, _, asked) = run_twice(h, start, "/f", false, 1).await;
            r.unwrap();
            assert!(asked.is_empty(), "{asked:?}");
        }
    }

    /// Up to 1.3.0 TAC only looked again whether a folder was still the same one, on servers where it cannot hold on to
    /// it. Between the look and the next request somebody could still put a link there.
    #[tokio::test]
    async fn the_user_decides_about_folders_that_others_can_exchange() {
        let start = |top: u32, owner| [("/", node(DIR | top, 0, "")), ("/d", node(DIR | 0o755, owner, "")), ("/d/f", node(FILE | 0o644, ME, "old"))];
        for (what, s, is_dir, exposed) in [
            ("ours alone", start(0o755, ME), false, false),
            ("everybody may rename it", start(0o777, ME), false, true),
            ("only we may rename it", start(0o1777, ME), false, false),
            ("others own the folder around it, new folder", start(0o777, ME), true, true),
        ] {
            let dest = if is_dir { "/d/new" } else { "/d/f" };
            let (r, files, asked) = run_twice(Habits { answer: "go", ..Default::default() }, &s, dest, is_dir, 2).await;
            r.unwrap();
            assert_eq!(asked.len(), exposed as usize, "{what}: {asked:?}");
            assert!(is_dir || files["/d/f"].data == b"new", "{what}");
            let (r, files, _) = run_twice(Habits::default(), &s, dest, is_dir, 1).await;
            assert_eq!(r.map_err(|e| e.code), if exposed { Err("CANCELLED") } else { Ok(()) }, "{what}");
            assert!(!exposed || is_dir || files.len() == 3 && files["/d/f"].data == b"old", "{what}: {files:?}");
        }
        // a link leads there
        let s = [start(0o777, ME).to_vec(), vec![("/home", node(DIR | 0o755, ME, "")), ("/home/l", node(LINK | 0o777, ME, "/d/f"))]].concat();
        let (r, files, asked) = run_twice(Habits::default(), &s, "/home/l", false, 1).await;
        assert_eq!((r.unwrap_err().code, asked), ("CANCELLED", vec!["folder /d".to_string()]));
        assert_eq!(files["/d/f"].data, b"old");
    }

    /// The mode changes while the upload runs: that counts, not what it was before.
    #[tokio::test]
    async fn a_mode_changed_during_the_upload_is_kept() {
        for acl in [Acl::No, Acl::Yes] {
            let (r, f) = upload(Habits { chmods_target: true, acl: Some(acl), ..Default::default() }, Some(0o644)).await;
            r.unwrap();
            assert_eq!(f, Some(("new".into(), 0o600)), "{acl:?}");
        }
        let (r, f) = upload(Habits { chmods_target: true, refuses_setstat: true, ..Default::default() }, Some(0o644)).await;
        assert_eq!(r.unwrap_err().code, "CHANGED", "a server that cannot follow");
        assert_eq!(f, Some(("old".into(), 0o600)));
    }

    /// A program that is running cannot be written to, only replaced.
    #[tokio::test]
    async fn a_file_that_cannot_be_written_to_is_replaced_or_left_alone() {
        let busy = Habits { busy: true, ..Default::default() };
        assert_eq!(upload(busy, Some(0o775)).await.1, Some(("new".into(), 0o775)));
        let known = Habits { acl: Some(Acl::Yes), ..busy };
        let busy = Habits { acl: Some(Acl::Unknown), answer: "replace", ..busy };
        for h in [busy, Habits { refuses_setstat: true, ..busy }] {
            for mode in [0o600, 0o755, 0o444] {
                let (r, f) = upload(h, Some(mode)).await;
                r.unwrap();
                assert_eq!(f, Some(("new".into(), mode)));
            }
        }
        // the group bits may be the mask of an access control list: a new file would give them to the group
        for (h, mode) in [(busy, 0o640), (busy, 0o750), (busy, 0o664), (known, 0o444), (known, 0o755)] {
            let (r, f) = upload(h, Some(mode)).await;
            assert_eq!(r.unwrap_err().code, "NOT_REPLACED");
            assert_eq!(f, Some(("old".into(), mode)));
        }
    }

    /// Somebody puts a file into a shared folder and waits until root writes a secret into it.
    #[tokio::test]
    async fn files_of_others_in_a_shared_folder_are_left_alone() {
        let start = |mode, folder_of, owner| [("/", node(DIR | mode, folder_of, "")), ("/f", node(FILE | 0o666, owner, "old"))];
        for (s, ok) in [
            (start(0o1777, 0, OTHER), false),
            (start(0o1777, 0, ME), true),
            (start(0o1777, OTHER, OTHER), true), // the folder is theirs as well
            (start(0o755, OTHER, OTHER), true),
        ] {
            let (r, files) = run(Habits::default(), &s, "/f", false).await;
            assert_eq!(r.map_err(|e| e.code), if ok { Ok(()) } else { Err("NOT_OURS") });
            assert_eq!(files["/f"].data, if ok { b"new" } else { b"old" });
        }
    }

    #[tokio::test]
    async fn only_links_of_root_and_the_user_are_followed() {
        let d = Habits::default;
        let start = |owner| [("/f", node(LINK | 0o777, owner, "/real")), ("/real", node(FILE | 0o644, ME, "old"))];
        for owner in [ME, 0] {
            let (r, files) = run(d(), &start(owner), "/f", false).await;
            r.unwrap();
            assert_eq!((&files["/real"].data[..], files["/f"].mode), (&b"new"[..], LINK | 0o777));
        }
        // made by somebody else, or by an unknown user; to a file, to nothing
        for (h, s) in [(d(), start(OTHER)), (Habits { no_uids: true, ..d() }, start(ME))] {
            for keep in [2, 1] {
                let (r, files) = run(h, &s[..keep], "/f", false).await;
                assert_eq!(r.unwrap_err().code, "UNSAFE_LINK");
                assert_eq!(files.len(), keep, "nothing was written: {files:?}");
            }
        }
        // the folder where we start belongs to somebody else: that does not make us that user
        let home = [("/", node(DIR | 0o755, OTHER, "")), start(OTHER)[0].clone(), start(OTHER)[1].clone()];
        let (r, files) = run(d(), &home, "/f", false).await;
        assert_eq!(r.unwrap_err().code, "UNSAFE_LINK");
        assert_eq!(files.len(), 3);
        let folder = |owner| [("/f", node(LINK | 0o777, owner, "/real")), ("/real", node(DIR | 0o755, ME, ""))];
        assert_eq!(run(d(), &folder(OTHER), "/f", true).await.0.unwrap_err().code, "UNSAFE_LINK");
        run(d(), &folder(ME), "/f", true).await.0.unwrap();
        // our own link to a link of somebody else
        let chain = [("/mine", node(LINK | 0o777, ME, "/f")), folder(OTHER)[0].clone(), folder(OTHER)[1].clone()];
        assert_eq!(run(d(), &chain, "/mine", true).await.0.unwrap_err().code, "UNSAFE_LINK");
        run(d(), &[], "/f", true).await.0.unwrap();
    }

    /// What was behind a link a moment ago says nothing about what is there now.
    #[tokio::test]
    async fn a_vanished_link_target_is_a_new_file() {
        let start = [("/f", node(LINK | 0o777, ME, "/real")), ("/real", Node { gid: 50, ..node(FILE | 0o666, ME, "old") })];
        let (r, files) = run(Habits { target_vanishes: true, ..Default::default() }, &start, "/f", false).await;
        r.unwrap();
        assert_eq!(files["/real"], node(FILE | 0o644, ME, "new"), "mode and group of the old target were used");
    }

    /// Sends "new", and just before that another program saves a file under the same name on this PC.
    struct Meanwhile(String);
    impl russh_sftp::server::Handler for Meanwhile {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn open(&mut self, id: u32, _: SftpString, _: OpenFlags, _: FileAttributes) -> Result<Handle, StatusCode> {
            Ok(Handle { id, handle: "f".to_string().into() })
        }
        async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
            ok(id)
        }
        async fn read(&mut self, id: u32, _: SftpHandle, offset: u64, _: u32) -> Result<Data, StatusCode> {
            if offset > 0 {
                return Err(StatusCode::Eof);
            }
            std::fs::write(&self.0, "theirs").unwrap();
            Ok(Data { id, data: b"new".to_vec() })
        }
    }

    /// A file that turns up while a download runs was in no question to the user: it must not be replaced.
    #[tokio::test]
    async fn a_file_that_turns_up_during_a_download_is_left_alone() {
        for (overwrite, code, content) in [(false, Err("EXISTS"), "theirs"), (true, Ok(()), "new")] {
            let dir = std::env::temp_dir().join(format!("tac-down-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let dest = dir.join("f").to_string_lossy().to_string();
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, Meanwhile(dest.clone())).await;
            let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
            let j = Job { src: "/f".into(), dest: dest.clone(), size: 3, is_dir: false, overwrite };
            let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
            let ch = Channel::new(|_| Ok(()));
            let mut leftover = Vec::new();
            let mut pr = Progress { ch: &ch, total: 3, done: 0, start: Instant::now(), last_emit: Instant::now(), leftover: &mut leftover, unmarked: false };
            let got = download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await;
            assert_eq!(got.map_err(|e| e.code), code);
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), content);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "temporary file left");
            if cfg!(windows) {
                // the file that TAC downloaded is marked, the one of the other program is left as it is
                let mark = std::fs::read_to_string(format!("{dest}:Zone.Identifier")).ok();
                assert_eq!(mark.as_deref(), overwrite.then_some("[ZoneTransfer]\r\nZoneId=3\r\n"));
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn swaps() -> [(&'static str, Habits); 4] {
        let d = Habits::default();
        [
            ("posix-rename and links", Habits { posix: true, links: true, ..d }),
            ("posix-rename", Habits { posix: true, ..d }),
            ("links", Habits { links: true, ..d }),
            ("neither", d),
        ]
    }

    /// Up to 1.3.0 a server without posix-rename that took too long to delete the old file cost both: TAC took "no
    /// answer" for "not deleted" and cleaned up the new one. Here every single message of an upload comes too late or
    /// is the last one, one after the other.
    #[tokio::test]
    async fn no_answer_at_any_moment_never_loses_both_files() {
        const MESSAGES: usize = 45;
        for (what, h) in swaps() {
            let runs = (1..=MESSAGES).flat_map(|n| {
                let lines = [(Some(n), None, false), (None, Some(n), false), (Some(n), None, true), (None, Some(n), true)];
                lines.map(|(to_server, to_client, cut)| Line { to_server, to_client, cut })
            });
            let runs = runs.flat_map(|line| [false, true].map(|acl| (line, acl))).map(|(line, acl)| async move {
                let start = [("/f", Node { acl, ..node(FILE | 0o644, ME, "old") })];
                (line, acl, run(Habits { line, ..h }, &start, "/f", false).await)
            });
            for (line, acl, (r, files)) in join_all(runs).await {
                let at = files.get("/f").map(|n| &n.data[..]);
                let case = format!("{what}, list: {acl}, {line:?}: {r:?} {files:?}");
                match &r {
                    Ok(()) => assert_eq!(at, Some(&b"new"[..]), "{case}"),
                    Err(e) if e.code == "HALF_WRITTEN" => {
                        // what the message says is true
                        let there = |data: &[u8]| files.iter().any(|(p, n)| n.data == data && (p == "/f" || e.message.contains(&p[..])));
                        assert!(there(b"new") && (acl || there(b"old")), "{case}");
                    }
                    Err(_) => assert!(at == Some(b"old") || at == Some(b"new"), "{case}"),
                }
                let last = line.to_server.or(line.to_client) == Some(MESSAGES);
                assert!(!last || r.is_ok(), "more messages than this test looks at: {case}");
            }
        }
    }

    #[tokio::test]
    async fn a_refused_step_leaves_the_old_file() {
        for (what, h) in swaps() {
            // the old file cannot be moved: only needed without posix-rename
            let (r, files) = run(Habits { refuses_move: true, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await;
            assert_eq!((r.map_err(|e| e.code), &files["/f"].data[..]), if h.posix { (Ok(()), &b"new"[..]) } else { (Err("PERMISSION_DENIED"), &b"old"[..]) }, "{what}");
            assert_eq!(files.len(), 1, "{what}: {files:?}");
            // the new one does not get the name: posix-rename is tried first, then the other way, then the way back
            let n = if h.posix { 2 } else { 1 };
            let (r, files) = run(Habits { refuses_name: n, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await;
            assert_eq!(r.unwrap_err().code, "PERMISSION_DENIED", "{what}");
            assert_eq!((&files["/f"].data[..], files.len()), (&b"old"[..], 1), "{what}: {files:?}");
            // and the old one does not get it back
            let (r, files) = run(Habits { refuses_name: 9, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await;
            let e = r.unwrap_err();
            assert_eq!((e.code, files.len()), ("HALF_WRITTEN", 2), "{what}: {files:?}");
            assert!(files.keys().all(|p| e.message.contains(p)), "{what}: {} {files:?}", e.message);
        }
    }

    /// Up to 1.3.0 a list that the file got after the last look was lost with the old file.
    #[tokio::test]
    async fn a_list_or_mode_that_comes_at_the_last_moment_is_not_lost() {
        for (what, h) in swaps() {
            if h.posix && !h.links {
                continue; // nothing to be done there: the list is gone with the only name of the old file
            }
            let (r, files) = run(Habits { lists_target: true, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await;
            assert_eq!(r.unwrap_err().code, "CHANGED", "{what}");
            assert_eq!(files, HashMap::from([("/f".to_string(), Node { acl: true, ..node(FILE | 0o644, ME, "old") })]), "{what}");
        }
        let (r, f) = upload(Habits { chmods_last: true, ..Default::default() }, Some(0o644)).await;
        assert_eq!((r.unwrap_err().code, f), ("CHANGED", Some(("old".into(), 0o600))));
    }

    #[tokio::test]
    async fn the_old_file_stays_if_the_new_one_is_gone() {
        let (r, f) = upload(Habits { loses_part: true, busy: true, ..Default::default() }, Some(0o644)).await;
        assert_eq!(r.unwrap_err().code, "NOT_FOUND");
        assert_eq!(f, Some(("old".into(), 0o644)));
    }
}
