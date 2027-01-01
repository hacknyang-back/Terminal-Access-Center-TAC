//! Tries to break the rules of docs/RULES.md: random transfers to an SSH server inside this test, with several troubles
//! at once. After each one the two disks are compared with what may be there. A case that breaks a rule is made as short
//! as possible; those go to tests/stories, and are told again with every `cargo test`.
//!
//!   cargo test chaos                         the short version, every time
//!   TAC_CHAOS_MINUTES=40 cargo test chaos    the long one, before a release
//!   TAC_CHAOS_SEED=123                       where to start (otherwise always the same place)
//!   TAC_CHAOS_OUT=dir                        where to put broken stories
//!
//! Time in the server's files is a counter of its own: SFTP only tells whole seconds, and what happens within one
//! cannot be seen by anybody.

use crate::score::{line, Line};
use crate::sftp::{self, TransferEvent, TransferItem};
use crate::ssh::PaneEvent;
use crate::AppState;
use parking_lot::Mutex;
use russh_sftp::extensions::{HardlinkExtension, PosixRenameExtension};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString, Status, StatusCode, Version};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};

pub(crate) mod roundtrip;

// ---------------------------------------------------------------- a story

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Story {
    upload: bool,
    overwrite: bool,
    /// what the server can do
    posix: bool,
    links: bool,
    syncs: bool,
    copies: bool,
    /// the user's answer about access control lists: write into the old file instead of replacing it
    into: bool,
    /// the server also lists names that lead out of the folder
    evil: bool,
    files: Vec<Planted>,
    troubles: Vec<Trouble>,
}
impl Default for Story {
    fn default() -> Self {
        Story { upload: true, overwrite: true, posix: true, links: true, syncs: true, copies: true, into: false, evil: false, files: vec![], troubles: vec![] }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Planted {
    size: usize,
    /// size of the file that is there before
    old: Option<usize>,
}

/// `at`: the how manyeth request to the server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "what", rename_all = "camelCase")]
enum Trouble {
    /// the connection is gone; `after`: the server still did what it was asked, but the answer is lost
    Cut {
        at: usize,
        after: bool,
    },
    /// the answer takes its time
    Slow {
        at: usize,
        ms: u64,
    },
    Refuse {
        at: usize,
    },
    /// the how manyeth READ brings less than asked for
    Short {
        at: usize,
    },
    /// ... or nothing, as if the file ended here
    Ends {
        at: usize,
        status: bool,
    },
    /// ... or more than asked for
    Long {
        at: usize,
    },
    /// the server says "written" but loses everything behind this byte of every file
    Loses {
        from: usize,
    },
    /// the disk is full after so many bytes; `late`: that is only said when the file is synced or closed
    Full {
        after: usize,
        late: bool,
    },
    /// the user presses "cancel", or closes the tab
    Cancel {
        at: usize,
    },
    Close {
        at: usize,
    },
    /// TAC is gone from one moment to the other
    Kill {
        at: usize,
    },
    /// somebody writes to source file `file` while it is on its way
    Change {
        at: usize,
        file: usize,
        how: How,
    },
    /// somebody else makes a file with the name of target `file`
    Appears {
        at: usize,
        file: usize,
    },
    /// the same transfer runs in a second tab at the same time
    Twice,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
enum How {
    Rewrite,
    Shrink,
    Grow,
}

struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

fn story(seed: u64) -> Story {
    let mut d = Dice(seed.wrapping_mul(7919));
    let upload = d.chance(50);
    // The last one is more than TAC has on the way at once: only then a file can change while the rest is still unread.
    let size = |d: &mut Dice| d.one(&[0, 1, 700, 32_512, 32_513, 100_000, 261_120, 262_144, 300_000, 700_000, 3_000_000]);
    let files: Vec<_> =
        (0..1 + d.below(3)).map(|_| Planted { size: size(&mut d), old: if d.chance(60) { Some(d.one(&[0, 5, 40_000, 400_000])) } else { None } }).collect();
    let data: usize = files.iter().map(|f| f.size).sum();
    let requests = if upload { 8 + files.len() * 14 + data / 32_512 } else { 6 + files.len() * 6 + data / 261_120 * 2 };
    let reads = files.len() + data / 261_120 + 1;
    let mut troubles = Vec::new();
    for _ in 0..2 + d.below(3) {
        let (at, file) = (d.below(requests), d.below(files.len()));
        troubles.push(match d.below(if upload { 15 } else { 17 }) {
            0 | 1 => Trouble::Cut { at, after: d.chance(50) },
            2 => Trouble::Slow { at, ms: 20 + d.below(200) as u64 },
            3 | 4 => Trouble::Refuse { at },
            5 => Trouble::Cancel { at },
            6 => Trouble::Close { at },
            7 => Trouble::Kill { at },
            8..=10 => Trouble::Change { at, file, how: d.one(&[How::Rewrite, How::Shrink, How::Grow]) },
            11 => Trouble::Appears { at, file },
            12 => Trouble::Twice,
            13 if upload => Trouble::Loses { from: d.one(&[0, 500, 32_512, 200_000]) },
            14 if upload => Trouble::Full { after: d.below(data + 1), late: d.chance(50) },
            13 => Trouble::Short { at: d.below(reads) },
            14 | 15 => Trouble::Ends { at: d.below(reads), status: d.chance(50) },
            _ => Trouble::Long { at: d.below(reads) },
        });
    }
    let posix = d.chance(75);
    let syncs = d.chance(70);
    Story {
        upload,
        overwrite: d.chance(75),
        posix,
        links: d.chance(70),
        syncs,
        copies: syncs && d.chance(60),
        into: d.chance(25),
        evil: d.chance(30),
        files,
        troubles,
    }
}

// ---------------------------------------------------------------- the server

const DIR: u32 = 0o040000;
const FILE: u32 = 0o100000;

struct Inode {
    dir: bool,
    mode: u32,
    data: Vec<u8>,
    time: u32,
}

/// What happens to TAC from outside.
#[derive(Default)]
struct Hands {
    state: std::sync::Weak<AppState>,
    /// (tab, transfer)
    running: Vec<String>,
    tasks: Vec<tokio::task::AbortHandle>,
    lines: Vec<Arc<std::sync::atomic::AtomicBool>>,
    /// source and target folder on this PC
    local: PathBuf,
}

pub struct World {
    story: Story,
    names: HashMap<String, usize>,
    inodes: Vec<Inode>,
    clock: u32,
    requests: usize,
    reads: usize,
    written: usize,
    /// the troubles are over
    calm: bool,
    hands: Hands,
    /// everything that each source file has ever been, whole
    versions: Vec<Vec<Vec<u8>>>,
    /// what others put at a target
    foreign: BTreeMap<usize, Vec<u8>>,
    /// what of the troubles really happened
    happened: BTreeSet<String>,
}
pub type Shared = Arc<Mutex<World>>;

fn bytes(seed: usize, len: usize) -> Vec<u8> {
    let mut d = Dice(seed as u64);
    let mut v = Vec::with_capacity(len + 8);
    while v.len() < len {
        v.extend(d.next().to_le_bytes());
    }
    v.truncate(len);
    v
}
fn file_name(i: usize) -> String {
    format!("파일 {i}.bin")
}

impl World {
    fn put(&mut self, path: &str, dir: bool, data: Vec<u8>) {
        self.clock += 1;
        self.inodes.push(Inode { dir, mode: if dir { 0o755 } else { 0o640 }, data, time: self.clock });
        self.names.insert(path.into(), self.inodes.len() - 1);
    }
    fn data(&self, path: &str) -> Option<Vec<u8>> {
        self.names.get(path).filter(|i| !self.inodes[**i].dir).map(|i| self.inodes[*i].data.clone())
    }
    fn change(&mut self, file: usize, how: How) {
        let new = match (self.versions[file].last().unwrap(), how) {
            (now, How::Rewrite) => bytes(9000 + file + 10 * self.versions[file].len(), now.len().max(10)),
            (now, How::Shrink) => bytes(8000 + file, now.len() / 3),
            (now, How::Grow) => [&now[..], &bytes(7000 + file, 50_000)].concat(),
        };
        self.versions[file].push(new.clone());
        if self.story.upload {
            std::fs::write(self.hands.local.join("src").join("d").join(file_name(file)), new).unwrap();
        } else {
            let i = self.names[&format!("/src/d/{}", file_name(file))];
            self.clock += 5;
            (self.inodes[i].data, self.inodes[i].time) = (new, self.clock);
        }
    }
    fn appears(&mut self, file: usize) {
        let foreign = b"of somebody else".to_vec();
        if self.story.upload {
            if !self.names.contains_key("/dst/d") {
                return; // no file without its folder
            }
            self.put(&format!("/dst/d/{}", file_name(file)), false, foreign.clone());
        } else {
            let dir = self.hands.local.join("dst").join("d");
            std::fs::create_dir_all(&dir).unwrap();
            if std::fs::write(dir.join(file_name(file)), &foreign).is_err() {
                return; // Windows: TAC is just putting its own there
            }
        }
        self.foreign.insert(file, foreign);
    }
}

pub struct Fs {
    world: Shared,
    open: HashMap<String, usize>,
    listing: HashMap<String, Vec<(String, usize)>>,
    next: usize,
    /// this connection was cut: nothing that still comes from it counts
    dead: std::sync::atomic::AtomicBool,
}

/// What is wrong with the request that is being answered.
#[derive(Default)]
struct Wrong {
    cut_after: bool,
    read: Option<Trouble>,
}

impl Fs {
    pub fn new(world: Shared) -> Self {
        Fs { world, open: HashMap::new(), listing: HashMap::new(), next: 0, dead: Default::default() }
    }

    /// Every request comes through here first.
    async fn gate(&mut self, read: bool) -> Result<Wrong, StatusCode> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(StatusCode::ConnectionLost);
        }
        let (mut wrong, mut sleep, mut cut, mut refuse) = (Wrong::default(), 0, false, false);
        let mut close = Vec::new();
        {
            let mut w = self.world.lock();
            if w.calm {
                return Ok(wrong);
            }
            let (n, r) = (w.requests, w.reads);
            w.requests += 1;
            if read {
                w.reads += 1;
            }
            for t in w.story.troubles.clone() {
                let hit = match &t {
                    Trouble::Cut { at, .. } | Trouble::Slow { at, .. } | Trouble::Refuse { at } | Trouble::Cancel { at } | Trouble::Close { at } => *at == n,
                    Trouble::Kill { at } | Trouble::Change { at, .. } | Trouble::Appears { at, .. } => *at == n,
                    Trouble::Short { at } | Trouble::Ends { at, .. } | Trouble::Long { at } => read && *at == r,
                    Trouble::Loses { .. } | Trouble::Full { .. } | Trouble::Twice => false,
                };
                if !hit {
                    continue;
                }
                w.happened.insert(format!("{t:?}").split([' ', '{']).next().unwrap().to_string());
                match t {
                    Trouble::Cut { after, .. } => (wrong.cut_after, cut) = (after, !after),
                    Trouble::Slow { ms, .. } => sleep = ms,
                    Trouble::Refuse { .. } => refuse = true,
                    Trouble::Cancel { .. } => {
                        if let Some(st) = w.hands.state.upgrade() {
                            w.hands.running.iter().for_each(|id| sftp::cancel(&st, id));
                        }
                    }
                    Trouble::Close { .. } => {
                        close = w.hands.state.upgrade().map(|st| w.hands.running.iter().map(|id| (st.clone(), id.clone())).collect()).unwrap_or_default()
                    }
                    Trouble::Kill { .. } => {
                        w.hands.tasks.iter().for_each(|t| t.abort());
                        cut = true;
                    }
                    Trouble::Change { file, how, .. } => w.change(file, how),
                    Trouble::Appears { file, .. } => w.appears(file),
                    t => wrong.read = Some(t),
                }
            }
        }
        for (st, id) in close {
            tokio::spawn(async move { sftp::close(&st, &id).await });
        }
        if sleep > 0 {
            tokio::time::sleep(Duration::from_millis(sleep)).await;
        }
        if cut {
            return Err(self.gone().await);
        }
        if refuse {
            return Err(StatusCode::PermissionDenied);
        }
        Ok(wrong)
    }

    /// The answer never comes. But this ends some time after the line was cut: a server that waits for ever keeps all of
    /// its files in memory, and after an hour of stories the computer had none left.
    async fn gone(&self) -> StatusCode {
        self.world.lock().hands.lines.iter().for_each(|l| l.store(true, Ordering::SeqCst));
        self.dead.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(10)).await;
        StatusCode::ConnectionLost
    }

    /// Before the answer goes out.
    async fn done<T>(&self, wrong: Wrong, answer: Result<T, StatusCode>) -> Result<T, StatusCode> {
        if wrong.cut_after {
            return Err(self.gone().await);
        }
        answer
    }

    fn handle(&mut self, id: u32, inode: usize) -> Handle {
        self.next += 1;
        let h = format!("h{}", self.next);
        self.open.insert(h.clone(), inode);
        Handle { id, handle: h.into() }
    }
    fn inode(&self, h: &SftpHandle) -> Result<usize, StatusCode> {
        self.open.get(&text(h.as_ref())).copied().ok_or(StatusCode::Failure)
    }
    fn attrs(&self, i: usize) -> FileAttributes {
        let w = self.world.lock();
        let n = &w.inodes[i];
        let mut a = FileAttributes::empty();
        (a.size, a.permissions, a.mtime, a.atime) = (Some(n.data.len() as u64), Some(n.mode | if n.dir { DIR } else { FILE }), Some(n.time), Some(n.time));
        (a.uid, a.gid) = (Some(0), Some(0));
        a
    }
    fn find(&self, path: &str) -> Result<usize, StatusCode> {
        let path = if path.len() > 1 { path.trim_end_matches("/.").trim_end_matches('/') } else { path };
        self.world.lock().names.get(path).copied().ok_or(StatusCode::NoSuchFile)
    }
    /// Is the disk too full to say that this file is safe?
    fn cut_short(&self) -> bool {
        let w = self.world.lock();
        !w.calm && w.story.troubles.iter().any(|t| matches!(t, Trouble::Full { after, late: true } if w.written > *after))
    }
    fn store(&self, i: usize, offset: usize, data: &[u8]) -> Result<(), StatusCode> {
        let mut w = self.world.lock();
        let mut keep = data.len();
        if !w.calm {
            for t in w.story.troubles.clone() {
                match t {
                    Trouble::Full { after, late } if w.written + data.len() > after => {
                        w.happened.insert("Full".into());
                        if !late {
                            return Err(StatusCode::Failure);
                        }
                        keep = keep.min(after.saturating_sub(w.written));
                    }
                    Trouble::Loses { from } if offset + data.len() > from => {
                        w.happened.insert("Loses".into());
                        keep = keep.min(from.saturating_sub(offset));
                    }
                    _ => {}
                }
            }
        }
        w.written += data.len();
        w.clock += 1;
        let clock = w.clock;
        let n = &mut w.inodes[i];
        n.time = clock;
        if keep > 0 {
            n.data.resize(n.data.len().max(offset + keep), 0);
            n.data[offset..offset + keep].copy_from_slice(&data[..keep]);
        }
        Ok(())
    }
    fn give_name(&self, from: &str, to: &str, replace: bool) -> Result<(), StatusCode> {
        let mut w = self.world.lock();
        let i = *w.names.get(from).ok_or(StatusCode::NoSuchFile)?;
        match w.names.get(to) {
            Some(j) if *j == i => return Ok(()), // POSIX: nothing happens
            Some(_) if !replace => return Err(StatusCode::Failure),
            _ => {}
        }
        w.names.remove(from);
        w.names.insert(to.into(), i);
        Ok(())
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}
fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() }
}

impl russh_sftp::server::Handler for Fs {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let s = self.world.lock().story.clone();
        let mut v = Version::new();
        for (known, name) in [(s.posix, "posix-rename@openssh.com"), (s.links, "hardlink@openssh.com"), (s.syncs, "fsync@openssh.com"), (s.copies, "copy-data")]
        {
            if known {
                v.extensions.insert(name.into(), "1".into());
            }
        }
        Ok(v)
    }
    async fn realpath(&mut self, id: u32, _: SftpString) -> Result<Name, StatusCode> {
        Ok(Name { id, files: vec![File::dummy("/home")] })
    }
    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        let w = self.gate(false).await?;
        let r = self.find(&text(&path)).map(|i| Attrs { id, attrs: self.attrs(i) });
        self.done(w, r).await
    }
    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        self.stat(id, path).await
    }
    async fn fstat(&mut self, id: u32, h: SftpHandle) -> Result<Attrs, StatusCode> {
        let w = self.gate(false).await?;
        let r = self.inode(&h).map(|i| Attrs { id, attrs: self.attrs(i) });
        self.done(w, r).await
    }
    async fn readlink(&mut self, _: u32, _: SftpString) -> Result<Name, StatusCode> {
        Err(StatusCode::NoSuchFile) // no links here, and no /proc
    }
    async fn fsetstat(&mut self, id: u32, h: SftpHandle, attrs: FileAttributes) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        let i = self.inode(&h)?;
        {
            let mut world = self.world.lock();
            if let Some(s) = attrs.size {
                world.inodes[i].data.resize(s as usize, 0);
            }
            if let Some(m) = attrs.permissions {
                world.inodes[i].mode = m & 0o7777;
            }
        }
        self.done(w, Ok(ok(id))).await
    }
    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        let w = self.gate(false).await?;
        let dir = text(&path).trim_end_matches("/.").to_string();
        let r = self.find(&dir).map(|i| {
            let h = self.handle(id, i);
            let mut inside: Vec<_> = {
                let world = self.world.lock();
                let inside = world.names.iter().filter_map(|(p, i)| Some((p.strip_prefix(&dir)?.strip_prefix('/')?.to_string(), *i)));
                inside.filter(|(n, _)| !n.contains('/')).collect()
            };
            inside.sort();
            self.listing.insert(text(h.handle.as_ref()), inside);
            h
        });
        self.done(w, r).await
    }
    async fn readdir(&mut self, id: u32, h: SftpHandle) -> Result<Name, StatusCode> {
        let w = self.gate(false).await?;
        let r = match self.listing.remove(&text(h.as_ref())) {
            None => Err(StatusCode::Eof),
            Some(inside) => {
                let mut files: Vec<_> = inside.into_iter().map(|(n, i)| File::new(n, self.attrs(i))).collect();
                if self.world.lock().story.evil && self.world.lock().story.files.first().is_some_and(|_| !files.is_empty()) {
                    let a = files[0].attrs.clone();
                    files.extend(["../../evil", "..\\..\\evil", "/evil", "C:\\evil", ".."].map(|n| File::new(n, a.clone())));
                }
                Ok(Name { id, files })
            }
        };
        self.done(w, r).await
    }
    async fn open(&mut self, id: u32, path: SftpString, flags: OpenFlags, attrs: FileAttributes) -> Result<Handle, StatusCode> {
        let w = self.gate(false).await?;
        let path = text(&path);
        let r = match self.find(&path) {
            Ok(_) if flags.contains(OpenFlags::EXCLUDE) => Err(StatusCode::Failure),
            Ok(i) => {
                if flags.contains(OpenFlags::TRUNCATE) {
                    self.world.lock().inodes[i].data.clear();
                }
                Ok(self.handle(id, i))
            }
            Err(_) if flags.contains(OpenFlags::CREATE) => {
                let i = {
                    let mut world = self.world.lock();
                    world.put(&path, false, vec![]);
                    let i = world.names[&path];
                    world.inodes[i].mode = attrs.permissions.unwrap_or(0o644) & 0o777;
                    i
                };
                Ok(self.handle(id, i))
            }
            Err(e) => Err(e),
        };
        self.done(w, r).await
    }
    async fn read(&mut self, id: u32, h: SftpHandle, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let w = self.gate(true).await?;
        let i = self.inode(&h)?;
        let r = {
            let world = self.world.lock();
            let data = &world.inodes[i].data;
            let from = (offset as usize).min(data.len());
            let mut end = (from + len as usize).min(data.len());
            match &w.read {
                Some(Trouble::Short { .. }) => end = from + (end - from).div_ceil(3),
                Some(Trouble::Long { .. }) => end = (end + 1000).min(data.len()),
                Some(Trouble::Ends { status: false, .. }) => end = from,
                _ => {}
            }
            if end == from && !matches!(w.read, Some(Trouble::Ends { status: false, .. })) || matches!(w.read, Some(Trouble::Ends { status: true, .. })) {
                Err(StatusCode::Eof)
            } else {
                Ok(Data { id, data: data[from..end].to_vec() })
            }
        };
        self.done(w, r).await
    }
    async fn write(&mut self, id: u32, h: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        let r = self.inode(&h).and_then(|i| self.store(i, offset as usize, &data)).map(|_| ok(id));
        self.done(w, r).await
    }
    async fn close(&mut self, id: u32, h: SftpHandle) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        self.open.remove(&text(h.as_ref()));
        let r = if !self.world.lock().story.syncs && self.cut_short() { Err(StatusCode::Failure) } else { Ok(ok(id)) };
        self.done(w, r).await
    }
    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        let r = self.world.lock().names.remove(&text(&path)).map(|_| ok(id)).ok_or(StatusCode::NoSuchFile);
        self.done(w, r).await
    }
    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        let path = text(&path);
        let r = self.find(&path).and_then(|i| {
            let mut world = self.world.lock();
            let prefix = format!("{path}/");
            if !world.inodes[i].dir || world.names.keys().any(|name| name.starts_with(&prefix)) {
                return Err(StatusCode::Failure);
            }
            world.names.remove(&path);
            Ok(ok(id))
        });
        self.done(w, r).await
    }
    async fn mkdir(&mut self, id: u32, path: SftpString, _: FileAttributes) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        let path = text(&path);
        let r = if self.find(&path).is_ok() {
            Err(StatusCode::Failure)
        } else {
            self.world.lock().put(&path, true, vec![]);
            Ok(ok(id))
        };
        self.done(w, r).await
    }
    async fn rename(&mut self, id: u32, from: SftpString, to: SftpString) -> Result<Status, StatusCode> {
        let w = self.gate(false).await?;
        let r = self.give_name(&text(&from), &text(&to), false).map(|_| ok(id));
        self.done(w, r).await
    }
    async fn extended(&mut self, id: u32, request: String, data: Vec<u8>) -> Result<Packet, StatusCode> {
        let string = |at: usize| {
            let end = at + 4 + u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            (SftpHandle::from(data[at + 4..end].to_vec()), end)
        };
        let w = self.gate(false).await?;
        let r = match &request[..] {
            "fsync@openssh.com" => {
                if self.cut_short() {
                    Err(StatusCode::Failure)
                } else {
                    Ok(())
                }
            }
            "copy-data" => {
                let (from, end) = string(0);
                let number = |at: usize| u64::from_be_bytes(data[at..at + 8].try_into().unwrap()) as usize;
                let (offset, len, (to, _)) = (number(end), number(end + 8), string(end + 16));
                match (self.inode(&from), self.inode(&to)) {
                    (Ok(from), Ok(to)) => {
                        let part = {
                            let world = self.world.lock();
                            let d = &world.inodes[from].data;
                            d[offset.min(d.len())..(offset + len).min(d.len())].to_vec()
                        };
                        self.store(to, offset, &part)
                    }
                    _ => Err(StatusCode::Failure),
                }
            }
            "posix-rename@openssh.com" => {
                let p: PosixRenameExtension = russh_sftp::de::from_bytes(&mut data.clone().into()).unwrap();
                self.give_name(&text(&p.oldpath), &text(&p.newpath), true)
            }
            "hardlink@openssh.com" => {
                let l: HardlinkExtension = russh_sftp::de::from_bytes(&mut data.clone().into()).unwrap();
                let (old, new) = (text(&l.oldpath), text(&l.newpath));
                self.find(&old).map(|i| {
                    self.world.lock().names.insert(new, i);
                })
            }
            _ => Err(StatusCode::OpUnsupported),
        };
        self.done(w, r.map(|_| Packet::Status(ok(id)))).await
    }
}

// ---------------------------------------------------------------- telling a story

type Events = Arc<Mutex<Vec<serde_json::Value>>>;

fn listen(events: &Events) -> Channel<TransferEvent> {
    let events = events.clone();
    Channel::new(move |b| {
        let InvokeResponseBody::Json(e) = b else { panic!("not JSON") };
        let e: serde_json::Value = serde_json::from_str(&e).unwrap();
        if e["type"] != "progress" {
            events.lock().push(e);
        }
        Ok(())
    })
}

fn user(st: &Arc<AppState>, into: bool) -> Channel<PaneEvent> {
    let st = Arc::downgrade(st);
    Channel::new(move |b| {
        let (InvokeResponseBody::Json(s), Some(st)) = (b, st.upgrade()) else { return Ok(()) };
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        let id = v["requestId"].as_str().unwrap_or("").to_string();
        if v["type"] == "hostKey" {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                st.prompts.answer(&id, true);
            });
        } else if v["type"] == "question" {
            st.questions.answer(&id, if into { "keep".into() } else { "replace".into() });
        }
        Ok(())
    })
}

async fn tab(st: &Arc<AppState>, id: &str, l: &Line, into: bool) -> Result<(), String> {
    let req = serde_json::json!({ "host": "127.0.0.1", "port": l.port, "username": "u", "auth": "password", "password": "p" });
    let open = sftp::open(st, id.into(), serde_json::from_value(req).unwrap(), None, user(st, into));
    tokio::time::timeout(Duration::from_secs(20), open).await.map_err(|_| "it hangs".to_string())?.map(drop).map_err(|e| e.to_string())
}

/// What is wrong, in words. Empty: every rule was kept.
async fn tell(s: &Story) -> (Vec<String>, BTreeSet<String>) {
    let root = std::env::temp_dir().join(format!("tac-chaos-{}", uuid::Uuid::new_v4()));
    for d in ["src/d", "dst"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let (from, to) = (root.join("src"), root.join("dst"));
    let mut w = World {
        story: s.clone(),
        names: HashMap::new(),
        inodes: vec![],
        clock: 1000,
        requests: 0,
        reads: 0,
        written: 0,
        calm: false,
        hands: Hands { local: root.clone(), ..Default::default() },
        versions: vec![],
        foreign: BTreeMap::new(),
        happened: BTreeSet::new(),
    };
    for d in ["/", "/home", "/src", "/src/d", "/dst"] {
        w.put(d, true, vec![]);
    }
    let olds: Vec<Option<Vec<u8>>> = s.files.iter().enumerate().map(|(i, f)| f.old.map(|n| bytes(500 + i, n))).collect();
    if olds.iter().any(|o| o.is_some()) {
        if s.upload {
            w.put("/dst/d", true, vec![])
        } else {
            std::fs::create_dir(to.join("d")).unwrap()
        }
    }
    for (i, f) in s.files.iter().enumerate() {
        let (data, name) = (bytes(100 + i, f.size), file_name(i));
        w.versions.push(vec![data.clone()]);
        if s.upload {
            std::fs::write(from.join("d").join(&name), data).unwrap();
        } else {
            w.put(&format!("/src/d/{name}"), false, data);
        }
        if let Some(old) = &olds[i] {
            if s.upload {
                w.put(&format!("/dst/d/{name}"), false, old.clone())
            } else {
                std::fs::write(to.join("d").join(&name), old).unwrap()
            }
        }
    }
    let world: Shared = Arc::new(Mutex::new(w));
    let server = crate::testserver::start(0).await;
    *server.seen.files.lock() = Some(world.clone());
    let st = crate::e2e::state();
    let item = |overwrite| {
        let (src, dest_dir) = if s.upload { (from.join("d").to_string_lossy().into(), "/dst".into()) } else { ("/src/d".into(), to.to_string_lossy().into()) };
        vec![TransferItem { src, dest_dir, overwrite }]
    };
    let direction = if s.upload { "upload" } else { "download" };

    // the first time, with every trouble
    world.lock().hands.state = Arc::downgrade(&st);
    let twice = s.troubles.contains(&Trouble::Twice);
    let (mut runs, mut said) = (Vec::new(), Vec::new());
    for n in 0..1 + twice as usize {
        let (id, l, events) = (format!("t{n}"), line(server.port, None).await, Events::default());
        if let Err(e) = tab(&st, &id, &l, s.into).await {
            panic!("the first connection: {e}");
        }
        world.lock().hands.lines.push(l.cut.clone());
        said.push(events.clone());
        let (st, item, ch) = (st.clone(), item(s.overwrite), listen(&events));
        world.lock().hands.running.push(id.clone());
        runs.push(tokio::spawn(async move {
            sftp::transfer(&st, id.clone(), id, direction.into(), item, ch).await.map_err(|e| format!("{}: {}", e.code, e.message))
        }));
    }
    world.lock().hands.tasks = runs.iter().map(|r| r.abort_handle()).collect();
    let mut wrong = Vec::new();
    let mut ended = Vec::new();
    for r in runs {
        ended.push(match tokio::time::timeout(Duration::from_secs(60), r).await {
            Err(_) => {
                wrong.push("it hangs".to_string());
                None
            }
            Ok(Err(e)) if e.is_panic() => {
                wrong.push(format!("it crashed: {e}"));
                None
            }
            Ok(r) => r.ok(),
        });
    }
    let killed = world.lock().happened.contains("Kill");
    let limit = Instant::now() + Duration::from_secs(20);
    while !killed && sftp::cleaning_up(&st) && Instant::now() < limit {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    world.lock().calm = true; // a request that comes late must not change what is being looked at

    // what is there now?
    let look = |i: usize| {
        let name = file_name(i);
        if s.upload {
            world.lock().data(&format!("/dst/d/{name}"))
        } else {
            std::fs::read(to.join("d").join(name)).ok()
        }
    };
    let there = || -> Vec<(String, Vec<u8>)> {
        if s.upload {
            let w = world.lock();
            w.names.iter().filter(|(p, _)| !p.starts_with("/src")).filter_map(|(p, _)| Some((p.clone(), w.data(p)?))).collect()
        } else {
            files_in(&root).into_iter().filter(|(p, _)| !p.starts_with("src")).collect()
        }
    };
    let lost_line = world.lock().happened.contains("Cut");
    let versions = world.lock().versions.clone();
    let foreign = world.lock().foreign.clone();
    let texts: Vec<String> = said.iter().map(|e| e.lock().iter().map(|e| e.to_string()).collect::<Vec<_>>().join("\n")).collect();
    let all = texts.join("\n");
    let dest = |i: usize| if s.upload { format!("/dst/d/{}", file_name(i)) } else { to.join("d").join(file_name(i)).to_string_lossy().into_owned() };
    let parts: Vec<_> = there().into_iter().filter(|(p, _)| p.ends_with(".tacpart")).collect();
    for i in 0..s.files.len() {
        let now = look(i);
        let whole = now.as_ref().is_some_and(|n| versions[i].contains(n));
        let theirs = foreign.contains_key(&i) && now == foreign.get(&i).cloned();
        let old = now == olds[i];
        // R1: "done" is only said about files that are there, whole
        let done = said.iter().any(|e| e.lock().iter().any(|e| e["type"] == "fileDone" && e["file"] == dest(i)));
        // R2, R3: under the real name there is the old or the new content, never anything else. Written into the old
        // file, that cannot be promised: then all of the new content is next to it, and the old one as well, if the
        // server could copy it.
        let before = foreign.get(&i).or(olds[i].as_ref());
        let could_copy = s.copies && !["Full", "Refuse", "Loses"].iter().any(|t| world.lock().happened.contains(*t));
        let spare = s.upload && before.is_some_and(|b| !could_copy || parts.iter().any(|(_, d)| d == b)) && parts.iter().any(|(_, d)| versions[i].contains(d));
        if !whole && !old && !theirs && !spare {
            wrong.push(format!("R2: file {i} is neither old nor new: {}", what(&now, &olds[i])));
        }
        // Two tabs, one file: after the first one was done, the second one wrote into it, broke it, and says so.
        let by_the_other = twice
            && spare
            && said.iter().any(|e| {
                let e = e.lock();
                let says = |e: &serde_json::Value, words: &str| e.to_string().contains(words) && e.to_string().contains(&file_name(i));
                e.iter().any(|e| says(e, "온전하지 않을 수 있습니다")) && !e.iter().any(|e| e["type"] == "fileDone" && e["file"] == dest(i))
            });
        if done && !whole && !theirs && !by_the_other {
            wrong.push(format!("R1: file {i} is done, but {}; it said {all}", what(&now, &olds[i])));
        }
        if spare && !whole && !old && !theirs && !killed && !all.contains(".tacpart") {
            wrong.push(format!("R2: file {i} is broken and nobody says where the new content is"));
        }
        // R5: what the user did not agree to replace is not replaced
        if !s.overwrite && (olds[i].is_some() && !old && !theirs || foreign.contains_key(&i) && olds[i].is_none() && !theirs && !whole) {
            wrong.push(format!("R5: file {i} was replaced although nobody agreed"));
        }
        // R1: a transfer that says "done" leaves nothing out without a word
        for (e, r) in said.iter().zip(&ended) {
            let spoken = e
                .lock()
                .iter()
                .any(|e| ["failed", "skipped", "fileDone"].iter().any(|t| e["type"] == *t) && e["file"].as_str().is_some_and(|f| f.ends_with(&file_name(i))));
            if matches!(r, Some(Ok(()))) && !spoken {
                wrong.push(format!("R1: the transfer is done, and nobody says that file {i} is missing"));
            }
        }
    }
    for (e, r) in said.iter().zip(&ended) {
        let ok = e.lock().iter().filter(|e| e["type"] == "finished").map(|e| e["ok"] == true).collect::<Vec<_>>();
        if let Some(r) = r {
            // The tab was gone before the transfer began. Then there is no event at all, and the window shows the refusal
            // itself (SftpView.tsx, `runTransfer`).
            let never_began = e.lock().is_empty() && matches!(r, Err(m) if m.starts_with("NOT_CONNECTED")) && world.lock().happened.contains("Close");
            if ok != [r.is_ok()] && !never_began {
                wrong.push(format!("R1: it ended with {r:?}, but said {ok:?}"));
            }
            if r.is_ok() && e.lock().iter().any(|e| e["type"] == "failed") {
                wrong.push("R1: a file failed, and the transfer says done".into());
            }
        }
    }
    // R4: nothing anywhere else
    let mine: BTreeSet<String> = (0..s.files.len()).map(|i| if s.upload { dest(i) } else { format!("dst/d/{}", file_name(i)) }).collect();
    for (p, _) in there() {
        if !p.ends_with(".tacpart") && !mine.contains(&p) {
            wrong.push(format!("R4: {p} does not belong there"));
        }
    }
    if !s.upload && root.parent().is_some_and(|p| p.join("evil").exists()) {
        wrong.push("R4: a file outside of the folder".into());
    }
    // R3: leftovers are deleted, or the user knows about them
    let refused = world.lock().happened.contains("Refuse");
    for (p, _) in &parts {
        let name = p.rsplit('/').next().unwrap();
        if !killed && !all.contains(name) && (!s.upload || !lost_line && !refused) {
            wrong.push(format!("R3: {p} is left, and nobody says so"));
        }
    }

    // and once more without any trouble: everything arrives, once
    {
        let mut w = world.lock();
        w.hands = Hands { local: root.clone(), ..Default::default() };
    }
    let st = if killed { crate::e2e::state() } else { st };
    let l = line(server.port, None).await;
    let events = Events::default();
    match tab(&st, "again", &l, s.into).await {
        Err(e) => wrong.push(format!("R3: it cannot connect any more: {e}")),
        Ok(()) => {
            let r = tokio::time::timeout(
                Duration::from_secs(60),
                sftp::transfer(&st, "again".into(), "again".into(), direction.into(), item(true), listen(&events)),
            )
            .await;
            if !s.evil || s.upload {
                match r {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => wrong.push(format!("R3: the second time it says {}: {}", e.code, e.message)),
                    Err(_) => wrong.push("R3: the second time it hangs".into()),
                }
            }
            for (i, v) in versions.iter().enumerate() {
                if look(i).as_ref() != v.last() {
                    wrong.push(format!("R3: file {i} is not right after the second time: {}", what(&look(i), &olds[i])));
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(20), sftp::close(&st, "again")).await;
    let happened = world.lock().happened.clone();
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&st.store.data_dir);
    (wrong, happened)
}

fn what(now: &Option<Vec<u8>>, old: &Option<Vec<u8>>) -> String {
    match now {
        None => "not there".into(),
        n if n == old => "still the old one".into(),
        Some(n) => format!("{} bytes of something else", n.len()),
    }
}

fn files_in(root: &Path) -> Vec<(String, Vec<u8>)> {
    let (mut todo, mut out) = (vec![root.to_path_buf()], Vec::new());
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                todo.push(p);
            } else {
                let name = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.push((name, std::fs::read(&p).unwrap_or_default()));
            }
        }
    }
    out
}

/// The same trouble with less of everything, as long as it still goes wrong.
async fn shorten(mut s: Story, until: Instant) -> Story {
    let breaks = async |s: &Story| {
        for _ in 0..3 {
            if !tell(s).await.0.is_empty() {
                return true;
            }
        }
        false
    };
    loop {
        let mut tries: Vec<Story> = Vec::new();
        for i in 0..s.troubles.len() {
            let mut t = s.clone();
            t.troubles.remove(i);
            tries.push(t);
        }
        for i in (0..s.files.len()).filter(|_| s.files.len() > 1) {
            let mut t = s.clone();
            t.files.remove(i);
            t.troubles.retain(|x| !matches!(x, Trouble::Change { file, .. } | Trouble::Appears { file, .. } if *file == i));
            for x in &mut t.troubles {
                if let Trouble::Change { file, .. } | Trouble::Appears { file, .. } = x {
                    *file -= (*file > i) as usize;
                }
            }
            tries.push(t);
        }
        for i in 0..s.files.len() {
            for smaller in [0, 1, 700, 32_513, 262_144] {
                if smaller < s.files[i].size {
                    let mut t = s.clone();
                    t.files[i].size = smaller;
                    tries.push(t);
                }
            }
            if s.files[i].old.is_some() {
                let mut t = s.clone();
                t.files[i].old = None;
                tries.push(t);
            }
        }
        for plain in [
            Story { evil: false, ..s.clone() },
            Story { into: false, ..s.clone() },
            Story { overwrite: true, ..s.clone() },
            Story { posix: true, links: true, syncs: true, copies: true, ..s.clone() },
        ] {
            if plain != s {
                tries.push(plain);
            }
        }
        let mut better = None;
        for t in tries {
            if Instant::now() > until {
                return s;
            }
            if breaks(&t).await {
                better = Some(t);
                break;
            }
        }
        match better {
            Some(t) => s = t,
            None => return s,
        }
    }
}

// ---------------------------------------------------------------- the tests

/// Stories that went wrong once. Their names say what was wrong.
/// Rule 3: what could not be deleted because the connection was gone goes with the next one, even without a transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_connection_deletes_what_the_last_one_left() {
    let mut w = World {
        story: Story::default(),
        names: HashMap::new(),
        inodes: vec![],
        clock: 1000,
        requests: 0,
        reads: 0,
        written: 0,
        calm: true,
        hands: Hands::default(),
        versions: vec![],
        foreign: BTreeMap::new(),
        happened: BTreeSet::new(),
    };
    for d in ["/", "/home", "/dst"] {
        w.put(d, true, vec![]);
    }
    let (left, kept) = ("/dst/.a.12345678.tacpart", "/dst/.b.12345678.tacpart");
    for f in [left, kept] {
        w.put(f, false, vec![1]);
    }
    let world: Shared = Arc::new(Mutex::new(w));
    let (st, server) = (crate::e2e::state(), crate::testserver::start(0).await);
    *server.seen.files.lock() = Some(world.clone());
    let l = line(server.port, None).await;
    tab(&st, "a", &l, false).await.unwrap();
    sftp::left_behind(&st, "a", left);
    sftp::close(&st, "a").await;
    tab(&st, "b", &l, false).await.unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while world.lock().names.contains_key(left) {
        assert!(Instant::now() < end, "it is still there");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(world.lock().names.contains_key(kept), "this may belong to another TAC");
    sftp::close(&st, "b").await;
    std::fs::remove_dir_all(&st.store.data_dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_old_stories() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/stories");
    let mut bad = Vec::new();
    let mut n = 0;
    for f in std::fs::read_dir(dir).unwrap() {
        let f = f.unwrap().path();
        let s: Story = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        n += 1;
        for _ in 0..3 {
            let (wrong, _) = tell(&s).await;
            if !wrong.is_empty() {
                bad.push(format!("{}: {wrong:?}", f.file_name().unwrap().to_string_lossy()));
                break;
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    println!("{n} old stories");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_new_stories() {
    let number = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (minutes, first) = (number("TAC_CHAOS_MINUTES", 0), number("TAC_CHAOS_SEED", 1));
    let started = Instant::now();
    let until = (minutes > 0).then(|| Instant::now() + Duration::from_secs(60 * minutes));
    let next = Arc::new(std::sync::atomic::AtomicU64::new(first));
    let (seen, broken) = (Arc::new(Mutex::new(BTreeMap::<String, usize>::new())), Arc::new(Mutex::new(Vec::new())));
    let short = number("TAC_CHAOS_STORIES", 250);
    let slow = Arc::new(Mutex::new(Vec::new()));
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let (next, seen, broken, slow) = (next.clone(), seen.clone(), broken.clone(), slow.clone());
            tokio::spawn(async move {
                loop {
                    let seed = next.fetch_add(1, Ordering::SeqCst);
                    if until.map_or(seed >= first + short, |u| Instant::now() > u) || broken.lock().len() >= 40 {
                        return;
                    }
                    let s = story(seed);
                    let t = Instant::now();
                    let (wrong, happened) = tell(&s).await;
                    slow.lock().push((t.elapsed().as_millis(), seed, format!("{happened:?}")));
                    {
                        let mut seen = seen.lock();
                        *seen.entry("stories".into()).or_default() += 1;
                        if happened.len() > 1 {
                            *seen.entry("two troubles or more".into()).or_default() += 1;
                        }
                        happened.into_iter().for_each(|h| *seen.entry(h).or_default() += 1);
                    }
                    if !wrong.is_empty() {
                        broken.lock().push((seed, s, wrong));
                    }
                }
            })
        })
        .collect();
    let memory = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(300)).await;
            // only Linux tells it so easily
            let now = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let now = now.lines().find(|l| l.starts_with("VmRSS")).unwrap_or("VmRSS: unknown").to_string();
            println!("[memory] {now} after {:.0} s", started.elapsed().as_secs_f64());
        }
    });
    for w in workers {
        w.await.unwrap();
    }
    memory.abort();
    let seen = seen.lock().clone();
    println!("[chaos] {seen:?} in {:.0} s", started.elapsed().as_secs_f64());
    let mut slow = std::mem::take(&mut *slow.lock());
    slow.sort();
    println!("[slow] half of them took {} ms or less; the slowest: {:?}", slow[slow.len() / 2].0, slow.iter().rev().take(6).collect::<Vec<_>>());
    // a test in which nothing goes wrong does not say anything
    for t in ["Cut", "Slow", "Refuse", "Cancel", "Close", "Kill", "Change", "Appears", "Loses", "Full", "Short", "Ends", "Long"] {
        assert!(seen.contains_key(t), "{t} never happened");
    }
    let broken = std::mem::take(&mut *broken.lock());
    let out = std::env::var("TAC_CHAOS_OUT").ok();
    let mut kinds = BTreeSet::new();
    broken.iter().for_each(|(seed, _, wrong)| println!("[broken] seed {seed}: {wrong:?}"));
    let until = Instant::now() + Duration::from_secs(600);
    for (seed, s, wrong) in &broken {
        let kind =
            (s.upload, wrong[0].split("file").next().unwrap().to_string(), wrong[0].split(':').next_back().unwrap().replace(|c: char| c.is_ascii_digit(), ""));
        if kinds.len() < 12 && kinds.insert(kind) {
            let short = shorten(s.clone(), until.min(Instant::now() + Duration::from_secs(120))).await;
            let text = serde_json::to_string_pretty(&short).unwrap();
            println!("[shortest] seed {seed}: {:?}\n{text}", tell(&short).await.0);
            if let Some(out) = &out {
                std::fs::create_dir_all(out).unwrap();
                std::fs::write(format!("{out}/{seed}.json"), text).unwrap();
            }
        }
    }
    assert!(broken.is_empty(), "{} of {} stories went wrong", broken.len(), seen["stories"]);
}
