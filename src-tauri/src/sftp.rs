//! SFTP file manager core.
//!
//! An SFTP view uses its own SSH connection (not the terminal's), so a large transfer
//! never delays keystrokes in the terminal tab it was opened from.

use crate::local::{self, exact};
use crate::remote::{is_link, rjoin, Folder, OpenFile, Reader, Remote, CHANGED, MAX_ENTRIES, NOT_IN_CHARSET, NOT_OUR_LINK, TYPE_BITS};
use crate::ssh::{self, CmdError, CmdResult, ConnectRequest, PaneEvent};
use crate::AppState;
use futures_util::future::join_all;
use parking_lot::Mutex as PMutex;
use russh::ChannelMsg;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::ipc::Channel;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::RwLock;

pub struct SftpConn {
    r: Remote,
    handle: ssh::SshHandle,
    /// the server's host key, to tell the same file in two tabs (also if one says "localhost" and one "127.0.0.1")
    server: String,
    /// `server` and who is logged in there
    account: String,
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
    agreed: PMutex<HashMap<&'static str, String>>,
    /// held while a question is open: two transfers in one tab do not ask the same thing twice
    asking: tokio::sync::Mutex<()>,
}

impl Consent {
    fn new(events: Channel<PaneEvent>, questions: Arc<ssh::Questions>) -> Self {
        Self { events, questions, closing: AtomicBool::new(false), agreed: Default::default(), asking: Default::default() }
    }

    /// `words`: how the user interface puts the question.
    async fn get(&self, topic: &'static str, path: &str, words: &'static str) -> CmdResult<String> {
        let _one = self.asking.lock().await;
        if let Some(answer) = self.agreed.lock().get(topic) {
            return Ok(answer.clone());
        }
        let stop = Stop { cancel: &self.closing, closing: &self.closing };
        let answer = stop.or(async { self.questions.ask(&self.events, words, path).await.ok_or_else(cancelled) }).await?;
        self.agreed.lock().insert(topic, answer.clone());
        Ok(answer)
    }

    fn has(&self, topic: &str) -> bool {
        self.agreed.lock().contains_key(topic)
    }

    /// Before something is written or deleted in a folder that somebody else could exchange at any moment, on a server
    /// where TAC cannot hold on to it. The user may take minutes to answer, so the folder is looked at again.
    async fn folder(&self, r: &Remote, folder: &Folder) -> CmdResult<()> {
        if !r.unguarded(folder) {
            return Ok(());
        }
        // Another real folder in its place looks like this one, but not like one of the same time. Somebody who may only
        // move folders around cannot change that. (Whoever puts a file into it does: then the user has to try again.)
        let marks = async || r.stat(&folder.path).await.ok().map(|md| (md.uid, md.gid, md.permissions, md.mtime));
        let before = if self.has(FOLDER) { None } else { Some(marks().await) };
        self.get(FOLDER, &folder.path, if folder.unknown { "folderUnknown" } else { FOLDER }).await?;
        r.still_there(folder).await.map_err(|e| map_err("폴더 확인", e))?;
        if before.is_some() && before != Some(marks().await) {
            let e = format!("{}: 답을 기다리는 동안 이 폴더의 내용이 바뀌었습니다. 새로 고침해서 확인한 뒤 다시 시도하세요", folder.path);
            return Err(CmdError::new("CHANGED", e));
        }
        Ok(())
    }
}

/// Topics of questions, see `ui.question`.
const FOLDER: &str = "folder";
const ACL: &str = "acl";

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
    /// half-written files that could not be deleted because the connection was gone, by account: the next connection
    /// to it does that
    orphans: Arc<PMutex<HashMap<String, Vec<String>>>>,
}

impl SftpConns {
    fn get(&self, id: &str) -> CmdResult<Arc<SftpConn>> {
        self.map.lock().get(id).cloned().ok_or_else(|| CmdError::new("NOT_CONNECTED", "SFTP 연결이 없습니다. 다시 연결하세요."))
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
    let t = if is_link {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    };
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
/// like "exe.pdf". The user interface has the same list (`plain` in api.ts). Not U+200C and U+200D: Persian words and
/// emoji are made with them.
pub fn misleading(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}')
}

/// "CON", "con.txt", "COM1 .log": Windows means a device by it, not a file. The small digits count as well.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).and_then(|n| n.parse::<char>().ok());
    matches!(&stem[..], "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || port.is_some_and(|c| matches!(c, '1'..='9' | '¹' | '²' | '³'))
}

/// Reject remote names that would escape the target local folder or are invalid on Windows.
pub fn safe_local_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!("안전하지 않은 파일 이름: {name:?}"));
    }
    let mut n: String = name.chars().map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || misleading(c) { '_' } else { c }).collect();
    // Windows strips trailing dots/spaces
    if n.ends_with('.') || n.ends_with(' ') {
        n.pop();
        n.push('_');
    }
    if is_device(&n) {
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
    /// "utf-8" | "euc-kr"
    pub encoding: &'static str,
    /// the password was right but could not be stored
    pub warning: Option<String>,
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
        let conn = Arc::new(conn);
        state.sftp.map.lock().insert(sftp_id.clone(), conn.clone());
        let orphans = state.sftp.orphans.clone();
        let old = orphans.lock().remove(&conn.account).unwrap_or_default();
        if !old.is_empty() {
            tokio::spawn(async move {
                for p in old {
                    match conn.r.remove_file(&p).await {
                        Ok(()) => {}
                        Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {}
                        // the server refuses: the end of the next transfer tries again, and tells the user
                        Err(SftpError::Status(_)) => conn.r.lost.lock().push(p),
                        Err(_) => orphans.lock().entry(conn.account.clone()).or_default().push(p), // gone again
                    }
                }
            });
        }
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
    let warning = ssh::maybe_save_password(state, &resolved, req);
    let failed = |code, text| CmdError::new(code, ssh::with_warning(text, &warning));
    let mut ch = handle.channel_open_session().await.map_err(|e| failed("CHANNEL_FAILED", format!("SFTP 채널을 열 수 없습니다: {e}")))?;
    ch.request_subsystem(true, "sftp").await.map_err(|e| failed("CHANNEL_FAILED", format!("SFTP 서브시스템 요청 실패: {e}")))?;
    // Some servers refuse without closing the channel: without a look at the answer, nobody would hear of it for long.
    let answer = async {
        loop {
            match ch.wait().await {
                Some(ChannelMsg::Success) => return true,
                None | Some(ChannelMsg::Failure | ChannelMsg::Eof | ChannelMsg::Close) => return false,
                _ => {}
            }
        }
    };
    if let Ok(false) = tokio::time::timeout(Duration::from_secs(REPLY_TIMEOUT_SECS), answer).await {
        return Err(failed("CHANNEL_FAILED", "이 서버는 SFTP를 허락하지 않습니다".into()));
    }
    let r = Remote::new(ch.into_stream(), REPLY_TIMEOUT_SECS, resolved.charset).await.map_err(|e| failed("SFTP_ERROR", format!("SFTP 초기화 실패: {e}")))?;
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
    let account = format!("{} {server}", resolved.username);
    let conn = SftpConn {
        r,
        handle,
        server,
        account,
        lister: Default::default(),
        seen: Default::default(),
        busy: Default::default(),
        consent: Consent::new(on_event, state.questions.clone()),
    };
    Ok((conn, SftpOpenResult { home, start, host: resolved.host, username: resolved.username, encoding: resolved.charset.id(), warning }))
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
    let shutting: Vec<_> = conns
        .into_iter()
        .map(|c| {
            tokio::spawn({
                let finishing = state.sftp.finishing.clone();
                async move { shut(&c, &finishing).await }
            })
        })
        .collect();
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
    let mut all = Vec::new();
    for p in &paths {
        let (f, name) = c.check(c.split("삭제", p).await)?;
        all.push((Arc::new(f), name));
    }
    c.check(remove_entries(&c.r, &c.consent, &all).await)
}

async fn remove_entries(r: &Remote, consent: &Consent, all: &[(Arc<Folder>, &str)]) -> CmdResult<()> {
    // everything that may need a question first: "no" must not come after half of it is gone
    for (f, name) in all {
        survey(r, consent, f, name).await?;
    }
    for (f, name) in all {
        remove_entry(r, consent, f.clone(), name).await?;
    }
    Ok(())
}

/// Looks through a folder that is going to be deleted for one that somebody else could exchange. That can be deep inside
/// although the folders around it are safe.
async fn survey(r: &Remote, consent: &Consent, folder: &Arc<Folder>, name: &str) -> CmdResult<()> {
    if consent.has(FOLDER) || r.can_hold().await.map_err(|e| map_err("삭제", e))? {
        return Ok(());
    }
    let md = r.lstat(&folder.join(name)).await.map_err(|e| map_err("삭제", e))?;
    let mut todo = vec![(folder.clone(), name.to_string(), md)];
    while let Some((outer, name, md)) = todo.pop() {
        if !md.file_type().is_dir() {
            continue;
        }
        let err = |e| map_err(&format!("삭제 {}", outer.show(&name)), e);
        let inner = Arc::new(r.enter(&outer, &name, md).await.map_err(err)?);
        if r.unguarded(&inner) {
            return consent.folder(r, &inner).await; // that counts for all of them
        }
        for (n, md) in r.list(inner.at()).await.map_err(err)? {
            todo.push((inner.clone(), n, md));
        }
    }
    Ok(())
}

/// Deletes a file, a link or a folder with everything in it. Links are deleted, never followed: not even one that
/// somebody puts in the place of a folder after we have seen that it is a folder.
async fn remove_entry(r: &Remote, consent: &Consent, folder: Arc<Folder>, name: &str) -> CmdResult<()> {
    let md = r.lstat(&folder.join(name)).await.map_err(|e| map_err("삭제", e))?;
    r.still_there(&folder).await.map_err(|e| map_err("삭제", e))?;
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
    let mut stack = vec![Step::Empty(folder, name.to_string(), md)];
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
        if r.unguarded(&inner) && !consent.has(FOLDER) {
            // `survey` did not see it, or we may not even look into it
            let e = format!("{op}: 다른 사용자가 바꿀 수 있는 폴더인데 붙잡아 둘 수 없어서 지우지 않았습니다. 이 폴더보다 먼저 지운 것이 있을 수 있습니다");
            return Err(CmdError::new("CHANGED", e));
        }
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
                r.still_there(&inner).await.map_err(|e| map_err(&op, e))?;
                r.remove_file(&inner.join(&n)).await.map_err(|e| map_err(&format!("파일 삭제 {}", inner.show(&n)), e))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- local ops

pub fn local_list(path: &str) -> CmdResult<Vec<Entry>> {
    let rd = std::fs::read_dir(exact(path)).map_err(|e| map_err("로컬 목록 읽기", e))?;
    let mut out = Vec::new();
    for e in rd {
        let e = e.map_err(|e| map_err("로컬 목록 읽기", e))?; // half a list looks like a whole one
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
            path: Path::new(path).join(e.file_name()).to_string_lossy().to_string(),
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
        (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).filter(|d| Path::new(d).exists()).collect()
    }
    #[cfg(not(windows))]
    {
        vec!["/".into()]
    }
}

pub fn local_remove(paths: Vec<String>) -> CmdResult<()> {
    for p in paths {
        let pb = exact(&p);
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
    /// Nothing had this name when the transfer began. What turns up later was in no question to the user.
    new: bool,
    /// The time of the last change to the file on the server, and when the server said so (see `receive`).
    seen: Option<(Option<u32>, Instant)>,
}

/// Something that could not be transferred. One unreadable file must not stop a whole folder.
struct Failure {
    file: String,
    error: CmdError,
}

/// Errors that end the transfer: the user stopped it, the server is gone, the disk is full or a file was left broken.
fn is_final(e: &CmdError) -> bool {
    matches!(e.code, "CANCELLED" | "NOT_CONNECTED" | "WRITE_FAILED" | "HALF_WRITTEN" | "OLD_KEPT")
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
    /// What this transfer has been through, and where that came from. For a download: the place on this PC (see
    /// `place`) and the path on the server. For an upload: the name without what some servers ignore (see `folded`),
    /// and the exact one.
    landed: HashMap<PathBuf, String>,
}

/// A name that a transfer made for itself. Nothing is lost when it is deleted: as soon as it is (or may be) the only
/// name of something that the user wants to keep, it must no longer be in `Progress::leftover`.
#[derive(Clone)]
struct Leftover {
    folder: Arc<Folder>,
    name: String,
}

impl Leftover {
    /// If it is still there afterwards, the user has to know. With the connection gone, the next one gets to do it.
    async fn remove(&self, r: &Remote, ch: &Channel<TransferEvent>) {
        let at = self.folder.join(&self.name);
        let text = match r.remove_file(&at).await {
            Ok(()) => return,
            // most often it was never made; not every server says so in the same way
            Err(SftpError::Status(_)) if matches!(r.stat(&at).await, Err(SftpError::Status(s)) if s.status_code != StatusCode::PermissionDenied) => return,
            Err(e @ SftpError::Status(_)) => format!("임시 파일을 지우지 못했습니다. 직접 지우세요 ({e})"),
            Err(_) => {
                r.lost.lock().push(self.folder.show(&self.name));
                "연결이 끊어져 임시 파일이 남아 있을 수 있습니다. 이 서버에 다시 연결하면 지웁니다. TAC를 껐다 켰으면 직접 지우세요".to_string()
            }
        };
        let _ = ch.send(TransferEvent::Note { file: self.folder.show(&self.name), text });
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
        let mut pr =
            Progress { ch: &on_event, total, done: 0, start, last_emit: Instant::now(), leftover: &mut leftover, unmarked: false, landed: HashMap::new() };

        // 2) run
        let mut up = Uploads {
            r: &c.r,
            server: &c.server,
            conns: &state.sftp,
            stop: &stop,
            folders: HashMap::new(),
            start: Vec::new(),
            shell: Shell::Ssh(&c),
            consent: &c.consent,
        };
        if upload {
            c.check(up.what_is_new(&mut jobs).await)?;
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
        let inside = |d: &str, j: &Job| j.dest != *d && Path::new(&j.dest).starts_with(d);
        for (i, j) in jobs.iter().enumerate() {
            if stop.requested() {
                return Err(cancelled());
            }
            if dead.iter().any(|d| inside(d, j)) {
                pr.done += j.size;
                continue;
            }
            let before = pr.done;
            if upload {
                up.forget_folders(j);
            }
            let r = c.check(if upload { up.job(j, &mut pr).await } else { download_job(&c.r, j, &stop, &mut pr).await });
            match r {
                Ok(()) => {}
                Err(mut e) if is_final(&e) => {
                    let rest = jobs[i + 1..].iter().filter(|j| !j.is_dir).count();
                    if rest > 0 && e.code != "CANCELLED" {
                        e.message += &format!(" 남은 파일 {rest}개는 옮기지 않았습니다.");
                    }
                    return Err(e);
                }
                Err(mut error) => {
                    let lost = jobs[i + 1..].iter().filter(|other| j.is_dir && !other.is_dir && inside(&j.dest, other)).count();
                    if lost > 0 {
                        error.message += &format!(". 이 폴더 안의 파일 {lost}개도 옮기지 않았습니다");
                    }
                    for tmp in pr.leftover.clone() {
                        stop.or(async {
                            tmp.remove(&c.r, &on_event).await;
                            Ok(())
                        })
                        .await?;
                        // cancelled: deleted below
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
    let (ch, orphans) = (on_event.clone(), state.sftp.orphans.clone());
    let cleanup = tokio::spawn(async move {
        for tmp in leftover {
            tmp.remove(&c.r, &ch).await;
        }
        let mut lost = std::mem::take(&mut *c.r.lost.lock());
        // the connection before may have given up on its own only after this one was there
        lost.extend(orphans.lock().remove(&c.account).unwrap_or_default());
        for p in lost {
            match c.r.remove_file(&p).await {
                Ok(()) => {}
                Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {}
                Err(e @ SftpError::Status(_)) => {
                    let _ = ch.send(TransferEvent::Note { file: p, text: format!("임시 파일을 지우지 못했습니다. 직접 지우세요 ({e})") });
                }
                Err(_) => orphans.lock().entry(c.account.clone()).or_default().push(p),
            }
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
            let _ = on_event.send(TransferEvent::Finished { ok: false, cancelled, error: Some(e.message.clone()), bytes: 0, seconds: secs });
            Err(e)
        }
    }
}

fn link_reason(leads_somewhere: bool) -> &'static str {
    if leads_somewhere {
        "심볼릭 링크 폴더는 따라가지 않음"
    } else {
        "심볼릭 링크가 가리키는 파일이 없거나 열 수 없음"
    }
}

fn plan_local(it: &TransferItem, jobs: &mut Vec<Job>, failures: &mut Vec<Failure>, ev: &Channel<TransferEvent>) {
    let overwrite = it.overwrite;
    let root = PathBuf::from(&it.src);
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut stack = vec![(root, rjoin(&it.dest_dir, &name))];
    while let Some((p, dest)) = stack.pop() {
        let file = p.to_string_lossy().to_string();
        let md = match exact(&p).symlink_metadata() {
            Ok(md) => md,
            Err(e) => {
                failures.push(Failure { error: map_err(&file, e), file });
                continue;
            }
        };
        if md.file_type().is_symlink() {
            match exact(&p).metadata() {
                Ok(t) if t.is_file() => jobs.push(Job { src: file, dest, size: t.len(), is_dir: false, overwrite, new: false, seen: None }),
                t => {
                    let _ = ev.send(TransferEvent::Skipped { file, reason: link_reason(t.is_ok()).into() });
                }
            }
        } else if md.is_dir() {
            let children: Result<Vec<_>, _> = std::fs::read_dir(exact(&p)).and_then(|rd| rd.collect());
            let mut children = match children {
                Ok(children) => children,
                Err(e) => {
                    failures.push(Failure { error: map_err(&format!("폴더 읽기 {file}"), e), file });
                    continue;
                }
            };
            jobs.push(Job { src: file, dest: dest.clone(), size: 0, is_dir: true, overwrite, new: false, seen: None });
            children.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
            for e in children {
                match e.file_name().to_str() {
                    Some(n) => stack.push((p.join(n), rjoin(&dest, n))),
                    // with the broken part replaced it would be another name, over there and in every message
                    None => {
                        let file = e.path().to_string_lossy().to_string();
                        let error = CmdError::new("BAD_NAME", format!("{file}: 이름에 글자가 아닌 것이 있어 옮길 수 없습니다"));
                        failures.push(Failure { file, error });
                    }
                }
            }
        } else {
            jobs.push(Job { src: file, dest, size: md.len(), is_dir: false, overwrite, new: false, seen: None });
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
                Ok(t) if t.file_type().is_file() => jobs.push(Job {
                    src: p,
                    new: exact(&dest).symlink_metadata().is_err(),
                    dest: dest.to_string_lossy().into(),
                    size: t.size.unwrap_or(0),
                    is_dir: false,
                    overwrite,
                    seen: Some((t.mtime, Instant::now())),
                }),
                t => {
                    let _ = ev.send(TransferEvent::Skipped { file: p, reason: link_reason(t.is_ok()).into() });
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
            jobs.push(Job { src: p.clone(), dest: dest.to_string_lossy().into(), size: 0, is_dir: true, overwrite, new: false, seen: None });
            let mut kids = Vec::new();
            for (n, _) in rd {
                match safe_local_name(&n) {
                    Ok(ln) => kids.push((rjoin(&p, &n), dest.join(ln))),
                    // not "skipped": nobody chose to leave it out, and it is missing
                    Err(m) => failures.push(Failure { file: rjoin(&p, &n), error: CmdError::new("UNSAFE_NAME", m) }),
                }
            }
            kids.sort_by(|a, b| b.0.cmp(&a.0));
            stack.extend(kids);
        } else if ft.is_file() {
            jobs.push(Job {
                src: p,
                new: exact(&dest).symlink_metadata().is_err(),
                dest: dest.to_string_lossy().into(),
                size: lmd.size.unwrap_or(0),
                is_dir: false,
                overwrite,
                seen: Some((lmd.mtime, Instant::now())),
            });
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

/// Another program made a file of this name after the user was asked. It is left alone.
fn turned_up(op: &str) -> CmdError {
    CmdError::new("EXISTS", format!("{op}: 처음에 보이지 않던 같은 이름의 파일이 있습니다. 덮어쓰지 않았습니다"))
}

/// The path as a server may see it that tells neither upper from lower case nor the two ways to write Korean (macOS
/// writes each syllable in its parts). Two paths that are the same like this can be two files or one.
fn folded(path: &str) -> PathBuf {
    let mut out = String::with_capacity(path.len());
    for c in path.chars().flat_map(char::to_lowercase) {
        let last = out.chars().next_back().map_or(0, u32::from);
        let whole = match (last, u32::from(c)) {
            (l @ 0x1100..=0x1112, v @ 0x1161..=0x1175) => Some(0xac00 + ((l - 0x1100) * 21 + v - 0x1161) * 28),
            (s @ 0xac00..=0xd7a3, t @ 0x11a8..=0x11c2) if (s - 0xac00) % 28 == 0 => Some(s + t - 0x11a7),
            _ => None,
        };
        match whole.and_then(char::from_u32) {
            Some(syllable) => {
                out.pop();
                out.push(syllable);
            }
            None => out.push(c),
        }
    }
    out.into()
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

/// File systems on which `ls` shows every list there is. Others have lists that it does not know: NFS and Windows
/// shares keep theirs on the other computer, and FUSE can be anything. A new kind that is missing here only costs a
/// question.
const PLAIN_LISTS: [&str; 23] = [
    "bcachefs", "btrfs", "ceph", "ecryptfs", "exfat", "ext2", "ext3", "ext4", "f2fs", "gfs2", "hfsplus", "jfs", "lustre", "msdos", "nilfs2", "ocfs2",
    "overlay", "ramfs", "reiserfs", "tmpfs", "ubifs", "vfat", "xfs",
];

/// Reads a line such as "-rw-r-----+ ext4": the character behind the mode is a "+" if there is a list ("." is only an
/// SELinux label, "@" on macOS hides whether there is a list), then comes the file system. Only BSD, macOS and the like
/// do not tell it, and their `ls` knows the lists of all their file systems; Linux says "unknown" (see `LISTER`).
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

    /// Whoever agrees to replace a folder agrees to replace what is in it at that time. The names on top were in the
    /// question themselves. A folder that cannot be listed counts as before: everything in it may be replaced.
    async fn what_is_new(&self, jobs: &mut [Job]) -> CmdResult<()> {
        let mut known: HashMap<String, Option<HashSet<PathBuf>>> = HashMap::new();
        let mut order: Vec<(usize, usize)> = jobs.iter().enumerate().filter(|(_, j)| j.overwrite).map(|(i, j)| (j.dest.matches('/').count(), i)).collect();
        order.sort_unstable();
        // One level after the other: a folder that is new has nothing in it, so nobody has to ask.
        for level in order.chunk_by(|a, b| a.0 == b.0) {
            let mut there = Vec::new();
            for (_, i) in level {
                let j = &mut jobs[*i];
                let name = folded(j.dest.rsplit('/').next().unwrap_or(""));
                let shown = name.to_string_lossy();
                // A name that only looks new must not count as new: servers have more ways to write other letters (é), and
                // some leave names with a dot in front out of their lists.
                let sure = !shown.starts_with('.') && shown.chars().all(|c| c.is_ascii() || ('가'..='힣').contains(&c));
                j.new = sure && known.get(parent(&j.dest)).is_some_and(|l| l.as_ref().is_some_and(|l| !l.contains(&name)));
                if j.is_dir && j.new {
                    known.insert(j.dest.clone(), Some(HashSet::new()));
                } else if j.is_dir {
                    there.push(j.dest.clone());
                }
            }
            for some in there.chunks(8) {
                let lists = self.stop.or(async { Ok(join_all(some.iter().map(|d| self.r.list(d))).await) }).await?;
                for (d, list) in some.iter().zip(lists) {
                    let list = match list {
                        Ok(l) => Some(l.iter().map(|(n, _)| folded(n)).collect()),
                        Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Some(HashSet::new()),
                        // refused, too long, or a name that this server cannot have: that folder fails or not when its turn comes
                        Err(SftpError::Status(_) | SftpError::Limited(_) | SftpError::UnexpectedBehavior(_)) => None,
                        Err(e) => return Err(map_err(&format!("폴더 읽기 {d}"), e)),
                    };
                    known.insert(d.clone(), list);
                }
            }
        }
        Ok(())
    }

    async fn job(&mut self, j: &Job, pr: &mut Progress<'_>) -> CmdResult<()> {
        let op = format!("{} {}", if j.is_dir { "폴더 만들기" } else { "업로드" }, j.dest);
        let folder = self.folders.get(parent(&j.dest)).cloned().ok_or_else(|| CmdError::new("NOT_FOUND", format!("{op}: 폴더가 없습니다")))?;
        let name = j.dest.rsplit('/').next().unwrap_or("").to_string();
        let at = folder.join(&name);
        // both at once: on a slow link every round trip counts when a folder has many small files
        let (stat, link) = self.stop.or(async { Ok(tokio::join!(self.r.stat(&at), self.r.lstat(&at))) }).await?;
        let there = match (&stat, &link) {
            (Ok(m), _) if m.file_type().is_dir() => Existing::Dir,
            (Ok(_), _) => Existing::File,
            // One question was refused, but the other answer says that something is there.
            (Err(_), Ok(l)) if !is_link(l) => {
                if l.file_type().is_dir() {
                    Existing::Dir
                } else {
                    Existing::File
                }
            }
            // Or "you may not know", as on a server that only takes files. Then the file gets its name in a way that
            // fails if there is one already.
            (Err(_), _) => Existing::None,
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
        if matches!(there, Existing::File) {
            if let Some(first) = pr.landed.get(&folded(&j.dest)).filter(|first| **first != j.dest) {
                if !self.stop.or(self.both_there(&op, first, &j.dest)).await? {
                    // whatever the user agreed to replace, it was not a file of this upload
                    let text = format!("{op}: 이 서버에서는 방금 올린 {first} 파일과 이름이 같아져 올리지 않았습니다. 다른 폴더에 따로 올리세요");
                    return Err(CmdError::new("SAME_NAME", text));
                }
            }
            if !j.overwrite {
                skip_existing(j, pr);
                return Ok(());
            }
            if j.new {
                return Err(turned_up(&op));
            }
        }
        let to = self.stop.or(real_dest(self.r, folder, name, stat.ok(), link)).await?;
        self.stop.or(self.consent.folder(self.r, &to.folder)).await?; // a link may have led somewhere else
        self.file(j, to, pr).await?;
        pr.landed.entry(folded(&j.dest)).or_insert_with(|| j.dest.clone());
        let _ = pr.ch.send(TransferEvent::FileDone { file: j.dest.clone() });
        Ok(())
    }

    /// Are these two files on the server, or is it one that answers to both names? macOS, Windows and some drives do not
    /// tell upper from lower case. Their lists of a folder show the one name that there is.
    async fn both_there(&self, op: &str, a: &str, b: &str) -> CmdResult<bool> {
        let Some((x, y)) = a.split('/').zip(b.split('/')).find(|(x, y)| x != y) else { return Ok(false) };
        let same = a.split('/').zip(b.split('/')).take_while(|(x, y)| x == y).fold(String::new(), |at, (x, _)| at + x + "/");
        let at = if same.is_empty() { "." } else { &same };
        let list = self.r.list(at).await.map_err(|e| map_err(&format!("{op}: 폴더 읽기 {at}"), e))?;
        Ok([x, y].iter().all(|n| list.iter().any(|(name, _)| name == n)))
    }

    /// Makes the folder `name` if there is none.
    async fn dir(&self, op: &str, folder: Arc<Folder>, name: String, link: Result<FileAttributes, SftpError>) -> CmdResult<Folder> {
        let (r, err) = (self.r, |e| map_err(op, e));
        let md = match link {
            Ok(md) if is_link(&md) => {
                let to = real_dest(r, folder, name, None, Ok(md)).await?;
                if to.name == "." {
                    return r.folder_through_link(&to.folder.path).await.map_err(err);
                    // "/" is in no other folder
                }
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
        let other_owner = AtomicBool::new(false);
        let op = if real == j.dest { format!("업로드 {real}") } else { format!("업로드 {} (실제 위치 {real})", j.dest) };
        let err = |e: SftpError| map_err(&op, e);
        let mut src = tokio::fs::File::open(exact(&j.src)).await.map_err(|e| map_err(&j.src, e))?;
        let tmp_name = new_part_name(&to.name, '/');
        let tmp = folder.join(&tmp_name);

        *pr.leftover = vec![Leftover { folder: folder.clone(), name: tmp_name.clone() }]; // deleted unless we get to the end
        let refused = AtomicBool::new(false);
        let create = async |mode| {
            let file = create_remote(r, &tmp, mode).await;
            refused.store(matches!(file, Err(SftpError::Status(_))), Ordering::SeqCst);
            file.map_err(err)
        };
        let prepare = async {
            if let Some(old) = &to.old {
                if old.permissions.is_some_and(|p| !matches!(p & TYPE_BITS, 0 | 0o100000)) {
                    return Err(CmdError::new("EXISTS", format!("{op}: 일반 파일이 아니라서 덮어쓰지 않습니다")));
                }
                refuse_shared(r, folder, old, &op).await?;
            }
            r.still_there(folder).await.map_err(err)?;
            let Some(old) = &to.old else {
                return Ok((create(None).await?, How::New, Acl::No));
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
            let keep = async |acl| match acl {
                Acl::No => Ok(false),
                Acl::Yes => Ok(true),
                // Nobody can tell. If the server can copy by itself, or a lost list would widen the rights, there is
                // nothing to think about; otherwise it is twice the time against a list that may be there.
                Acl::Unknown if writable && r.copies || may_widen(mode) => Ok(true),
                Acl::Unknown => {
                    let answer = self.consent.get(ACL, &real, ACL).await?;
                    r.still_there(folder).await.map_err(err)?;
                    CmdResult::Ok(answer != "replace")
                }
            };
            let into = keep(acl).await?;
            // From the start nobody may open it who may not read the old one. Not simply private: some servers never
            // change a mode again.
            let first = if acl == Acl::No { safe_mode(mode, false) } else { 0o600 };
            let file = create(old.permissions.map(|_| first)).await?;
            let (acl, into) = if acl == Acl::No {
                // A folder can have a list that every new file in it gets. The old file has none, so it stays.
                let acl = self.shell.acl(&folder.show(&tmp_name)).await;
                (acl, keep(acl).await?)
            } else {
                (acl, into)
            };
            if !into {
                let (file, owner_kept) = create_replacement(r, &tmp, file, old, &op).await?;
                other_owner.store(!owner_kept, Ordering::SeqCst);
                return Ok((file, How::Swap, acl));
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
        let prepared = stop.or(prepare).await;
        if refused.load(Ordering::SeqCst) {
            pr.leftover.clear(); // there is no temporary file that could be left
        }
        let (file, how, acl) = prepared?;
        stop.or(async { r.still_there(folder).await.map_err(err) }).await?; // nothing has been sent so far
        let again = how == How::Into && !r.copies;
        if again {
            pr.total += j.size; // the data goes over the network twice
        }
        let sent = stop
            .or(async {
                let sent = send_whole(&mut src, r, &file, &tmp, j, &op, pr, stop).await?;
                Ok((sent, file))
            })
            .await;
        let (sent, file) = match sent {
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
                    let renamed = if r.syncs() {
                        // it is on the disk already, whatever the server says to CLOSE
                        tokio::join!(file.close(), r.rename(&tmp, &at)).1
                    } else {
                        file.close().await.map_err(|e| write_err(&op, e))?;
                        r.rename(&tmp, &at).await
                    };
                    let e = match renamed {
                        Ok(()) => return Ok(()),
                        Err(e @ SftpError::Status(_)) => e,
                        Err(e) => return Err(err(e)), // no answer: it may have worked
                    };
                    let there = match r.lstat(&at).await {
                        Err(SftpError::Status(_)) => r.stat(&at).await, // not every server knows LSTAT
                        md => md,
                    };
                    match there {
                        Ok(_) => return Err(turned_up(&op)),
                        Err(SftpError::Status(s)) if s.status_code != StatusCode::PermissionDenied => {}
                        Err(SftpError::Status(_)) => {
                            let text = format!("{op}: 같은 이름이 이미 있는지 서버가 알려 주지 않고, 새 파일에 그 이름을 주는 것도 거절했습니다 ({e})");
                            return Err(CmdError::new("PERMISSION_DENIED", text));
                        }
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
                if other_owner.load(Ordering::SeqCst) {
                    let text = "올렸지만 서버가 원래 소유자나 그룹을 유지해 주지 않아 바뀌었습니다. 이 파일을 쓰는 프로그램이 읽을 수 있는지 확인하세요";
                    let _ = pr.ch.send(TransferEvent::Note { file: j.dest.clone(), text: text.into() });
                }
            }
            How::Into => {
                self.write_into(j, &to, &tmp_name, file, &mut src, sent, &op, pr).await?;
                if again {
                    // what counts at the end is the size of the file
                    pr.total -= j.size;
                    pr.done = pr.done.saturating_sub(sent.size);
                }
            }
        }
        pr.leftover.clear();
        pr.tick(&j.dest, sent.size, j.size, true);
        Ok(())
    }

    /// Puts the temporary file `f` in the place of the old one, whose mode it got before the data. If somebody changed
    /// the mode or the owner since then, or gave the file an access control list, that counts.
    ///
    /// The old file is never deleted while the new one is not in its place, and complete. An answer that does not come
    /// says nothing about whether the server did it: then nothing is deleted at all, and the message says where
    /// everything is.
    async fn swap(&self, to: &Target, tmp_name: &str, f: OpenFile, acl: Acl, op: &str, pr: &mut Progress<'_>) -> CmdResult<()> {
        let (r, stop, folder) = (self.r, self.stop, &to.folder);
        let err = |e: SftpError| map_err(op, e);
        let name = |name: &str| Leftover { folder: folder.clone(), name: name.to_string() };
        let (at, tmp, real) = (folder.join(&to.name), folder.join(tmp_name), folder.show(&to.name));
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
        // A second name for the old file, for when it has lost the first one. Has it got a list by now? And if the new
        // file turns out to be broken when it is closed, the old one takes its place again.
        let second = new_part_name(&to.name, '/');
        let spare = r.replaces() && (acl == Acl::No || !r.syncs());
        if spare {
            pr.leftover.push(name(&second));
        }
        let look = async {
            let link = async {
                if spare {
                    r.link(&at, &folder.join(&second)).await
                } else {
                    Ok(false)
                }
            };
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
            let now = match now {
                Ok(now) => Some(now),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => None, // deleted meanwhile
                Err(SftpError::Status(_)) => return Err(changed_meanwhile(op)),
                Err(e) => return Err(err(e)),
            };
            let old = match old {
                Ok(old) => Some(old),
                Err(SftpError::Status(_)) => None, // we may not read it
                Err(e) => return Err(err(e)),
            };
            Ok((linked.map_err(err)?, now, old))
        };
        let (linked, now, old) = stop.or(look).await?;
        if !linked {
            pr.leftover.retain(|l| l.name != second);
        }
        // No second name (Linux does not allow it for files of others that we may not write to): then the last moment to
        // ask about a list is now, and what comes between this answer and the next request is lost.
        if r.replaces() && !linked && acl == Acl::No {
            match stop.or(async { Ok(self.shell.acl(&real).await) }).await? {
                Acl::No => {}
                Acl::Yes => return Err(changed_meanwhile(op)),
                Acl::Unknown => return Err(unsure(op)),
            }
        }
        if stop.requested() {
            return Err(cancelled());
        }

        // From here on it cannot be cancelled: every step needs to know how the one before ended.
        self.conns.finishing.fetch_add(1, Ordering::SeqCst);
        let _finishing = Finishing(&self.conns.finishing);
        // Neither a second name nor a server that says when the disk is full: the slower way below closes the file first.
        let one_step = linked || r.syncs();
        let done = one_step
            && match r.replace(&tmp, &at).await {
                Err(SftpError::Status(_)) => false,
                // No answer: it may have been done or not. Either way the old or the new file is there under its name. But the
                // second name stays: the new file may be broken, or the old one may have got a list at the last moment.
                Err(e) if linked => {
                    pr.leftover.retain(|l| l.name != second);
                    return Err(old_kept(op, &folder.show(&second), e));
                }
                Err(e) => return Err(map_err(&format!("{op}: 서버가 답하지 않아 바뀌었는지 알 수 없습니다. 파일의 내용과 권한을 확인하세요"), e)),
                Ok(done) => done,
            };
        if done {
            pr.leftover.retain(|l| l.name != tmp_name);
            // The mode or the list may have come after we asked and before the new file was there. The old file knows.
            let last = async {
                match &old {
                    Some(old) => match old.stat().await {
                        Err(_) if linked => ask(&folder.join(&second)).await.map(Some),
                        Err(SftpError::Status(_)) => Ok(None), // it does not tell about open files
                        last => last.map(Some),
                    },
                    None if linked => ask(&folder.join(&second)).await.map(Some),
                    None => Ok(None),
                }
            };
            let list = async {
                if linked && acl == Acl::No {
                    self.shell.acl(&folder.show(&second)).await
                } else {
                    Acl::No
                }
            };
            let (last, list) = tokio::join!(last, list);
            if list != Acl::No {
                pr.leftover.clear(); // the second name may be the only one of the file with the list
                return Err(match r.replace(&folder.join(&second), &at).await {
                    Ok(_) if list == Acl::Unknown => unsure(op),
                    Ok(_) => changed_meanwhile(op),
                    Err(e) => list_not_kept(op, &folder.show(&second), e),
                });
            }
            let followed = match (now, last) {
                (Some(now), Ok(Some(last))) if rights(&last) != rights(&now) => follow(&last).await,
                (_, last) => last.map(drop),
            };
            let closed = if r.syncs() {
                // it is on the disk already, whatever the server says to CLOSE
                let gone = async {
                    if linked {
                        name(&second).remove(r, pr.ch).await
                    }
                };
                let _ = tokio::join!(f.close(), gone);
                Ok(())
            } else {
                match f.close().await {
                    Ok(()) => {
                        name(&second).remove(r, pr.ch).await;
                        Ok(())
                    }
                    // Only now some servers say that the disk was full.
                    Err(e) => Err(match r.replace(&folder.join(&second), &at).await {
                        Ok(_) => write_err(op, e),
                        Err(_) => old_kept(op, &folder.show(&second), e),
                    }),
                }
            };
            pr.leftover.clear();
            closed?;
            return followed.map_err(|e| {
                CmdError::new(
                    "MODE_NOT_KEPT",
                    format!("{op}: 올렸지만, 마지막 순간에 바뀐 권한을 확인하거나 옮기지 못했습니다. 파일의 권한을 확인하세요 ({e})"),
                )
            });
        }

        // Server without posix-rename: the old file makes room under another name, and is deleted last.
        drop(old);
        f.close().await.map_err(|e| write_err(op, e))?;
        if linked {
            // from here on the old file must have one name only: some servers "rename" one name of a file to another one
            // by doing nothing
            name(&second).remove(r, pr.ch).await;
            pr.leftover.retain(|l| l.name != second);
        }
        r.stat(&tmp).await.map_err(|e| map_err(&format!("임시 파일 {tmp_name}"), e))?;
        let aside_name = new_part_name(&to.name, '/');
        let aside = folder.join(&aside_name);
        let unclear = |e: SftpError| {
            let (old, new) = (folder.show(&aside_name), folder.show(tmp_name));
            CmdError::new("HALF_WRITTEN", format!("{op}: 바꾸는 중에 멈췄습니다. 아무것도 지우지 않았습니다. 서버에서 {real}을(를) 확인하세요. 없거나 다른 내용이면 옛 파일은 {old}에, 새 내용은 {new}에 있습니다 ({e})"))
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
        let list = async {
            if acl == Acl::No {
                self.shell.acl(&folder.show(&aside_name)).await
            } else {
                Acl::No
            }
        };
        let (last, list) = tokio::join!(ask(&aside), list);
        let last = last.map_err(|e| list_not_kept(op, &folder.show(&aside_name), e))?;
        let moved = now.is_some_and(|now| rights(&last) != rights(&now));
        if moved || list != Acl::No {
            // the same way back
            match r.rename(&at, &tmp).await {
                Ok(()) => {}
                Err(e @ SftpError::Status(_)) => return Err(list_not_kept(op, &folder.show(&aside_name), e)), // the new one stays
                Err(e) => return Err(unclear(e)),
            }
            r.rename(&aside, &at).await.map_err(unclear)?;
            pr.leftover.push(name(tmp_name));
            return Err(if list == Acl::Unknown && !moved { unsure(op) } else { changed_meanwhile(op) });
        }
        name(&aside_name).remove(r, pr.ch).await;
        Ok(())
    }

    /// Writes the new content into the existing file. It stays the same file, so its access control list, owner and mode
    /// stay too. The complete temporary file is on the server already, in case this is interrupted. If the server can
    /// copy by itself, it also makes a copy of the old content first, and that is put back if the new one does not fit.
    #[allow(clippy::too_many_arguments)]
    async fn write_into(
        &self,
        j: &Job,
        to: &Target,
        tmp_name: &str,
        tmp: OpenFile,
        src: &mut tokio::fs::File,
        sent: Passed,
        op: &str,
        pr: &mut Progress<'_>,
    ) -> CmdResult<()> {
        let (r, folder, size) = (self.r, &to.folder, sent.size);
        let (at, real) = (folder.join(&to.name), folder.show(&to.name));
        let err = |e: SftpError| map_err(op, e);
        // two uploads of the same file from two tabs must not end up mixed
        let key = format!("{}{real}", self.server);
        let lock = self.conns.writing.lock().entry(key).or_default().clone();
        let _one = self.stop.or(async { Ok(lock.lock().await) }).await?;

        let old = to.old.clone().unwrap_or_default();
        let exact = folder.exposes(&old, r.whoami(folder.at()).await);
        let second = Leftover { folder: folder.clone(), name: new_part_name(&to.name, '/') };
        let open = async |flags| if exact { r.open_exactly(&at, &real, flags).await } else { r.open(&at, flags, None).await };
        let ready = async {
            let file = open(OpenFlags::WRITE).await.map_err(err)?;
            let now = same_file(r, &file, &at, &real).await.map_err(err)?;
            let grows = size.saturating_sub(now.size.unwrap_or(0));
            let free = r.free_space(folder.at()).await;
            if free.is_some_and(|free| free < grows) {
                return Err(CmdError::new("WRITE_FAILED", format!("{op}: 서버의 디스크 공간이 모자랍니다")));
            }
            // The message below promises that the temporary file is complete: some servers only say so when it is closed.
            let tmp = if r.copies {
                Some(tmp)
            } else {
                tmp.close().await.map_err(|e| write_err(op, e))?;
                None
            };
            // The old content, in case the new one does not fit. Who has no room or no right for that gets what there
            // was before: the new content is safe, and the message says where.
            let mut spare = None;
            if let Some(len) = now.size.filter(|len| tmp.is_some() && free.is_none_or(|free| free >= grows + len)) {
                pr.leftover.push(second.clone());
                let copy = async {
                    let from = open(OpenFlags::READ).await?;
                    let copy = create_remote(r, &folder.join(&second.name), Some(0o600)).await?;
                    copy_all(r, &from, &copy, len).await?;
                    Ok(copy)
                };
                match copy.await {
                    Ok(copy) => spare = Some((copy, len)),
                    Err(SftpError::Status(_) | SftpError::IO(_)) => {
                        pr.leftover.pop();
                        second.remove(r, pr.ch).await;
                    }
                    Err(e) => return Err(err(e)),
                }
            }
            Ok((file, now, tmp, spare))
        };
        let (mut file, now, tmp, spare) = self.stop.or(ready).await?;
        if self.stop.requested() {
            return Err(cancelled());
        }

        // From here on it cannot be cancelled: the old content is going. The temporary file is kept if anything fails.
        self.conns.finishing.fetch_add(1, Ordering::SeqCst);
        let _finishing = Finishing(&self.conns.finishing);
        let shorter = if now.size.is_none_or(|s| s > size) { file.set(FileAttributes { size: Some(size), ..FileAttributes::empty() }).await } else { Ok(()) };
        let refused = matches!(shorter, Err(SftpError::Status(_)));
        if refused && exact && !r.can_hold().await.unwrap_or(false) && !self.consent.has(FOLDER) {
            // Opening it once more could empty another file that somebody has put there. Nothing has happened so far.
            return Err(CmdError::new(
                "NOT_REPLACED",
                format!("{op}: 이 서버는 파일을 줄이는 것을 허락하지 않고, 다른 사용자가 이 자리의 파일을 바꿀 수 있어서 덮어쓰지 않았습니다"),
            ));
        }
        pr.leftover.clear();
        let write = async {
            if refused {
                file = open(OpenFlags::WRITE | OpenFlags::TRUNCATE).await?; // no SETSTAT here
            } else {
                shorter?;
            }
            if let Some(tmp) = &tmp {
                copy_all(r, tmp, &file, size).await?;
            } else {
                src.rewind().await?;
                let mut src = (&mut *src).take(size); // a log file may have grown in the meantime
                let (second, there) = send(&mut src, r, &file, j, op, pr, None).await.map_err(|e| SftpError::IO(e.message))?;
                if second != sent {
                    return Err(SftpError::IO("이 PC의 파일이 그사이 바뀌었습니다".into()));
                }
                if there.is_some_and(|there| there < size) {
                    return Err(SftpError::IO("서버가 다 받지 않았습니다".into()));
                }
            }
            match file.stat().await {
                Ok(md) if md.size.is_some_and(|s| s != size) => return Err(SftpError::IO("크기가 다릅니다".into())),
                Ok(_) | Err(SftpError::Status(_)) => {}
                Err(e) => return Err(e),
            }
            // If somebody put another file in its place meanwhile (`sed -i`), all this went into the one that is gone.
            same_file(r, &file, &at, &real).await.map(drop)
        };
        let mut wrote = write.await;
        let first = Leftover { folder: folder.clone(), name: tmp_name.to_string() };
        let mut kept = format!("새 내용은 서버의 {}에 모두 있습니다", folder.show(tmp_name));
        if let (Err(e), Some((copy, len))) = (&wrote, &spare) {
            let back = async {
                copy_all(r, copy, &file, *len).await?;
                file.set(FileAttributes { size: Some(*len), ..FileAttributes::empty() }).await?;
                same_file(r, &file, &at, &real).await
            };
            if back.await.is_ok_and(|md| md.size == Some(*len)) {
                second.remove(r, pr.ch).await;
                first.remove(r, pr.ch).await;
                return Err(write_err(op, format!("{e}. 파일은 원래 내용으로 되돌려 놓았습니다")));
            }
            kept += &format!(". 원래 내용은 {}에 있습니다", folder.show(&second.name));
        } else if wrote.is_ok() && spare.is_none() {
            wrote = file.close().await; // some servers only say now that the disk is full
        }
        if let Err(e) = wrote {
            return Err(CmdError::new("HALF_WRITTEN", format!("{op}: 덮어쓰는 중에 멈췄습니다. 파일이 온전하지 않을 수 있습니다. {kept} ({e})")));
        }
        drop(tmp);
        if spare.is_some() {
            second.remove(r, pr.ch).await;
        }
        first.remove(r, pr.ch).await;
        Ok(())
    }
}

/// The server copies the first `size` bytes by itself, and says that they are on the disk.
async fn copy_all(r: &Remote, from: &OpenFile, to: &OpenFile, size: u64) -> Result<(), SftpError> {
    const PART: u64 = 64 * 1024 * 1024; // so that every answer comes soon
    for offset in (0..size).step_by(PART as usize) {
        r.copy(from, to, offset, PART.min(size - offset)).await?;
    }
    match r.writer(to).finish().await? {
        Some(there) if there < size => Err(SftpError::IO(format!("{size} 바이트 가운데 {there} 바이트만 있습니다"))),
        _ => Ok(()),
    }
}

struct Finishing<'a>(&'a AtomicUsize);
impl Drop for Finishing<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What went by when a file was read once: how much, and a number that shows whether two times were the same. Files that
/// change by themselves are meant, not somebody who wants to deceive.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
struct Passed {
    size: u64,
    sum: u64,
}

/// Counts `Passed` while a file goes by. `mark`: also remembers what it was after so many bytes.
#[derive(Default)]
struct Meter {
    hash: std::collections::hash_map::DefaultHasher,
    size: u64,
    mark: u64,
    at_mark: Option<Passed>,
}

impl Meter {
    fn at(mark: u64) -> Self {
        let mut m = Meter { mark, ..Default::default() };
        m.look();
        m
    }
    fn now(&self) -> Passed {
        Passed { size: self.size, sum: self.hash.finish() }
    }
    fn look(&mut self) {
        if self.size == self.mark {
            self.at_mark = Some(self.now());
        }
    }
    fn add(&mut self, data: &[u8]) {
        let (before, after) = data.split_at(data.len().min(self.mark.saturating_sub(self.size) as usize));
        for part in [before, after] {
            if !part.is_empty() {
                self.hash.write(part);
                self.size += part.len() as u64;
                self.look();
            }
        }
    }
}

/// How often a file is read again that changes while it is read.
const PASSES: usize = 3;

fn changing(op: &str) -> CmdError {
    CmdError::new(
        "CHANGED",
        format!("{op}: 옮기는 동안 원본 파일이 계속 바뀌어서 그만두었습니다. 있던 파일은 그대로입니다. 바꾸는 프로그램을 멈춘 뒤 다시 시도하세요"),
    )
}
const GREW: &str = "옮기는 동안 원본 파일에 내용이 더 붙었습니다. 옮기기 시작했을 때 있던 만큼은 모두 옮겼습니다. 뒤에 붙은 것까지 필요하면 다시 옮기세요";

/// `there`: so much was in the file all the time while it was read twice, and now there is more behind it. A log does
/// that, and what was there at the start is enough. But a program that saves empties the file and writes it anew. What is
/// there in between is only the beginning: less than `start`, when the reading began, or `planned`, when the transfer did.
fn only_grew(there: u64, start: u64, planned: u64) -> bool {
    there > 0 && there >= start.max(planned)
}
/// Whoever is just saving the file gets a moment to finish.
const SAVING: Duration = Duration::from_millis(200);

/// Sends the local file as it was at one moment. If somebody writes to it while it is read, the parts may never have
/// been in it together: then it is read again. Either nothing in what was sent has changed (a log that only grows), or
/// it is sent again.
#[allow(clippy::too_many_arguments)]
async fn send_whole(
    src: &mut tokio::fs::File,
    r: &Remote,
    to: &OpenFile,
    at: &str,
    j: &Job,
    op: &str,
    pr: &mut Progress<'_>,
    stop: &Stop<'_>,
) -> CmdResult<Passed> {
    async fn looks(f: &tokio::fs::File, j: &Job) -> CmdResult<(u64, Option<std::time::SystemTime>)> {
        let md = f.metadata().await.map_err(|e| map_err(&j.src, e))?;
        Ok((md.len(), md.modified().ok()))
    }
    let back = |e| map_err(&j.src, e);
    let done = pr.done;
    let mut before_that = 0;
    for pass in 0..PASSES {
        if pass > 0 {
            tokio::time::sleep(SAVING).await;
            src.rewind().await.map_err(back)?;
        }
        pr.done = done;
        let before = looks(src, j).await?;
        let (sent, mut there) = send(src, r, to, j, op, pr, Some(stop)).await?;
        if there.is_none() {
            // "It did not say" is not "it is all there": asked once more, and by name.
            there = fstat(r, to, at).await.map_err(|e| map_err(op, e))?.size;
        }
        if let Some(there) = there.filter(|there| *there < sent.size) {
            return Err(write_err(op, format!("{} 바이트를 보냈는데 서버에는 {there} 바이트만 있습니다", sent.size)));
        }
        if there.unwrap_or(before_that) > sent.size {
            // the time before, it was longer
            let shorter = FileAttributes { size: Some(sent.size), ..FileAttributes::empty() };
            to.set(shorter).await.map_err(|e| map_err(op, e))?;
        }
        before_that = sent.size;
        // "empty", and it was not before: look again in a moment
        if looks(src, j).await? == before && sent.size == before.0 && (sent.size > 0 || j.size == 0 || pass > 0) {
            return Ok(sent);
        }
        src.rewind().await.map_err(back)?;
        let (mut buf, mut meter) = (vec![0u8; CHUNK], Meter::at(sent.size));
        while meter.at_mark.is_none() {
            let n = src.read(&mut buf).await.map_err(back)?;
            if n == 0 || stop.requested() {
                break;
            }
            meter.add(&buf[..n]);
        }
        // shorter than when the reading began: it was emptied meanwhile, and whoever did that may not be ready yet
        if meter.at_mark == Some(sent) && sent.size > 0 && sent.size >= before.0 {
            let more = looks(src, j).await?.0 > sent.size;
            if more && only_grew(sent.size, before.0, j.size) {
                let _ = pr.ch.send(TransferEvent::Note { file: j.dest.clone(), text: GREW.into() });
            }
            if !more || only_grew(sent.size, before.0, j.size) {
                return Ok(sent);
            }
        }
    }
    Err(changing(op))
}

/// Sends the local file. Returns what that was, and how long the file on the server is now, if that is known.
async fn send(
    src: &mut (impl AsyncRead + Unpin),
    r: &Remote,
    to: &OpenFile,
    j: &Job,
    op: &str,
    pr: &mut Progress<'_>,
    stop: Option<&Stop<'_>>,
) -> CmdResult<(Passed, Option<u64>)> {
    let mut out = r.writer(to);
    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::default();
    loop {
        if stop.is_some_and(|s| s.requested()) {
            return Err(cancelled());
        }
        let n = src.read(&mut buf).await.map_err(|e| map_err(&j.src, e))?;
        if n == 0 {
            break;
        }
        out.write(&buf[..n]).await.map_err(|e| write_err(op, e))?;
        meter.add(&buf[..n]);
        pr.done += n as u64;
        pr.tick(&j.dest, meter.size, j.size, false);
    }
    let there = out.finish().await.map_err(|e| write_err(op, e))?;
    Ok((meter.now(), there))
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
            (Err(SftpError::Status(_)), other) | (other, Err(SftpError::Status(_))) => {
                return other.or_else(|e| match e {
                    SftpError::Status(_) => Ok(FileAttributes::empty()), // the server tells nothing at all
                    e => Err(e),
                });
            }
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

/// Whoever told about access control lists before does not answer any more.
fn unsure(op: &str) -> CmdError {
    CmdError::new("CHANGED", format!("{op}: 마지막에 이 파일의 접근 제어 목록을 다시 확인하지 못해 덮어쓰지 않았습니다. 다시 시도하세요"))
}

fn list_not_kept(op: &str, old: &str, e: SftpError) -> CmdError {
    CmdError::new(
        "MODE_NOT_KEPT",
        format!("{op}: 올렸지만, 마지막 순간에 바뀐 권한을 확인하거나 옮기지 못했습니다. 파일의 권한을 확인하세요. 옛 파일은 서버의 {old}에 있습니다. 거기 없으면 제자리로 돌아간 것입니다 ({e})"),
    )
}

/// The server never said that the new file is complete.
fn old_kept(op: &str, old: &str, e: SftpError) -> CmdError {
    CmdError::new(
        "OLD_KEPT",
        format!("{op}: 새 파일이 온전한지 확인하지 못했습니다. 옛 파일은 서버의 {old}에 있습니다. 거기 없으면 제자리로 돌아간 것입니다 ({e})"),
    )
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

/// What an existing local path really is: Windows also finds "Readme" as "README", or by its short name "README~1".
/// The file system knows its own rules best. A drive that cannot tell: at least the upper case does not count.
/// A link to a file is replaced itself, so it is not the file that it leads to.
fn place(path: &str) -> PathBuf {
    let p = Path::new(path);
    if let (true, true, Some(dir), Some(name)) = (p.is_file(), p.is_symlink(), p.parent(), p.file_name()) {
        return std::fs::canonicalize(dir).unwrap_or_else(|_| dir.into()).join(name.to_string_lossy().to_lowercase());
    }
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_lowercase().into())
}

async fn download_job(r: &Remote, j: &Job, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let there = match exact(&j.dest) {
        p if p.is_dir() => Existing::Dir,
        p if p.exists() => Existing::File,
        _ => Existing::None,
    };
    if let Some(e) = conflict(j, &there) {
        return Err(e);
    }
    if j.is_dir {
        std::fs::create_dir_all(exact(&j.dest)).map_err(|e| map_err(&format!("폴더 만들기 {}", j.dest), e))?;
        if let Some(first) = pr.landed.insert(place(&j.dest), j.src.clone()) {
            let text = format!("{first} 폴더와 이 PC에서 이름이 같아져 한 폴더에 함께 받습니다");
            let _ = pr.ch.send(TransferEvent::Note { file: j.src.clone(), text });
        }
        return Ok(());
    }
    if matches!(there, Existing::File) {
        // whatever the user agreed to replace, it was not a file of this download
        if let Some(first) = pr.landed.get(&place(&j.dest)) {
            let text = format!("다운로드 {}: {first} 파일과 이 PC에서 이름이 같아져 받지 않았습니다. 다른 폴더에 따로 받으세요", j.src);
            return Err(CmdError::new("SAME_NAME", text));
        }
        if !j.overwrite {
            pr.landed.insert(place(&j.dest), j.src.clone());
            skip_existing(j, pr);
            return Ok(());
        }
        if j.new {
            return Err(turned_up(&format!("다운로드 {}", j.src)));
        }
    }
    download_file(r, j, stop, pr).await?;
    pr.landed.insert(place(&j.dest), j.src.clone());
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
                let to = match to.trim_end_matches('/') {
                    "" => "/", // not "no path at all": that would be the home folder
                    to => to,
                };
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
        Err(e @ (SftpError::Timeout | SftpError::UnexpectedBehavior(_) | SftpError::IO(_))) => Err(err(e)),
        _ if open_to_others().await.map_err(err)? => Err(not_kept(op, mode)),
        _ => Ok(()),
    }
}

/// Prepares `f`, the new empty file at `path`, to take the place of `old`: the same mode, and the same owner and group
/// as far as the server lets us. Settled before any data, and through the open handle: by name, somebody else who can
/// write to the folder could swap the file for a link and have the mode of another file changed. `false`: the owner or the
/// group is another one now.
async fn create_replacement(r: &Remote, path: &str, f: OpenFile, old: &FileAttributes, op: &str) -> CmdResult<(OpenFile, bool)> {
    let err = |e: SftpError| map_err(op, e);
    let Some(old_mode) = old.permissions else { return Ok((f, true)) }; // the server does not tell modes
    let mut now = fstat(r, &f, path).await.map_err(err)?;
    if take_owner(&f, old, &now).await {
        now = fstat(r, &f, path).await.map_err(err)?;
    }
    let mode = safe_mode(old_mode, now.gid == old.gid);
    let owner_kept = (now.uid, now.gid) == (old.uid, old.gid);
    match f.set(only_mode(mode)).await {
        Ok(()) => return Ok((f, owner_kept)),
        Err(SftpError::Status(_)) if now.permissions.unwrap_or(0o600) & 0o777 == mode => return Ok((f, owner_kept)),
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
    Ok((f, owner_kept))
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

/// As if a connection to the same account had been lost before this file could be deleted.
#[cfg(test)]
pub fn left_behind(state: &AppState, sftp_id: &str, path: &str) {
    let account = state.sftp.get(sftp_id).unwrap().account.clone();
    state.sftp.orphans.lock().entry(account).or_default().push(path.into());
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
fn mark_as_foreign(path: &Path) -> std::io::Result<()> {
    let mut mark = path.as_os_str().to_os_string();
    mark.push(":Zone.Identifier");
    std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n")
}
#[cfg(not(windows))]
fn mark_as_foreign(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Writes the file as it was at one moment to `dst`, and returns how long it is. SFTP cannot say "somebody wrote to it
/// while you were reading", but the size and the time of the file can: if they changed, it is read again, until two
/// readings agree or it was left alone for once.
///
/// That time is in whole seconds. If the file was changed a moment ago, another change in the same second does not show.
/// So the time only counts if it was the same at least a second earlier; without that, two readings have to agree.
async fn receive(
    src: &mut Reader,
    dst: &mut tokio::fs::File,
    disk_too: &mut Flusher,
    j: &Job,
    op: &str,
    pr: &mut Progress<'_>,
    stop: &Stop<'_>,
) -> CmdResult<u64> {
    let err = |e: SftpError| map_err(op, e);
    let disk = |e: std::io::Error| write_err(&j.dest, e);
    let done = pr.done;
    let (mut last, mut seen): (Option<Passed>, _) = (None, j.seen);
    for _ in 0..PASSES {
        pr.done = done;
        src.seek(0);
        let asked = Instant::now();
        dst.rewind().await.map_err(disk)?;
        let mut meter = Meter::at(last.map_or(u64::MAX, |l| l.size));
        let (before, mut part) = src.stat_and_next().await.map_err(err)?; // both at once: a small file is as fast as ever
        let settled = !fresh(before.mtime) || seen.is_some_and(|(time, at)| time == before.mtime && asked.saturating_duration_since(at) > SECOND);
        if seen.is_none_or(|(time, _)| time != before.mtime) {
            seen = Some((before.mtime, Instant::now()));
        }
        // The kernel makes some files up while they are read: they are new every time, and the size says nothing. But
        // /proc/1/root/ leads to ordinary files.
        let made_up = j.src.starts_with("/sys/") || j.src.starts_with("/proc/") && before.size.unwrap_or(0) == 0;
        // files such as /proc/cpuinfo have a content but no size
        let size = before.size.filter(|s| *s > 0);
        let mut asked_again = false;
        loop {
            if stop.requested() {
                return Err(cancelled());
            }
            match part {
                Some(data) => {
                    dst.write_all(&data).await.map_err(disk)?;
                    meter.add(&data);
                    disk_too.next(meter.size);
                    pr.done += data.len() as u64;
                    pr.tick(&j.dest, meter.size, j.size, false);
                    asked_again = false;
                }
                // "This is the end", but there should be more. Asked once more, some servers go on.
                None if size.is_some_and(|s| meter.size < s) && !asked_again => {
                    asked_again = true;
                    src.seek(meter.size);
                }
                None => break,
            }
            if size.is_some_and(|s| meter.size >= s) {
                break;
            }
            part = src.next().await.map_err(err)?;
        }
        let after = src.stat().await.map_err(err)?;
        dst.flush().await.map_err(disk)?;
        let got = meter.now();
        let short = size.or(before.size.is_none().then_some(j.size)).is_some_and(|s| got.size < s);
        if (before.size, before.mtime) == (after.size, after.mtime) || made_up {
            if short && !made_up {
                let size = size.unwrap_or(j.size);
                return Err(CmdError::new(
                    "INCOMPLETE",
                    format!("{op}: 서버가 파일을 끝까지 보내지 않았습니다({size} 바이트 가운데 {} 바이트). 있던 파일은 그대로입니다", got.size),
                ));
            }
            // "empty", but there was something: made up as well. "Empty", and it was before: so it is. Otherwise somebody
            // may just be saving it: programs empty a file and then write.
            if settled || made_up || after.size == Some(0) && (got.size > 0 || j.size == 0) {
                dst.set_len(got.size).await.map_err(disk)?;
                return Ok(got.size);
            }
        }
        let was_being_saved = |l: &Passed| after.size.is_some_and(|now| now > l.size) && !only_grew(l.size, 0, j.size);
        if let Some(l) = last.filter(|l| meter.at_mark == Some(*l) && !was_being_saved(l)) {
            // between the two readings all of this was in the file at the same time
            dst.set_len(l.size).await.map_err(disk)?;
            if after.size.is_some_and(|now| now > l.size) {
                let _ = pr.ch.send(TransferEvent::Note { file: j.dest.clone(), text: GREW.into() });
            }
            return Ok(l.size);
        }
        last = (!short).then_some(got); // half of what was there at the start is never enough
        if short || before.size != after.size {
            stop.or(async {
                tokio::time::sleep(SAVING).await;
                Ok(())
            })
            .await?;
        }
    }
    Err(changing(op))
}

/// Has a big file written to the disk while the rest of it is still on its way. Otherwise all of that has to be waited for
/// at the end. What goes wrong here shows there again.
struct Flusher {
    path: PathBuf,
    upto: u64,
    running: Option<tokio::task::JoinHandle<()>>,
}

impl Flusher {
    fn next(&mut self, size: u64) {
        if size.saturating_sub(self.upto) < 32 * 1024 * 1024 || self.running.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let path = self.path.clone();
        self.upto = size;
        self.running = Some(tokio::task::spawn_blocking(move || {
            // opened once more: on Windows a handle does only one thing at a time
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
                let _ = f.sync_data();
            }
        }));
    }
    async fn wait(&mut self) {
        if let Some(t) = self.running.take() {
            let _ = t.await;
        }
    }
}

/// Longer than the second in which a change does not show.
const SECOND: Duration = Duration::from_millis(1100);

/// Was the file changed a moment ago? The clock of the server may be a few minutes off.
fn fresh(mtime: Option<u32>) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    mtime.is_some_and(|m| u64::from(m) + 600 > now)
}

async fn download_file(r: &Remote, j: &Job, stop: &Stop<'_>, pr: &mut Progress<'_>) -> CmdResult<()> {
    let op = format!("다운로드 {}", j.src);
    if let Some((_, at)) = j.seen.filter(|(time, _)| fresh(*time) && j.size > 4 * CHUNK as u64) {
        // shorter than reading a big file twice
        stop.or(async {
            tokio::time::sleep((SECOND + Duration::from_millis(10)).saturating_sub(at.elapsed())).await;
            Ok(())
        })
        .await?;
    }
    let src = stop.or(async { r.open(&j.src, OpenFlags::READ, None).await.map_err(|e| map_err(&op, e)) }).await?;
    let mut src = r.reader(src);
    let (dest, tmp) = (exact(&j.dest), exact(new_part_name(&j.dest, std::path::MAIN_SEPARATOR)));
    let replaces = j.overwrite && !j.new && dest.symlink_metadata().is_ok();
    let mut dst = tokio::fs::File::create_new(&tmp).await.map_err(|e| map_err(&j.dest, e))?;
    let mut disk_too = Flusher { path: tmp.clone(), upto: 0, running: None };
    let note = |text: String| drop(pr.ch.send(TransferEvent::Note { file: j.dest.clone(), text }));
    // before there is anything in it: no program finds the file without the mark, and nobody opens it who may not open
    // the old one
    if mark_as_foreign(&tmp).is_err() && !std::mem::replace(&mut pr.unmarked, true) {
        note(
            "이 드라이브(FAT, exFAT 등)에는 인터넷에서 받은 파일이라는 표시를 남길 수 없습니다. Windows가 경고하지 않으니 실행 파일은 출처를 확인하고 여세요"
                .into(),
        );
    }
    if replaces {
        // the last step before the content: with these rights it may not be possible to write the mark any more
        if let Err(e) = local::same_rights(&dest, &tmp) {
            note(format!("있던 파일의 접근 권한을 새 파일로 옮기지 못했습니다. 이 폴더의 권한을 따릅니다 ({e})"));
        }
    }
    let mut got = stop.or(receive(&mut src, &mut dst, &mut disk_too, j, &op, pr, stop)).await;
    let dst = dst.into_std().await;
    // The new name must not be on the disk before the content is, or a power cut leaves an empty file. For small new
    // files that would cost more than it is worth: they are fetched again. Unless the drive is another computer: that
    // may only now say that it has no room left.
    // Nothing gives up on this, not even a cancelled transfer: the file cannot be closed before the disk has answered.
    disk_too.wait().await;
    if let Ok(size) = got {
        if replaces || size > 1024 * 1024 || local::far(&dest) {
            let on_disk = tokio::task::spawn_blocking(move || local::on_disk(&dst)).await.unwrap_or_else(|e| Err(std::io::Error::other(e)));
            got = match on_disk {
                _ if stop.requested() => Err(cancelled()),
                Err(e) => Err(write_err(&j.dest, e)),
                Ok(()) => Ok(size),
            };
        } else {
            drop(dst); // closed now, not at some time: Windows does not rename open files
        }
    } else {
        drop(dst);
    }
    drop(src); // closes the remote handle without waiting for the reply
    let (from, to) = (tmp.clone(), dest.clone());
    let put = match got {
        // A long download leaves time for another program to save a file under this name, and nobody was asked about
        // that one, not even if the user agreed to replace what was there. If it fails, the old file is still there.
        Ok(size) => match tokio::task::spawn_blocking(move || {
            if from.metadata()?.len() == size {
                local::put(&from, &to, replaces)
            } else {
                Err(std::io::ErrorKind::WriteZero.into())
            }
        })
        .await
        {
            Ok(Ok(())) => Ok(size),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(turned_up(&op)),
            Ok(Err(e)) => Err(map_err(&format!("저장 {}", j.dest), e)),
            Err(e) => Err(map_err(&format!("저장 {}", j.dest), e)),
        },
        Err(e) => Err(e),
    };
    match put {
        Ok(size) => {
            pr.tick(&j.dest, size, j.size, true);
            Ok(())
        }
        Err(e) => {
            let path = tmp.clone();
            if !matches!(tokio::task::spawn_blocking(move || local::remove(&path)).await, Ok(Ok(()))) {
                let name = tmp.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let _ = pr.ch.send(TransferEvent::Note {
                    file: j.dest.clone(), text: format!("임시 파일 {name}을(를) 지우지 못했습니다. 직접 지우세요")
                });
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The password was right but could not be stored: without a word the user believes that it is.
    #[tokio::test]
    async fn a_password_that_was_not_stored_is_told() {
        let (st, server) = (crate::e2e::state(), crate::testserver::start(0).await);
        let session =
            serde_json::json!({ "name": "s", "host": "127.0.0.1", "port": server.port, "username": "u", "auth": "password", "group": "", "description": "" });
        let id = st.store.save_session(&serde_json::from_value(session).unwrap(), None, None).unwrap();
        ssh::storing_passwords_fails(&st);
        for no_sftp in [false, true] {
            server.seen.no_sftp.store(no_sftp, Ordering::SeqCst);
            let prompts = st.prompts.clone();
            let events = Channel::new(move |b| {
                let tauri::ipc::InvokeResponseBody::Json(ev) = b else { panic!() };
                let ev: serde_json::Value = serde_json::from_str(&ev).unwrap();
                prompts.answer(ev["requestId"].as_str().unwrap(), true);
                Ok(())
            });
            let req = serde_json::json!({ "sessionId": id, "password": "p", "savePassword": true });
            let asked = Instant::now();
            let told = match open(&st, "s".into(), serde_json::from_value(req).unwrap(), None, events).await {
                Ok(r) => r.warning.unwrap_or_default(),
                Err(e) => e.message,
            };
            assert!(told.contains(ssh::NOT_STORED), "no_sftp={no_sftp}: {told:?}");
            assert_eq!(told.contains("SFTP를 허락하지"), no_sftp, "{told:?}");
            assert!(asked.elapsed() < Duration::from_secs(5), "a refusal has to be told at once");
        }
        close(&st, "s").await;
    }
    #[test]
    fn mode_of_a_replaced_file() {
        assert_eq!(safe_mode(0o100640, true), 0o640);
        assert_eq!(safe_mode(0o104755, true), 0o755, "set-uid must not move to a new file");
        assert_eq!(safe_mode(0o100660, false), 0o600, "another group must not get what the old one had");
        assert_eq!(safe_mode(0o100754, false), 0o744);
        assert_eq!(safe_mode(0o100644, false), 0o644);
    }
    /// Rule 1 rests on this: the same bytes count the same, however they are cut, and others do not.
    #[test]
    fn a_meter_does_not_care_about_the_parts() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let count = |cuts: usize, mark: u64, data: &[u8]| {
            let mut m = Meter::at(mark);
            data.chunks(cuts).for_each(|c| m.add(c));
            (m.now(), m.at_mark)
        };
        let whole = count(100_000, u64::MAX, &data).0;
        for cuts in [1, 3, 7, 8, 9, 4096, 65_537] {
            assert_eq!(count(cuts, 0, &data).0, whole);
            assert_eq!(count(cuts, 100_000, &data).1, Some(whole));
            let longer = [&data[..], &[1; 5000]].concat();
            assert_eq!(count(cuts, 100_000, &longer).1, Some(whole), "a file that only grew, in parts of {cuts}");
        }
        let mut other = data.clone();
        other[99_999] ^= 1;
        assert_ne!(count(100_000, 0, &other).0, whole);
        assert_eq!(Meter::at(0).at_mark, Some(Passed::default()).map(|_| Meter::default().now()));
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
        for device in ["CON .txt", "com1.log", "COM¹", "lpt³.a.b", "CONIN$", "conout$", "Aux"] {
            assert_eq!(safe_local_name(device).unwrap(), format!("_{device}"));
        }
        for file in ["CONFIG", "COM", "COM0", "COM10", "LPT", "console.txt", "nul_", "한COM1"] {
            assert_eq!(safe_local_name(file).unwrap(), file);
        }
        assert_eq!(safe_local_name("x..").unwrap(), "x._");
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
    use russh_sftp::extensions::{HardlinkExtension, PosixRenameExtension};
    use russh_sftp::protocol::{Attrs, Data, File, Handle, Name, Packet, SftpHandle, SftpString, Status, Version};
    use std::collections::HashSet;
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
        /// says "written", but the last byte of every WRITE is lost
        loses_bytes: bool,
        /// a program on this PC has written the rest of this file by the time the server is asked how long its own is
        saves: Option<&'static str>,
        refuses_setstat: bool,
        refuses_remove: bool,
        /// new files always get this mode
        fixed_mode: Option<u32>,
        /// somebody deletes the temporary file at the end
        loses_part: bool,
        /// nobody may know what is there: it only takes files
        only_takes: bool,
        /// nobody may look at a temporary file
        hides_part: bool,
        /// nor make one
        refuses_part: bool,
        /// somebody else makes the target while the upload runs
        target_appears: bool,
        /// it cannot say why, but closing a file never works
        close_fails: bool,
        /// the target of a link disappears as soon as the link was read
        target_vanishes: bool,
        /// existing files cannot be opened for writing, like a program that is running
        busy: bool,
        /// somebody makes a private file of the target while the upload runs
        chmods_target: bool,
        /// or gives it an access control list
        lists_early: bool,
        /// the answer to "does the file have an access control list?" (default: what is true)
        acl: Option<Acl>,
        /// after this many answers nobody can tell any more
        lister_stops: Option<usize>,
        /// knows posix-rename
        posix: bool,
        /// can give a file a second name
        links: bool,
        /// can say whether everything is on the disk
        syncs: bool,
        /// it can, but the disk is full: the size looks right all the same
        never_syncs: bool,
        /// can copy by itself
        copies: bool,
        /// the disk is full, and the server only says so at the very end: when it is asked, or when the file is closed
        full: bool,
        /// somebody puts a link to /victim in the place of the target before it is emptied
        links_target: bool,
        /// somebody gives the target an access control list just before it is replaced
        lists_target: bool,
        /// the same with a private mode
        chmods_last: bool,
        /// this many times it refuses to give a file the name of the target
        refuses_name: usize,
        /// the target cannot get another name
        refuses_move: bool,
        /// tells neither upper from lower case nor the two ways to write Korean, like macOS
        folds: bool,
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
        /// last change
        time: u32,
    }
    fn node(mode: u32, uid: u32, data: &str) -> Node {
        Node { mode, uid, gid: uid, data: data.into(), acl: false, time: 1 }
    }

    type Files = Arc<PMutex<HashMap<String, Node>>>;

    struct Server {
        files: Files,
        h: Habits,
        /// two names of the same file (copies here: what others do to it happens to both)
        twins: Option<(String, String)>,
        /// open files and the names that they have now
        open: HashMap<String, String>,
        /// open files that TAC has made
        made: HashSet<String>,
        /// files without any name, which are still there as long as they are open
        gone: HashMap<String, Node>,
        /// folders that are being listed
        listed: HashSet<String>,
        /// what was asked for, in the order of time
        log: Log,
    }
    type Log = Arc<PMutex<Vec<String>>>;

    fn server(files: &Files, h: Habits, log: &Log) -> Server {
        Server {
            files: files.clone(),
            h,
            twins: None,
            open: HashMap::new(),
            made: HashSet::new(),
            gone: HashMap::new(),
            listed: HashSet::new(),
            log: log.clone(),
        }
    }

    impl Server {
        fn handle(&mut self, id: u32, path: &str) -> Result<Handle, StatusCode> {
            let h = format!("h{}", self.open.len());
            self.open.insert(h.clone(), path.to_string());
            Ok(Handle { id, handle: h.into() })
        }
        /// Something with the open file, whatever its name is now.
        fn with<T>(&mut self, h: &SftpHandle, work: impl FnOnce(&str, &mut Node) -> Result<T, StatusCode>) -> Result<T, StatusCode> {
            let at = &self.open[&name(h)];
            match self.files.lock().get_mut(at) {
                Some(n) => work(at, n),
                None => work(at, self.gone.get_mut(at).ok_or(StatusCode::Failure)?),
            }
        }
        /// The file at `path` loses this name.
        fn leave(&mut self, files: &mut HashMap<String, Node>, path: &str) {
            let Some(n) = files.remove(path) else { return };
            let now = match self.twins.take() {
                Some((a, b)) if a == path => b,
                Some((a, b)) if b == path => a,
                twins => {
                    self.twins = twins;
                    let key = format!("gone {}", self.gone.len());
                    self.gone.insert(key.clone(), n);
                    key
                }
            };
            self.open.values_mut().filter(|at| *at == path).for_each(|at| *at = now.clone());
        }
        /// The end of a full disk.
        fn cut_short(&mut self, h: &SftpHandle) -> bool {
            self.h.full
                && self.made.contains(&name(h))
                && self.with(h, |_, n| {
                    Ok(n.data == b"new" && {
                        n.data.pop();
                        true
                    })
                }) == Ok(true)
        }
        /// The server keeps its names in its own character set; the tests look at them as text.
        fn path(&self, p: SftpString) -> String {
            let text = self.h.charset.text(&p);
            assert_eq!(self.h.charset.name(&text).as_deref(), Some(&p[..]), "not in this server's character set: {p:?}");
            let there = self.files.lock().keys().find(|k| self.h.folds && folded(k) == folded(&text)).cloned();
            there.unwrap_or(text)
        }
        fn missing(&self) -> StatusCode {
            self.h.missing.unwrap_or(StatusCode::NoSuchFile)
        }
        fn attrs(&self, id: u32, path: &str, follow: bool) -> Result<Attrs, StatusCode> {
            let (files, root) = (self.files.lock(), node(DIR | 0o755, 0, ""));
            let mut n = files.get(path).or((path == "/").then_some(&root)).ok_or(self.missing())?;
            while follow && n.mode & TYPE_BITS == LINK {
                n = files.get(std::str::from_utf8(&n.data).unwrap()).ok_or(self.missing())?;
            }
            self.told(id, n)
        }
        fn told(&self, id: u32, n: &Node) -> Result<Attrs, StatusCode> {
            let mut attrs = FileAttributes::empty();
            attrs.size = Some(n.data.len() as u64);
            (attrs.atime, attrs.mtime) = (Some(n.time), Some(n.time));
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
            let all = self.files.clone();
            let mut files = all.lock();
            let twins = self.twins.clone().map(|(a, b)| [a, b]).unwrap_or_default();
            if from == "/f" || to == "/f" {
                let (lists, chmods) = (std::mem::take(&mut self.h.lists_target), std::mem::take(&mut self.h.chmods_last));
                let same = twins.iter().filter(|_| twins.iter().any(|t| t == "/f"));
                for name in same.map(|t| &t[..]).chain(["/f"]) {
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
            if !files.contains_key(from) {
                return Err(StatusCode::NoSuchFile);
            }
            if !replace && files.contains_key(to) {
                return Err(StatusCode::Failure);
            }
            if twins.iter().any(|t| t == from) && twins.iter().any(|t| t == to) {
                return ok(id); // POSIX: nothing happens
            }
            self.leave(&mut files, to);
            let f = files.remove(from).unwrap();
            files.insert(to.to_string(), f);
            self.open.values_mut().filter(|at| *at == from).for_each(|at| *at = to.to_string());
            if let Some((a, b)) = &mut self.twins {
                [a, b].into_iter().filter(|t| *t == from).for_each(|t| *t = to.to_string());
            }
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
            for (known, name) in [
                (self.h.posix, "posix-rename@openssh.com"),
                (self.h.links, "hardlink@openssh.com"),
                (self.h.syncs, "fsync@openssh.com"),
                (self.h.copies, "copy-data"),
            ] {
                if known {
                    v.extensions.insert(name.into(), "1".into());
                }
            }
            Ok(v)
        }
        async fn extended(&mut self, id: u32, request: String, data: Vec<u8>) -> Result<Packet, StatusCode> {
            // only for the two last ones
            let string = |at: usize| {
                let end = at + 4 + u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
                (SftpHandle::from(data[at + 4..end].to_vec()), end)
            };
            match &request[..] {
                "fsync@openssh.com" => {
                    if self.h.never_syncs || self.cut_short(&string(0).0) {
                        return Err(StatusCode::Failure);
                    }
                    return ok(id).map(Packet::Status);
                }
                "copy-data" => {
                    let (from, end) = string(0);
                    let number = |at: usize| u64::from_be_bytes(data[at..at + 8].try_into().unwrap()) as usize;
                    let (offset, len, (to, _)) = (number(end), number(end + 8), string(end + 16));
                    let part = self.with(&from, |_, n| Ok(n.data[offset..offset + len].to_vec()))?;
                    return self.write(id, to, offset as u64, part).await.map(Packet::Status);
                }
                _ => {}
            }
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
                    self.twins = Some((old, new));
                    ok(id).map(Packet::Status)
                }
                _ => Err(StatusCode::OpUnsupported),
            }
        }
        async fn open(&mut self, id: u32, path: SftpString, flags: OpenFlags, attrs: FileAttributes) -> Result<Handle, StatusCode> {
            let path = self.path(path);
            let all = self.files.clone();
            let mut files = all.lock();
            if self.h.links_target && flags.contains(OpenFlags::TRUNCATE) {
                files.insert("/f".into(), node(LINK | 0o777, OTHER, "/victim"));
            }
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
                return self.handle(id, &path);
            }
            if self.h.refuses_part {
                return Err(StatusCode::PermissionDenied);
            }
            assert!(flags.contains(OpenFlags::EXCLUDE), "a new file must really be new");
            if files.contains_key(&path) {
                return Err(StatusCode::Failure);
            }
            let mode = self.h.fixed_mode.or(attrs.permissions).unwrap_or(0o644);
            files.insert(path.clone(), node(FILE | mode, ME, ""));
            self.log.lock().push(format!("create {path}"));
            let made = self.handle(id, &path)?;
            self.made.insert(name(&made.handle));
            Ok(made)
        }
        async fn close(&mut self, id: u32, h: SftpHandle) -> Result<Status, StatusCode> {
            if self.cut_short(&h) || self.h.close_fails && self.made.contains(&name(&h)) {
                return Err(StatusCode::Failure);
            }
            let at = &self.open[&name(&h)];
            if self.h.loses_part && at.ends_with(".tacpart") {
                self.files.lock().remove(at);
            }
            ok(id)
        }
        async fn write(&mut self, id: u32, h: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
            let part = self.with(&h, |at, n| {
                n.data.resize(n.data.len().max(offset as usize + data.len()), 0);
                n.data[offset as usize..offset as usize + data.len()].copy_from_slice(&data);
                Ok(at.ends_with(".tacpart"))
            })?;
            if self.h.loses_bytes {
                self.with(&h, |_, n| Ok(n.data.pop()))?;
            }
            if part && self.h.chmods_target {
                self.files.lock().get_mut("/f").unwrap().mode = FILE | 0o600;
            }
            if part && self.h.target_appears {
                self.files.lock().insert("/f".into(), node(FILE | 0o644, OTHER, "of somebody else"));
            }
            if part && self.h.lists_early {
                self.files.lock().get_mut("/f").unwrap().acl = true;
            }
            ok(id)
        }
        async fn read(&mut self, _: u32, _: SftpHandle, _: u64, _: u32) -> Result<Data, StatusCode> {
            Err(StatusCode::Eof)
        }
        async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            let path = self.path(path);
            if self.h.only_takes && path != "/" || self.h.hides_part && path.ends_with(".tacpart") {
                return Err(StatusCode::PermissionDenied);
            }
            self.attrs(id, &path, true)
        }
        async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            let path = self.path(path);
            if self.h.no_lstat {
                return Err(StatusCode::OpUnsupported);
            }
            if self.h.only_takes && !matches!(&path[..], "/" | "/.") {
                return Err(StatusCode::PermissionDenied);
            }
            self.attrs(id, if path == "/." { "/" } else { &path }, false) // the top has this name as well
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
            if let Some(path) = self.h.saves.take() {
                std::fs::write(path, [&letters()[..], b"more"].concat()).unwrap();
            }
            if self.h.no_fstat {
                return Err(StatusCode::OpUnsupported);
            }
            let n = self.with(&h, |_, n| Ok(n.clone()))?;
            self.told(id, &n)
        }
        async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
            assert_eq!(&path[..], b".", "only asked for the folder where we start");
            Ok(Name { id, files: vec![File::dummy("/home/me")] })
        }
        async fn fsetstat(&mut self, id: u32, h: SftpHandle, attrs: FileAttributes) -> Result<Status, StatusCode> {
            if self.h.refuses_setstat || attrs.uid.is_some_and(|u| u != ME) {
                return Err(StatusCode::PermissionDenied);
            }
            self.with(&h, |_, n| {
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
            })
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
            let all = self.files.clone();
            let mut files = all.lock();
            if !files.contains_key(&path) {
                return Err(StatusCode::NoSuchFile);
            }
            self.log.lock().push(format!("remove {path}"));
            self.leave(&mut files, &path);
            ok(id)
        }
        async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
            let path = self.path(path);
            self.handle(id, &path)
        }
        async fn readdir(&mut self, id: u32, h: SftpHandle) -> Result<Name, StatusCode> {
            if !self.listed.insert(name(&h)) {
                return Err(StatusCode::Eof);
            }
            let (dir, files) = (&self.open[&name(&h)], self.files.lock());
            let mut inside: Vec<_> = files.iter().filter(|(p, _)| *p != "/" && parent(p) == dir).collect();
            inside.sort_by_key(|(p, _)| p.to_string());
            let entry = |(p, n): (&String, &Node)| {
                let mut f = File::dummy(p.rsplit('/').next().unwrap());
                (f.attrs, f.attrs.uid) = (only_mode(n.mode), Some(n.uid));
                f
            };
            Ok(Name { id, files: inside.into_iter().map(entry).collect() })
        }
        async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
            let path = self.path(path);
            let mut files = self.files.lock();
            if files.keys().any(|p| parent(p) == path) {
                return Err(StatusCode::Failure);
            }
            files.remove(&path).ok_or(StatusCode::NoSuchFile)?;
            self.log.lock().push(format!("remove {path}"));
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
            let start = [
                ("/폴더", node(DIR | 0o755, ME, "")),
                ("/폴더/보고서.txt", node(FILE | 0o640, ME, "old")),
                ("/링크", node(LINK | 0o777, ME, "/폴더/보고서.txt")),
            ];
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
            ("-rw-r--r--  ", Acl::No), // `df` of BSD or macOS
            ("-rw-r--r--  unknown", Acl::Unknown),
            ("-rw-r--r--  nfs", Acl::Unknown), // shown only if this mount can ask the other computer for lists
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

    /// A tab in which the user answers every question at once. The questions go to `log`, with the path.
    fn consent(log: &Log, answer: impl Fn() -> &'static str + Send + Sync + 'static) -> Consent {
        let questions = Arc::new(ssh::Questions::default());
        let (q, log) = (questions.clone(), log.clone());
        let events = Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(ev) = body else { panic!() };
            let ev: serde_json::Value = serde_json::from_str(&ev).unwrap();
            assert_eq!(ev["type"], "question");
            log.lock().push(format!("{} {}", ev["topic"].as_str().unwrap(), ev["path"].as_str().unwrap()));
            q.answer(ev["requestId"].as_str().unwrap(), answer().into());
            Ok(())
        });
        Consent::new(events, questions)
    }

    /// The same, `times` times in one tab. Also returns the questions and notes to the user.
    async fn run_twice(h: Habits, start: &[(&str, Node)], dest: &str, is_dir: bool, times: usize) -> (CmdResult<()>, HashMap<String, Node>, Vec<String>) {
        run_all(h, start, &vec![(dest, is_dir); times]).await
    }

    /// A letter box: new files go in, but nobody hears what is there. A file that is there stays as it is.
    #[tokio::test]
    async fn a_server_that_only_takes_files() {
        for (posix, links) in [(false, false), (true, false), (true, true)] {
            let h = Habits { only_takes: true, posix, links, ..Default::default() };
            let (r, files, _) = run_all(h, &[], &[("/f", false)]).await;
            r.unwrap();
            assert_eq!(files["/f"].data, b"new");
            let (r, files, _) = run_all(h, &[("/f", node(FILE | 0o644, ME, "old"))], &[("/f", false)]).await;
            assert_eq!(r.unwrap_err().code, "PERMISSION_DENIED");
            assert_eq!(files["/f"].data, b"old");
        }
    }

    /// The user agreed to replace a folder. What is saved into it while other files are on their way is not part of that.
    #[tokio::test]
    async fn a_file_that_turned_up_after_the_question() {
        let start = [("/d", node(DIR | 0o755, ME, "")), ("/d/a", node(FILE | 0o644, ME, "old")), ("/d/한", node(FILE | 0o644, ME, "old"))];
        let files: Files = Arc::new(PMutex::new(start.iter().map(|(p, n)| (p.to_string(), n.clone())).collect()));
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, server(&files, Habits::default(), &Log::default())).await;
        let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
        let src = std::env::temp_dir().join(format!("tac-up-{}", uuid::Uuid::new_v4()));
        std::fs::write(&src, "new").unwrap();
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
        let mut pr = Progress {
            ch: &ch,
            total: 3,
            done: 0,
            start: Instant::now(),
            last_emit: Instant::now(),
            leftover: &mut leftover,
            unmarked: false,
            landed: HashMap::new(),
        };
        let (conns, stop) = (SftpConns::default(), Stop { cancel: &cancel, closing: &closing });
        let consent = consent(&Log::default(), || "ok");
        let folders = HashMap::from([("/".to_string(), Arc::new(r.folder("/").await.unwrap()))]);
        let mut up =
            Uploads { r: &r, server: "", conns: &conns, stop: &stop, folders, start: vec![], shell: Shell::Says(Box::new(|_| Acl::No)), consent: &consent };
        let job = |dest: &str, is_dir| Job { src: src.to_string_lossy().into(), dest: dest.into(), size: 3, is_dir, overwrite: true, new: false, seen: None };
        let mut jobs = vec![
            job("/d", true),
            job("/d/.x", false),
            job("/d/A", false),
            job("/d/a", false),
            job("/d/b", false),
            job("/d/n", true),
            job("/d/n/x", false),
            job("/d/é", false),
            job("/d/한", false),
        ];
        up.what_is_new(&mut jobs).await.unwrap();
        // ".x" may be there without being shown, "A" may be the "a" that is there, and "é" written in another way
        assert_eq!(jobs.iter().filter(|j| j.new).map(|j| &j.dest[..]).collect::<Vec<_>>(), ["/d/b", "/d/n", "/d/n/x"]);
        files.lock().insert("/d/b".into(), node(FILE | 0o644, ME, "theirs"));
        up.job(&jobs[0], &mut pr).await.unwrap();
        up.job(&jobs[3], &mut pr).await.unwrap();
        assert_eq!(up.job(&jobs[4], &mut pr).await.unwrap_err().code, "EXISTS");
        let now = files.lock().clone();
        assert_eq!((&now["/d/a"].data[..], &now["/d/b"].data[..]), (&b"new"[..], &b"theirs"[..]));
        // a folder that this server cannot have does not keep the others from being asked about
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, server(&files, Habits { charset: Charset::EucKr, ..Default::default() }, &Log::default())).await;
        let r = Remote::new(here, 10, Charset::EucKr).await.unwrap();
        let up = Uploads {
            r: &r,
            server: "",
            conns: &conns,
            stop: &stop,
            folders: HashMap::new(),
            start: vec![],
            shell: Shell::Says(Box::new(|_| Acl::No)),
            consent: &consent,
        };
        let mut jobs = vec![job("/d", true), job("/d/🐱", true), job("/d/🐱/x", false), job("/d/x", false)];
        up.what_is_new(&mut jobs).await.unwrap();
        assert_eq!(jobs.iter().map(|j| j.new).collect::<Vec<_>>(), [false, false, false, true]);
        std::fs::remove_file(src).unwrap();
    }

    /// On such a server the second file would take the place of the first, and both would be "done".
    #[tokio::test]
    async fn two_names_that_are_one_on_the_server() {
        let nfd = "/\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt";
        assert_eq!((folded(nfd), folded("/A/가각힣")), (PathBuf::from("/한글.txt"), PathBuf::from("/a/가각힣")));
        for (a, b) in [("/Readme", "/README"), ("/한글.txt", nfd), (nfd, "/한글.txt")] {
            for posix in [true, false] {
                let h = |folds| Habits { folds, posix, links: posix, ..Default::default() };
                let (r, files, _) = run_all(h(true), &[], &[(a, false), (b, false)]).await;
                assert_eq!(r.unwrap_err().code, "SAME_NAME");
                assert_eq!(files.into_keys().collect::<Vec<_>>(), [a]);
                let (r, files, _) = run_all(h(false), &[], &[(a, false), (b, false), (b, false)]).await;
                r.unwrap();
                assert_eq!(files.len(), 2);
            }
        }
        // the folders are one as well, and the files in them
        let (r, files, _) =
            run_all(Habits { folds: true, ..Default::default() }, &[], &[("/A", true), ("/A/x", false), ("/a", true), ("/a/x", false), ("/a/y", false)]).await;
        assert_eq!(r.unwrap_err().code, "SAME_NAME");
        assert!(files.len() == 3, "{:?}", files.keys());
    }

    /// The time of a file on a server is in whole seconds. A program that saves twice in one leaves no trace of the
    /// second time, and what was read in between is neither the one nor the other.
    #[tokio::test]
    async fn a_file_that_changes_twice_in_a_second() {
        struct Busy(u32, usize);
        impl russh_sftp::server::Handler for Busy {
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
            async fn fstat(&mut self, id: u32, _: SftpHandle) -> Result<Attrs, StatusCode> {
                Ok(Attrs { id, attrs: FileAttributes { size: Some(4), mtime: Some(self.0), atime: Some(self.0), ..FileAttributes::empty() } })
            }
            async fn read(&mut self, id: u32, _: SftpHandle, offset: u64, _: u32) -> Result<Data, StatusCode> {
                if offset >= 4 {
                    return Err(StatusCode::Eof);
                }
                // two bytes at a time: the first half of what was there, the second half of what is there now
                let data = if self.1 == 0 { b"oldd" } else { b"newe" };
                self.1 += 1;
                Ok(Data { id, data: data[offset as usize..][..2].to_vec() })
            }
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
        for seen in [None, Some((Some(now), Instant::now()))] {
            let dir = std::env::temp_dir().join(format!("tac-busy-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, Busy(now, 0)).await;
            let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
            let j = Job { src: "/f".into(), dest: dir.join("f").to_string_lossy().into(), size: 4, is_dir: false, overwrite: false, new: false, seen };
            let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
            let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
            let mut pr = Progress {
                ch: &ch,
                total: 4,
                done: 0,
                start: Instant::now(),
                last_emit: Instant::now(),
                leftover: &mut leftover,
                unmarked: false,
                landed: HashMap::new(),
            };
            download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await.unwrap();
            assert_eq!(std::fs::read_to_string(&j.dest).unwrap(), "newe");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A server that says "the end" too early and stays with it: half a file is not a file.
    #[tokio::test]
    async fn a_file_that_ends_too_early_every_time() {
        struct Half;
        impl russh_sftp::server::Handler for Half {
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
            async fn fstat(&mut self, id: u32, _: SftpHandle) -> Result<Attrs, StatusCode> {
                Ok(Attrs { id, attrs: FileAttributes { size: Some(8), mtime: Some(1000), atime: Some(1000), ..FileAttributes::empty() } })
            }
            async fn read(&mut self, id: u32, _: SftpHandle, offset: u64, _: u32) -> Result<Data, StatusCode> {
                if offset >= 4 {
                    Err(StatusCode::Eof)
                } else {
                    Ok(Data { id, data: b"half"[offset as usize..].to_vec() })
                }
            }
        }
        for old in [None, Some("old")] {
            let dir = std::env::temp_dir().join(format!("tac-half-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let dest = dir.join("f");
            old.map(|o| std::fs::write(&dest, o).unwrap());
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, Half).await;
            let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
            let j = Job { src: "/f".into(), dest: dest.to_string_lossy().into(), size: 8, is_dir: false, overwrite: true, new: old.is_none(), seen: None };
            let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
            let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
            let mut pr = Progress {
                ch: &ch,
                total: 8,
                done: 0,
                start: Instant::now(),
                last_emit: Instant::now(),
                leftover: &mut leftover,
                unmarked: false,
                landed: HashMap::new(),
            };
            let got = download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await;
            assert_eq!(got.unwrap_err().code, "INCOMPLETE");
            assert_eq!(std::fs::read_to_string(&dest).ok().as_deref(), old);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), old.iter().count(), "temporary file left");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn letters() -> Vec<u8> {
        (0..600_000u32).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// Sends `letters()` with `send_whole`; `meanwhile` happens when the first 256 KB are read, and, with 1, when they are
    /// read once more. Only the first `there` bytes are in the file at the beginning, although there were 600,000 when the
    /// transfer was planned. Returns what the server has if that worked.
    async fn send_while(saves: bool, there: usize, meanwhile: impl Fn(&str, usize) + Send + Sync + 'static) -> CmdResult<Vec<u8>> {
        let src = std::env::temp_dir().join(format!("tac-save-{}", uuid::Uuid::new_v4())).to_string_lossy().into_owned();
        std::fs::write(&src, &letters()[..there]).unwrap();
        let files: Files = Default::default();
        let (here, there) = tokio::io::duplex(1 << 20);
        let h = Habits { saves: saves.then(|| &*Box::leak(src.clone().into_boxed_str())), ..Default::default() };
        russh_sftp::server::run(there, server(&files, h, &Log::default())).await;
        let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
        let j = Job { src: src.clone(), dest: "/f".into(), size: 600_000, is_dir: false, overwrite: true, new: false, seen: None };
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let (at, times) = (src.clone(), AtomicUsize::new(0));
        let ch = Channel::new(move |_| {
            meanwhile(&at, times.fetch_add(1, Ordering::SeqCst)); // progress is told every 150 ms, so not for every part
            Ok(())
        });
        let mut leftover = Vec::new();
        let long_ago = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        let mut pr = Progress {
            ch: &ch,
            total: 600_000,
            done: 0,
            start: long_ago,
            last_emit: long_ago,
            leftover: &mut leftover,
            unmarked: false,
            landed: HashMap::new(),
        };
        let to = create_remote(&r, "/part", None).await.unwrap();
        let mut file = tokio::fs::File::open(&src).await.unwrap();
        let sent = send_whole(&mut file, &r, &to, "/part", &j, "", &mut pr, &Stop { cancel: &cancel, closing: &closing }).await;
        std::fs::remove_file(&src).unwrap();
        let there = files.lock()["/part"].data.clone();
        sent.map(|_| there)
    }

    /// Found by the long run of chaos.rs. A program that saves empties the file and writes it anew. Who reads it at that
    /// moment sees an end that is none: TAC sent the first part, saw that the file began with it, and said "done, and
    /// the file has grown".
    #[tokio::test]
    async fn the_beginning_of_a_file_that_is_being_saved_is_not_the_file() {
        let empties = |src: &str| std::fs::File::options().write(true).open(src).unwrap().set_len(256 * 1024).unwrap();
        // it is written again before TAC looks once more, or only after that
        for soon in [true, false] {
            let there = send_while(soon, 600_000, move |src, n| match n {
                0 => empties(src),
                1 if !soon => std::fs::write(src, [&letters()[..], b"more"].concat()).unwrap(),
                _ => {}
            });
            let there = there.await.unwrap();
            assert_eq!(there.len(), 600_004, "{soon}");
            assert!(there == [&letters()[..], b"more"].concat());
        }
        // or it was emptied before TAC began to read
        let there = send_while(true, 256 * 1024, |_, _| {}).await.unwrap();
        assert_eq!(there.len(), 600_004);
    }

    /// Half of the old and half of the new content, and the program that wrote it still has the file open. Windows says that
    /// the time of the last change may be late then, but it is not.
    #[tokio::test]
    async fn a_file_that_somebody_keeps_open_is_read_again() {
        let open = Arc::new(PMutex::new(None));
        let keep = open.clone();
        let there = send_while(false, 600_000, move |src, n| {
            if n > 0 {
                return;
            }
            let mut f = std::fs::File::options().write(true).open(src).unwrap();
            let before = f.metadata().unwrap().modified().unwrap();
            std::thread::sleep(Duration::from_millis(30));
            std::io::Write::write_all(&mut f, &[b'b'; 600_000]).unwrap();
            assert_ne!(std::fs::metadata(src).unwrap().modified().unwrap(), before);
            *keep.lock() = Some(f);
        })
        .await
        .unwrap();
        assert!(there == [b'b'; 600_000], "{} bytes of the old content", there.iter().filter(|b| **b != b'b').count());
    }

    /// The same the other way round: the file on the server is being saved.
    #[tokio::test]
    async fn the_beginning_of_a_remote_file_that_is_being_saved_is_not_the_file() {
        /// what is in the file before the first question, after it, and from the second one on
        struct Saving(usize, [&'static str; 2]);
        impl Saving {
            fn now(&self) -> &'static [u8] {
                self.1.get(self.0).copied().unwrap_or("wholefile!").as_bytes()
            }
        }
        impl russh_sftp::server::Handler for Saving {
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
            async fn fstat(&mut self, id: u32, _: SftpHandle) -> Result<Attrs, StatusCode> {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
                let size = self.now().len() as u64;
                self.0 += 1; // the program goes on after every question
                Ok(Attrs { id, attrs: FileAttributes { size: Some(size), mtime: Some(now), atime: Some(now), ..FileAttributes::empty() } })
            }
            async fn read(&mut self, id: u32, _: SftpHandle, offset: u64, _: u32) -> Result<Data, StatusCode> {
                match self.now().get(offset as usize..) {
                    Some(d) if !d.is_empty() => Ok(Data { id, data: d.to_vec() }),
                    _ => Err(StatusCode::Eof),
                }
            }
        }
        // It is emptied while it is read; the same, and it was shorter when the transfer was planned; or before it is read.
        for (planned, was) in [(9, ["wholefile", "whol"]), (4, ["wholefile", "whol"]), (9, ["whol", "whol"])] {
            let dir = std::env::temp_dir().join(format!("tac-saving-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, Saving(0, was)).await;
            let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
            let j =
                Job { src: "/f".into(), dest: dir.join("f").to_string_lossy().into(), size: planned, is_dir: false, overwrite: false, new: false, seen: None };
            let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
            let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
            let mut pr = Progress {
                ch: &ch,
                total: 9,
                done: 0,
                start: Instant::now(),
                last_emit: Instant::now(),
                leftover: &mut leftover,
                unmarked: false,
                landed: HashMap::new(),
            };
            download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await.unwrap();
            assert_eq!(std::fs::read_to_string(&j.dest).unwrap(), "wholefile!");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Programs empty a file before they write it. Who looks in between must not take that for the file.
    #[tokio::test]
    async fn a_file_that_is_being_saved_is_not_empty() {
        struct Saving(usize);
        impl Saving {
            fn attrs(&self, id: u32) -> Attrs {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
                Attrs {
                    id,
                    attrs: FileAttributes { size: Some(if self.0 < 2 { 0 } else { 4 }), mtime: Some(now), atime: Some(now), ..FileAttributes::empty() },
                }
            }
        }
        impl russh_sftp::server::Handler for Saving {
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
            async fn fstat(&mut self, id: u32, _: SftpHandle) -> Result<Attrs, StatusCode> {
                let told = self.attrs(id);
                self.0 += 1; // the third question comes after the program has written
                Ok(told)
            }
            async fn read(&mut self, id: u32, _: SftpHandle, offset: u64, _: u32) -> Result<Data, StatusCode> {
                if self.0 < 2 || offset >= 4 {
                    return Err(StatusCode::Eof);
                }
                Ok(Data { id, data: b"new!"[offset as usize..].to_vec() })
            }
        }
        let dir = std::env::temp_dir().join(format!("tac-saving-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, Saving(0)).await;
        let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
        let j = Job { src: "/f".into(), dest: dir.join("f").to_string_lossy().into(), size: 4, is_dir: false, overwrite: false, new: false, seen: None };
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
        let mut pr = Progress {
            ch: &ch,
            total: 4,
            done: 0,
            start: Instant::now(),
            last_emit: Instant::now(),
            leftover: &mut leftover,
            unmarked: false,
            landed: HashMap::new(),
        };
        // either it waits for the whole content or it says that it could not: but it is never "done" with nothing in it
        match download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await {
            Ok(()) => assert_eq!(std::fs::read_to_string(&j.dest).unwrap(), "new!"),
            Err(e) => assert_eq!((e.code, std::path::Path::new(&j.dest).exists()), ("CHANGED", false)),
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The same for several files and folders, one after the other. The first one is where the user is.
    async fn run_all(h: Habits, start: &[(&str, Node)], jobs: &[(&str, bool)]) -> (CmdResult<()>, HashMap<String, Node>, Vec<String>) {
        let files: Files = Arc::new(PMutex::new(start.iter().map(|(p, n)| (p.to_string(), n.clone())).collect()));
        let (here, there) = line(h.line);
        let told = Log::default();
        russh_sftp::server::run(there, server(&files, h, &Log::default())).await;
        let trouble = h.line.to_server.or(h.line.to_client).is_some();
        // Faults start at packet 1. INIT (packet 0) must finish even when hundreds
        // of test servers start at once. Keep the 1 s deadline for every fault.
        static STARTING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);
        let starting = STARTING.acquire().await.unwrap();
        let r = Remote::new(here, 10, h.charset).await.unwrap();
        if trouble {
            r.set_test_timeout(1);
        }
        drop(starting);
        let src = std::env::temp_dir().join(format!("tac-up-{}", uuid::Uuid::new_v4()));
        std::fs::write(&src, "new").unwrap();
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let notes = told.clone();
        let ch = Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(ev) = body else { panic!() };
            let ev: serde_json::Value = serde_json::from_str(&ev).unwrap();
            if ev["type"] == "note" {
                notes.lock().push(format!("note {}", ev["file"].as_str().unwrap()));
            }
            Ok(())
        });
        let mut leftover = Vec::new();
        let mut pr = Progress {
            ch: &ch,
            total: 3,
            done: 0,
            start: Instant::now(),
            last_emit: Instant::now(),
            leftover: &mut leftover,
            unmarked: false,
            landed: HashMap::new(),
        };
        let (conns, stop) = (SftpConns::default(), Stop { cancel: &cancel, closing: &closing });
        let dir = parent(jobs[0].0).to_string();
        let answers = AtomicUsize::new(0);
        let shell = Shell::Says(Box::new(|path| match (h.acl, files.lock().get(path)) {
            _ if h.lister_stops.is_some_and(|n| answers.fetch_add(1, Ordering::SeqCst) >= n) => Acl::Unknown,
            (Some(acl), _) => acl,
            (_, None) => Acl::Unknown,
            (_, Some(n)) => {
                if n.acl {
                    Acl::Yes
                } else {
                    Acl::No
                }
            }
        }));
        let there = files.clone();
        let consent = consent(&told, move || {
            assert!(!there.lock().keys().any(|p| p.ends_with(".tacpart")), "nothing is written before the user has answered");
            h.answer
        });
        let remote = r;
        let r = match remote.folder(&dir).await {
            Ok(f) => {
                let folders = HashMap::from([(dir.clone(), Arc::new(f))]);
                let mut up = Uploads { r: &remote, server: "", conns: &conns, stop: &stop, folders, start: vec![], shell, consent: &consent };
                let mut r = Ok(());
                for (dest, is_dir) in jobs {
                    let j =
                        Job { src: src.to_string_lossy().into(), dest: dest.to_string(), size: 3, is_dir: *is_dir, overwrite: true, new: false, seen: None };
                    r = r.and(up.job(&j, &mut pr).await);
                    for l in std::mem::take(pr.leftover) {
                        l.remove(&remote, &ch).await; // as `transfer` does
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
        let told = told.lock().clone();
        (r, files, told)
    }

    /// Deletes `path`. `answer` sees the server's files at the moment of the question. Returns what happened, in order.
    async fn delete(
        h: Habits,
        start: &[(&str, Node)],
        path: &str,
        answer: impl Fn(&mut HashMap<String, Node>) -> &'static str + Send + Sync + 'static,
    ) -> (CmdResult<()>, HashMap<String, Node>, Vec<String>) {
        split(h, start, path, true, answer).await
    }

    /// The same, or (`!delete`) only up to the point where the folder may be used: what comes before a new folder too.
    async fn split(
        h: Habits,
        start: &[(&str, Node)],
        path: &str,
        delete: bool,
        answer: impl Fn(&mut HashMap<String, Node>) -> &'static str + Send + Sync + 'static,
    ) -> (CmdResult<()>, HashMap<String, Node>, Vec<String>) {
        let files: Files = Arc::new(PMutex::new(start.iter().map(|(p, n)| (p.to_string(), n.clone())).collect()));
        let (here, there) = tokio::io::duplex(1 << 20);
        let log = Log::default();
        russh_sftp::server::run(there, server(&files, h, &log)).await;
        let r = Remote::new(here, 10, h.charset).await.unwrap();
        let f = files.clone();
        let consent = consent(&log, move || answer(&mut f.lock()));
        // like `SftpConn::split` and `remove`
        let work = async {
            let folder = r.folder(parent(path)).await.map_err(|e| map_err("", e))?;
            consent.folder(&r, &folder).await?;
            if !delete {
                return Ok(());
            }
            remove_entries(&r, &consent, &[(Arc::new(folder), path.rsplit('/').next().unwrap())]).await
        };
        let got = work.await;
        let (files, log) = (files.lock().clone(), log.lock().clone());
        (got, files, log)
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

    /// "/" has no name of its own. Taken for "no path at all" it means the home folder, and nobody would notice.
    #[tokio::test]
    async fn a_link_to_the_top_leads_there_and_not_home() {
        let dir = |uid| node(DIR | 0o755, uid, "");
        // the second time everybody may write there, and TAC looks more often
        for top in [0o755, 0o777] {
            for to in ["/", "//", "/.", "/srv/..", "/srv/../"] {
                let start = [("/", node(DIR | top, 0, "")), ("/up", node(LINK | 0o777, ME, to)), ("/srv", dir(0)), ("/home", dir(0)), ("/home/me", dir(ME))];
                let (r, files, _) = run_all(Habits { answer: "ok", ..Default::default() }, &start, &[("/up", true), ("/up/x", false)]).await;
                assert_eq!(r.map_err(|e| e.message), Ok(()), "{top:o} {to}");
                let new: Vec<_> = files.keys().filter(|p| !start.iter().any(|(s, _)| s == p)).collect();
                assert_eq!(new, ["/x"], "{to}");
            }
        }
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
        for overwrite in [false, true] {
            let dir = std::env::temp_dir().join(format!("tac-down-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let dest = dir.join("f").to_string_lossy().to_string();
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, Meanwhile(dest.clone())).await;
            let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
            let j = Job { src: "/f".into(), dest: dest.clone(), size: 3, is_dir: false, overwrite, new: false, seen: None };
            let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
            let ch = Channel::new(|_| Ok(()));
            let mut leftover = Vec::new();
            let mut pr = Progress {
                ch: &ch,
                total: 3,
                done: 0,
                start: Instant::now(),
                last_emit: Instant::now(),
                leftover: &mut leftover,
                unmarked: false,
                landed: HashMap::new(),
            };
            let got = download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await;
            assert_eq!(got.map_err(|e| e.code), Err("EXISTS"));
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), "theirs");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "temporary file left");
            if cfg!(windows) {
                assert!(std::fs::read_to_string(format!("{dest}:Zone.Identifier")).is_err(), "the file of the other program is left as it is");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Agreeing to replace a folder is not agreeing to replace what somebody saves into it afterwards. And who could not
    /// read the old file must not read the new one.
    #[tokio::test]
    async fn a_download_over_a_file() {
        for new in [true, false] {
            let dir = std::env::temp_dir().join(format!("tac-down-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let dest = dir.join("f");
            std::fs::write(&dest, "theirs").unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&dest, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
            let (here, there) = tokio::io::duplex(1 << 20);
            russh_sftp::server::run(there, Paths).await;
            let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
            let j = Job { src: "/f".into(), dest: dest.to_string_lossy().into(), size: 2, is_dir: false, overwrite: true, new, seen: None };
            let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
            let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
            let mut pr = Progress {
                ch: &ch,
                total: 2,
                done: 0,
                start: Instant::now(),
                last_emit: Instant::now(),
                leftover: &mut leftover,
                unmarked: false,
                landed: HashMap::new(),
            };
            let got = download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await;
            assert_eq!(got.err().map(|e| e.code), new.then_some("EXISTS"));
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), if new { "theirs" } else { "/f" });
            #[cfg(unix)]
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&dest.metadata().unwrap().permissions()) & 0o777, 0o600);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Every file holds its own path.
    struct Paths;
    impl russh_sftp::server::Handler for Paths {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn open(&mut self, id: u32, path: SftpString, _: OpenFlags, _: FileAttributes) -> Result<Handle, StatusCode> {
            Ok(Handle { id, handle: String::from_utf8(path.to_vec()).unwrap().into() })
        }
        async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
            ok(id)
        }
        async fn read(&mut self, id: u32, h: SftpHandle, offset: u64, _: u32) -> Result<Data, StatusCode> {
            let data = name(&h).into_bytes();
            if offset as usize >= data.len() {
                Err(StatusCode::Eof)
            } else {
                Ok(Data { id, data: data[offset as usize..].to_vec() })
            }
        }
    }

    /// Two files on the server can get the same name on this PC ("a:b" and "a?b"; on Windows "Readme" and "README" as
    /// well). The user agreed to replace what was here before, not what the same download brought a moment ago.
    #[tokio::test]
    async fn a_download_does_not_replace_its_own_files() {
        let mut cases = vec![("/d/a:b", "/d/a?b")];
        if cfg!(windows) {
            cases.extend([("/d/Readme", "/d/README"), ("/d/\u{e9}t\u{e9}", "/d/\u{c9}T\u{c9}"), ("/d/a.", "/d/a_")]);
        }
        for (first, second) in cases {
            // before: nothing there, or an old file
            for (old, overwrite) in [(false, false), (false, true), (true, true), (true, false)] {
                let dir = std::env::temp_dir().join(format!("tac-down-{}", uuid::Uuid::new_v4()));
                std::fs::create_dir(&dir).unwrap();
                let dest = |p: &str| dir.join(safe_local_name(p.rsplit('/').next().unwrap()).unwrap()).to_string_lossy().to_string();
                if old {
                    std::fs::write(dest(first), "old").unwrap();
                }
                let (here, there) = tokio::io::duplex(1 << 20);
                russh_sftp::server::run(there, Paths).await;
                let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
                let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
                let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
                let mut pr = Progress {
                    ch: &ch,
                    total: 3,
                    done: 0,
                    start: Instant::now(),
                    last_emit: Instant::now(),
                    leftover: &mut leftover,
                    unmarked: false,
                    landed: HashMap::new(),
                };
                let mut got = Vec::new();
                for src in [first, second] {
                    let j = Job { src: src.into(), dest: dest(src), size: 3, is_dir: false, overwrite, new: false, seen: None };
                    got.push(download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await);
                }
                let what = format!("{first} {second} old={old} overwrite={overwrite}");
                got[0].as_ref().map_err(|e| &e.message).expect(&what);
                let e = got[1].as_ref().expect_err(&what);
                assert!(e.code == "SAME_NAME" && !is_final(e) && e.message.contains(first), "{what}: {}", e.message);
                let kept = if old && !overwrite { "old" } else { first };
                assert_eq!(std::fs::read_to_string(dest(first)).unwrap(), kept, "{what}");
                assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{what}");
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    /// A link on this PC is replaced itself, not what it leads to: two names stay two files. Making one needs a right
    /// that not every Windows account has.
    #[tokio::test]
    async fn a_local_link_is_no_second_name() {
        let dir = std::env::temp_dir().join(format!("tac-down-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a"), "old").unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(dir.join("a"), dir.join("b"));
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(dir.join("a"), dir.join("b"));
        if made.is_err() {
            println!("[skip] this account may not make links");
            return;
        }
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, Paths).await;
        let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let (ch, mut leftover) = (Channel::new(|_| Ok(())), Vec::new());
        let mut pr = Progress {
            ch: &ch,
            total: 3,
            done: 0,
            start: Instant::now(),
            last_emit: Instant::now(),
            leftover: &mut leftover,
            unmarked: false,
            landed: HashMap::new(),
        };
        for n in ["a", "b"] {
            let j = Job { src: format!("/{n}"), dest: dir.join(n).to_string_lossy().into(), size: 2, is_dir: false, overwrite: true, new: false, seen: None };
            download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await.map_err(|e| e.message).unwrap();
        }
        assert_eq!(["a", "b"].map(|n| std::fs::read_to_string(dir.join(n)).unwrap()), ["/a", "/b"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two folders that get the same name become one, as before. The user has to know.
    #[tokio::test]
    async fn folders_that_become_one_are_told() {
        let dir = std::env::temp_dir().join(format!("tac-down-{}", uuid::Uuid::new_v4()));
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, Paths).await;
        let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
        let (cancel, closing) = (AtomicBool::new(false), AtomicBool::new(false));
        let notes = Log::default();
        let told = notes.clone();
        let ch = Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(ev) = body else { panic!() };
            let ev: serde_json::Value = serde_json::from_str(&ev).unwrap();
            if ev["type"] == "note" {
                told.lock().push(ev["file"].as_str().unwrap().into());
            }
            Ok(())
        });
        let mut leftover = Vec::new();
        let mut pr = Progress {
            ch: &ch,
            total: 0,
            done: 0,
            start: Instant::now(),
            last_emit: Instant::now(),
            leftover: &mut leftover,
            unmarked: true,
            landed: HashMap::new(),
        };
        for src in ["/d", "/d/a:b", "/d/c", "/d/a?b"] {
            let dest = src.split('/').skip(2).fold(dir.clone(), |d, n| d.join(safe_local_name(n).unwrap()));
            let j = Job { src: src.into(), dest: dest.to_string_lossy().into(), size: 0, is_dir: true, overwrite: false, new: false, seen: None };
            download_job(&r, &j, &Stop { cancel: &cancel, closing: &closing }, &mut pr).await.unwrap();
        }
        assert_eq!(*notes.lock(), ["/d/a?b"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn swaps() -> [(&'static str, Habits); 6] {
        let d = Habits::default();
        [
            ("OpenSSH", Habits { posix: true, links: true, syncs: true, copies: true, ..d }),
            ("posix-rename and fsync", Habits { posix: true, syncs: true, ..d }),
            ("posix-rename and links", Habits { posix: true, links: true, ..d }),
            ("posix-rename", Habits { posix: true, ..d }),
            ("links", Habits { links: true, ..d }),
            ("nothing", d),
        ]
    }
    /// Does TAC replace a file in one step there?
    fn one_step(h: &Habits) -> bool {
        h.posix && (h.links || h.syncs)
    }

    /// Up to 1.3.0 a server without posix-rename that took too long to delete the old file cost both: TAC took "no
    /// answer" for "not deleted" and cleaned up the new one. Here every single message of an upload comes too late or
    /// is the last one, one after the other.
    #[tokio::test]
    async fn no_answer_at_any_moment_never_loses_both_files() {
        const MESSAGES: usize = 60;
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
                    // the new one is complete and in its place, only its rights are not certain
                    Err(e) if e.code == "MODE_NOT_KEPT" && at == Some(b"new") => {}
                    Err(e) if matches!(e.code, "HALF_WRITTEN" | "OLD_KEPT" | "MODE_NOT_KEPT") => {
                        // what the message says is true
                        let there = |data: &[u8]| files.iter().any(|(p, n)| n.data == data && (p == "/f" || e.message.contains(&p[..])));
                        assert!(acl && !h.copies || there(b"old"), "{case}");
                        assert!(e.code != "HALF_WRITTEN" || there(b"new"), "{case}");
                    }
                    Err(_) => assert!(at == Some(b"old") || at == Some(b"new"), "{case}"),
                }
                let last = line.to_server.or(line.to_client) == Some(MESSAGES);
                assert!(!last || r.is_ok(), "more messages than this test looks at: {case}");
            }
        }
    }

    /// Somebody changes the rights of the file while the upload runs, and one message comes too late or is the last one.
    /// Up to the second review of 1.4.0 a public file could take the place of a private one, and the only file with the
    /// list could be deleted, without a word.
    #[tokio::test]
    async fn no_answer_at_any_moment_never_hides_that_rights_were_lost() {
        let d = Habits::default();
        for (what, h) in swaps() {
            let hazards = [Habits { chmods_target: true, ..d }, Habits { chmods_last: true, ..d }, Habits { lists_target: true, ..d }];
            // the last one cannot be noticed there, see `a_list_or_mode_that_comes_at_the_last_moment_is_not_lost`
            let hazards = &hazards[..if one_step(&h) && !h.links { 2 } else { 3 }];
            let runs =
                hazards.iter().flat_map(|z| (1..=45).flat_map(move |n| [true, false].map(|there| [true, false].map(|cut| (z, n, there, cut)))).flatten());
            let runs = runs.map(|(z, n, there, cut)| async move {
                let line = Line { to_server: there.then_some(n), to_client: (!there).then_some(n), cut };
                let h = Habits { line, chmods_target: z.chmods_target, chmods_last: z.chmods_last, lists_target: z.lists_target, ..h };
                (line, (z.lists_target, z.chmods_last), run(h, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await)
            });
            for (line, hazard @ (lists, _), (r, files)) in join_all(runs).await {
                let case = format!("{what}, {hazard:?}, {line:?}: {r:?} {files:?}");
                let said = r.as_ref().err().map(|e| (e.code, &e.message[..]));
                if lists {
                    let (_, text) = said.expect(&case);
                    assert!(files.iter().any(|(p, n)| n.data == b"old" && (p == "/f" || text.contains(&p[..]))), "{case}");
                } else if files.get("/f").is_some_and(|n| n.data == b"new" && n.mode != FILE | 0o600) {
                    assert!(said.is_some_and(|(code, text)| code == "OLD_KEPT" || text.contains("확인하세요")), "{case}");
                }
            }
        }
    }

    #[tokio::test]
    async fn a_file_that_turns_up_during_an_upload_is_left_alone() {
        for (what, h) in swaps() {
            for no_lstat in [false, true] {
                let (r, files) = run(Habits { target_appears: true, no_lstat, ..h }, &[], "/f", false).await;
                assert_eq!(r.unwrap_err().code, "EXISTS", "{what}, no LSTAT: {no_lstat}");
                assert_eq!(files, HashMap::from([("/f".to_string(), node(FILE | 0o644, OTHER, "of somebody else"))]), "{what}");
            }
        }
    }

    #[tokio::test]
    async fn a_refused_step_leaves_the_old_file() {
        for (what, h) in swaps() {
            // the old file cannot be moved: only needed without posix-rename
            let (r, files) = run(Habits { refuses_move: true, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await;
            assert_eq!(
                (r.map_err(|e| e.code), &files["/f"].data[..]),
                if one_step(&h) { (Ok(()), &b"new"[..]) } else { (Err("PERMISSION_DENIED"), &b"old"[..]) },
                "{what}"
            );
            assert_eq!(files.len(), 1, "{what}: {files:?}");
            // the new one does not get the name: posix-rename is tried first, then the other way, then the way back
            let n = if one_step(&h) { 2 } else { 1 };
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
        let start = [("/f", node(FILE | 0o644, ME, "old"))];
        let listed = HashMap::from([("/f".to_string(), Node { acl: true, ..start[0].1.clone() })]);
        for (what, h) in swaps() {
            let (r, files) = run(Habits { lists_early: true, ..h }, &start, "/f", false).await;
            assert_eq!((r.unwrap_err().code, files), ("CHANGED", listed.clone()), "{what}");
            let (r, files) = run(Habits { lists_target: true, ..h }, &start, "/f", false).await;
            if one_step(&h) && !h.links {
                // What TAC cannot notice: it comes between the last question and the replacement, and the old file has no
                // other name. If this fails one day, the documents can lose a line.
                assert_eq!((r.map_err(|e| e.code), files["/f"].acl), (Ok(()), false), "{what}");
            } else {
                assert_eq!((r.unwrap_err().code, files), ("CHANGED", listed.clone()), "{what}");
            }
            let (r, f) = upload(Habits { chmods_last: true, ..h }, Some(0o644)).await;
            if one_step(&h) {
                r.unwrap();
                assert_eq!(f, Some(("new".into(), 0o600)), "{what}: the open old file tells its last mode");
            } else {
                assert_eq!((r.unwrap_err().code, f), ("CHANGED", Some(("old".into(), 0o600))), "{what}");
            }
            if h.posix && h.links {
                // it does not tell about open files: the second name does, and the user hears that the mode is not kept
                let (r, _) = upload(Habits { chmods_last: true, no_fstat: true, ..h }, Some(0o644)).await;
                assert_eq!(r.unwrap_err().code, "MODE_NOT_KEPT", "{what}");
            }
            // nobody can tell any more: that is not the same as "changed", and not the same as "no list"
            let (r, files) = run(Habits { lister_stops: Some(2), ..h }, &start, "/f", false).await;
            let e = r.unwrap_err();
            assert!(e.code == "CHANGED" && e.message.contains("다시 확인하지 못해"), "{what}: {e:?}");
            assert_eq!(files, HashMap::from([("/f".to_string(), start[0].1.clone())]), "{what}");
        }
    }

    /// Some servers only say that the disk was full when the file is closed. Then the old one must still be there.
    #[tokio::test]
    async fn a_full_disk_that_shows_late_does_not_cost_the_old_file() {
        for (what, h) in swaps() {
            for acl in [false, true] {
                let start = [("/f", Node { acl, ..node(FILE | 0o644, ME, "old") })];
                let (r, files) = run(Habits { full: true, ..h }, &start, "/f", false).await;
                assert_eq!(r.unwrap_err().code, "WRITE_FAILED", "{what}, list: {acl}");
                assert_eq!(files, HashMap::from([("/f".to_string(), start[0].1.clone())]), "{what}");
            }
        }
        for old in [&[][..], &[("/f", node(FILE | 0o644, ME, "old"))]] {
            let (r, files) = run(Habits { syncs: true, never_syncs: true, ..swaps()[0].1 }, old, "/f", false).await;
            assert_eq!(r.unwrap_err().code, "WRITE_FAILED", "the server says that it is not on the disk");
            assert_eq!(files, old.iter().map(|(p, n)| (p.to_string(), n.clone())).collect());
        }
        // and if it cannot get its place back, or an answer does not come, the message says where it is
        for (what, h) in swaps() {
            let runs = (1..=45).flat_map(|n| [true, false].map(|there| [true, false].map(|cut| (n, there, cut)))).flatten().map(|(n, there, cut)| async move {
                let line = Line { to_server: there.then_some(n), to_client: (!there).then_some(n), cut };
                (line, run(Habits { full: true, line, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await)
            });
            for (line, (r, files)) in join_all(runs).await {
                let e = r.unwrap_err();
                assert!(files.iter().any(|(p, n)| n.data == b"old" && (p == "/f" || e.message.contains(&p[..]))), "{what}, {line:?}: {e:?} {files:?}");
            }
        }
        // the new file is on the disk and in its place: what the server says to CLOSE does not change that
        let (r, files) = run(Habits { close_fails: true, ..swaps()[0].1 }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false).await;
        r.unwrap();
        assert_eq!(files["/f"].data, b"new");
    }

    /// Found by the long run of chaos.rs: the server lost what it was sent, and refused to say how long the file is.
    /// TAC took that for "all there". Written into the old file, even the size was right: it was that of the old one.
    #[tokio::test]
    async fn no_answer_about_the_size_is_not_a_yes() {
        for (what, h) in swaps() {
            for start in [vec![], vec![("/f", node(FILE | 0o644, ME, "older"))], vec![("/f", Node { acl: true, ..node(FILE | 0o644, ME, "older") })]] {
                let (r, files) = run(Habits { loses_bytes: true, no_fstat: true, ..h }, &start, "/f", false).await;
                assert_eq!(r.map_err(|e| e.code), Err("WRITE_FAILED"), "{what}, {start:?}");
                assert_eq!(files, start.iter().map(|(p, n)| (p.to_string(), n.clone())).collect(), "{what}");
            }
        }
    }

    /// Found by the long run of chaos.rs: the tab was closed at the moment when TAC made a file. "Delete it" went out
    /// before "make it", and the file stayed for ever.
    #[tokio::test]
    async fn a_file_is_asked_for_before_anybody_can_give_up() {
        let files: Files = Default::default();
        let (here, there) = tokio::io::duplex(1 << 20);
        russh_sftp::server::run(there, server(&files, Habits::default(), &Log::default())).await;
        let r = Remote::new(here, 10, Charset::Utf8).await.unwrap();
        tokio::select! {
            biased;
            _ = create_remote(&r, "/.a.12345678.tacpart", None) => panic!("that was fast"),
            _ = async {} => {}
        }
        let _ = r.remove_file("/.a.12345678.tacpart").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(files.lock().is_empty(), "it is still there");
    }

    /// A temporary name that the server does not want to delete is no secret.
    #[tokio::test]
    async fn the_user_hears_about_names_that_stay() {
        for (what, h) in swaps() {
            for (refuses_name, hides_part) in [(0, false), (one_step(&h) as usize, false), (0, one_step(&h))] {
                let (r, files, told) =
                    run_twice(Habits { refuses_remove: true, refuses_name, hides_part, ..h }, &[("/f", node(FILE | 0o644, ME, "old"))], "/f", false, 1).await;
                r.unwrap();
                assert_eq!(files["/f"].data, b"new", "{what}");
                let left: HashSet<_> = files.keys().filter(|p| *p != "/f").map(|p| format!("note {p}")).collect();
                assert_eq!(told.into_iter().collect::<HashSet<_>>(), left, "{what}");
            }
        }
    }

    /// And there is nothing to say about one that was never made.
    #[tokio::test]
    async fn the_user_does_not_hear_about_names_that_never_were() {
        for (what, h) in swaps() {
            for refuses_part in [true, false] {
                let h = Habits { refuses_part, hides_part: true, refuses_remove: true, ..h };
                for start in [&[("/f", node(FILE | 0o644, ME, "old"))][..], &[]] {
                    let (r, files, told) = run_twice(h, start, "/f", false, 1).await;
                    let there = files.keys().filter(|p| *p != "/f").count();
                    assert!(told.len() == there && r.is_err() >= refuses_part, "{what}: {r:?} {told:?} {files:?}");
                }
            }
        }
    }

    /// A server that does not let TAC set the size: the file would have to be opened once more to empty it, and by then
    /// it can be a link to another one.
    #[tokio::test]
    async fn no_other_file_is_emptied_through_a_link() {
        let victim = ("/victim", node(FILE | 0o600, ME, "precious and long"));
        for (top, code) in [(0o777, Err("NOT_REPLACED")), (0o755, Ok(()))] {
            let start = [("/", node(DIR | top, ME, "")), ("/f", node(FILE | 0o644, ME, "a much longer text")), victim.clone()];
            let h = Habits { refuses_setstat: true, links_target: top == 0o777, acl: Some(Acl::Yes), ..Default::default() };
            let (r, files) = run(h, &start, "/f", false).await;
            assert_eq!(r.map_err(|e| e.code), code);
            assert_eq!((&files["/victim"], files.len()), (&victim.1, 3));
            assert_eq!(files["/f"].data, if code.is_ok() { &b"new"[..] } else { b"a much longer text" });
        }
    }

    fn deep() -> Vec<(&'static str, Node)> {
        vec![
            ("/", node(DIR | 0o755, 0, "")),
            ("/d", node(DIR | 0o755, ME, "")),
            ("/d/a", node(FILE | 0o644, ME, "a")),
            ("/d/sub", node(DIR | 0o777, ME, "")),
            ("/d/sub/b", node(FILE | 0o644, ME, "b")),
            ("/d/sub/x", node(DIR | 0o755, ME, "")),
            ("/d/sub/x/c", node(FILE | 0o644, ME, "c")),
        ]
    }

    /// The question comes before the first file is gone, also when the folder is deep inside.
    #[tokio::test]
    async fn no_means_that_nothing_is_deleted() {
        let start = deep();
        let (r, files, log) = delete(Habits::default(), &start, "/d", |_| "").await;
        assert_eq!((r.unwrap_err().code, files.len()), ("CANCELLED", start.len()));
        assert_eq!(log.iter().filter(|l| !l.contains("/home/me/")).collect::<Vec<_>>(), ["folder /d/sub/x"], "nothing is written there either");
        let (r, files, log) = delete(Habits::default(), &start, "/d", |_| "go").await;
        r.unwrap();
        assert_eq!(files.len(), 1, "{log:?}");
        assert_eq!(log.iter().filter(|l| l.starts_with("folder")).count(), 1);
        // no such folder: no question
        let (r, files, log) = delete(Habits::default(), &start, "/d/sub/x/c", |_| "go").await;
        r.unwrap();
        assert_eq!((files.len(), log.iter().filter(|l| l.starts_with("folder")).count()), (start.len() - 1, 1));
        let (r, files, log) = delete(Habits::default(), &start[..3], "/d", |_| "").await;
        r.unwrap();
        assert!(files.len() == 1 && !log.iter().any(|l| l.starts_with("folder")), "{log:?}");
    }

    /// The user may take minutes to answer. That is time enough to exchange the folder.
    #[tokio::test]
    async fn a_folder_exchanged_while_the_question_is_open_is_left_alone() {
        let start = [
            ("/", node(DIR | 0o755, 0, "")),
            ("/s", node(DIR | 0o777, 0, "")),
            ("/s/p", node(DIR | 0o755, ME, "")),
            ("/s/p/f", node(FILE | 0o644, ME, "to delete")),
        ];
        let (r, files, _) = delete(Habits::default(), &start, "/s/p/f", |files| {
            // mv /s/p /s/old; ln -s /docs /s/p. The mock does not follow links on the way: what it shows below /s/p is
            // the other folder now.
            let old = files.remove("/s/p/f").unwrap();
            files.insert("/s/old/f".into(), old);
            files.insert("/s/p".into(), node(LINK | 0o777, OTHER, "/docs"));
            files.insert("/docs".into(), node(DIR | 0o755, ME, ""));
            files.insert("/s/p/f".into(), node(FILE | 0o644, ME, "important"));
            "go"
        })
        .await;
        assert_eq!(r.unwrap_err().code, "CHANGED");
        assert_eq!(files["/s/p/f"].data, b"important");
        // mv /s/p /s/old; mv /s/q /s/p: a real folder of the user, with the same rights
        let (r, files, _) = delete(Habits::default(), &start, "/s/p/f", |files| {
            let old = files.remove("/s/p/f").unwrap();
            files.insert("/s/old/f".into(), old);
            files.insert("/s/p".into(), Node { time: 2, ..node(DIR | 0o755, ME, "") });
            files.insert("/s/p/f".into(), node(FILE | 0o644, ME, "important"));
            "go"
        })
        .await;
        assert_eq!(r.unwrap_err().code, "CHANGED");
        assert_eq!(files["/s/p/f"].data, b"important");
        // a link to a folder that looks the same, before something is made there
        let link = |files: &mut HashMap<String, Node>| {
            files.insert("/docs".into(), files["/s/p"].clone());
            files.insert("/s/p".into(), node(LINK | 0o777, OTHER, "/docs"));
            "go"
        };
        assert_eq!(split(Habits::default(), &start, "/s/p/new", false, link).await.0.unwrap_err().code, "CHANGED");
        split(Habits::default(), &start, "/s/p/new", false, |_| "go").await.0.unwrap();
        // nothing happens to the folder: the same answer deletes the file
        let (r, files, _) = delete(Habits::default(), &start, "/s/p/f", |_| "go").await;
        r.unwrap();
        assert!(!files.contains_key("/s/p/f"));
    }

    /// Up to the review of 1.4.0 no answer counted as "nobody else may write there".
    #[tokio::test]
    async fn a_server_that_does_not_tell_who_may_write_is_asked_about() {
        let start = [
            ("/", node(DIR | 0o755, 0, "")),
            ("/s", node(DIR | 0o755, ME, "")),
            ("/s/p", node(DIR | 0o755, ME, "")),
            ("/s/p/f", node(FILE | 0o644, ME, "old")),
        ];
        let d = Habits::default;
        for (what, h, question) in [
            ("tells", d(), None),
            ("no modes", Habits { no_modes: true, ..d() }, Some("folderUnknown /s/p")),
            ("no owners", Habits { no_uids: true, ..d() }, Some("folderUnknown /s/p")),
        ] {
            let (r, _, told) = run_twice(Habits { answer: "go", ..h }, &start, "/s/p/f", false, 2).await;
            r.unwrap();
            assert_eq!(told, question.into_iter().collect::<Vec<_>>(), "{what}");
            let (r, files, _) = run_twice(h, &start, "/s/p/f", false, 1).await;
            assert_eq!((r.is_ok(), files["/s/p/f"].data == b"new"), (question.is_none(), question.is_none()), "{what}");
        }
    }

    #[tokio::test]
    async fn the_old_file_stays_if_the_new_one_is_gone() {
        let (r, f) = upload(Habits { loses_part: true, busy: true, ..Default::default() }, Some(0o644)).await;
        assert_eq!(r.unwrap_err().code, "NOT_FOUND");
        assert_eq!(f, Some(("old".into(), 0o644)));
    }
}
