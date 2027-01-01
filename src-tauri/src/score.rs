//! Runs the transfers of an answer key (tests/score) with the real engine against a real server, and writes down what
//! TAC tells the user about them. It does not judge anything, and it does not know the answers: that is the job of
//! tests/score/check.py, which reads the disks.
//!
//! TAC_SCORE           the list of transfers (`*.steps.json`)
//! TAC_SCORE_SAID      where to write what TAC says, one event a line
//! TAC_SCORE_KILL      only this transfer, and die in the middle of it, as if the PC had lost its power
//! TAC_SCORE_TOUCH_SERVER, TAC_SCORE_TOUCH_LOCAL   commands (JSON lists) that change a source file; the id is added
//! TAC_E2E_HOST, TAC_E2E_PORT, TAC_E2E_USER, TAC_E2E_PASS as in e2e.rs
//!
//! This file only uses what v1.4.2 had as well, so that old versions can be marked with the same key.

use crate::sftp::{self, TransferEvent, TransferItem};
use crate::ssh::PaneEvent;
use crate::AppState;
use serde::Deserialize;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Deserialize)]
struct Plan {
    roots: Roots,
    steps: Vec<Step>,
}
#[derive(Deserialize)]
struct Roots {
    server: String,
    local: String,
}
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct Step {
    id: String,
    direction: String,
    tops: Vec<String>,
    overwrite: bool,
    encoding: Option<String>,
    /// bytes a second
    rate: Option<u64>,
    /// how many bytes have gone over the line when it happens
    cut: Option<u64>,
    cancel: Option<u64>,
    kill: Option<u64>,
    touch: Option<Touch>,
    /// files that another program keeps open
    lock: Vec<String>,
    /// the same for files that are there already and are to be replaced
    lock_target: Vec<String>,
    /// once more, undisturbed, after the first result was marked
    again: bool,
}
#[derive(Deserialize, Default, Clone)]
struct Touch {
    at: u64,
}

fn env(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

/// A line to the server that counts, can be slow and can break.
pub struct Line {
    pub port: u16,
    pub bytes: Arc<AtomicU64>,
    pub cut: Arc<AtomicBool>,
    listening: Option<tokio::task::JoinHandle<()>>,
}
/// Nobody new gets in, and the port is free again. Connections that are open stay open.
impl Drop for Line {
    fn drop(&mut self) {
        self.listening.iter().for_each(|l| l.abort());
    }
}

pub async fn line(server: u16, rate: Option<u64>) -> Line {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut line = Line { port: l.local_addr().unwrap().port(), bytes: Default::default(), cut: Default::default(), listening: None };
    let (bytes, cut) = (line.bytes.clone(), line.cut.clone());
    line.listening = Some(tokio::spawn(async move {
        while let Ok((c, _)) = l.accept().await {
            let s = TcpStream::connect((env("TAC_E2E_HOST", "127.0.0.1"), server)).await.unwrap();
            let (_, _) = (c.set_nodelay(true), s.set_nodelay(true));
            let ((cr, cw), (sr, sw)) = (c.into_split(), s.into_split());
            for (mut from, mut to) in [(cr, sw), (sr, cw)] {
                let (bytes, cut) = (bytes.clone(), cut.clone());
                tokio::spawn(async move {
                    let (mut buf, start, mut mine) = (vec![0u8; 16 * 1024], Instant::now(), 0u64);
                    loop {
                        let n = tokio::select! {
                            n = from.read(&mut buf) => n.unwrap_or(0),
                            _ = async { while !cut.load(Ordering::SeqCst) { tokio::time::sleep(Duration::from_millis(1)).await } } => 0,
                        };
                        if n == 0 || cut.load(Ordering::SeqCst) || to.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                        mine += n as u64;
                        bytes.fetch_add(n as u64, Ordering::SeqCst);
                        if let Some(rate) = rate {
                            let ahead = mine as f64 / rate as f64 - start.elapsed().as_secs_f64();
                            if ahead > 0.0 {
                                tokio::time::sleep(Duration::from_secs_f64(ahead)).await;
                            }
                        }
                    }
                });
            }
        }
    }));
    line
}

#[derive(Clone)]
struct Said(Arc<parking_lot::Mutex<std::fs::File>>);

impl Said {
    fn write(&self, step: &str, phase: u32, event: serde_json::Value) {
        let line = serde_json::json!({ "step": step, "phase": phase, "event": event });
        self.0.lock().write_all(format!("{line}\n").as_bytes()).unwrap();
    }
}

/// The user says yes to everything.
fn yes<T>(st: &Arc<AppState>) -> Channel<T> {
    let st = Arc::downgrade(st);
    Channel::new(move |b| {
        let (InvokeResponseBody::Json(s), Some(st)) = (b, st.upgrade()) else { return Ok(()) };
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        let id = v["requestId"].as_str().unwrap_or("").to_string();
        match v["type"].as_str() {
            Some("hostKey") => {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    st.prompts.answer(&id, true);
                });
            }
            Some("question") => {
                st.questions.answer(&id, "replace".into());
            }
            _ => {}
        }
        Ok(())
    })
}

#[cfg(windows)]
fn locked(path: &str) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(path).unwrap()
}
#[cfg(not(windows))]
fn locked(path: &str) -> std::fs::File {
    std::fs::File::open(path).unwrap()
}

/// What is going on, since when, and how many bytes the line has moved: for `watch`.
static NOW: parking_lot::Mutex<Option<(String, Instant, Arc<AtomicU64>)>> = parking_lot::Mutex::new(None);
static TICKS: AtomicU64 = AtomicU64::new(0);

/// Everything that TAC waits for has a limit. If one step takes far longer, this says which, and ends it all: otherwise
/// nobody would know more than "it stopped". Not a task: that would stand still with the rest.
fn watch() {
    tokio::spawn(async {
        loop {
            TICKS.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let limit = Duration::from_secs(env("TAC_SCORE_LIMIT", "400").parse().unwrap());
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let Some((what, since, bytes)) = NOW.lock().clone() else { continue };
        if since.elapsed() < limit {
            continue;
        }
        let (moved, ticks) = (bytes.load(Ordering::SeqCst), TICKS.load(Ordering::SeqCst));
        std::thread::sleep(Duration::from_secs(5));
        let (more, alive) = (bytes.load(Ordering::SeqCst) - moved, TICKS.load(Ordering::SeqCst) > ticks);
        println!("IT HANGS: {what} for {:.0} s; {moved} bytes so far, {more} in the last 5 s; the runtime is alive: {alive}", since.elapsed().as_secs_f64());
        let server = if cfg!(windows) {
            ("wsl", vec!["-d", "score", "-u", "root", "--exec", "ps", "axfo", "pid,stat,etimes,wchan,args"])
        } else {
            ("ps", vec!["axfo", "pid,stat,etimes,wchan,args"])
        };
        for (cmd, args) in [server, ("netstat", vec!["-an"])] {
            let out = std::process::Command::new(cmd).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            out.lines().filter(|l| ["sshd", "sftp", "2222"].iter().any(|w| l.contains(w))).take(60).for_each(|l| println!("  {l}"));
        }
        std::io::stdout().flush().ok();
        std::process::exit(3);
    });
}

async fn run(st: &Arc<AppState>, plan: &Plan, s: &Step, phase: u32, said: &Said) {
    let first = phase == 1;
    let l = line(env("TAC_E2E_PORT", "2222").parse().unwrap(), s.rate.filter(|_| first)).await;
    let id = format!("{}-{phase}", s.id);
    let now = |what: &str| *NOW.lock() = Some((format!("{id}, {what}"), Instant::now(), l.bytes.clone()));
    now("open");
    let req = serde_json::json!({
        "host": "127.0.0.1", "port": l.port, "username": env("TAC_E2E_USER", "tacuser"), "auth": "password",
        "password": env("TAC_E2E_PASS", "Tac!test123"), "encoding": s.encoding,
    });
    sftp::open(st, id.clone(), serde_json::from_value(req).unwrap(), None, yes::<PaneEvent>(st)).await.unwrap_or_else(|e| panic!("{}: {e}", s.id));
    said.write(&s.id, phase, serde_json::json!({ "type": "start" }));

    let sep = std::path::MAIN_SEPARATOR;
    let at = |side: &str, part: &str| match side {
        "server" => format!("{}/{}/{part}", plan.roots.server, s.id),
        _ => format!("{}{sep}{}{sep}{part}", plan.roots.local, s.id),
    };
    let (from, to, slash) =
        if s.direction == "upload" { (at("local", "src"), at("server", "dst"), sep) } else { (at("server", "src"), at("local", "dst"), '/') };
    let items = s.tops.iter().map(|t| TransferItem { src: format!("{from}{slash}{t}"), dest_dir: to.clone(), overwrite: s.overwrite || !first });
    let open = |base: &str, p: &String| locked(&format!("{base}{sep}{}", p.replace('/', std::path::MAIN_SEPARATOR_STR)));
    let _locks: Vec<_> = s.lock.iter().map(|p| open(&from, p)).chain(s.lock_target.iter().map(|p| open(&to, p))).collect();

    // the trouble comes from outside, at a byte that was written down before
    let start = l.bytes.load(Ordering::SeqCst);
    let ended = Arc::new(AtomicBool::new(false));
    let trouble = tokio::spawn({
        let (st, s, id, bytes, cut, said, ended) = (st.clone(), s.clone(), id.clone(), l.bytes.clone(), l.cut.clone(), said.clone(), ended.clone());
        async move {
            let Some(when) = s.cut.or(s.cancel).or(s.kill).or(s.touch.as_ref().map(|t| t.at)).filter(|_| first) else { return };
            while bytes.load(Ordering::SeqCst) - start < when && !ended.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if ended.load(Ordering::SeqCst) {
                return;
            }
            said.write(&s.id, 1, serde_json::json!({ "type": "trouble", "begins": true }));
            if s.cut.is_some() {
                cut.store(true, Ordering::SeqCst);
            } else if s.cancel.is_some() {
                sftp::cancel(&st, &id);
            } else if s.kill.is_some() {
                std::process::abort();
            } else {
                let var = if s.direction == "upload" { "TAC_SCORE_TOUCH_LOCAL" } else { "TAC_SCORE_TOUCH_SERVER" };
                let cmd: Vec<String> = serde_json::from_str(&env(var, "[]")).unwrap();
                let ok = tokio::process::Command::new(&cmd[0]).args(&cmd[1..]).arg(&s.id).status().await.unwrap().success();
                assert!(ok, "{}: nothing was changed", s.id);
            }
            said.write(&s.id, 1, serde_json::json!({ "type": "trouble", "before_the_end": !ended.load(Ordering::SeqCst) }));
        }
    });
    let events: Channel<TransferEvent> = Channel::new({
        let (said, step, last) = (said.clone(), s.id.clone(), AtomicU64::new(0));
        move |b| {
            let InvokeResponseBody::Json(e) = b else { panic!("not JSON") };
            let e: serde_json::Value = serde_json::from_str(&e).unwrap();
            if e["type"] != "progress" {
                said.write(&step, phase, e);
            } else {
                last.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
    });
    let t = Instant::now();
    now("transfer");
    let r = sftp::transfer(st, id.clone(), id.clone(), s.direction.clone(), items.collect(), events).await;
    now("the trouble from outside");
    ended.store(true, Ordering::SeqCst);
    trouble.await.unwrap();
    println!("{:28} phase {phase} {:7.2} s  {}", s.id, t.elapsed().as_secs_f64(), r.map_or_else(|e| format!("{}: {}", e.code, e.message), |_| "done".into()));
    now("close");
    sftp::close(st, &id).await;
    *NOW.lock() = None;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a TAC_SCORE transfer plan and isolated server"]
async fn score_drive() {
    let plan = std::env::var("TAC_SCORE").expect("run through tests/score/run.py");
    let plan: Plan = serde_json::from_slice(&std::fs::read(plan).unwrap()).unwrap();
    let file = std::fs::OpenOptions::new().create(true).append(true).open(env("TAC_SCORE_SAID", "said.jsonl")).unwrap();
    let said = Said(Arc::new(parking_lot::Mutex::new(file)));
    let st = crate::e2e::state();
    watch();
    if let Ok(only) = std::env::var("TAC_SCORE_KILL") {
        let s = plan.steps.iter().find(|s| s.id == only).unwrap();
        run(&st, &plan, s, 1, &said).await;
        panic!("{only}: it ended before it was killed");
    }
    for s in plan.steps.iter().filter(|s| s.kill.is_none()) {
        run(&st, &plan, s, 1, &said).await;
    }
    // somebody looks at the disks now, and says when to go on
    println!("PHASE 1 DONE");
    std::io::stdout().flush().unwrap();
    let go = env("TAC_SCORE_SAID", "said.jsonl") + ".go";
    while !std::path::Path::new(&go).exists() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    for s in plan.steps.iter().filter(|s| s.again) {
        run(&st, &plan, s, 2, &said).await;
    }
}
