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
use russh_sftp::protocol::{FileAttributes, OpenFlags};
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
    /// user id on the server (the owner of the home folder), if it tells
    me: Option<u32>,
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
    let me = sftp.metadata(home.clone()).await.ok().and_then(|m| m.uid);
    let conn = SftpConn { sftp, handle, me, busy: Default::default(), closing: AtomicBool::new(false) };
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
                upload_job(&c.sftp, c.me, j, overwrite, &stop, &mut pr).await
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

async fn upload_job(
    sftp: &SftpSession,
    me: Option<u32>,
    j: &Job,
    overwrite: bool,
    stop: &Stop<'_>,
    pr: &mut Progress<'_>,
) -> CmdResult<()> {
    // both at once: on a slow link every round trip counts when a folder has many small files
    let look = async { Ok(tokio::join!(sftp.metadata(j.dest.clone()), sftp.symlink_metadata(j.dest.clone()))) };
    let (stat, link) = stop.or(look).await?;
    let there = match &stat {
        Ok(m) if m.file_type().is_dir() => Existing::Dir,
        Ok(_) => Existing::File,
        Err(_) => Existing::None,
    };
    if let Some(e) = conflict(j, &there) {
        return Err(e);
    }
    if j.is_dir {
        if matches!(&link, Ok(l) if is_link(l)) {
            stop.or(real_dest(sftp, me, &j.dest, None, link, true)).await?; // only to check every link on the way
        }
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
    let (dest, old) = stop.or(real_dest(sftp, me, &j.dest, stat.ok(), link, false)).await?;
    upload_file(sftp, j, &dest, old, stop, pr).await?;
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

const TYPE_BITS: u32 = 0o170000;

fn is_link(md: &FileAttributes) -> bool {
    md.permissions.is_some() && md.file_type().is_symlink()
}

/// Links are only followed if root or the user made them. Otherwise anybody who can write to a folder could choose
/// where an upload by somebody else (perhaps root) ends up. The kernel has the same rule for shared folders.
async fn trust_link(sftp: &SftpSession, link: &FileAttributes, me: Option<u32>, path: &str) -> CmdResult<()> {
    if let Some(owner) = link.uid {
        if owner == 0 || Some(owner) == me {
            return Ok(());
        }
        // SFTP-only accounts often live in a home folder that belongs to root: see whose files we make
        if me.unwrap_or(0) == 0 {
            let probe = new_part_name(&rjoin(parent(path), "tac"), '/');
            if let Ok(f) = create_remote(sftp, &probe, Some(0o600)).await {
                let mine = fstat(sftp, &f, &probe).await.ok().and_then(|m| m.uid);
                drop(f);
                let _ = sftp.remove_file(probe).await;
                if mine == Some(owner) {
                    return Ok(());
                }
            }
        }
    }
    Err(CmdError::new("UNSAFE_LINK", format!("{path}: 다른 사용자가 만든 링크라서 따라가지 않습니다")))
}

/// The file an upload to `path` really replaces, and what it is now. `stat` and `link` are the server's answers to STAT
/// and LSTAT for `path`. Symlinks are followed here and not with REALPATH, which some servers answer without looking at
/// the disk. `folder`: a folder is expected at the end, not a file.
async fn real_dest(
    sftp: &SftpSession,
    me: Option<u32>,
    path: &str,
    mut stat: Option<FileAttributes>,
    mut link: Result<FileAttributes, SftpError>,
    folder: bool,
) -> CmdResult<(String, Option<FileAttributes>)> {
    let mut path = path.to_string();
    for _ in 0..40 {
        let old = match link {
            Ok(md) if is_link(&md) => {
                trust_link(sftp, &md, me, &path).await?;
                let to = sftp.read_link(path.clone()).await.map_err(|e| map_err(&format!("업로드 {path}"), e))?.to_string();
                path = if to.starts_with('/') { to } else { rjoin(parent(&path), &to) };
                stat = None; // was about the first path; the link may lead somewhere else by now
                link = sftp.symlink_metadata(path.clone()).await;
                continue;
            }
            // without a file type it may be a link: STAT knows the mode of what is behind it
            Ok(md) if md.permissions.is_some_and(|p| p & TYPE_BITS == 0) => stat.or(Some(md)),
            Ok(md) => Some(md),
            // nothing there, or a server that does not know LSTAT: then STAT is all we have
            Err(SftpError::Status(_)) => stat,
            Err(e) => return Err(map_err(&format!("업로드 {path}"), e)),
        };
        if let Some(kind) = old.as_ref().and_then(|o| o.permissions).map(|p| p & TYPE_BITS) {
            if kind != 0 && kind != if folder { 0o040000 } else { 0o100000 } {
                return Err(CmdError::new("EXISTS", format!("{path}: 일반 파일이 아니라서 덮어쓰지 않습니다")));
            }
        }
        return Ok((path, old));
    }
    Err(CmdError::new("SFTP_ERROR", format!("{path}: 심볼릭 링크가 너무 많이 이어집니다")))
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
async fn create_remote(sftp: &SftpSession, path: &str, mode: Option<u32>) -> Result<RemoteFile, SftpError> {
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    sftp.open_with_flags_and_attributes(path, flags, FileAttributes { permissions: mode, ..FileAttributes::empty() }).await
}

/// Empty if the server does not tell.
async fn fstat(sftp: &SftpSession, f: &RemoteFile, path: &str) -> Result<FileAttributes, SftpError> {
    let told = |r: Result<FileAttributes, SftpError>| match r {
        Err(SftpError::Status(_)) => Ok(None),
        r => r.map(Some),
    };
    if let Some(md) = told(f.metadata().await)? {
        return Ok(md);
    }
    Ok(told(sftp.symlink_metadata(path).await)?.unwrap_or_default())
}

/// Creates the file that will replace `old`, with the same mode, and the same owner and group as far as the server lets
/// us. All of that is settled while the file is still empty, and through the open handle: by name, somebody else who can
/// write to the folder could swap the file for a link and have the mode of another file changed.
async fn create_replacement(sftp: &SftpSession, path: &str, old: &FileAttributes) -> CmdResult<RemoteFile> {
    let op = format!("업로드 {path}");
    let err = |e: SftpError| map_err(&op, e);
    let Some(old_mode) = old.permissions else {
        return create_remote(sftp, path, None).await.map_err(err); // the server does not tell modes
    };
    let f = create_remote(sftp, path, Some(0o600)).await.map_err(err)?;
    let mut now = fstat(sftp, &f, path).await.map_err(err)?;
    if let (Some(uid), Some(gid), Some(me)) = (old.uid, old.gid, now.uid) {
        if (now.uid, now.gid) != (old.uid, old.gid) {
            let own = |uid| FileAttributes { uid: Some(uid), gid: Some(gid), ..FileAttributes::empty() };
            // only root may give files away, but a member may pass a file to the group
            if f.set_metadata(own(uid)).await.is_ok() || f.set_metadata(own(me)).await.is_ok() {
                now = fstat(sftp, &f, path).await.map_err(err)?;
            }
        }
    }
    let mode = safe_mode(old_mode, now.gid == old.gid);
    match f.set_metadata(only_mode(mode)).await {
        Ok(()) => return Ok(f),
        Err(SftpError::Status(_)) if now.permissions.unwrap_or(0o600) & 0o777 == mode => return Ok(f),
        Err(SftpError::Status(_)) => {}
        Err(e) => return Err(err(e)),
    }
    // this server does not change modes: ask for the right one when creating the file
    let f = if sftp.remove_file(path).await.is_ok() {
        drop(f);
        create_remote(sftp, path, Some(mode)).await.map_err(err)?
    } else {
        f
    };
    let got = fstat(sftp, &f, path).await.map_err(err)?.permissions.unwrap_or(0o777); // unknown: expect the worst
    if got & 0o077 & !mode != 0 {
        return Err(CmdError::new("MODE_NOT_KEPT", format!("{op}: 서버가 원래 권한({mode:o})을 유지해 주지 않아 덮어쓰지 않았습니다")));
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
    let made = create_remote(&c.sftp, path, None).await;
    made.map(|_| ()).map_err(|e| map_err("만들기", e))
}

/// Uploads to a temporary file next to `dest` and then puts it in the place of `old`.
async fn upload_file(
    sftp: &SftpSession,
    j: &Job,
    dest: &str,
    old: Option<FileAttributes>,
    stop: &Stop<'_>,
    pr: &mut Progress<'_>,
) -> CmdResult<()> {
    let op = if dest == j.dest { format!("업로드 {dest}") } else { format!("업로드 {} (링크 대상 {dest})", j.dest) };
    let mut src = tokio::fs::File::open(&j.src).await.map_err(|e| map_err(&j.src, e))?;
    let tmp = new_part_name(dest, '/');
    *pr.leftover = Some(tmp.clone()); // `transfer` deletes it unless we get to the end
    let step = async {
        match &old {
            Some(old) => create_replacement(sftp, &tmp, old).await,
            None => create_remote(sftp, &tmp, None).await.map_err(|e| map_err(&op, e)),
        }
    };
    let mut dst = stop.or(step).await?;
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
    let step = async {
        match sftp.posix_rename(tmp.clone(), dest).await {
            Ok(done) => Ok(done),
            Err(SftpError::Status(_)) => Ok(false),
            Err(e) => Err(map_err(&op, e)), // no answer: it may have been renamed, so do not touch the file
        }
    };
    if !stop.or(step).await? {
        // server without posix-rename
        if old.is_some() {
            let step = async { sftp.metadata(tmp.clone()).await.map_err(|e| map_err(&format!("임시 파일 {tmp}"), e)) };
            stop.or(step).await?; // the new file must be there before the old one goes
            // the old file has to go first. Not cancellable: it would be lost.
            sftp.remove_file(dest).await.map_err(|e| map_err(&format!("덮어쓰기 {}", j.dest), e))?;
            // from here on the temporary file is the only copy: keep it if the rename fails
            *pr.leftover = None;
            sftp.rename(tmp.clone(), dest).await.map_err(|e| map_err(&format!("이름 바꾸기 (내용은 {tmp}에 있음)"), e))?;
        } else {
            stop.or(async { sftp.rename(tmp, dest).await.map_err(|e| map_err("이름 바꾸기", e)) }).await?;
        }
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
        assert_eq!(part_name("/home/u/a.iso", '/'), "/home/u/.a.iso.tacpart");
        assert_eq!(perm_string(0o755, true, false), "drwxr-xr-x");
    }
}

/// Uploads against an in-memory SFTP server with the habits of servers other than OpenSSH. It has no SETSTAT: changing
/// mode or owner by name is a mistake (somebody could swap the file), and the tests notice.
#[cfg(test)]
mod other_servers {
    use super::*;
    use russh_sftp::protocol::{Attrs, Data, File, Handle, Name, SftpHandle, Status, StatusCode};

    #[derive(Clone, Copy, Default)]
    struct Habits {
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
        home_of_root: bool,
        /// somebody deletes the temporary file at the end
        loses_part: bool,
        /// the target of a link disappears as soon as the link was read
        target_vanishes: bool,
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
    }
    fn node(mode: u32, uid: u32, data: &str) -> Node {
        Node { mode, uid, gid: uid, data: data.into() }
    }

    type Files = Arc<PMutex<HashMap<String, Node>>>;

    struct Server {
        files: Files,
        h: Habits,
    }

    impl Server {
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
        async fn open(&mut self, id: u32, path: String, flags: OpenFlags, attrs: FileAttributes) -> Result<Handle, StatusCode> {
            let mut files = self.files.lock();
            assert!(flags.contains(OpenFlags::EXCLUDE), "uploads only write to files they made");
            if files.contains_key(&path) {
                return Err(StatusCode::Failure);
            }
            let mode = self.h.fixed_mode.or(attrs.permissions).unwrap_or(0o644);
            files.insert(path.clone(), node(FILE | mode, ME, ""));
            Ok(Handle { id, handle: SftpHandle::from(&path) })
        }
        async fn close(&mut self, id: u32, h: SftpHandle) -> Result<Status, StatusCode> {
            if self.h.loses_part {
                self.files.lock().remove(&name(&h));
            }
            ok(id)
        }
        async fn write(&mut self, id: u32, h: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
            let mut files = self.files.lock();
            let f = &mut files.get_mut(&name(&h)).ok_or(StatusCode::Failure)?.data;
            f.resize(f.len().max(offset as usize + data.len()), 0);
            f[offset as usize..offset as usize + data.len()].copy_from_slice(&data);
            ok(id)
        }
        async fn read(&mut self, _: u32, _: SftpHandle, _: u64, _: u32) -> Result<Data, StatusCode> {
            Err(StatusCode::Eof)
        }
        async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
            self.attrs(id, &path, true)
        }
        async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
            if self.h.no_lstat {
                return Err(StatusCode::OpUnsupported);
            }
            self.attrs(id, &path, false)
        }
        async fn readlink(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
            let mut files = self.files.lock();
            let to = String::from_utf8(files.get(&path).ok_or(StatusCode::NoSuchFile)?.data.clone()).unwrap();
            if self.h.target_vanishes {
                files.remove(&to);
            }
            Ok(Name { id, files: vec![File::dummy(to)] })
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
        async fn mkdir(&mut self, id: u32, path: String, _: FileAttributes) -> Result<Status, StatusCode> {
            self.files.lock().insert(path, node(DIR | 0o755, ME, ""));
            ok(id)
        }
        async fn remove(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
            if self.h.refuses_remove && path.ends_with(".tacpart") {
                return Err(StatusCode::PermissionDenied);
            }
            self.files.lock().remove(&path).ok_or(StatusCode::NoSuchFile)?;
            ok(id)
        }
        async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, StatusCode> {
            let mut files = self.files.lock();
            if files.contains_key(&to) {
                return Err(StatusCode::Failure);
            }
            let f = files.remove(&from).ok_or(StatusCode::NoSuchFile)?;
            files.insert(to, f);
            ok(id)
        }
    }

    /// Uploads "new" (or a folder) to `dest` on a server that holds `start`. Returns the result and what is there after.
    async fn run(h: Habits, start: &[(&str, Node)], dest: &str, is_dir: bool) -> (CmdResult<()>, HashMap<String, Node>) {
        let files: Files = Arc::new(PMutex::new(start.iter().map(|(p, n)| (p.to_string(), n.clone())).collect()));
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, Server { files: files.clone(), h }).await;
        let sftp = SftpSession::new(here).await.unwrap();
        let src = std::env::temp_dir().join(format!("tac-up-{}", uuid::Uuid::new_v4()));
        std::fs::write(&src, "new").unwrap();
        let j = Job { src: src.to_string_lossy().into(), dest: dest.into(), size: 3, is_dir };
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let ch = Channel::new(|_| Ok(()));
        let mut leftover = None;
        let mut pr = Progress { ch: &ch, total: 3, done: 0, start: Instant::now(), last_emit: Instant::now(), leftover: &mut leftover };
        let me = if h.home_of_root { 0 } else { ME };
        let r = upload_job(&sftp, Some(me), &j, true, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await;
        std::fs::remove_file(src).unwrap();
        let files = files.lock().clone();
        if r.is_ok() {
            assert!(!files.keys().any(|k| k.ends_with(".tacpart")), "temporary file left: {:?}", files.keys());
        }
        (r, files)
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
        // neither setstat nor remove: overwriting works, with the private mode
        let h = Habits { refuses_setstat: true, refuses_remove: true, ..d() };
        assert_eq!(upload(h, Some(0o644)).await.1, Some(("new".into(), 0o600)));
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

    #[tokio::test]
    async fn only_links_of_root_and_the_user_are_followed() {
        let d = Habits::default;
        let start = |owner| [("/f", node(LINK | 0o777, owner, "/real")), ("/real", node(FILE | 0o644, ME, "old"))];
        for (h, owner) in [(d(), ME), (d(), 0), (Habits { home_of_root: true, ..d() }, ME)] {
            let (r, files) = run(h, &start(owner), "/f", false).await;
            r.unwrap();
            assert_eq!((&files["/real"].data[..], files["/f"].mode), (&b"new"[..], LINK | 0o777));
        }
        // made by somebody else, or by an unknown user; to a file, to nothing, to a folder
        for (h, s) in [(d(), start(OTHER)), (Habits { home_of_root: true, ..d() }, start(OTHER)), (Habits { no_uids: true, ..d() }, start(ME))] {
            for keep in [2, 1] {
                let (r, files) = run(h, &s[..keep], "/f", false).await;
                assert_eq!(r.unwrap_err().code, "UNSAFE_LINK");
                assert_eq!(files.len(), keep, "nothing was written: {files:?}");
            }
        }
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

    #[tokio::test]
    async fn the_old_file_stays_if_the_new_one_is_gone() {
        let (r, f) = upload(Habits { loses_part: true, ..Default::default() }, Some(0o644)).await;
        assert_eq!(r.unwrap_err().code, "NOT_FOUND");
        assert_eq!(f, Some(("old".into(), 0o644)));
    }
}
