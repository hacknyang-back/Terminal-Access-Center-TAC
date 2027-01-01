//! The SFTP requests TAC makes, and folders that cannot be exchanged behind its back.
//!
//! SFTP names files by path. If somebody else may write to one of the folders on the way, they can put a link in its
//! place between two requests, and the second request ends up somewhere else. `Folder` closes that gap where the
//! server lets us, see `Remote::hold`.

use crate::charset::Charset;
use futures_util::future::join_all;
use futures_util::stream::{FuturesOrdered, StreamExt};
use futures_util::FutureExt;
use parking_lot::Mutex;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::{Limits, PendingWrite, SftpResult};
use russh_sftp::client::{Config, RawSftpSession};
use russh_sftp::protocol::{Data, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString, StatusCode};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use tokio::io::{AsyncRead, AsyncWrite};

/// Requests under way at a time. Reads are 256 KB each: 16 keep 4 MB in flight, enough for a fast LAN without burying
/// a slow link. Writes are 32 KB each, so at most 2 MB wait in line.
const READS: usize = 16;
const WRITES: usize = 64;
/// with so few on the way, `Writer::finish` does not wait for the answers before it goes on
const FEW: usize = 8;
const READ_LEN: u32 = 256 * 1024 - 1024;
const WRITE_LEN: usize = 32 * 1024 - 256;

/// A folder with more entries than this is not listed: a server could go on for ever, until the memory is full.
pub const MAX_ENTRIES: usize = 500_000;
const MAX_NAMES: usize = 64 * 1024 * 1024;
/// Linux allows no longer path. A link that "leads" to a longer one is made up.
const MAX_PATH: usize = 4096;

pub struct Remote {
    raw: Arc<RawSftpSession>,
    /// how this server writes file names; everywhere else in TAC they are ordinary text
    charset: Charset,
    read_len: u32,
    write_len: usize,
    posix_rename: bool,
    /// the server copies between two open files by itself (OpenSSH 9.0 and later)
    pub copies: bool,
    statvfs: bool,
    fsync: bool,
    hardlink: bool,
    /// our user id on the server, once it is known
    me: Mutex<Option<u32>>,
    can_hold: tokio::sync::OnceCell<bool>,
    /// folders that are held right now, with their numbers on the server
    held: Mutex<HashMap<String, (Weak<OpenFile>, usize)>>,
    /// nobody else opens a folder while a new number is being looked for
    opening: tokio::sync::Mutex<()>,
    /// files that TAC made for itself and that may still be there
    pub lost: Mutex<Vec<String>>,
}

impl Remote {
    #[cfg(test)]
    pub(crate) fn set_test_timeout(&self, seconds: u64) {
        self.raw.set_timeout(seconds);
    }

    /// `timeout_secs`: a reply that takes longer counts as an error.
    pub async fn new<S>(stream: S, timeout_secs: u64, charset: Charset) -> SftpResult<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut raw = RawSftpSession::new_with_config(stream, Config { request_timeout_secs: timeout_secs, ..Default::default() });
        let version = raw.init().await?;
        let has = |name: &str, v: &str| version.extensions.get(name).is_some_and(|x| x == v);
        let (mut read_len, mut write_len) = (READ_LEN, WRITE_LEN);
        if has("limits@openssh.com", "1") {
            let limits = Limits::from(raw.limits().await?);
            raw.set_limits(limits);
            read_len = limits.read_len.map_or(read_len, |l| (read_len as u64).min(l) as u32).max(1);
            write_len = limits.write_len.map_or(write_len, |l| (write_len as u64).min(l) as usize).max(1);
        }
        Ok(Self {
            posix_rename: has("posix-rename@openssh.com", "1"),
            // OpenSSH has both. Without the second one nobody would notice a full disk after the copy.
            copies: has("copy-data", "1") && has("fsync@openssh.com", "1"),
            statvfs: has("statvfs@openssh.com", "2"),
            fsync: has("fsync@openssh.com", "1"),
            hardlink: has("hardlink@openssh.com", "1"),
            raw: Arc::new(raw),
            charset,
            read_len,
            write_len,
            me: Mutex::new(None),
            can_hold: Default::default(),
            held: Default::default(),
            opening: Default::default(),
            lost: Default::default(),
        })
    }

    pub fn close(&self) {
        let _ = self.raw.close_session();
    }

    pub fn charset(&self) -> Charset {
        self.charset
    }

    /// Can the server put one file in the place of another in one step?
    pub fn replaces(&self) -> bool {
        self.posix_rename
    }

    /// Does the server say whether everything is on its disk? If not, a full disk may only show when a file is closed.
    pub fn syncs(&self) -> bool {
        self.fsync
    }

    /// A path in the server's own bytes.
    fn name(&self, path: &str) -> SftpResult<SftpString> {
        let bytes = self.charset.name(path).ok_or_else(|| SftpError::UnexpectedBehavior(format!("{path}: {NOT_IN_CHARSET}")))?;
        Ok(SftpString::from(bytes.into_owned()))
    }

    fn first_name(&self, n: Name) -> SftpResult<String> {
        n.files.first().map(|f| self.charset.text(f.filename.as_bytes())).ok_or_else(|| SftpError::UnexpectedBehavior("no file".into()))
    }

    // ------------------------------------------------------------ requests by path

    pub async fn stat(&self, path: &str) -> SftpResult<FileAttributes> {
        Ok(self.raw.stat(self.name(path)?).await?.attrs)
    }
    pub async fn lstat(&self, path: &str) -> SftpResult<FileAttributes> {
        Ok(self.raw.lstat(self.name(path)?).await?.attrs)
    }
    pub async fn real_path(&self, path: &str) -> SftpResult<String> {
        self.first_name(self.raw.realpath(self.name(path)?).await?)
    }
    pub async fn read_link(&self, path: &str) -> SftpResult<String> {
        self.first_name(self.raw.readlink(self.name(path)?).await?)
    }
    pub async fn mkdir(&self, path: &str) -> SftpResult<()> {
        self.raw.mkdir(self.name(path)?, FileAttributes::empty()).await.map(drop)
    }
    pub async fn remove_dir(&self, path: &str) -> SftpResult<()> {
        self.raw.rmdir(self.name(path)?).await.map(drop)
    }
    pub async fn remove_file(&self, path: &str) -> SftpResult<()> {
        self.raw.remove(self.name(path)?).await.map(drop)
    }
    /// Does not replace an existing file (OpenSSH makes sure of that, others mostly do too).
    pub async fn rename(&self, from: &str, to: &str) -> SftpResult<()> {
        self.raw.rename(self.name(from)?, self.name(to)?).await.map(drop)
    }
    /// Puts `from` in the place of `to` in one step. `false`: this server cannot do that.
    pub async fn replace(&self, from: &str, to: &str) -> SftpResult<bool> {
        if !self.posix_rename {
            return Ok(false);
        }
        self.raw.posix_rename(self.name(from)?, self.name(to)?).await.map(|_| true)
    }
    /// Gives a file a second name. `false`: this server, file system or user cannot do that.
    pub async fn link(&self, from: &str, to: &str) -> SftpResult<bool> {
        if !self.hardlink {
            return Ok(false);
        }
        match self.raw.hardlink(self.name(from)?, self.name(to)?).await {
            Ok(_) => Ok(true),
            Err(SftpError::Status(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// Bytes that this user can still write in `dir`, if the server tells.
    pub async fn free_space(&self, dir: &str) -> Option<u64> {
        if !self.statvfs {
            return None;
        }
        let s = self.raw.statvfs(self.name(dir).ok()?).await.ok()?;
        s.blocks_avail.checked_mul(s.fragment_size)
    }

    /// The entries of a folder without "." and "..".
    pub async fn list(&self, path: &str) -> SftpResult<Vec<(String, FileAttributes)>> {
        let dir = {
            let _only = self.opening.lock().await;
            let (raw, path) = (self.raw.clone(), self.name(path)?);
            opened(self.raw.clone(), async move { raw.opendir(path).await }).await?
        };
        let mut out = Vec::new();
        let (mut told, mut bytes) = (0, 0);
        loop {
            match self.raw.readdir(dir.id()).await {
                Ok(n) if n.files.is_empty() => break, // nothing more to say, although not in the usual way
                Ok(n) => {
                    told += n.files.len();
                    bytes += n.files.iter().map(|f| f.filename.len()).sum::<usize>();
                    out.extend(n.files.into_iter().map(|f| (self.charset.text(f.filename.as_bytes()), f.attrs)).filter(|(n, _)| n != "." && n != ".."));
                }
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
                Err(e) => return Err(e),
            }
            if told > MAX_ENTRIES || bytes > MAX_NAMES {
                return Err(SftpError::Limited(format!("항목이 {MAX_ENTRIES}개보다 많습니다")));
            }
        }
        dir.close().await?;
        Ok(out)
    }

    pub async fn open(&self, path: &str, flags: OpenFlags, mode: Option<u32>) -> SftpResult<OpenFile> {
        let attrs = FileAttributes { permissions: mode, ..FileAttributes::empty() };
        let (raw, path) = (self.raw.clone(), self.name(path)?);
        opened(self.raw.clone(), async move { raw.open(path, flags, attrs).await }).await
    }

    pub fn writer<'a>(&self, file: &'a OpenFile) -> Writer<'a> {
        Writer { file, len: self.write_len, fsync: self.fsync, pos: 0, acks: VecDeque::new() }
    }

    pub fn reader(&self, file: OpenFile) -> Reader {
        Reader { file, max: self.read_len, len: None, pos: 0, queue: FuturesOrdered::new() }
    }

    /// Lets the server copy `len` bytes from the same place in `from`.
    pub async fn copy(&self, from: &OpenFile, to: &OpenFile, offset: u64, len: u64) -> SftpResult<()> {
        let mut data = Vec::new();
        let handle = |data: &mut Vec<u8>, f: &OpenFile| {
            data.extend((f.id().as_bytes().len() as u32).to_be_bytes());
            data.extend(f.id().as_bytes());
        };
        handle(&mut data, from);
        data.extend(offset.to_be_bytes());
        data.extend(len.to_be_bytes());
        handle(&mut data, to);
        data.extend(offset.to_be_bytes());
        match self.raw.extended("copy-data", data).await? {
            Packet::Status(s) if s.status_code == StatusCode::Ok => Ok(()),
            Packet::Status(s) => Err(SftpError::Status(s)),
            _ => Err(SftpError::UnexpectedPacket),
        }
    }

    // ------------------------------------------------------------ folders

    /// Follows every link in `path` and says what each folder on the way is. Not done with REALPATH, which some servers
    /// answer without looking at the disk.
    pub async fn walk(&self, path: &str) -> SftpResult<Way> {
        self.follow(path, false).await
    }

    /// Like `walk`, but links that others made are not followed. For where a link leads: the user never saw that path.
    pub async fn walk_own(&self, path: &str) -> SftpResult<Way> {
        self.follow(path, true).await
    }

    async fn follow(&self, path: &str, own: bool) -> SftpResult<Way> {
        let path = if path.starts_with('/') { path.to_string() } else { self.real_path(if path.is_empty() { "." } else { path }).await? };
        let too_long = || SftpError::Limited("경로가 너무 깁니다".into());
        if path.len() > MAX_PATH {
            return Err(too_long());
        }
        let parts = |p: &str| p.split('/').filter(|s| !s.is_empty() && *s != ".").map(String::from).collect::<Vec<_>>();
        let mut todo: VecDeque<String> = parts(&path).into();
        let root = self.lstat("/").await;
        lost(&root)?;
        let mut way = Way { path: String::new(), steps: vec![root.ok()] };
        let mut links = 0;
        while let Some(next) = todo.front() {
            if next == ".." {
                todo.pop_front();
                if let Some(i) = way.path.rfind('/') {
                    way.path.truncate(i);
                    way.steps.pop();
                }
                continue;
            }
            // everything up to the next ".." at once: one round trip if there is no link
            let mut paths: Vec<String> = Vec::new();
            for s in todo.iter().take_while(|s| *s != "..") {
                paths.push(format!("{}/{s}", paths.last().unwrap_or(&way.path)));
            }
            for (p, md) in paths.iter().zip(join_all(paths.iter().map(|p| self.lstat(p))).await) {
                let md = match md {
                    Err(e @ SftpError::Status(_)) if !told_nothing(&e) => return Err(e),
                    md => {
                        lost(&md)?;
                        md.ok()
                    }
                };
                todo.pop_front();
                if md.as_ref().is_some_and(is_link) {
                    links += 1;
                    if links > 40 {
                        return Err(SftpError::UnexpectedBehavior(format!("{path}: 심볼릭 링크가 너무 많이 이어집니다")));
                    }
                    let owner = md.as_ref().and_then(|md| md.uid);
                    if own && owner != Some(0) && (owner.is_none() || self.whoami(&rjoin(&way.path, "")).await != owner) {
                        return Err(SftpError::UnexpectedBehavior(format!("{p}: {NOT_OUR_LINK}")));
                    }
                    let to = self.read_link(p).await?;
                    if to.len() > MAX_PATH {
                        return Err(too_long());
                    }
                    if to.starts_with('/') {
                        way.path.clear();
                        way.steps.truncate(1);
                    }
                    parts(&to).into_iter().rev().for_each(|s| todo.push_front(s));
                    if way.path.len() + todo.iter().map(|s| s.len() + 1).sum::<usize>() > MAX_PATH {
                        return Err(too_long());
                    }
                    break;
                }
                way.path = p.clone();
                way.steps.push(md);
            }
        }
        if way.path.is_empty() {
            way.path.push('/');
        }
        Ok(way)
    }

    /// Who we are on the server. Not guessed from the owner of the home folder: that may be somebody else. Linux tells;
    /// elsewhere the owner of a file that we make does. In the home folder if possible: in `dir` nobody has agreed yet
    /// that anything is written.
    pub async fn whoami(&self, dir: &str) -> Option<u32> {
        let known = *self.me.lock();
        if known.is_some() {
            return known;
        }
        let uid = match self.uid_from_proc().await {
            Some(uid) => Some(uid),
            None => match self.real_path(".").await {
                Ok(home) if home != dir => match self.uid_from_file(&home).await {
                    None => self.uid_from_file(dir).await,
                    uid => uid,
                },
                _ => self.uid_from_file(dir).await,
            },
        };
        *self.me.lock() = uid;
        uid
    }

    async fn uid_from_file(&self, dir: &str) -> Option<u32> {
        let probe = rjoin(dir, &format!(".tac.{}.tacpart", uuid::Uuid::new_v4().simple()));
        // Written down first: the tab may be closed at any of these steps, and then `transfer` deletes it.
        self.lost.lock().push(probe.clone());
        let f = match self.open(&probe, OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE, Some(0o600)).await {
            Ok(f) => f,
            Err(SftpError::Status(_)) => {
                self.lost.lock().retain(|p| *p != probe);
                return None;
            }
            Err(_) => return None,
        };
        let uid = match f.stat().await {
            Ok(md) => md.uid,
            Err(_) => self.lstat(&probe).await.ok().and_then(|md| md.uid),
        };
        drop(f);
        if self.remove_file(&probe).await.is_ok() {
            self.lost.lock().retain(|p| *p != probe);
        }
        uid
    }

    async fn uid_from_proc(&self) -> Option<u32> {
        let f = self.open("/proc/self/status", OpenFlags::READ, None).await.ok()?;
        let text = self.reader(f).next().await.ok()??;
        // "Uid: real effective saved filesystem"
        let line = String::from_utf8_lossy(&text).lines().find_map(|l| l.strip_prefix("Uid:").map(String::from))?;
        line.split_whitespace().nth(1)?.parse().ok()
    }

    /// The folder at `path`, wherever links lead.
    pub async fn folder(&self, path: &str) -> SftpResult<Folder> {
        self.folder_at(self.walk(path).await?).await
    }

    /// The folder that a link leads to, see `walk_own`.
    pub async fn folder_through_link(&self, path: &str) -> SftpResult<Folder> {
        self.folder_at(self.walk_own(path).await?).await
    }

    async fn folder_at(&self, way: Way) -> SftpResult<Folder> {
        let me = if way.steps.iter().flatten().any(|s| s.uid.is_some_and(|u| u != 0)) { self.whoami(&way.path).await } else { None };
        let known = way.steps.windows(2).any(|w| w[0].as_ref().is_some_and(|a| others_can_swap(a, w[1].as_ref(), me)));
        // the last one is not on the way: who may write to it decides about what is in it
        let unknown = way.steps.split_last().is_some_and(|(_, on_the_way)| on_the_way.iter().any(|s| !s.as_ref().is_some_and(tells_rights)));
        let attrs = way.steps.last().cloned().flatten().unwrap_or_default();
        self.hold(way.path.clone(), way.path, known, unknown, attrs).await
    }

    /// The folder `name` in `folder`. `attrs`: what the server says about it (it is not a link).
    pub async fn enter(&self, folder: &Folder, name: &str, attrs: FileAttributes) -> SftpResult<Folder> {
        let me = self.whoami(&folder.at).await;
        let known = folder.exposed && !folder.unknown || others_can_swap(&folder.attrs, Some(&attrs), me);
        let unknown = folder.unknown || !tells_rights(&folder.attrs);
        self.hold(folder.join(name), folder.show(name), known, unknown, attrs).await
    }

    /// If somebody could exchange the folder: opens it and works with a path that leads to exactly this folder as long
    /// as it stays open, wherever somebody moves it and whatever they put in its place. Linux has such a path for every
    /// open file (`/proc/self/fd/<number>`), and SFTP can use it. Servers without it: see `still_there`.
    ///
    /// `known`: somebody could. `unknown`: the server does not tell enough to say so.
    async fn hold(&self, at: String, path: String, known: bool, unknown: bool, attrs: FileAttributes) -> SftpResult<Folder> {
        let mut folder = Folder { path, at, open: None, exposed: known || unknown, unknown: unknown && !known, attrs };
        if !folder.exposed {
            return Ok(folder);
        }
        // a transfer may be holding the same one
        let known = self.held.lock().get(&folder.path).and_then(|(f, n)| Some((f.upgrade()?, *n)));
        if let Some((open, n)) = known {
            if self.read_link(&proc_path(n)).await.is_ok_and(|p| p == folder.path) {
                (folder.at, folder.open) = (proc_path(n), Some(open));
                return Ok(folder);
            }
        }
        // "/.": opens nothing but a folder
        let held = match self.open_numbered(&rjoin(&folder.at, "."), OpenFlags::READ, &folder.path).await {
            // a drop box: we may put files into it, but not look. Then as on servers without /proc, see `still_there`.
            Err(SftpError::Status(s)) if s.status_code == StatusCode::PermissionDenied => None,
            held => held?,
        };
        if let Some((open, n)) = held {
            let open = Arc::new(open);
            let mut held = self.held.lock();
            held.retain(|_, (f, _)| f.strong_count() > 0);
            held.insert(folder.path.clone(), (Arc::downgrade(&open), n));
            (folder.at, folder.open) = (proc_path(n), Some(open));
        }
        Ok(folder)
    }

    /// Can TAC hold on to folders on this server?
    pub async fn can_hold(&self) -> SftpResult<bool> {
        self.can_hold.get_or_try_init(|| async { Ok(self.numbers("/").await?.is_some()) }).await.copied()
    }

    /// Somebody else could exchange this folder while we work in it, and this server gives us no way to prevent that.
    pub fn unguarded(&self, folder: &Folder) -> bool {
        folder.exposed && folder.open.is_none()
    }

    /// For servers where a folder cannot be held: looks once more that no link has come in between. That leaves a gap
    /// between this look and the next request, so the user is asked before (`Consent::folder` in sftp.rs).
    pub async fn still_there(&self, folder: &Folder) -> SftpResult<()> {
        if self.unguarded(folder) && self.walk(&folder.path).await?.path != folder.path {
            return Err(changed(&folder.path));
        }
        Ok(())
    }

    /// Opens an existing file for writing and makes sure that it is the one at `real`: not a link that somebody put
    /// there a moment ago. `at` is the path to use, `real` where it is. `flags` only count for the right file.
    pub async fn open_exactly(&self, at: &str, real: &str, flags: OpenFlags) -> SftpResult<OpenFile> {
        match self.open_numbered(at, OpenFlags::WRITE, real).await? {
            None => self.open(at, flags, None).await,
            // opened once more by number: that cannot be anything else
            Some((_file, n)) => self.open(&proc_path(n), flags, None).await,
        }
    }

    /// Opens `at`, makes sure that this is what lies at `real`, and finds out its number on the server: the one that
    /// was not there before. `None`: this server does not tell numbers.
    async fn open_numbered(&self, at: &str, flags: OpenFlags, real: &str) -> SftpResult<Option<(OpenFile, usize)>> {
        let _only = self.opening.lock().await;
        for _ in 0..20 {
            let Some(before) = self.numbers(real).await? else { return Ok(None) };
            let file = self.open(at, flags, None).await?;
            let after = self.numbers(real).await?.unwrap_or_default();
            let mut new = after.iter().filter(|n| !before.contains(n));
            match (new.next(), new.next()) {
                (Some(n), None) => return Ok(Some((file, *n))),
                (None, _) if after.is_empty() => break, // it is somewhere else
                _ => {}
            }
            // something else on the same file or folder was closed or opened in between: once more
            drop(file);
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Err(changed(real))
    }

    /// The numbers of everything that is open at `path`. A server gives out the lowest free number, so they are looked
    /// up in blocks until there is one with nothing in it.
    async fn numbers(&self, path: &str) -> SftpResult<Option<Vec<usize>>> {
        const BLOCK: usize = 64;
        let mut hits = Vec::new();
        for start in (0..64 * BLOCK).step_by(BLOCK) {
            let links = join_all((start..start + BLOCK).map(|n| async move { self.read_link(&proc_path(n)).await })).await;
            links.iter().try_for_each(lost)?;
            if links.iter().all(|l| l.is_err()) {
                if start == 0 {
                    return Ok(None);
                }
                break;
            }
            hits.extend(links.iter().enumerate().filter(|(_, l)| l.as_ref().is_ok_and(|l| l == path)).map(|(n, _)| start + n));
        }
        Ok(Some(hits))
    }
}

fn proc_path(n: usize) -> String {
    format!("/proc/self/fd/{n}")
}

/// `map_err` in sftp.rs recognises this text.
pub const NOT_OUR_LINK: &str = "다른 사용자가 만든 링크라서 따라가지 않습니다";
/// `map_err` in sftp.rs recognises this text too.
pub const NOT_IN_CHARSET: &str = "이 서버의 문자 인코딩(EUC-KR)으로 적을 수 없는 이름입니다";
/// `map_err` in sftp.rs recognises this text too.
pub const CHANGED: &str = "다른 폴더나 링크로 바뀌었습니다";
pub fn changed(path: &str) -> SftpError {
    SftpError::UnexpectedBehavior(format!("{path}: 작업하는 사이에 {CHANGED}. 새로 고침한 뒤 다시 시도하세요"))
}

/// An answer such as "no such file" is fine here, no answer at all is not.
fn lost<T>(r: &SftpResult<T>) -> SftpResult<()> {
    match r {
        Ok(_) | Err(SftpError::Status(_)) => Ok(()),
        Err(e) => Err(e.clone()),
    }
}

/// The question itself was the problem (a server without LSTAT, a folder that may be entered but not looked at), not
/// the file.
fn told_nothing(e: &SftpError) -> bool {
    matches!(e, SftpError::Status(s) if matches!(s.status_code, StatusCode::OpUnsupported | StatusCode::PermissionDenied | StatusCode::Failure))
}

pub const TYPE_BITS: u32 = 0o170000;

pub fn is_link(md: &FileAttributes) -> bool {
    md.permissions.is_some() && md.file_type().is_symlink()
}

/// A path without links, and what the server says about "/" and every folder below it.
pub struct Way {
    pub path: String,
    pub steps: Vec<Option<FileAttributes>>,
}

/// Can anybody but root and `me` rename or replace `entry` in `folder`? The owner of the folder can, and everybody who
/// may write to it, unless it is "sticky" like /tmp: then only the owner of the entry. A server that does not tell
/// owners has none that count.
pub fn others_can_swap(folder: &FileAttributes, entry: Option<&FileAttributes>, me: Option<u32>) -> bool {
    let ours = |uid: Option<u32>| uid.is_none_or(|u| u == 0 || Some(u) == me);
    let mode = folder.permissions.unwrap_or(0);
    !ours(folder.uid) || mode & 0o022 != 0 && !(mode & 0o1000 != 0 && entry.is_some_and(|e| ours(e.uid)))
}

/// Without the mode and the owner nobody can say who may write to a folder.
fn tells_rights(folder: &FileAttributes) -> bool {
    folder.permissions.is_some() && folder.uid.is_some()
}

/// A folder to work in.
pub struct Folder {
    /// where it is (for messages), without links
    pub path: String,
    /// what to put in requests: the same, or a path that sticks to this very folder
    at: String,
    /// kept open for `at`
    open: Option<Arc<OpenFile>>,
    /// somebody else could put another folder or a link in its place, as far as we know
    exposed: bool,
    /// the only reason for `exposed`: this server does not say who may change what
    pub unknown: bool,
    pub attrs: FileAttributes,
}

impl Folder {
    pub fn join(&self, name: &str) -> String {
        rjoin(&self.at, name)
    }
    pub fn show(&self, name: &str) -> String {
        rjoin(&self.path, name)
    }
    pub fn at(&self) -> &str {
        &self.at
    }

    /// Can somebody else exchange `entry` in this folder, or the folder itself?
    pub fn exposes(&self, entry: &FileAttributes, me: Option<u32>) -> bool {
        self.exposed || !tells_rights(&self.attrs) || others_can_swap(&self.attrs, Some(entry), me)
    }
}

pub fn rjoin(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

// ---------------------------------------------------------------- open files

/// Waits for the answer to an "open" request in a task of its own. If the user cancels in the meantime, the answer still
/// arrives and the file is closed; otherwise it would stay open on the server as long as the connection.
///
/// The request itself goes out here and not in that task. A task may start late, and who gives up deletes the file at
/// once: "delete" came before "create" then, and the file stayed.
async fn opened(raw: Arc<RawSftpSession>, answer: impl Future<Output = SftpResult<Handle>> + Send + 'static) -> SftpResult<OpenFile> {
    let mut answer = Box::pin(answer);
    let sent = std::future::poll_fn(|cx| std::task::Poll::Ready(answer.poll_unpin(cx))).await;
    let file = move |h: Handle| OpenFile { raw, id: Some(h.handle) };
    match sent {
        std::task::Poll::Ready(h) => h.map(file),
        std::task::Poll::Pending => tokio::spawn(async move { answer.await.map(file) }).await.map_err(|e| SftpError::IO(e.to_string()))?,
    }
}

type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// An open remote file or folder. Closed when dropped.
pub struct OpenFile {
    raw: Arc<RawSftpSession>,
    id: Option<SftpHandle>,
}

impl OpenFile {
    fn id(&self) -> SftpHandle {
        self.id.clone().expect("only `close` takes the handle")
    }
    pub async fn stat(&self) -> SftpResult<FileAttributes> {
        Ok(self.raw.fstat(self.id()).await?.attrs)
    }
    pub async fn set(&self, attrs: FileAttributes) -> SftpResult<()> {
        self.raw.fsetstat(self.id(), attrs).await.map(drop)
    }
    /// Closes the file and waits for the answer: some servers report a full disk only now.
    pub async fn close(mut self) -> SftpResult<()> {
        let id = self.id.take().expect("closed once");
        self.raw.close(id).await.map(drop)
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        if let (Some(id), Ok(rt)) = (self.id.take(), tokio::runtime::Handle::try_current()) {
            let raw = self.raw.clone();
            rt.spawn(async move { raw.close(id).await });
        }
    }
}

pub struct Writer<'a> {
    file: &'a OpenFile,
    len: usize,
    fsync: bool,
    pos: u64,
    acks: VecDeque<PendingWrite>,
}

impl Writer<'_> {
    pub async fn write(&mut self, data: &[u8]) -> SftpResult<()> {
        for part in data.chunks(self.len) {
            if self.acks.len() >= WRITES {
                self.acks.pop_front().expect("not empty").await?;
            }
            self.acks.push_back(self.file.raw.write_nowait(self.file.id(), self.pos, part)?);
            self.pos += part.len() as u64;
        }
        Ok(())
    }

    /// Waits until everything has arrived, on the disk if the server can tell. Returns how long the file is there now,
    /// if the server says so: some answer "written" to what they then lose.
    pub async fn finish(mut self) -> SftpResult<Option<u64>> {
        // A server answers questions about one file in their order. So for a small file all of them go at once: with many
        // small files most of the time is spent waiting for answers.
        while self.acks.len() > FEW {
            self.acks.pop_front().expect("not empty").await?;
        }
        let sync = async {
            if self.fsync {
                self.file.raw.fsync(self.file.id()).await.map(drop)
            } else {
                Ok(())
            }
        };
        let acks = async {
            for ack in std::mem::take(&mut self.acks) {
                ack.await?;
            }
            Ok::<(), SftpError>(())
        };
        let (written, synced, size) = tokio::join!(acks, sync, self.file.stat());
        written?;
        synced?;
        match size {
            // or it does not keep the order: then this is the answer to an early question
            Ok(md) if md.size.is_some_and(|s| s < self.pos) => Ok(self.file.stat().await?.size),
            Ok(md) => Ok(md.size),
            Err(SftpError::Status(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

pub struct Reader {
    file: OpenFile,
    max: u32,
    /// what the server really returns at once, known after the first read
    len: Option<u32>,
    pos: u64,
    queue: FuturesOrdered<Pending<(u64, u32, SftpResult<Data>)>>,
}

impl Reader {
    /// What the server says about the open file. Empty if it does not tell.
    pub fn stat(&self) -> impl Future<Output = SftpResult<FileAttributes>> + Send + use<> {
        let (raw, id) = (self.file.raw.clone(), self.file.id());
        async move {
            match raw.fstat(id).await {
                Err(SftpError::Status(_)) => Ok(FileAttributes::empty()),
                md => Ok(md?.attrs),
            }
        }
    }

    /// The same, and the next part of the file.
    pub async fn stat_and_next(&mut self) -> SftpResult<(FileAttributes, Option<Vec<u8>>)> {
        let (md, part) = tokio::join!(self.stat(), self.next());
        Ok((md?, part?))
    }

    /// Goes on reading at `pos`.
    pub fn seek(&mut self, pos: u64) {
        self.queue = FuturesOrdered::new();
        (self.pos, self.len) = (pos, None); // the last answer may have been short only because the file ended there
    }

    /// The next part of the file, `None` at the end.
    pub async fn next(&mut self) -> SftpResult<Option<Vec<u8>>> {
        let (want, len) = self.len.map_or((1, self.max), |l| (READS, l));
        while self.queue.len() < want {
            let (raw, id, pos) = (self.file.raw.clone(), self.file.id(), self.pos);
            self.queue.push_back(Box::pin(async move { (pos, len, raw.read(id, pos, len).await) }));
            self.pos += len as u64;
        }
        let (pos, asked, answer) = self.queue.next().await.expect("just filled");
        let data = match answer {
            Ok(d) => d.data,
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => Vec::new(),
            Err(e) => return Err(e),
        };
        if data.is_empty() {
            return Ok(None);
        }
        if data.len() > asked as usize {
            // the rest would come once more with the next answer
            return Err(SftpError::UnexpectedBehavior("서버가 요청한 것보다 많이 보냈습니다".into()));
        }
        self.len.get_or_insert(data.len() as u32);
        if data.len() < asked as usize {
            // shorter than asked for: go on right behind it
            self.queue = FuturesOrdered::new();
            self.pos = pos + data.len() as u64;
        }
        Ok(Some(data))
    }
}
