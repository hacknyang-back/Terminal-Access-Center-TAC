//! SFTP file manager core.
//!
//! An SFTP view uses its own SSH connection (not the terminal's), so a large transfer
//! never delays keystrokes in the terminal tab it was opened from.

use crate::ssh::{self, CmdError, CmdResult, ConnectRequest, PaneEvent};
use crate::AppState;
use parking_lot::Mutex as PMutex;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File as RemoteFile;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::future::Future;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::ipc::Channel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::RwLock;

pub struct SftpConn {
    sftp: SftpSession,
    handle: ssh::SshHandle,
    /// held (shared) by every running transfer, so `close` can wait until they cleaned up
    busy: Arc<RwLock<()>>,
    /// set when the tab is closed: running transfers stop
    closing: AtomicBool,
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
}

fn map_err(op: &str, e: impl std::fmt::Display) -> CmdError {
    let s = e.to_string();
    let lower = s.to_lowercase();
    if lower.contains("permission") {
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

pub fn rjoin(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Reject remote names that would escape the target local folder or are invalid on Windows.
pub fn safe_local_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!("안전하지 않은 파일 이름: {name:?}"));
    }
    let mut n: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 32 { '_' } else { c })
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
    let r = ssh::resolve(state, req)?;
    let ssh::Connected { handle, resolved } = ssh::connect(state, r, Some(on_event), request_id.to_string()).await?;
    let _ = ssh::maybe_save_password(state, &resolved, req);
    let ch = handle
        .channel_open_session()
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("SFTP 채널을 열 수 없습니다: {e}")))?;
    ch.request_subsystem(true, "sftp")
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("SFTP 서브시스템 요청 실패: {e}")))?;
    let cfg = russh_sftp::client::Config {
        // reads are 256 KB each: 16 keep 4 MB in flight, enough for a fast LAN without burying a slow link
        max_concurrent_reads: 16,
        max_concurrent_writes: 64,
        request_timeout_secs: REPLY_TIMEOUT_SECS,
        ..Default::default()
    };
    let sftp = SftpSession::new_with_config(ch.into_stream(), cfg)
        .await
        .map_err(|e| CmdError::new("SFTP_ERROR", format!("SFTP 초기화 실패: {e}")))?;
    let home = sftp.canonicalize(".").await.map(|s| s.to_string()).unwrap_or_else(|_| "/".into());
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
        if let Ok(m) = sftp.metadata(p.clone()).await {
            if m.file_type().is_dir() {
                start = p;
            }
        }
    }
    let conn = SftpConn { sftp, handle, busy: Default::default(), closing: AtomicBool::new(false) };
    Ok((conn, SftpOpenResult { home, start, host: resolved.host, username: resolved.username }))
}

pub async fn close(state: &AppState, sftp_id: &str) {
    state.attempts.cancel(sftp_id); // still connecting: give up now
    let c = state.sftp.map.lock().remove(sftp_id);
    if let Some(c) = c {
        shut(&c).await;
    }
}

/// How long closing a tab or the app waits for half-written files to be deleted. The delete request waits behind up to
/// 2 MB that is already on its way: 30 s are enough down to about 0.6 Mbps.
const CLEANUP_LIMIT: Duration = Duration::from_secs(30);

/// Lets running transfers stop and delete their half-written files while the connection is still up, then closes it.
async fn shut(c: &SftpConn) {
    c.closing.store(true, Ordering::SeqCst);
    let _ = tokio::time::timeout(CLEANUP_LIMIT, c.busy.write()).await;
    let _ = c.sftp.close().await;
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
    let shutting: Vec<_> = conns.into_iter().map(|c| tokio::spawn(async move { shut(&c).await })).collect();
    // tabs that were closed a moment ago are no longer in the map, but their transfers are still counted here
    let _ = tokio::time::timeout(CLEANUP_LIMIT, state.sftp.working.write()).await;
    for s in shutting {
        let _ = s.await;
    }
}

// ---------------------------------------------------------------- remote ops

pub async fn list(state: &AppState, sftp_id: &str, path: &str) -> CmdResult<Vec<Entry>> {
    let c = state.sftp.get(sftp_id)?;
    let rd = c.check(c.sftp.read_dir(path.to_string()).await.map_err(|e| map_err("목록 읽기", e)))?;
    let mut out = Vec::new();
    for e in rd {
        let name = e.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let md = e.metadata();
        let is_link = e.file_type().is_symlink();
        let mut is_dir = e.file_type().is_dir();
        let full = rjoin(path, &name);
        if is_link {
            // Show where a link points to (dir or file) without following it for transfers.
            if let Ok(t) = c.sftp.metadata(full.clone()).await {
                is_dir = t.file_type().is_dir();
            }
        }
        out.push(Entry {
            hidden: name.starts_with('.'),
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
    let c = state.sftp.get(sftp_id)?;
    c.check(c.sftp.create_dir(path.to_string()).await.map_err(|e| map_err("폴더 만들기", e)))
}

pub async fn rename(state: &AppState, sftp_id: &str, from: &str, to: &str) -> CmdResult<()> {
    let c = state.sftp.get(sftp_id)?;
    if c.sftp.try_exists(to.to_string()).await.unwrap_or(false) {
        return Err(CmdError::new("EXISTS", "같은 이름이 이미 있습니다"));
    }
    c.check(c.sftp.rename(from.to_string(), to.to_string()).await.map_err(|e| map_err("이름 바꾸기", e)))
}

pub async fn remove(state: &AppState, sftp_id: &str, paths: Vec<String>) -> CmdResult<()> {
    let c = state.sftp.get(sftp_id)?;
    for p in paths {
        c.check(remove_remote_recursive(&c.sftp, &p).await)?;
    }
    Ok(())
}

async fn remove_remote_recursive(sftp: &SftpSession, path: &str) -> CmdResult<()> {
    let md = sftp.symlink_metadata(path.to_string()).await.map_err(|e| map_err("삭제", e))?;
    if md.file_type().is_dir() {
        // iterative stack (no async recursion); never follows symlinks
        let mut stack = vec![(path.to_string(), false)];
        while let Some((dir, visited)) = stack.pop() {
            if visited {
                sftp.remove_dir(dir.clone()).await.map_err(|e| map_err("폴더 삭제", e))?;
                continue;
            }
            stack.push((dir.clone(), true));
            for e in sftp.read_dir(dir.clone()).await.map_err(|e| map_err("목록 읽기", e))? {
                let n = e.file_name();
                if n == "." || n == ".." {
                    continue;
                }
                let p = rjoin(&dir, &n);
                if e.file_type().is_dir() {
                    stack.push((p, false));
                } else {
                    sftp.remove_file(p).await.map_err(|e| map_err("파일 삭제", e))?;
                }
            }
        }
        Ok(())
    } else {
        sftp.remove_file(path.to_string()).await.map_err(|e| map_err("파일 삭제", e))
    }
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
    #[serde(rename_all = "camelCase")]
    Finished { ok: bool, cancelled: bool, error: Option<String>, bytes: u64, seconds: f64 },
}

struct Job {
    src: String,
    dest: String,
    size: u64,
    is_dir: bool,
}

/// Something that could not be transferred. One unreadable file must not stop a whole folder.
struct Failure {
    file: String,
    error: CmdError,
}

/// Errors that end the transfer: the user stopped it, the server is gone or the disk is full.
fn is_final(e: &CmdError) -> bool {
    matches!(e.code, "CANCELLED" | "NOT_CONNECTED" | "WRITE_FAILED")
}

struct Progress<'a> {
    ch: &'a Channel<TransferEvent>,
    total: u64,
    done: u64,
    start: Instant,
    last_emit: Instant,
    /// half-written remote file of an upload that did not finish
    leftover: &'a mut Option<String>,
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

/// direction: "upload" | "download". overwrite: replace existing files, else skip them.
pub async fn transfer(
    state: &AppState,
    sftp_id: String,
    transfer_id: String,
    direction: String,
    items: Vec<TransferItem>,
    overwrite: bool,
    on_event: Channel<TransferEvent>,
) -> CmdResult<()> {
    let c = state.sftp.get(&sftp_id)?;
    let busy = (state.sftp.working.clone().read_owned().await, c.busy.clone().read_owned().await);
    let flag = Arc::new(AtomicBool::new(false));
    state.sftp.cancels.lock().insert(transfer_id.clone(), flag.clone());
    let stop = Stop { cancel: &flag, closing: &c.closing };
    let upload = direction == "upload";
    let start = Instant::now();
    let mut leftover: Option<String> = None;

    let result: CmdResult<u64> = async {
        // 1) plan: expand directories (symlinked dirs are not followed)
        let mut jobs = Vec::new();
        let mut failures: Vec<Failure> = Vec::new();
        for it in &items {
            if upload {
                plan_local(&it.src, &it.dest_dir, &mut jobs, &mut failures, &on_event);
            } else {
                c.check(plan_remote(&c, &it.src, &it.dest_dir, &mut jobs, &mut failures, &on_event, &stop).await)?;
            }
        }
        for f in &failures {
            let _ = on_event.send(TransferEvent::Failed { file: f.file.clone(), error: f.error.message.clone() });
        }
        let total = jobs.iter().map(|j| j.size).sum();
        let mut pr = Progress { ch: &on_event, total, done: 0, start, last_emit: Instant::now(), leftover: &mut leftover };

        // 2) run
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
            let r = c.check(if upload {
                upload_job(&c.sftp, j, overwrite, &stop, &mut pr).await
            } else {
                download_job(&c.sftp, j, overwrite, &stop, &mut pr).await
            });
            match r {
                Ok(()) => {}
                Err(e) if is_final(&e) => return Err(e),
                Err(error) => {
                    if let Some(tmp) = pr.leftover.clone() {
                        stop.or(async { Ok(c.sftp.remove_file(tmp).await) }).await?.ok(); // cancelled: deleted below
                        *pr.leftover = None;
                    }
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
        if let Some(tmp) = leftover {
            let _ = c.sftp.remove_file(tmp).await;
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

fn plan_local(src: &str, dest_dir: &str, jobs: &mut Vec<Job>, failures: &mut Vec<Failure>, ev: &Channel<TransferEvent>) {
    let root = PathBuf::from(src);
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut stack = vec![(root, rjoin(dest_dir, &name))];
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
                Ok(t) if t.is_file() => jobs.push(Job { src: file, dest, size: t.len(), is_dir: false }),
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
            jobs.push(Job { src: file, dest: dest.clone(), size: 0, is_dir: true });
            children.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
            for e in children {
                let n = e.file_name().to_string_lossy().to_string();
                stack.push((e.path(), rjoin(&dest, &n)));
            }
        } else {
            jobs.push(Job { src: file, dest, size: md.len(), is_dir: false });
        }
    }
}

async fn plan_remote(
    c: &SftpConn,
    src: &str,
    dest_dir: &str,
    jobs: &mut Vec<Job>,
    failures: &mut Vec<Failure>,
    ev: &Channel<TransferEvent>,
    stop: &Stop<'_>,
) -> CmdResult<()> {
    let sftp = &c.sftp;
    let name = src.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    let local_name = match safe_local_name(&name) {
        Ok(n) => n,
        Err(m) => {
            failures.push(Failure { file: src.to_string(), error: CmdError::new("UNSAFE_NAME", m) });
            return Ok(());
        }
    };
    let mut stack = vec![(src.to_string(), PathBuf::from(dest_dir).join(local_name))];
    while let Some((p, dest)) = stack.pop() {
        let step = async { sftp.symlink_metadata(p.clone()).await.map_err(|e| map_err(&p, e)) };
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
            match stop.or(async { sftp.metadata(p.clone()).await.map_err(|e| map_err(&p, e)) }).await {
                Err(e) if is_final(&e) => return Err(e),
                Ok(t) if t.file_type().is_file() => {
                    jobs.push(Job { src: p, dest: dest.to_string_lossy().into(), size: t.size.unwrap_or(0), is_dir: false })
                }
                _ => {
                    let _ = ev.send(TransferEvent::Skipped { file: p, reason: "심볼릭 링크 폴더는 따라가지 않음".into() });
                }
            }
        } else if ft.is_dir() {
            let step = async { sftp.read_dir(p.clone()).await.map_err(|e| map_err(&format!("폴더 읽기 {p}"), e)) };
            let rd = match c.check(stop.or(step).await) {
                Ok(rd) => rd,
                Err(e) if is_final(&e) => return Err(e),
                Err(error) => {
                    failures.push(Failure { file: p, error });
                    continue;
                }
            };
            jobs.push(Job { src: p.clone(), dest: dest.to_string_lossy().into(), size: 0, is_dir: true });
            let mut kids = Vec::new();
            for e in rd {
                let n = e.file_name();
                if n == "." || n == ".." {
                    continue;
                }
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
            jobs.push(Job { src: p, dest: dest.to_string_lossy().into(), size: lmd.size.unwrap_or(0), is_dir: false });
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

async fn upload_job(sftp: &SftpSession, j: &Job, overwrite: bool, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let there = match stop.or(async { Ok(sftp.metadata(j.dest.clone()).await) }).await? {
        Ok(m) if m.file_type().is_dir() => Existing::Dir,
        Ok(_) => Existing::File,
        Err(_) => Existing::None,
    };
    if let Some(e) = conflict(j, &there) {
        return Err(e);
    }
    if j.is_dir {
        if matches!(there, Existing::None) {
            let op = format!("폴더 만들기 {}", j.dest);
            stop.or(async { sftp.create_dir(j.dest.clone()).await.map_err(|e| map_err(&op, e)) }).await?;
        }
        return Ok(());
    }
    if matches!(there, Existing::File) && !overwrite {
        skip_existing(j, pr);
        return Ok(());
    }
    upload_file(sftp, j, stop, pr).await?;
    let _ = pr.ch.send(TransferEvent::FileDone { file: j.dest.clone() });
    Ok(())
}

async fn download_job(sftp: &SftpSession, j: &Job, overwrite: bool, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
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
    if matches!(there, Existing::File) && !overwrite {
        skip_existing(j, pr);
        return Ok(());
    }
    download_file(sftp, j, stop, pr).await?;
    let _ = pr.ch.send(TransferEvent::FileDone { file: j.dest.clone() });
    Ok(())
}

/// The file an upload to `path` really replaces, and what it is now. Symlinks are followed here and not with REALPATH,
/// which some servers answer without looking at the disk.
async fn real_dest(sftp: &SftpSession, path: &str) -> CmdResult<(String, Option<FileAttributes>)> {
    let mut path = path.to_string();
    for _ in 0..40 {
        let op = format!("업로드 {path}");
        let md = match sftp.symlink_metadata(path.clone()).await {
            Ok(md) => md,
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => return Ok((path, None)),
            Err(e) => return Err(map_err(&op, e)),
        };
        if md.permissions.is_some() && md.file_type().is_symlink() {
            let to = sftp.read_link(path.clone()).await.map_err(|e| map_err(&op, e))?.to_string();
            path = if to.starts_with('/') { to } else { format!("{}{to}", &path[..path.rfind('/').map_or(0, |i| i + 1)]) };
            continue;
        }
        if md.permissions.is_some() && !md.file_type().is_file() {
            return Err(CmdError::new("EXISTS", format!("{path}: 일반 파일이 아니라서 덮어쓰지 않습니다")));
        }
        return Ok((path, Some(md)));
    }
    Err(CmdError::new("SFTP_ERROR", format!("{path}: 심볼릭 링크가 너무 많이 이어집니다")))
}

/// Creates the temporary file. It must not exist yet: an existing file or link of that name is never written to.
async fn create_remote(sftp: &SftpSession, path: &str, mode: Option<u32>) -> Result<RemoteFile, SftpError> {
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    sftp.open_with_flags_and_attributes(path, flags, FileAttributes { permissions: mode, ..FileAttributes::empty() }).await
}

fn only_mode(mode: u32) -> FileAttributes {
    FileAttributes { permissions: Some(mode), ..FileAttributes::empty() }
}

/// Creates the file that will replace `old`: private until it is complete, then `keep_mode_and_owner` (if this returns
/// true). A server that does not allow changing the mode afterwards gets the old one right away.
async fn create_replacement(sftp: &SftpSession, path: &str, old: &FileAttributes) -> Result<(RemoteFile, bool), SftpError> {
    let f = create_remote(sftp, path, Some(0o600)).await?;
    match sftp.set_metadata(path, only_mode(0o600)).await {
        Ok(()) => Ok((f, true)),
        Err(SftpError::Status(_)) => {
            let now = sftp.metadata(path).await?;
            let mode = old.permissions.map(|m| safe_mode(m, now.uid == old.uid, now.gid == old.gid) & 0o777);
            drop(f);
            sftp.remove_file(path).await?;
            Ok((create_remote(sftp, path, mode).await?, false))
        }
        Err(e) => Err(e),
    }
}

/// Same owner and group as `old` as far as the server lets us, and the same mode as far as that is safe.
async fn keep_mode_and_owner(sftp: &SftpSession, tmp: &str, old: &FileAttributes) -> Result<(), SftpError> {
    let mut now = sftp.metadata(tmp).await?;
    if let (Some(uid), Some(gid), Some(me)) = (old.uid, old.gid, now.uid) {
        if (now.uid, now.gid) != (old.uid, old.gid) {
            let own = |uid| FileAttributes { uid: Some(uid), gid: Some(gid), ..FileAttributes::empty() };
            // only root may give files away, but a member may pass a file to the group
            if sftp.set_metadata(tmp, own(uid)).await.is_err() {
                let _ = sftp.set_metadata(tmp, own(me)).await;
            }
            now = sftp.metadata(tmp).await?;
        }
    }
    let Some(mode) = old.permissions else { return Ok(()) };
    // last, because a change of owner clears set-uid bits
    sftp.set_metadata(tmp, only_mode(safe_mode(mode, now.uid == old.uid, now.gid == old.gid))).await
}

/// `old` may only be copied whole if owner and group are the same: set-uid/set-gid would run as somebody else, and
/// what the old group was allowed would go to another group.
fn safe_mode(old: u32, same_owner: bool, same_group: bool) -> u32 {
    let mut mode = old & 0o7777;
    if !(same_owner && same_group) {
        mode &= 0o1777;
    }
    if !same_group {
        let others = mode & 0o007;
        mode &= !0o070 | others << 3;
    }
    mode
}

#[cfg(test)]
pub async fn create_through(state: &AppState, sftp_id: &str, path: &str) -> CmdResult<()> {
    let c = state.sftp.get(sftp_id)?;
    let made = create_remote(&c.sftp, path, None).await;
    made.map(|_| ()).map_err(|e| map_err("만들기", e))
}

async fn upload_file(sftp: &SftpSession, j: &Job, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let op = format!("업로드 {}", j.dest);
    let mut src = tokio::fs::File::open(&j.src).await.map_err(|e| map_err(&j.src, e))?;
    // overwriting through a symlink replaces the file it points to, not the link
    let (dest, old) = stop.or(real_dest(sftp, &j.dest)).await?;
    let op = if dest == j.dest { op } else { format!("{op} (링크 대상 {dest})") };
    let tmp = new_part_name(&dest, '/');
    let step = async {
        let made = match &old {
            Some(old) => create_replacement(sftp, &tmp, old).await,
            None => create_remote(sftp, &tmp, None).await.map(|f| (f, false)),
        };
        made.map_err(|e| map_err(&op, e))
    };
    let opened = stop.or(step).await;
    if !matches!(&opened, Err(e) if !is_final(e)) {
        *pr.leftover = Some(tmp.clone()); // `transfer` deletes it unless we get to the end
    }
    let (mut dst, chmod) = opened?;
    let mut buf = vec![0u8; CHUNK];
    let mut fb = 0u64;
    stop.or(async {
        loop {
            if stop.requested() {
                return Err(cancelled());
            }
            let n = src.read(&mut buf).await.map_err(|e| map_err(&j.src, e))?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).await.map_err(|e| write_err(&op, e))?;
            fb += n as u64;
            pr.done += n as u64;
            pr.tick(&j.dest, fb, j.size, false);
        }
        dst.flush().await.map_err(|e| write_err(&op, e))?;
        dst.shutdown().await.map_err(|e| write_err(&op, e))?;
        Ok(())
    })
    .await?;
    if let Some(old) = old.as_ref().filter(|_| chmod) {
        stop.or(async { keep_mode_and_owner(sftp, &tmp, old).await.map_err(|e| map_err(&op, e)) }).await?;
    }
    let there = stop.or(async { Ok(sftp.try_exists(dest.clone()).await.unwrap_or(false)) }).await?;
    if there {
        let op = format!("덮어쓰기 {}", j.dest);
        let step = async {
            match sftp.posix_rename(tmp.clone(), dest.clone()).await {
                Ok(done) => Ok(done),
                Err(russh_sftp::client::error::Error::Status(_)) => Ok(false),
                Err(e) => Err(map_err(&op, e)), // no answer: it may have been renamed, so do not touch the file
            }
        };
        if !stop.or(step).await? {
            // server without posix-rename: the old file has to go first. Not cancellable: it would be lost.
            sftp.remove_file(dest.clone()).await.map_err(|e| map_err(&format!("덮어쓰기 {}", j.dest), e))?;
            // from here on the temporary file is the only copy: keep it if the rename fails
            *pr.leftover = None;
            sftp.rename(tmp.clone(), dest.clone())
                .await
                .map_err(|e| map_err(&format!("이름 바꾸기 (내용은 {tmp}에 있음)"), e))?;
        }
    } else {
        stop.or(async { sftp.rename(tmp, dest.clone()).await.map_err(|e| map_err("이름 바꾸기", e)) }).await?;
    }
    *pr.leftover = None;
    pr.tick(&j.dest, fb, j.size, true);
    Ok(())
}

async fn download_file(sftp: &SftpSession, j: &Job, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let op = format!("다운로드 {}", j.src);
    let mut src = stop.or(async { sftp.open(j.src.clone()).await.map_err(|e| map_err(&op, e)) }).await?;
    let sep = std::path::MAIN_SEPARATOR;
    let tmp = new_part_name(&j.dest, sep);
    let mut dst = tokio::fs::File::create_new(&tmp).await.map_err(|e| map_err(&j.dest, e))?;
    let mut buf = vec![0u8; CHUNK];
    let mut fb = 0u64;
    let mut res: CmdResult<()> = stop
        .or(async {
            loop {
                if stop.requested() {
                    return Err(cancelled());
                }
                let n = src.read(&mut buf).await.map_err(|e| map_err(&op, e))?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n]).await.map_err(|e| write_err(&j.dest, e))?;
                fb += n as u64;
                pr.done += n as u64;
                pr.tick(&j.dest, fb, j.size, false);
            }
            dst.flush().await.map_err(|e| write_err(&j.dest, e))?;
            Ok(())
        })
        .await;
    drop(dst);
    drop(src); // closes the remote handle without waiting for the reply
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
        assert_eq!(safe_mode(0o100640, true, true), 0o640);
        assert_eq!(safe_mode(0o104755, true, true), 0o4755);
        assert_eq!(safe_mode(0o104755, false, true), 0o755, "set-uid must not move to another owner");
        assert_eq!(safe_mode(0o100660, true, false), 0o600, "another group must not get what the old one had");
        assert_eq!(safe_mode(0o100754, true, false), 0o744);
        assert_eq!(safe_mode(0o100644, false, false), 0o644);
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
        assert_eq!(part_name("/home/u/a.iso", '/'), "/home/u/.a.iso.tacpart");
        assert_eq!(perm_string(0o755, true, false), "drwxr-xr-x");
    }
}
