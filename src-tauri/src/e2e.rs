//! End-to-end tests against a REAL sshd. Not mocks.
//!
//! Run:  TAC_E2E=1 cargo test e2e -- --include-ignored --nocapture --test-threads=1
//! Env:  TAC_E2E_HOST (127.0.0.1) TAC_E2E_PORT (2222) TAC_E2E_USER (tacuser) TAC_E2E_PASS
//!       TAC_E2E_KEYS  dir with id_plain / id_enc (passphrase "keypass123") / id_rsa, all authorised; for e2e_33 also
//!       id_putty.ppk and id_putty_enc.ppk (the same passphrase)
//!       TAC_E2E_BIG_MB  size of the big-file transfer (default 1024)
//!       TAC_E2E_NOSETSTAT_PORT  sshd with "Subsystem sftp .../sftp-server -P setstat,fsetstat" (e2e_22; the test
//!       account needs a second group)
//!       TAC_E2E_NOCOPY_PORT  sshd with "Subsystem sftp .../sftp-server -P copy-data": like OpenSSH before 9.0 (e2e_24,
//!       e2e_28)
//!       TAC_E2E_ADMIN  "root", if id_plain may log in as root and this is the same machine; TAC_E2E_OTHER (nobody) is
//!       the other user of e2e_25, e2e_26 and e2e_30. These tests swap and delete files as root: only on a machine that
//!       may be thrown away.
//! e2e_24, e2e_28, e2e_29 and e2e_31 need `setfacl` on the server.
//! `tests/sshd.sh` sets all of this up on a Linux machine that is thrown away afterwards.
//! Tests that freeze/kill the server-side sshd process need to run on the same machine as sshd, as root.

use crate::sftp::{self, TransferEvent, TransferItem};
use crate::ssh::{self, ConnectRequest, PaneEvent};
use crate::store::Store;
use crate::AppState;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};

mod loopback;

fn enabled() -> bool {
    std::env::var("TAC_E2E").is_ok()
}
fn env(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}
fn host() -> String {
    if enabled() {
        env("TAC_E2E_HOST", "127.0.0.1")
    } else {
        "127.0.0.1".into()
    }
}
fn port() -> u16 {
    env("TAC_E2E_PORT", "2222").parse().unwrap()
}
fn user() -> String {
    env("TAC_E2E_USER", "tacuser")
}
fn pass() -> String {
    env("TAC_E2E_PASS", "Tac!test123")
}
fn keys() -> String {
    env("TAC_E2E_KEYS", "/tmp/tackeys")
}

pub fn state() -> Arc<AppState> {
    let dir = std::env::temp_dir().join(format!("tac-e2e-{}", uuid::Uuid::new_v4()));
    Arc::new(AppState {
        store: Arc::new(Store::open(&dir).unwrap()),
        prompts: Arc::new(ssh::HostKeyPrompts::default()),
        questions: Default::default(),
        creds: ssh::CredCache::default(),
        attempts: ssh::Attempts::default(),
        panes: Arc::new(ssh::Panes::default()),
        sftp: sftp::SftpConns::default(),
        portable: false,
    })
}

fn req_pw(pw: Option<&str>) -> ConnectRequest {
    ConnectRequest {
        session_id: None,
        host: host(),
        port: Some(port()),
        username: user(),
        auth: Some("password".into()),
        key_path: None,
        password: pw.map(String::from),
        passphrase: None,
        encoding: None,
        session_encoding: None,
        save_password: false,
        allow_network_key: false,
    }
}

// The external suite keeps its real sshd semantics. In the default suite each
// test owns a separate loopback endpoint, key and in-memory filesystem.
async fn endpoint() -> (Option<crate::testserver::TestServer>, ConnectRequest) {
    if enabled() {
        return (None, req_pw(Some(&pass())));
    }
    let server = crate::testserver::start(0).await;
    *server.seen.files.lock() = Some(crate::chaos::roundtrip::empty_world());
    let request = loopback::local(server.port);
    (Some(server), request)
}

fn req_key(name: &str, passphrase: Option<&str>) -> ConnectRequest {
    ConnectRequest {
        auth: Some("key".into()),
        key_path: Some(format!("{}/{name}", keys())),
        passphrase: passphrase.map(String::from),
        password: None,
        ..req_pw(None)
    }
}

#[derive(Clone, Default)]
struct Sink {
    out: Arc<Mutex<Vec<u8>>>,
    events: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl Sink {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.out.lock()).to_string()
    }
    fn data_channel(&self, st: &Arc<AppState>, id: &str) -> Channel<InvokeResponseBody> {
        let (out, st, id) = (self.out.clone(), st.clone(), id.to_string());
        Channel::new(move |b| {
            if let InvokeResponseBody::Raw(v) = b {
                out.lock().extend_from_slice(&v);
                ssh::drawn(&st, &id, 0, v.len() + ssh::MESSAGE);
            }
            Ok(())
        })
    }
    /// `accept_hostkey`: how the "user" answers host key prompts.
    fn event_channel<T>(&self, st: &Arc<AppState>, accept_hostkey: bool) -> Channel<T> {
        let events = self.events.clone();
        let (prompts, questions) = (st.prompts.clone(), st.questions.clone());
        Channel::new(move |b| {
            if let InvokeResponseBody::Json(s) = b {
                let v: serde_json::Value = serde_json::from_str(&s).unwrap();
                if v["type"] == "hostKey" {
                    let id = v["requestId"].as_str().unwrap().to_string();
                    let p = prompts.clone();
                    // answer from another task, like the UI would
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        p.answer(&id, accept_hostkey);
                    });
                }
                if v["type"] == "question" {
                    questions.answer(v["requestId"].as_str().unwrap(), "replace".into());
                    // "go ahead" for every topic
                }
                events.lock().push(v);
            }
            Ok(())
        })
    }
    async fn wait_for(&self, needle: &str, secs: u64) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if self.text().contains(needle) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }
    async fn wait_event(&self, ty: &str, secs: u64) -> Option<serde_json::Value> {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if let Some(e) = self.events.lock().iter().find(|e| e["type"] == ty) {
                return Some(e.clone());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        None
    }
}

async fn open(st: &Arc<AppState>, id: &str, req: ConnectRequest, cols: u32, rows: u32) -> (Result<ssh::OpenResult, ssh::CmdError>, Sink) {
    let sink = Sink::default();
    let r = ssh::open_pane(st, id.into(), 0, req, (cols, rows), sink.data_channel(st, id), sink.event_channel::<PaneEvent>(st, true)).await;
    (r, sink)
}

async fn send(st: &Arc<AppState>, id: &str, s: &str) {
    ssh::write_pane(st, id, s).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_01_password_pty_utf8_resize_exit() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let t0 = Instant::now();
    let (r, sink) = open(&st, "p1", req_pw(Some(&pass())), 100, 30).await;
    r.expect("password auth");
    println!("[measure] connect+auth+shell: {} ms", t0.elapsed().as_millis());
    // first contact -> host key prompt must have been raised and stored
    assert_eq!(sink.events.lock()[0]["type"], "hostKey");
    assert_eq!(sink.events.lock()[0]["status"], "new");
    assert!(st.store.known_host(&host(), port()).unwrap().is_some());

    send(&st, "p1", "echo TAC_$((1+1))_한글테스트; stty size; echo $TERM\r").await;
    assert!(sink.wait_for("TAC_2_한글테스트", 5).await, "utf-8 echo: {}", sink.text());
    assert!(sink.wait_for("30 100", 5).await, "pty size");
    assert!(sink.wait_for("xterm-256color", 5).await, "TERM");

    ssh::resize_pane(&st, "p1", 132, 43).await.unwrap();
    send(&st, "p1", "stty size\r").await;
    assert!(sink.wait_for("43 132", 5).await, "resize propagated");

    // Ctrl+C interrupts a running foreground job
    send(&st, "p1", "sleep 300\r").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    send(&st, "p1", "\x03").await;
    send(&st, "p1", "echo AFTER_INT_$?\r").await;
    assert!(sink.wait_for("AFTER_INT_130", 5).await, "Ctrl+C: {}", sink.text());

    // typing latency: single key echo round trip
    let mut lat = vec![];
    for i in 0..20 {
        let mark = format!("k{i}q");
        let before = sink.out.lock().len();
        let t = Instant::now();
        send(&st, "p1", &mark).await;
        loop {
            if String::from_utf8_lossy(&sink.out.lock()[before..]).contains(&mark) {
                break;
            }
            if t.elapsed() > Duration::from_secs(2) {
                panic!("no echo");
            }
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
        lat.push(t.elapsed().as_micros() as f64 / 1000.0);
    }
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("[measure] key echo round trip (loopback, core only): median {:.2} ms, max {:.2} ms", lat[10], lat[19]);
    send(&st, "p1", "\x15").await; // Ctrl+U clear line

    send(&st, "p1", "exit 7\r").await;
    let closed = sink.wait_event("closed", 5).await.expect("closed event");
    assert_eq!(closed["exitStatus"], 7);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_02_auth_failures() {
    let (_server, request) = endpoint().await;
    let st = state();
    let (r, _) = open(&st, "a", ConnectRequest { password: None, ..request.clone() }, 80, 24).await;
    assert_eq!(r.err().unwrap().code, "NEED_PASSWORD");
    let (r, _) = open(&st, "b", ConnectRequest { password: Some("wrong-password".into()), ..request.clone() }, 80, 24).await;
    assert_eq!(r.err().unwrap().code, "AUTH_FAILED");
    // a failed password must not be cached for the next attempt
    let (r, _) = open(&st, "c", ConnectRequest { password: None, ..request.clone() }, 80, 24).await;
    assert_eq!(r.err().unwrap().code, "NEED_PASSWORD");
    // unreachable port
    let mut bad = request;
    let unused = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    bad.host = "127.0.0.1".into();
    bad.port = Some(unused.local_addr().unwrap().port());
    drop(unused);
    let (r, _) = open(&st, "d", bad, 80, 24).await;
    assert_eq!(r.err().unwrap().code, "CONNECT_FAILED");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_03_key_auth() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    for k in ["id_plain", "id_rsa"] {
        let (r, sink) = open(&st, k, req_key(k, None), 80, 24).await;
        r.unwrap_or_else(|e| panic!("{k}: {e}"));
        send(&st, k, "echo KEY_$((1+1))_OK\r").await;
        assert!(sink.wait_for("KEY_2_OK", 5).await);
        ssh::close_pane(&st, k).await;
    }
    let (r, _) = open(&st, "enc0", req_key("id_enc", None), 80, 24).await;
    assert_eq!(r.err().unwrap().code, "NEED_PASSPHRASE");
    let (r, _) = open(&st, "enc1", req_key("id_enc", Some("nope")), 80, 24).await;
    assert_eq!(r.err().unwrap().code, "NEED_PASSPHRASE");
    let (r, sink) = open(&st, "enc2", req_key("id_enc", Some("keypass123")), 80, 24).await;
    r.expect("encrypted key with passphrase");
    send(&st, "enc2", "echo ENC_$((1+1))_OK\r").await;
    assert!(sink.wait_for("ENC_2_OK", 5).await);
    // a key the server does not know
    let tmp = std::env::temp_dir().join(format!("tac-unknown-{}", uuid::Uuid::new_v4()));
    let ok = std::process::Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&tmp).status().unwrap().success();
    assert!(ok);
    let mut rq = req_key("x", None);
    rq.key_path = Some(tmp.to_string_lossy().into());
    let (r, _) = open(&st, "unk", rq, 80, 24).await;
    assert_eq!(r.err().unwrap().code, "AUTH_FAILED");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_04_host_key_new_reject_and_changed_blocked() {
    let (_server, request) = endpoint().await;
    let st = state();
    // user says "no" on first contact
    let sink = Sink::default();
    let r = ssh::open_pane(&st, "h1".into(), 0, request.clone(), (80, 24), sink.data_channel(&st, "h1"), sink.event_channel::<PaneEvent>(&st, false)).await;
    assert_eq!(r.err().unwrap().code, "HOSTKEY_REJECTED");
    assert!(st.store.known_host(&request.host, request.port.unwrap()).unwrap().is_none(), "rejected key must not be stored");

    // accept, then pretend the stored key belongs to a different server
    let (r, _) = open(&st, "h2", request.clone(), 80, 24).await;
    r.unwrap();
    ssh::close_pane(&st, "h2").await;
    let real = st.store.known_host(&request.host, request.port.unwrap()).unwrap().unwrap();
    st.store.trust_host(&request.host, request.port.unwrap(), &real.algorithm, "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();

    let sink = Sink::default();
    let r = ssh::open_pane(&st, "h3".into(), 0, request.clone(), (80, 24), sink.data_channel(&st, "h3"), sink.event_channel::<PaneEvent>(&st, false)).await;
    assert_eq!(r.err().unwrap().code, "HOSTKEY_REJECTED");
    let ev = sink.events.lock()[0].clone();
    assert_eq!(ev["status"], "changed");
    assert_eq!(ev["fingerprint"], real.fingerprint);
    // still the fake one: nothing was silently replaced
    assert_ne!(st.store.known_host(&request.host, request.port.unwrap()).unwrap().unwrap().fingerprint, real.fingerprint);

    // known + matching key: no prompt at all
    st.store.trust_host(&request.host, request.port.unwrap(), &real.algorithm, &real.fingerprint).unwrap();
    let sink = Sink::default();
    let r = ssh::open_pane(&st, "h4".into(), 0, request.clone(), (80, 24), sink.data_channel(&st, "h4"), sink.event_channel::<PaneEvent>(&st, false)).await;
    r.unwrap();
    assert!(sink.events.lock().iter().all(|e| e["type"] != "hostKey"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_05_twelve_sessions_one_frozen_one_killed() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let mut sinks = vec![];
    let t0 = Instant::now();
    for i in 0..12 {
        let id = format!("s{i}");
        let (r, sink) = open(&st, &id, req_pw(Some(&pass())), 80, 24).await;
        r.unwrap_or_else(|e| panic!("session {i}: {e}"));
        sinks.push((id, sink));
    }
    println!("[measure] 12 sequential connects: {} ms", t0.elapsed().as_millis());
    for (id, _) in &sinks {
        send(&st, id, &format!("echo HELLO_{id}_${{PPID}}_END\r")).await;
    }
    // duplicate-tab semantics: same credentials from the in-memory cache, brand new connection
    let (r, dup) = open(&st, "dup", req_pw(None), 80, 24).await;
    r.expect("duplicate without retyping password");
    send(&st, "dup", "echo DUP_$((20+3))_END\r").await;
    assert!(dup.wait_for("DUP_23_END", 5).await);

    // $PPID of the remote bash is the per-connection sshd process
    let pid_of = |sink: &Sink, id: &str| -> String {
        let t = sink.text();
        let key = format!("HELLO_{id}_");
        let i = t.rfind(&key).unwrap() + key.len();
        t[i..].chars().take_while(|c| c.is_ascii_digit()).collect()
    };
    let end = Instant::now() + Duration::from_secs(5);
    while (pid_of(&sinks[0].1, "s0").is_empty() || pid_of(&sinks[1].1, "s1").is_empty()) && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let frozen = pid_of(&sinks[0].1, "s0");
    let killed = pid_of(&sinks[1].1, "s1");
    assert!(!frozen.is_empty() && !killed.is_empty());
    assert_ne!(frozen, killed, "each pane has its own sshd process = its own connection");
    let sig = |s: &str, pid: &str| std::process::Command::new("kill").args([s, pid]).status().unwrap().success();
    if !sig("-STOP", &frozen) {
        println!("[skip] cannot signal sshd (not root / remote server): freeze+kill part NOT TESTED");
        return;
    }

    // frozen server: writes to it must not block; every other pane stays responsive
    let t = Instant::now();
    send(&st, "s0", "echo SHOULD_NOT_APPEAR\r").await;
    assert!(t.elapsed() < Duration::from_millis(500), "write to frozen pane blocked");
    for (id, sink) in sinks.iter().skip(2) {
        let t = Instant::now();
        send(&st, id, "echo ALIVE_$((40+2))\r").await;
        assert!(sink.wait_for("ALIVE_42", 3).await, "{id} affected by frozen pane");
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    // killed connection is detected right away
    assert!(sig("-KILL", &killed));
    let c = sinks[1].1.wait_event("closed", 5).await.expect("kill detected");
    println!("[info] killed pane closed: {}", c["reason"]);

    // frozen (no TCP close) is detected by keepalive: 15 s x 3
    let t = Instant::now();
    let c = sinks[0].1.wait_event("closed", 90).await;
    sig("-KILL", &frozen);
    let c = c.expect("frozen connection must be detected by keepalive");
    println!("[measure] frozen server detected after {} s ({})", t.elapsed().as_secs(), c["reason"]);
    // and the rest are still fine afterwards
    send(&st, "s5", "echo STILL_$((1+1))\r").await;
    assert!(sinks[5].1.wait_for("STILL_2", 3).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_06_bulk_output() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, sink) = open(&st, "bulk", req_pw(Some(&pass())), 200, 50).await;
    r.unwrap();
    let t = Instant::now();
    send(&st, "bulk", "head -c 30000000 /dev/zero | base64 -w 180; echo BULK_DONE_$((7*6))\r").await;
    assert!(sink.wait_for("BULK_DONE_42", 120).await, "bulk output stalled");
    let n = sink.out.lock().len();
    println!(
        "[measure] bulk terminal output: {:.1} MB in {:.2} s = {:.1} MB/s (core only, no rendering)",
        n as f64 / 1e6,
        t.elapsed().as_secs_f64(),
        n as f64 / 1e6 / t.elapsed().as_secs_f64()
    );
    assert!(n > 40_000_000);
}

fn sha256(path: &str) -> String {
    let o = std::process::Command::new("sha256sum").arg(path).output().unwrap();
    String::from_utf8_lossy(&o.stdout).split_whitespace().next().unwrap_or("").to_string()
}

async fn xfer(
    st: &Arc<AppState>,
    id: &str,
    tid: &str,
    dir: &str,
    src: &str,
    dest: &str,
    overwrite: bool,
) -> (Result<(), ssh::CmdError>, Vec<serde_json::Value>) {
    let sink = Sink::default();
    let r = sftp::transfer(
        st,
        id.into(),
        tid.into(),
        dir.into(),
        vec![TransferItem { src: src.into(), dest_dir: dest.into(), overwrite }],
        sink.event_channel::<TransferEvent>(st, true),
    )
    .await;
    let ev = sink.events.lock().clone();
    (r, ev)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_07_sftp_full() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let sink = Sink::default();
    // terminal first (also trusts the host key and caches the password, like the real flow)
    let (r, term) = open(&st, "t", req_pw(Some(&pass())), 80, 24).await;
    r.unwrap();
    send(&st, "t", "rm -rf ~/tac_e2e; mkdir -p ~/tac_e2e/한글폴더; cd ~/tac_e2e; echo READY_$((1+1))\r").await;
    assert!(term.wait_for("READY_2", 5).await);

    let o = sftp::open(&st, "f".into(), req_pw(None), Some("~/tac_e2e".into()), sink.event_channel::<PaneEvent>(&st, true))
        .await
        .expect("sftp open with cached credentials");
    let base = format!("{}/tac_e2e", o.home);
    assert_eq!(o.start, base, "starts in the terminal's cwd");
    let o2 = sftp::open(&st, "f2".into(), req_pw(None), Some("/definitely/not/here".into()), sink.event_channel::<PaneEvent>(&st, true)).await.unwrap();
    assert_eq!(o2.start, o2.home, "unknown cwd falls back to home");
    sftp::close(&st, "f2").await;

    let local = std::env::temp_dir().join(format!("tac-e2e-local-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&local).unwrap();
    let l = |n: &str| local.join(n).to_string_lossy().to_string();

    // --- big file both ways with SHA-256
    let mb: u64 = env("TAC_E2E_BIG_MB", "1024").parse().unwrap();
    let big = l("big.bin");
    assert!(std::process::Command::new("sh").arg("-c").arg(format!("head -c {} /dev/urandom > '{}'", mb * 1024 * 1024, big)).status().unwrap().success());
    let sum = sha256(&big);

    // typing in the terminal while the upload runs
    let st2 = st.clone();
    let term2 = term.clone();
    let typing = tokio::spawn(async move {
        let mut worst = 0u128;
        for i in 0..15 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let mark = format!("DURING_{i}_X");
            let t = Instant::now();
            ssh::write_pane(&st2, "t", &format!("echo {mark}\r")).await.unwrap();
            // the echoed command line contains the mark once; the output line a second time
            let end = Instant::now() + Duration::from_secs(5);
            while term2.text().matches(&mark).count() < 2 {
                assert!(Instant::now() < end, "terminal starved during transfer");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            worst = worst.max(t.elapsed().as_millis());
        }
        worst
    });
    let t = Instant::now();
    let (r, ev) = xfer(&st, "f", "up1", "upload", &big, &base, false).await;
    r.expect("upload");
    let up = t.elapsed().as_secs_f64();
    println!("[measure] SFTP upload {mb} MB: {up:.2} s = {:.1} MB/s (loopback)", mb as f64 / up);
    println!("[measure] worst terminal command round trip during upload: {} ms", typing.await.unwrap());
    assert!(ev.iter().any(|e| e["type"] == "progress"));
    assert!(ev.iter().any(|e| e["type"] == "finished" && e["ok"] == true));
    let remote_big = format!("{base}/big.bin");
    send(&st, "t", "sha256sum ~/tac_e2e/big.bin | cut -c1-64 | sed 's/^/RSUM=/'\r").await;
    assert!(term.wait_for(&format!("RSUM={sum}"), 60).await, "remote checksum mismatch after upload");

    let dl = l("dl");
    std::fs::create_dir_all(&dl).unwrap();
    let t = Instant::now();
    let (r, _) = xfer(&st, "f", "down1", "download", &remote_big, &dl, false).await;
    r.expect("download");
    let down = t.elapsed().as_secs_f64();
    println!("[measure] SFTP download {mb} MB: {down:.2} s = {:.1} MB/s (loopback)", mb as f64 / down);
    assert_eq!(sha256(&format!("{dl}/big.bin")), sum, "local checksum mismatch after download");

    // --- conflict: skip vs overwrite
    std::fs::write(l("small.txt"), "version-1").unwrap();
    xfer(&st, "f", "c1", "upload", &l("small.txt"), &base, false).await.0.unwrap();
    std::fs::write(l("small.txt"), "version-2-longer").unwrap();
    let (r, ev) = xfer(&st, "f", "c2", "upload", &l("small.txt"), &base, false).await;
    r.unwrap();
    assert!(ev.iter().any(|e| e["type"] == "skipped"), "existing file must be skipped when overwrite=false");
    let size = |name: &str, list: &[sftp::Entry]| list.iter().find(|e| e.name == name).map(|e| e.size);
    assert_eq!(size("small.txt", &sftp::list(&st, "f", &base).await.unwrap()), Some(9));
    xfer(&st, "f", "c3", "upload", &l("small.txt"), &base, true).await.0.unwrap();
    assert_eq!(size("small.txt", &sftp::list(&st, "f", &base).await.unwrap()), Some(16));

    // --- cancel: no partial file left on either side
    let st3 = st.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        sftp::cancel(&st3, "cx");
    });
    std::fs::rename(&big, l("cancel-me.bin")).unwrap();
    let (r, ev) = xfer(&st, "f", "cx", "upload", &l("cancel-me.bin"), &base, false).await;
    canceller.await.unwrap();
    assert_eq!(r.err().unwrap().code, "CANCELLED");
    assert!(ev.iter().any(|e| e["type"] == "finished" && e["cancelled"] == true));
    let names: Vec<String> = sftp::list(&st, "f", &base).await.unwrap().into_iter().map(|e| e.name).collect();
    assert!(!names.iter().any(|n| n.contains("cancel-me")), "partial upload left behind: {names:?}");
    // retry after cancel works
    xfer(&st, "f", "cx2", "upload", &l("cancel-me.bin"), &base, false).await.0.expect("retry after cancel");

    // --- permission error is reported as such
    let (r, _) = xfer(&st, "f", "perm", "upload", &l("small.txt"), "/root", false).await;
    let e = r.err().unwrap();
    println!("[info] permission error surfaced as: {} / {}", e.code, e.message);
    assert_eq!(e.code, "PERMISSION_DENIED");

    // --- directory tree with Korean names + a symlinked directory (must not be followed)
    let tree = local.join("트리");
    std::fs::create_dir_all(tree.join("하위/깊은")).unwrap();
    std::fs::write(tree.join("가나다.txt"), "한글 내용").unwrap();
    std::fs::write(tree.join("하위/깊은/leaf.txt"), "leaf").unwrap();
    std::fs::write(tree.join(".hidden"), "h").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", tree.join("etc-link")).unwrap();
    let (r, ev) = xfer(&st, "f", "tree", "upload", &tree.to_string_lossy(), &base, false).await;
    r.expect("recursive upload");
    assert!(ev.iter().any(|e| e["type"] == "skipped" && e["reason"].as_str().unwrap().contains("심볼릭")), "symlink dir skipped");
    let listed = sftp::list(&st, "f", &format!("{base}/트리")).await.unwrap();
    let mut names: Vec<_> = listed.iter().map(|e| e.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec![".hidden", "가나다.txt", "하위"]);
    assert!(listed.iter().find(|e| e.name == ".hidden").unwrap().hidden);

    let back = l("back");
    std::fs::create_dir_all(&back).unwrap();
    xfer(&st, "f", "treeback", "download", &format!("{base}/트리"), &back, false).await.0.expect("recursive download");
    assert_eq!(std::fs::read_to_string(format!("{back}/트리/하위/깊은/leaf.txt")).unwrap(), "leaf");
    assert_eq!(std::fs::read_to_string(format!("{back}/트리/가나다.txt")).unwrap(), "한글 내용");

    // --- mkdir / rename / delete
    sftp::mkdir(&st, "f", &format!("{base}/새 폴더")).await.unwrap();
    sftp::rename(&st, "f", &format!("{base}/새 폴더"), &format!("{base}/renamed")).await.unwrap();
    assert_eq!(sftp::rename(&st, "f", &format!("{base}/small.txt"), &format!("{base}/renamed")).await.err().unwrap().code, "EXISTS");
    sftp::remove(&st, "f", vec![format!("{base}/트리"), format!("{base}/renamed"), format!("{base}/small.txt")]).await.unwrap();
    let names: Vec<String> = sftp::list(&st, "f", &base).await.unwrap().into_iter().map(|e| e.name).collect();
    assert!(!names.contains(&"트리".to_string()) && !names.contains(&"renamed".to_string()), "{names:?}");

    send(&st, "t", "rm -rf ~/tac_e2e; echo CLEANED_$((1+1))\r").await;
    assert!(term.wait_for("CLEANED_2", 10).await);
    std::fs::remove_dir_all(&local).ok();
}

// ---------------------------------------------------------------- regressions found after 1.2.0

/// TCP proxy in front of sshd: `delay` before the first byte is forwarded, then at most `up`/`down` bytes per second.
/// Returns its port and the number of connections that TAC still holds open. Stands in for a VPN / Wi-Fi link.
async fn slow_link(delay: Duration, up: usize, down: usize) -> (u16, Arc<AtomicUsize>) {
    slow_link_to(port(), delay, up, down).await
}

async fn slow_link_to(server: u16, delay: Duration, up: usize, down: usize) -> (u16, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn pump(mut from: tokio::net::tcp::OwnedReadHalf, mut to: tokio::net::tcp::OwnedWriteHalf, rate: usize) {
        const TICK_MS: usize = 20;
        let mut buf = vec![0u8; (rate / 1000 * TICK_MS).clamp(512, 64 * 1024)];
        let mut next = tokio::time::Instant::now();
        while let Ok(n) = from.read(&mut buf).await {
            if n == 0 || to.write_all(&buf[..n]).await.is_err() {
                break;
            }
            next = next.max(tokio::time::Instant::now()) + Duration::from_secs_f64(n as f64 / rate as f64);
            tokio::time::sleep_until(next).await;
        }
        let _ = to.shutdown().await;
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port_out = l.local_addr().unwrap().port();
    let live = Arc::new(AtomicUsize::new(0));
    let count = live.clone();
    tokio::spawn(async move {
        while let Ok((c, _)) = l.accept().await {
            let count = count.clone();
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let s = tokio::net::TcpStream::connect((host(), server)).await.unwrap();
                let (cr, cw) = c.into_split();
                let (sr, sw) = s.into_split();
                tokio::join!(
                    async {
                        pump(cr, sw, up).await;
                        count.fetch_sub(1, Ordering::SeqCst);
                    },
                    pump(sr, cw, down)
                );
            });
        }
    });
    (port_out, live)
}

fn on_port(mut r: ConnectRequest, p: u16) -> ConnectRequest {
    r.port = Some(p);
    r
}

fn local_dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("tac-e2e-local-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn open_sftp(st: &Arc<AppState>, id: &str, req: ConnectRequest) -> Result<sftp::SftpOpenResult, ssh::CmdError> {
    sftp::open(st, id.into(), req, None, Sink::default().event_channel::<PaneEvent>(st, true)).await
}

/// Fresh remote folder for one test.
async fn remote_dir(st: &Arc<AppState>, id: &str, home: &str) -> String {
    let d = format!("{home}/tac_e2e_{}", uuid::Uuid::new_v4());
    sftp::mkdir(st, id, &d).await.unwrap();
    d
}

async fn names(st: &Arc<AppState>, id: &str, dir: &str) -> Vec<String> {
    let mut n: Vec<String> = sftp::list(st, id, dir).await.unwrap().into_iter().map(|e| e.name).collect();
    n.sort();
    n
}

/// A saved session without a user name (imported from Xshell / OpenSSH) must accept the name typed at connect time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_08_saved_session_without_username() {
    let (_server, request) = endpoint().await;
    let st = state();
    let id = save(&st, &request, "");
    let mut rq = request.clone();
    rq.session_id = Some(id);
    rq.username = String::new();
    let (r, _) = open(&st, "p", rq.clone(), 80, 24).await;
    assert_eq!(r.err().unwrap().code, "NEED_USERNAME");
    rq.username = request.username.clone();
    let (r, _) = open(&st, "p", rq, 80, 24).await;
    assert_eq!(r.expect("typed user name is used").username, request.username);
}

fn save(st: &Arc<AppState>, request: &ConnectRequest, username: &str) -> String {
    let s = crate::store::SessionInput {
        id: None,
        name: "saved".into(),
        host: request.host.clone(),
        port: request.port.unwrap(),
        username: username.into(),
        auth: "password".into(),
        key_path: None,
        group: String::new(),
        description: String::new(),
        encoding: String::new(),
        password: None,
        passphrase: None,
    };
    st.store.save_session(&s, None, None).unwrap()
}

/// Deleting a saved session must not break reconnect / duplicate / SFTP in tabs that are still open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_09_tab_outlives_its_deleted_session() {
    let (_server, request) = endpoint().await;
    let st = state();
    let id = save(&st, &request, &request.username);
    let mut rq = request.clone();
    rq.session_id = Some(id.clone());
    let (r, _) = open(&st, "p", rq.clone(), 80, 24).await;
    r.unwrap();
    st.store.delete_session(&id).unwrap();
    rq.password = None;
    let (r, _) = open(&st, "p", rq, 80, 24).await;
    r.expect("reconnect after the saved session was deleted");
}

/// Closing a tab while it is still connecting must not leave a live connection behind, and a slow first attempt
/// must never replace the connection of a newer one in the same pane.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_10_close_while_connecting() {
    let (_server, request) = endpoint().await;
    let st = state();
    let (slow, live) = slow_link_to(request.port.unwrap(), Duration::from_millis(800), 50_000_000, 50_000_000).await;

    let st2 = st.clone();
    let pending = on_port(request.clone(), slow);
    let first = tokio::spawn(async move { open(&st2, "p", pending, 80, 24).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    ssh::close_pane(&st, "p").await;
    let t = Instant::now();
    let (r, _) = first.await.unwrap();
    assert_eq!(r.err().expect("closed pane must not come alive").code, "CANCELLED");
    assert!(t.elapsed() < Duration::from_millis(400), "close must not wait for the server");
    assert_eq!(ssh::write_pane(&st, "p", "x").await.err().unwrap().code, "NOT_CONNECTED");

    // reconnect (Ctrl+Shift+R) during a slow attempt
    let st2 = st.clone();
    let pending = on_port(request.clone(), slow);
    let first = tokio::spawn(async move { open(&st2, "q", pending, 80, 24).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    ssh::close_pane(&st, "q").await;
    let (r, sink) = open(&st, "q", request.clone(), 80, 24).await;
    r.unwrap();
    assert_eq!(first.await.unwrap().0.err().expect("old attempt is dropped").code, "CANCELLED");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    send(&st, "q", if enabled() { "echo MINE_$((1+1))\r" } else { "MINE_2\r" }).await;
    assert!(sink.wait_for("MINE_2", 5).await, "keystrokes went to the wrong connection");

    // same for SFTP
    let st2 = st.clone();
    let pending = on_port(request.clone(), slow);
    let first = tokio::spawn(async move { open_sftp(&st2, "f", pending).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    sftp::close(&st, "f").await;
    assert_eq!(first.await.unwrap().err().expect("closed SFTP tab must not come alive").code, "CANCELLED");
    assert_eq!(sftp::list(&st, "f", "/").await.err().unwrap().code, "NOT_CONNECTED");

    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(live.load(Ordering::SeqCst), 0, "a cancelled attempt still holds its connection");
}

/// A dropped server must be reported as NOT_CONNECTED so the SFTP tab offers "reconnect".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_11_sftp_connection_lost() {
    let (_server, request) = endpoint().await;
    let st = state();
    let link = droppable_link(request.port.unwrap()).await;
    let o = open_sftp(&st, "f", on_port(request.clone(), link.0)).await.unwrap();
    sftp::list(&st, "f", &o.home).await.unwrap();
    let _ = link.1.send(true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let e = sftp::list(&st, "f", &o.home).await.err().unwrap();
    assert_eq!(e.code, "NOT_CONNECTED", "{}", e.message);
    let e = sftp::mkdir(&st, "f", "/tmp/x").await.err().unwrap();
    assert_eq!(e.code, "NOT_CONNECTED", "{}", e.message);
}

/// Link to sshd that is cut when `true` is sent.
async fn droppable_link(server_port: u16) -> (u16, tokio::sync::watch::Sender<bool>) {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let mut rx = rx.clone();
            tokio::spawn(async move {
                let mut s = tokio::net::TcpStream::connect((host(), server_port)).await.unwrap();
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut c, &mut s) => {}
                    _ = rx.wait_for(|cut| *cut) => {}
                }
            });
        }
    });
    (p, tx)
}

/// Transfers over a slow link (8 Mbps down, 1.2 Mbps up) must finish, not time out after 10 seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_12_transfers_over_slow_link() {
    let (_server, request) = endpoint().await;
    let st = state();
    let o = open_sftp(&st, "fast", request.clone()).await.unwrap();
    let dir = remote_dir(&st, "fast", &o.home).await;
    let l = local_dir();
    let big = l.join("big.bin");
    std::fs::write(&big, vec![7u8; 18_000_000]).unwrap();
    xfer(&st, "fast", "u", "upload", &big.to_string_lossy(), &dir, false).await.0.unwrap();
    let small = l.join("up.bin");
    std::fs::write(&small, vec![9u8; 3_500_000]).unwrap();
    let back = l.join("back");
    std::fs::create_dir_all(&back).unwrap();

    let down = async {
        let (p, _) = slow_link_to(request.port.unwrap(), Duration::ZERO, 1_000_000, 1_000_000).await;
        open_sftp(&st, "d", on_port(request.clone(), p)).await.unwrap();
        xfer(&st, "d", "d", "download", &format!("{dir}/big.bin"), &back.to_string_lossy(), false).await.0
    };
    let up = async {
        let (p, _) = slow_link_to(request.port.unwrap(), Duration::ZERO, 150_000, 1_000_000).await;
        open_sftp(&st, "s", on_port(request.clone(), p)).await.unwrap();
        xfer(&st, "s", "s", "upload", &small.to_string_lossy(), &dir, false).await.0
    };
    let (d, u) = tokio::join!(down, up);
    println!("[info] slow download: {:?}  slow upload: {:?}", d.as_ref().map_err(|e| e.message.clone()), u.as_ref().map_err(|e| e.message.clone()));
    d.expect("download over a slow link");
    u.expect("upload over a slow link");
    assert_eq!(std::fs::metadata(back.join("big.bin")).unwrap().len(), 18_000_000);
    sftp::remove(&st, "fast", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// No `.tacpart` file may stay behind: neither when the SFTP tab is closed during an upload,
/// nor when the destination turns out to be a folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_13_no_partial_files_left() {
    let (_server, request) = endpoint().await;
    let st = state();
    let o = open_sftp(&st, "a", request.clone()).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    let l = local_dir();
    let big = l.join("big.bin");
    std::fs::write(&big, vec![1u8; 60_000_000]).unwrap();

    let (p, _) = slow_link_to(request.port.unwrap(), Duration::ZERO, 5_000_000, 5_000_000).await;
    open_sftp(&st, "b", on_port(request.clone(), p)).await.unwrap();
    let (st2, dir2, big2) = (st.clone(), dir.clone(), big.to_string_lossy().to_string());
    let up = tokio::spawn(async move { xfer(&st2, "b", "t", "upload", &big2, &dir2, false).await });
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(names(&st, "a", &dir).await.len(), 1, "upload is running");
    sftp::close(&st, "b").await;
    up.await.unwrap().0.unwrap_err();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let left = names(&st, "a", &dir).await;

    // the app quits during an upload
    let (p, _) = slow_link_to(request.port.unwrap(), Duration::ZERO, 5_000_000, 5_000_000).await;
    open_sftp(&st, "c", on_port(request.clone(), p)).await.unwrap();
    let (st2, dir2, big2) = (st.clone(), dir.clone(), big.to_string_lossy().to_string());
    let up = tokio::spawn(async move { xfer(&st2, "c", "t2", "upload", &big2, &dir2, false).await });
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(sftp::running_transfers(&st), 1);
    sftp::close_all(&st).await;
    up.await.unwrap().0.unwrap_err();
    assert_eq!(sftp::running_transfers(&st), 0);
    open_sftp(&st, "a", request.clone()).await.unwrap();
    assert!(names(&st, "a", &dir).await.is_empty(), "quitting left a partial file");

    // a file onto a folder of the same name, both directions
    std::fs::write(l.join("same"), "file").unwrap();
    sftp::mkdir(&st, "a", &format!("{dir}/same")).await.unwrap();
    let e1 = xfer(&st, "a", "x1", "upload", &l.join("same").to_string_lossy(), &dir, true).await.0.unwrap_err();
    let after_up = names(&st, "a", &dir).await;
    std::fs::write(l.join("other"), "file").unwrap();
    xfer(&st, "a", "x2", "upload", &l.join("other").to_string_lossy(), &dir, true).await.0.unwrap();
    std::fs::create_dir_all(l.join("dl/other")).unwrap();
    let e2 = xfer(&st, "a", "x3", "download", &format!("{dir}/other"), &l.join("dl").to_string_lossy(), true).await.0.unwrap_err();
    let after_down: Vec<_> = std::fs::read_dir(l.join("dl")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    println!("[info] after close: {left:?}; file->folder: {} {after_up:?} / {} {after_down:?}", e1.message, e2.message);
    assert!(left.is_empty(), "closing the tab left {left:?}");
    assert_eq!(after_up, vec!["same"]);
    assert_eq!(after_down, vec!["other"]);
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// A host that accepts TCP but never speaks SSH (hung sshd, wrong port, half-dead VM) must fail, not hang forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silent_server_times_out() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut rq = req_pw(Some("x"));
    rq.host = "127.0.0.1".into();
    rq.port = Some(l.local_addr().unwrap().port());
    let st = state();
    let r = tokio::time::timeout(Duration::from_secs(30), open(&st, "p", rq, 80, 24)).await;
    let (r, _) = r.expect("still \"connecting\" after 30 seconds");
    assert_eq!(r.err().unwrap().code, "CONNECT_FAILED");
}

/// A password typed because the stored one stopped working must be used by SFTP / duplicate / reconnect afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_14_remembers_only_what_works() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, _) = open(&st, "p", req_pw(Some(&pass())), 80, 24).await;
    r.unwrap();
    open_sftp(&st, "f", req_pw(None)).await.expect("SFTP with the password that just worked");
    // another password was stored for this account (session dialog): the remembered one no longer counts
    st.creds.forget(&user(), &host(), port());
    assert_eq!(open_sftp(&st, "g", req_pw(None)).await.err().unwrap().code, "NEED_PASSWORD");
    // a refused password is not offered again
    open(&st, "p", req_pw(Some(&pass())), 80, 24).await.0.unwrap();
    let (r, _) = open(&st, "p", req_pw(Some("wrong")), 80, 24).await;
    assert_eq!(r.err().unwrap().code, "AUTH_FAILED");
    assert_eq!(open(&st, "p", req_pw(None), 80, 24).await.0.err().unwrap().code, "NEED_PASSWORD");
    // a password that was sent along but not needed is not known to work
    let mut rq = req_key("id_plain", None);
    rq.password = Some("never-checked".into());
    open(&st, "k", rq, 80, 24).await.0.unwrap();
    assert_eq!(open(&st, "p", req_pw(None), 80, 24).await.0.err().unwrap().code, "NEED_PASSWORD");
    // a refused key says nothing about the password of the same account
    open(&st, "p", req_pw(Some(&pass())), 80, 24).await.0.unwrap();
    let tmp = std::env::temp_dir().join(format!("tac-unknown-{}", uuid::Uuid::new_v4()));
    let ok = std::process::Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&tmp).status().unwrap().success();
    assert!(ok);
    let mut rq = req_key("x", None);
    rq.key_path = Some(tmp.to_string_lossy().into());
    assert_eq!(open(&st, "k", rq, 80, 24).await.0.err().unwrap().code, "AUTH_FAILED");
    open_sftp(&st, "h", req_pw(None)).await.expect("the password still works");
}

/// One unreadable file or folder must not stop the rest of a folder transfer.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_15_one_bad_file_does_not_stop_the_folder() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, term) = open(&st, "t", req_pw(Some(&pass())), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", req_pw(None)).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    send(&st, "t", &format!("cd {dir}; mkdir p p/closed; for f in a b c closed/x; do echo $f > p/$f; done; chmod 0 p/b p/closed; echo MADE_$((1+1))\r")).await;
    assert!(term.wait_for("MADE_2", 5).await);
    let l = local_dir();
    // the same goes for a name that Windows cannot store, picked next to others
    send(&st, "t", "echo 1 > 'we\\\\ird'; echo 2 > fine; echo ODD_$((1+1))\r").await;
    assert!(term.wait_for("ODD_2", 5).await);
    let items = ["we\\ird", "fine"].map(|n| TransferItem { src: format!("{dir}/{n}"), dest_dir: l.to_string_lossy().into(), overwrite: false });
    let r = sftp::transfer(&st, "a".into(), "y".into(), "download".into(), items.into(), Sink::default().event_channel(&st, true)).await;
    assert_eq!(r.unwrap_err().code, "UNSAFE_NAME");
    assert_eq!(std::fs::read_to_string(l.join("fine")).unwrap(), "2\n");

    let (r, ev) = xfer(&st, "a", "x", "download", &format!("{dir}/p"), &l.to_string_lossy(), false).await;
    let e = r.unwrap_err();
    assert_eq!(e.code, "PERMISSION_DENIED");
    assert!(e.message.starts_with("2개 실패"), "{}", e.message);
    assert_eq!(ev.iter().filter(|e| e["type"] == "failed").count(), 2);
    assert_eq!(std::fs::read_to_string(l.join("p/a")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(l.join("p/c")).unwrap(), "c\n", "files after the bad one are transferred too");
    let mut got: Vec<_> = std::fs::read_dir(l.join("p")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    got.sort();
    assert_eq!(got, ["a", "c"]);
    send(&st, "t", "chmod -R u+rwx p; echo FIXED_$((1+1))\r").await;
    assert!(term.wait_for("FIXED_2", 5).await);
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// "Cancel" must answer at once although megabytes are still queued on a slow link, and the half-written file must
/// still go away, also when the tab or the app is closed right after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_16_cancel_and_quit_on_a_slow_link() {
    let (_server, request) = endpoint().await;
    let st = state();
    let o = open_sftp(&st, "a", request.clone()).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    let l = local_dir();
    let big = l.join("big.bin");
    std::fs::write(&big, vec![1u8; 20_000_000]).unwrap();
    let mut running = Vec::new();
    for id in ["cancelled", "closed", "open1", "open2"] {
        let (p, _) = slow_link_to(request.port.unwrap(), Duration::ZERO, 150_000, 1_000_000).await;
        open_sftp(&st, id, on_port(request.clone(), p)).await.unwrap();
        let sub = format!("{dir}/{id}");
        sftp::mkdir(&st, "a", &sub).await.unwrap();
        let (st2, big2) = (st.clone(), big.to_string_lossy().to_string());
        running.push(tokio::spawn(async move { xfer(&st2, id, id, "upload", &big2, &sub, false).await.0 }));
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(sftp::running_transfers(&st), 4);

    let t = Instant::now();
    sftp::cancel(&st, "cancelled");
    assert_eq!(running.remove(0).await.unwrap().unwrap_err().code, "CANCELLED");
    let took = t.elapsed();
    let st2 = st.clone();
    tokio::spawn(async move { sftp::close(&st2, "closed").await });
    running.remove(0).await.unwrap().unwrap_err();
    assert_eq!(sftp::running_transfers(&st), 2);
    assert!(sftp::cleaning_up(&st));

    let t = Instant::now();
    sftp::close_all(&st).await;
    println!("[measure] cancel answered after {took:?}, quitting took {:?}", t.elapsed());
    assert!(took < Duration::from_secs(3), "cancel took {took:?}");
    assert!(t.elapsed() < Duration::from_secs(28), "tabs were closed one after the other");
    assert!(!sftp::cleaning_up(&st));
    open_sftp(&st, "a", request.clone()).await.unwrap();
    for id in ["cancelled", "closed", "open1", "open2"] {
        assert!(names(&st, "a", &format!("{dir}/{id}")).await.is_empty(), "{id}: partial file left");
    }
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// Data of a cancelled upload that is still queued on a slow link must not end up in the same file uploaded again
/// from another tab.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_17_upload_again_from_another_tab_after_cancel() {
    let (_server, request) = endpoint().await;
    let st = state();
    let o = open_sftp(&st, "a", request.clone()).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    let l = local_dir();
    let f = l.join("data.bin");
    std::fs::write(&f, vec![1u8; 20_000_000]).unwrap();
    let (p, _) = slow_link_to(request.port.unwrap(), Duration::ZERO, 150_000, 1_000_000).await;
    open_sftp(&st, "slow", on_port(request.clone(), p)).await.unwrap();
    let (st2, dir2, f2) = (st.clone(), dir.clone(), f.to_string_lossy().to_string());
    let first = tokio::spawn(async move { xfer(&st2, "slow", "1", "upload", &f2, &dir2, true).await.0 });
    tokio::time::sleep(Duration::from_secs(3)).await;
    sftp::cancel(&st, "1");
    first.await.unwrap().unwrap_err();

    std::fs::write(&f, vec![2u8; 1000]).unwrap();
    xfer(&st, "a", "2", "upload", &f.to_string_lossy(), &dir, true).await.0.unwrap();
    let end = Instant::now() + Duration::from_secs(40);
    while sftp::cleaning_up(&st) && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let left = sftp::list(&st, "a", &dir).await.unwrap();
    assert_eq!(left.iter().map(|e| (e.name.as_str(), e.size)).collect::<Vec<_>>(), [("data.bin", 1000)]);
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// The link drops in the middle of the login: the remembered password was not refused, so it stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_18_link_lost_during_login_keeps_the_password() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (server, request) = endpoint().await;
    if let Some(server) = server {
        // The in-process server can interrupt the exchange at the precise
        // point, independently of the negotiated packet sizes.
        let st = state();
        open(&st, "p", request.clone(), 80, 24).await.0.unwrap();
        let cached = ConnectRequest { password: None, ..request };
        server.seen.drop_login.store(true, Ordering::SeqCst);
        let code = open(&st, "p", cached.clone(), 80, 24).await.0.err().unwrap().code;
        assert!(!server.seen.drop_login.load(Ordering::SeqCst));
        assert!(matches!(code, "AUTH_FAILED" | "CONNECT_FAILED"), "{code}");
        open(&st, "p", cached, 80, 24).await.0.expect("use the remembered password after a network loss");
        return;
    }
    // cuts the connection once `limit` bytes were sent to the server
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = l.local_addr().unwrap().port();
    let limit = Arc::new(AtomicUsize::new(usize::MAX));
    let lim = limit.clone();
    let server_port = request.port.unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let limit = lim.load(Ordering::SeqCst);
            tokio::spawn(async move {
                let s = tokio::net::TcpStream::connect((host(), server_port)).await.unwrap();
                let (mut sr, mut sw) = s.into_split();
                let (mut cr, mut cw) = c.split();
                let up = async {
                    let (mut sent, mut b) = (0, [0u8; 4096]);
                    while let Ok(n @ 1..) = cr.read(&mut b).await {
                        sent += n;
                        if sent > limit || sw.write_all(&b[..n]).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! { _ = up => {}, _ = tokio::io::copy(&mut sr, &mut cw) => {} }
            });
        }
    });
    let st = state();
    open(&st, "p", on_port(request.clone(), p), 80, 24).await.0.unwrap();
    let mut codes = Vec::new();
    for n in (900..1800).step_by(28) {
        limit.store(n, Ordering::SeqCst);
        codes.push(open(&st, "p", on_port(ConnectRequest { password: None, ..request.clone() }, p), 80, 24).await.0.map(|_| "ok").unwrap_or_else(|e| e.code));
    }
    println!("[info] {codes:?}");
    assert!(codes.contains(&"AUTH_FAILED"), "the cut never hit the login: {codes:?}");
    assert!(!codes.contains(&"NEED_PASSWORD"), "the password was forgotten: {codes:?}");
}

/// Overwriting a remote file keeps its mode, also through a symlink (which stays a symlink), and the content is
/// never readable for others while it is on its way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_20_overwrite_keeps_mode_and_link() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, term) = open(&st, "t", req_pw(Some(&pass())), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", req_pw(None)).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    send(&st, "t", &format!("cd {dir}; mkdir real; for f in key run.sh real/conf; do echo old > $f; done; chmod 600 key; chmod 755 run.sh; chmod 640 real/conf; ln -s real/conf conf; chgrp $(id -G | tr ' ' '\\n' | tail -1) real/conf; stat -c G1_%g real/conf; echo MADE_$((1+1))\r")).await;
    assert!(term.wait_for("MADE_2", 5).await);
    let l = local_dir();
    for f in ["key", "run.sh", "conf", "fresh"] {
        std::fs::write(l.join(f), "new").unwrap();
        xfer(&st, "a", f, "upload", &l.join(f).to_string_lossy(), &dir, true).await.0.unwrap();
    }
    let perm = |v: &[sftp::Entry], n: &str| v.iter().find(|e| e.name == n).unwrap().perm.clone().unwrap();
    let top = sftp::list(&st, "a", &dir).await.unwrap();
    let real = sftp::list(&st, "a", &format!("{dir}/real")).await.unwrap();
    println!("[info] key {} run.sh {} real/conf {} link {}", perm(&top, "key"), perm(&top, "run.sh"), perm(&real, "conf"), perm(&top, "conf"));
    assert_eq!(perm(&top, "key"), "-rw-------");
    assert_eq!(perm(&top, "run.sh"), "-rwxr-xr-x");
    assert!(top.iter().any(|e| e.name == "conf" && e.is_link), "the link was replaced");
    assert_eq!(perm(&real, "conf"), "-rw-r-----");
    assert_eq!(real[0].size, 3);
    send(&st, "t", "stat -c G2_%g real/conf; echo STAT_$((1+1))\r").await;
    assert!(term.wait_for("STAT_2", 5).await);
    let gid = |tag: &str| term.text().rsplit(tag).next().unwrap().chars().take_while(|c| c.is_ascii_digit()).collect::<String>();
    println!("[info] group {} -> {}", gid("G1_"), gid("G2_"));
    assert_eq!(gid("G1_"), gid("G2_"), "group changed");

    // links of links, a dangling link, and something that is no file at all
    send(&st, "t", "mkdir far; ln -s ../key far/hop; ln -s far/hop key2; ln -s real/later later; mkfifo pipe; ln -s pipe p; echo LINKS_$((1+1))\r").await;
    assert!(term.wait_for("LINKS_2", 5).await);
    for (f, ok) in [("key2", true), ("later", true), ("p", false)] {
        std::fs::write(l.join(f), "newer").unwrap();
        let r = xfer(&st, "a", f, "upload", &l.join(f).to_string_lossy(), &dir, true).await.0;
        assert_eq!(r.is_ok(), ok, "{f}: {r:?}");
    }
    let top = sftp::list(&st, "a", &dir).await.unwrap();
    for f in ["key2", "later", "p"] {
        assert!(top.iter().any(|e| e.name == f && e.is_link), "{f} is no link any more");
    }
    assert_eq!(top.iter().find(|e| e.name == "key").map(|e| (e.size, e.perm.clone().unwrap())), Some((5, "-rw-------".into())));
    assert!(names(&st, "a", &format!("{dir}/real")).await.contains(&"later".to_string()));
    assert!(!top.iter().any(|e| e.name.ends_with(".tacpart")));

    // our own link to a file of somebody else is followed, and then the server decides
    send(&st, "t", "ln -s /etc/hostname conf2; ln -s /etc/tac-new conf3; echo OTHER_$((1+1))\r").await;
    assert!(term.wait_for("OTHER_2", 5).await);
    for f in ["conf2", "conf3"] {
        std::fs::write(l.join(f), "x").unwrap();
        let e = xfer(&st, "a", f, "upload", &l.join(f).to_string_lossy(), &dir, true).await.0.unwrap_err();
        assert_eq!(e.code, "PERMISSION_DENIED", "{f}");
        assert!(e.message.contains("/etc/"), "says where the link leads: {}", e.message);
    }

    // a file or link that somebody put at the temporary name is refused, not written to
    send(&st, "t", "echo safe > victim; ln -s victim trap; echo TRAP_$((1+1))\r").await;
    assert!(term.wait_for("TRAP_2", 5).await);
    assert!(sftp::create_through(&st, "a", &format!("{dir}/trap")).await.is_err());
    let v = sftp::list(&st, "a", &dir).await.unwrap().into_iter().find(|e| e.name == "victim").unwrap();
    assert_eq!(v.size, 5);

    // while a private file is being overwritten, the temporary copy is private as well
    std::fs::write(l.join("key"), vec![1u8; 3_000_000]).unwrap();
    let (p, _) = slow_link(Duration::ZERO, 1_000_000, 1_000_000).await;
    open_sftp(&st, "s", on_port(req_pw(Some(&pass())), p)).await.unwrap();
    let (st2, dir2, k) = (st.clone(), dir.clone(), l.join("key").to_string_lossy().to_string());
    let up = tokio::spawn(async move { xfer(&st2, "s", "big", "upload", &k, &dir2, true).await.0 });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let part = sftp::list(&st, "a", &dir).await.unwrap().into_iter().find(|e| e.name.ends_with(".tacpart")).expect("upload is running");
    assert_eq!(part.perm.as_deref(), Some("-rw-------"));
    up.await.unwrap().unwrap();
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// If the saved host keys cannot be read, a known server must not be presented as a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_21_unreadable_host_keys_block_the_connection() {
    let (_server, request) = endpoint().await;
    let st = state();
    open(&st, "p", request.clone(), 80, 24).await.0.unwrap();
    st.store.break_known_hosts();
    let (r, sink) = open(&st, "q", request.clone(), 80, 24).await;
    assert!(sink.wait_event("hostKey", 1).await.is_none(), "asked as if the server were new");
    assert_eq!(r.err().unwrap().code, "HOSTKEY_REJECTED");
}

/// Some servers refuse every change of mode (`sftp-server -P setstat,fsetstat`). Overwriting must still work there, and
/// keep mode and group. (Up to 1.2.1 a new file took the place of the old one, and the group lost its rights.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_22_server_without_setstat() {
    assert!(enabled());
    let p = std::env::var("TAC_E2E_NOSETSTAT_PORT").expect("requires sshd without setstat");
    let p: u16 = p.parse().unwrap();
    let st = state();
    let (r, term) = open(&st, "t", on_port(req_pw(Some(&pass())), p), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", on_port(req_pw(None), p)).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    send(&st, "t", &format!("cd {dir}; for f in key page grp; do echo old > $f; done; chmod 600 key; chmod 644 page; chmod 640 grp; chgrp $(id -G | tr ' ' '\\n' | tail -1) grp; echo GROUPS_$(id -G | wc -w)_\r")).await;
    assert!(term.wait_for("GROUPS_2", 5).await, "the test account needs a second group");
    let l = local_dir();
    for (f, mode) in [("key", "-rw-------"), ("page", "-rw-r--r--"), ("grp", "-rw-------")] {
        std::fs::write(l.join(f), "newer").unwrap();
        xfer(&st, "a", f, "upload", &l.join(f).to_string_lossy(), &dir, true).await.0.unwrap();
        let e = sftp::list(&st, "a", &dir).await.unwrap().into_iter().find(|e| e.name == f).unwrap();
        assert_eq!((e.size, e.perm.as_deref()), (5, Some(mode)), "{f}");
    }
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// Somebody who can write to the folder swaps the temporary file for a link while the upload runs: the file behind the
/// link must stay as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_23_swapped_temporary_file() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, term) = open(&st, "t", req_pw(Some(&pass())), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", req_pw(None)).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    send(&st, "t", &format!("cd {dir}; mkdir in; echo old > in/f; chmod 666 in/f; echo secret > secret; chmod 600 secret; echo MADE_$((1+1))\r")).await;
    assert!(term.wait_for("MADE_2", 5).await);
    let l = local_dir();
    std::fs::write(l.join("f"), vec![1u8; 2_000_000]).unwrap();
    let (p, _) = slow_link(Duration::ZERO, 1_000_000, 1_000_000).await;
    open_sftp(&st, "s", on_port(req_pw(Some(&pass())), p)).await.unwrap();
    let (st2, src, dest) = (st.clone(), l.join("f").to_string_lossy().to_string(), format!("{dir}/in"));
    let up = tokio::spawn(async move { xfer(&st2, "s", "x", "upload", &src, &dest, true).await.0 });
    tokio::time::sleep(Duration::from_millis(1000)).await;
    send(&st, "t", "P=$(ls in/.*.tacpart) && mv $P in/gone && ln -s ../secret $P && echo SWAPPED_$((1+1))\r").await;
    assert!(term.wait_for("SWAPPED_2", 5).await, "{}", term.text());
    let r = up.await.unwrap();
    let secret = sftp::list(&st, "a", &dir).await.unwrap().into_iter().find(|e| e.name == "secret").unwrap();
    println!("[info] upload: {r:?}; secret: {:?} {} bytes", secret.perm, secret.size);
    assert_eq!((secret.perm.as_deref(), secret.size), (Some("-rw-------"), 7));
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// Runs a command on this machine, which is also the server, and returns what it prints.
fn sh(cmd: &str) -> String {
    let o = std::process::Command::new("sh").args(["-c", cmd]).output().unwrap();
    assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// SFTP does not show access control lists. Overwriting must keep them, and with them the mode, the owner and the other
/// names of the file. Without a list the file is replaced in one step. In both cases the mode counts that it has at the
/// end, also if somebody changes the mode while the upload runs. e2e_24 needs `setfacl` on the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_24_overwrite_keeps_access_control_lists() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let mut ports = vec![port()];
    match std::env::var("TAC_E2E_NOCOPY_PORT") {
        Ok(p) => ports.push(p.parse().unwrap()),
        Err(_) => println!("[skip] TAC_E2E_NOCOPY_PORT is not set"),
    }
    for p in ports {
        let (r, term) = open(&st, "t", on_port(req_pw(Some(&pass())), p), 200, 24).await;
        r.unwrap();
        let o = open_sftp(&st, "a", on_port(req_pw(None), p)).await.unwrap();
        let dir = remote_dir(&st, "a", &o.home).await;
        // everybody may read it but "daemon", and its own group may not either
        let facts = "(getfacl -c conf; stat -c %a:%u:%g:%i:%h conf) 2>/dev/null | md5sum";
        let make = format!("cd {dir}; seq 9999 > conf; chmod 644 conf; ln conf other-name; setfacl -m u:daemon:---,g::---,u:mail:rw conf && echo ACL_$((1+1)); echo F1_$({facts})\r");
        send(&st, "t", &make).await;
        assert!(term.wait_for("ACL_2", 5).await, "setfacl does not work here: {}", term.text());
        let l = local_dir();
        for (n, content) in ["short", &"long ".repeat(200_000), ""].iter().enumerate() {
            std::fs::write(l.join("conf"), content).unwrap();
            xfer(&st, "a", "x", "upload", &l.join("conf").to_string_lossy(), &dir, true).await.0.unwrap();
            send(&st, "t", &format!("echo F2{n}_$({facts}); cmp conf other-name && echo SIZE{n}_$(stat -c %s conf)_\r")).await;
            assert!(term.wait_for(&format!("SIZE{n}_{}_", content.len()), 5).await, "{}", term.text());
        }
        let sum = |tag: &str| term.text().rsplit(tag).next().unwrap().chars().take(32).collect::<String>();
        assert!(sum("F1_").chars().all(|c| c.is_ascii_hexdigit()));
        for n in 0..3 {
            assert_eq!(sum("F1_"), sum(&format!("F2{n}_")), "port {p}: list, mode, owner or file changed");
        }
        assert_eq!(names(&st, "a", &dir).await, ["conf", "other-name"]);

        // the mode changes while the new content is on its way
        std::fs::write(l.join("conf"), vec![b'n'; 2_000_000]).unwrap();
        std::fs::write(l.join("plain"), vec![b'n'; 2_000_000]).unwrap();
        send(&st, "t", "echo old > plain; chmod 664 plain\r").await;
        let (slow, _) = slow_link_to(p, Duration::ZERO, 1_000_000, 1_000_000).await;
        open_sftp(&st, "s", on_port(req_pw(Some(&pass())), slow)).await.unwrap();
        for f in ["conf", "plain"] {
            let (st2, src, dest) = (st.clone(), l.join(f).to_string_lossy().to_string(), dir.clone());
            let up = tokio::spawn(async move { xfer(&st2, "s", "x", "upload", &src, &dest, true).await });
            tokio::time::sleep(Duration::from_millis(1200)).await;
            send(&st, "t", &format!("chmod 600 {f}; echo CHMOD_{f}$((1+1))\r")).await;
            assert!(term.wait_for(&format!("CHMOD_{f}2"), 5).await);
            let (r, ev) = up.await.unwrap();
            r.unwrap();
            let e = sftp::list(&st, "a", &dir).await.unwrap().into_iter().find(|e| e.name == f).unwrap();
            assert_eq!((e.size, e.perm.as_deref()), (2_000_000, Some("-rw-------")), "{f}");
            let last = ev.iter().rfind(|e| e["type"] == "progress").unwrap();
            assert_eq!((last["bytes"].as_u64(), last["total"].as_u64()), (Some(2_000_000), Some(2_000_000)), "sent twice, counted once");
        }
        sftp::remove(&st, "a", vec![dir]).await.unwrap();
        std::fs::remove_dir_all(&l).ok();
        ssh::close_pane(&st, "t").await;
    }
}

/// The administrator works in a folder of another user, who swaps folders for links to places that only the
/// administrator may write to. Returns None if the tests cannot play both roles here.
#[cfg(unix)]
async fn two_users(st: &Arc<AppState>) -> Option<(String, String)> {
    let Ok(admin) = std::env::var("TAC_E2E_ADMIN") else {
        println!("[skip] TAC_E2E_ADMIN is not set");
        return None;
    };
    let rq = ConnectRequest { username: admin, ..req_key("id_plain", None) };
    open_sftp(st, "root", rq).await.expect("TAC_E2E_ADMIN with id_plain");
    let base = format!("/var/tmp/tac-e2e-{}", uuid::Uuid::new_v4());
    let (theirs, secret) = (format!("{base}/theirs"), format!("{base}/secret"));
    sh(&format!("mkdir -p {theirs} {secret}; chmod 755 {base} {secret}; chown {} {theirs}", env("TAC_E2E_OTHER", "nobody")));
    Some((theirs, secret))
}

#[cfg(unix)]
/// As fast as possible: a folder, a link in its place, the folder again.
fn keep_swapping(folder: String, link_to: String, stop: Arc<std::sync::atomic::AtomicBool>) -> std::thread::JoinHandle<u64> {
    std::thread::spawn(move || {
        let (away, link) = (format!("{folder}.away"), format!("{folder}.link"));
        let mut n = 0;
        while !stop.load(Ordering::SeqCst) {
            std::os::unix::fs::symlink(&link_to, &link).unwrap();
            std::fs::rename(&folder, &away).unwrap();
            std::fs::rename(&link, &folder).unwrap();
            std::fs::remove_file(&folder).unwrap();
            std::fs::rename(&away, &folder).unwrap();
            n += 1;
        }
        n
    })
}

/// Item 2: a folder on the way becomes a link while files are uploaded into it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_25_folder_swapped_for_a_link_during_upload() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let Some((theirs, secret)) = two_users(&st).await else { return };
    let l = local_dir();
    let src = l.join("f").to_string_lossy().to_string();
    std::fs::write(&src, "from admin").unwrap();
    let who = env("TAC_E2E_OTHER", "nobody");
    sh(&format!("mkdir {theirs}/www; echo old > {theirs}/www/f; chown -R {who} {theirs}; echo precious > {secret}/f"));
    let www = format!("{theirs}/www");

    // swapped after the user saw the folder and before the upload
    sftp::list(&st, "root", &www).await.unwrap();
    sh(&format!("mv {www} {www}.away; ln -s {secret} {www}"));
    let r = xfer(&st, "root", "1", "upload", &src, &www, true).await.0;
    println!("[info] swapped before: {r:?}");
    assert_eq!(sh(&format!("cat {secret}/f; ls -A {secret} | wc -l")), "precious\n1");
    assert_eq!(r.unwrap_err().code, "CHANGED");
    for r in [
        sftp::remove(&st, "root", vec![format!("{www}/f")]).await,
        sftp::rename(&st, "root", &format!("{www}/f"), &format!("{www}/g")).await,
        sftp::mkdir(&st, "root", &format!("{www}/new")).await,
    ] {
        assert_eq!(r.unwrap_err().code, "CHANGED");
    }
    sh(&format!("rm {www}; mv {www}.away {www}"));

    // Swapped while the data is on its way: a new file arrives in the folder that was meant, wherever that is now. An
    // old file stays as it is, because `ls` cannot be asked about its list any more.
    let (slow, _) = slow_link(Duration::ZERO, 1_000_000, 1_000_000).await;
    let rq = ConnectRequest { username: env("TAC_E2E_ADMIN", "root"), ..on_port(req_key("id_plain", None), slow) };
    open_sftp(&st, "slow", rq).await.unwrap();
    std::fs::write(&src, vec![b'x'; 1_500_000]).unwrap();
    std::fs::write(l.join("g"), vec![b'x'; 1_500_000]).unwrap();
    for f in ["f", "g"] {
        let (st2, src, dest) = (st.clone(), l.join(f).to_string_lossy().to_string(), www.clone());
        let up = tokio::spawn(async move { xfer(&st2, "slow", "2", "upload", &src, &dest, true).await.0 });
        tokio::time::sleep(Duration::from_millis(900)).await;
        sh(&format!("mv {www} {www}.away; ln -s {secret} {www}"));
        let r = up.await.unwrap();
        assert_eq!(sh(&format!("cat {secret}/f; ls -A {secret} | wc -l")), "precious\n1");
        if f == "f" {
            assert_eq!(r.unwrap_err().code, "CHANGED");
            assert_eq!(sh(&format!("cat {www}.away/f; ls -A {www}.away")), "old\nf", "the old file, and nothing else");
        } else {
            r.unwrap();
            assert_eq!(sh(&format!("stat -c %s {www}.away/g; ls -A {www}.away")), "1500000\nf\ng");
        }
        sh(&format!("rm {www}; mv {www}.away {www}"));
    }
    assert_eq!(sh(&format!("stat -c %U {www}/f")), who, "their file is still theirs");

    // swapped all the time: every upload arrives or fails, but never in the wrong place
    std::fs::write(&src, "from admin").unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let swapper = keep_swapping(www.clone(), secret.clone(), stop.clone());
    let (mut ok, mut failed) = (0, 0);
    let end = Instant::now() + Duration::from_secs(12);
    let mut n = 0;
    while Instant::now() < end {
        n += 1;
        let new = l.join(format!("n{n}"));
        std::fs::write(&new, "new").unwrap();
        for f in [src.clone(), new.to_string_lossy().to_string()] {
            match xfer(&st, "root", "3", "upload", &f, &www, true).await.0 {
                Ok(()) => ok += 1,
                Err(_) => failed += 1,
            }
        }
    }
    stop.store(true, Ordering::SeqCst);
    println!("[info] {} swaps, {ok} uploads arrived, {failed} refused", swapper.join().unwrap());
    assert_eq!(sh(&format!("cat {secret}/f; ls -A {secret} | wc -l")), "precious\n1");
    sh(&format!("rm -rf {}", theirs.trim_end_matches("/theirs")));
    std::fs::remove_dir_all(&l).ok();
}

/// Deleting a folder of another user must not delete what a link leads to, whenever the link was put there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_26_folder_swapped_for_a_link_during_delete() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let Some((theirs, secret)) = two_users(&st).await else { return };
    let who = env("TAC_E2E_OTHER", "nobody");
    for round in 0..4 {
        sh(&format!(
            "for n in $(seq 300); do echo x > {secret}/$n; done; mkdir {theirs}/d; cd {theirs}/d; ln -s {secret} link; \
             for f in a b c d; do mkdir -p $f/in; for n in $(seq 300); do echo x > $f/$n; done; done; chown -hR {who} {theirs}"
        ));
        // as soon as one of the folders gets smaller, all of them have been seen: the others become links
        let (d, to) = (format!("{theirs}/d"), secret.clone());
        let other = (round > 0).then(|| {
            std::thread::spawn(move || loop {
                let count = |f: &str| std::fs::read_dir(format!("{d}/{f}")).map(|r| r.count()).unwrap_or(0);
                if let Some(begun) = ["a", "b", "c", "d"].into_iter().find(|f| count(f) < 301) {
                    for f in ["a", "b", "c", "d"].into_iter().filter(|f| *f != begun) {
                        std::fs::rename(format!("{d}/{f}"), format!("{d}/../was-{f}")).unwrap();
                        std::os::unix::fs::symlink(&to, format!("{d}/{f}")).unwrap();
                    }
                    return;
                }
            })
        });
        let r = sftp::remove(&st, "root", vec![format!("{theirs}/d")]).await;
        let left = sh(&format!("ls {secret} | wc -l"));
        println!("[info] round {round}: {left} of 300 files left behind the link, {r:?}");
        assert_eq!(left, "300", "files behind a link were deleted");
        match other {
            Some(o) => {
                o.join().unwrap();
                assert_eq!(r.unwrap_err().code, "CHANGED");
            }
            None => {
                r.unwrap(); // nobody interferes
                assert_eq!(sh(&format!("ls -A {theirs}")), "");
            }
        }
        sh(&format!("rm -rf {theirs}/*"));
    }
    sh(&format!("rm -rf {}", theirs.trim_end_matches("/theirs")));
}

/// Ubuntu's default umask 002 makes folders that the group may write to. TAC keeps those open while it works in them, and
/// that must not get in the way of anything the user does at the same time. Also covers a program that is running, a
/// file that others are reading, and many folders.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_27_everyday_work_in_a_folder_of_the_group() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, term) = open(&st, "t", req_pw(Some(&pass())), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", req_pw(None)).await.unwrap();
    let base = remote_dir(&st, "a", &o.home).await;
    let dir = format!("{base}/p/sub");
    let make = "umask 002; mkdir -p p/sub; cd p/sub; echo old > a; echo old > b; echo old > real.conf; ln -s real.conf link.conf; mkdir v1; ln -s v1 current; cp $(command -v sleep) prog; chmod 775 prog; (./prog 20 &) ; echo old > read; exec 7< read; echo READY_$((1+1))\r";
    send(&st, "t", &format!("cd {base}; {make}")).await;
    assert!(term.wait_for("READY_2", 5).await, "{}", term.text());
    let l = local_dir();
    let local = |f: &str| l.join(f).to_string_lossy().to_string();
    for f in ["small", "link.conf", "prog", "read"] {
        std::fs::write(l.join(f), "new").unwrap();
    }
    std::fs::File::create(l.join("big")).unwrap().set_len(120_000_000).unwrap();
    std::fs::create_dir(l.join("current")).unwrap();
    std::fs::write(l.join("current/x"), "new").unwrap();

    let (slow, _) = slow_link(Duration::ZERO, 20_000_000, 20_000_000).await;
    open_sftp(&st, "s", on_port(req_pw(Some(&pass())), slow)).await.unwrap();
    let (st2, src, dest) = (st.clone(), local("big"), dir.clone());
    let up = tokio::spawn(async move { xfer(&st2, "s", "big", "upload", &src, &dest, true).await.0 });
    tokio::time::sleep(Duration::from_millis(1000)).await;
    sftp::mkdir(&st, "s", &format!("{dir}/new")).await.unwrap();
    sftp::rename(&st, "s", &format!("{dir}/a"), &format!("{dir}/c")).await.unwrap();
    sftp::remove(&st, "s", vec![format!("{dir}/b")]).await.unwrap();
    xfer(&st, "s", "2", "upload", &local("small"), &dir, true).await.0.unwrap();
    assert!(!up.is_finished(), "all this happened during the upload");
    up.await.unwrap().unwrap();

    for f in ["link.conf", "current", "prog", "read"] {
        xfer(&st, "a", "3", "upload", &local(f), &dir, true).await.0.unwrap_or_else(|e| panic!("{f}: {e:?}"));
    }
    send(&st, "t", "cat real.conf v1/x prog read; stat -c %a prog; echo BEFORE_$(cat <&7)_\r").await;
    assert!(term.wait_for("newnewnewnew775", 5).await, "{}", term.text());
    assert!(term.wait_for("BEFORE_old_", 5).await, "who reads the old file goes on reading the old file");

    // cancelled at any moment, tried again
    let (lag, _) = slow_link(Duration::ZERO, 60_000, 60_000).await;
    open_sftp(&st, "lag", on_port(req_pw(Some(&pass())), lag)).await.unwrap();
    for ms in (0..400).step_by(40) {
        let (st2, src, dest) = (st.clone(), local("small"), dir.clone());
        let up = tokio::spawn(async move { xfer(&st2, "lag", "4", "upload", &src, &dest, true).await.0 });
        tokio::time::sleep(Duration::from_millis(ms)).await;
        sftp::cancel(&st, "4");
        let _ = up.await.unwrap();
        xfer(&st, "lag", "5", "upload", &local("small"), &dir, true).await.0.unwrap();
    }

    for i in 0..300 {
        std::fs::create_dir_all(l.join(format!("tree/d{i}"))).unwrap();
        std::fs::write(l.join(format!("tree/d{i}/f")), "x").unwrap();
    }
    xfer(&st, "a", "6", "upload", &local("tree"), &dir, true).await.0.unwrap();
    send(&st, "t", "echo FILES_$(find tree -type f | wc -l)_$(find . -name '*.tacpart' | wc -l)_\r").await;
    assert!(term.wait_for("FILES_300_0_", 5).await, "{}", term.text());
    sftp::remove(&st, "a", vec![base]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// Somebody replaces the file (`sed -i`, an editor) while TAC writes into it: the upload must not vanish without a word.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_28_file_with_a_list_replaced_during_the_final_write() {
    assert!(enabled());
    let p = std::env::var("TAC_E2E_NOCOPY_PORT").expect("requires sshd without copy-data");
    let p: u16 = p.parse().unwrap();
    let st = state();
    let (r, term) = open(&st, "t", on_port(req_pw(Some(&pass())), p), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", on_port(req_pw(None), p)).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    send(&st, "t", &format!("cd {dir}; echo old > conf; setfacl -m u:mail:r conf && echo ACL_$((1+1))\r")).await;
    assert!(term.wait_for("ACL_2", 5).await);
    let l = local_dir();
    std::fs::write(l.join("conf"), vec![b'x'; 2_000_000]).unwrap();
    let (slow, _) = slow_link_to(p, Duration::ZERO, 1_000_000, 1_000_000).await;
    open_sftp(&st, "s", on_port(req_pw(Some(&pass())), slow)).await.unwrap();
    let (st2, src, dest) = (st.clone(), l.join("conf").to_string_lossy().to_string(), dir.clone());
    let up = tokio::spawn(async move { xfer(&st2, "s", "x", "upload", &src, &dest, true).await.0 });
    send(&st, "t", "while [ $(stat -c %s conf) = 4 ]; do sleep 0.1; done; echo other > n; mv n conf; echo MOVED_$((1+1))\r").await;
    assert!(term.wait_for("MOVED_2", 10).await);
    let e = up.await.unwrap().unwrap_err();
    assert_eq!(e.code, "HALF_WRITTEN", "{e:?}");
    let left = sftp::list(&st, "a", &dir).await.unwrap();
    let kept = left.iter().find(|e| e.name.ends_with(".tacpart")).expect("the new content is still there");
    assert_eq!(kept.size, 2_000_000);
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// Lists in odd places: a file that may only be read, a folder that gives a list to everything new in it, and names that
/// a shell would run if TAC put them into a command.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_29_access_control_lists_in_odd_places() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let (r, term) = open(&st, "t", req_pw(Some(&pass())), 200, 24).await;
    r.unwrap();
    let o = open_sftp(&st, "a", req_pw(None)).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    let make = "echo old > locked; setfacl -m u:mail:--- locked; chmod 444 locked; mkdir d; echo old > d/plain; chmod 640 d/plain; setfacl -d -m u:mail:rwx d && echo ACL_$((1+1))\r";
    send(&st, "t", &format!("cd {dir}; {make}")).await;
    assert!(term.wait_for("ACL_2", 5).await, "{}", term.text());
    let l = local_dir();
    let up = async |f: &str, to: &str| {
        std::fs::write(l.join(f), "newer").unwrap();
        xfer(&st, "a", "x", "upload", &l.join(f).to_string_lossy(), to, true).await.0
    };
    let e = up("locked", &dir).await.unwrap_err();
    assert_eq!(e.code, "NOT_REPLACED", "a new file would lose the list: {e:?}");
    up("plain", &format!("{dir}/d")).await.unwrap();
    send(&st, "t", "echo LISTS_$(getfacl -c locked | grep -c mail)_$(getfacl -c d/plain | grep -c mail)_$(cat locked d/plain | tr '\\n' .)_\r").await;
    assert!(term.wait_for("LISTS_1_0_old.newer_", 5).await || term.wait_for("LISTS_1_0_old.newer._", 1).await, "{}", term.text());

    let names = ["it's; touch RAN; '.txt", "$(touch RAN)`touch RAN`&touch RAN&.txt", "\\'; touch RAN; \\'", "-la", "한글 이름.txt"];
    for n in names {
        up(n, &dir).await.unwrap();
        up(n, &dir).await.unwrap();
    }
    let there: Vec<_> = sftp::list(&st, "a", &dir).await.unwrap().into_iter().map(|e| (e.name, e.size)).collect();
    assert!(names.iter().all(|n| there.contains(&(n.to_string(), 5))), "{there:?}");
    assert_eq!(there.len(), names.len() + 2, "nothing ran, nothing is left: {there:?}");
    sftp::remove(&st, "a", vec![dir]).await.unwrap();
    std::fs::remove_dir_all(&l).ok();
}

/// A link that the user made leads through a folder of somebody else, who put a link of their own there. And a folder
/// that takes files but cannot be listed.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_30_folders_of_others() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let Some((theirs, secret)) = two_users(&st).await else { return };
    let base = theirs.trim_end_matches("/theirs").to_string();
    let who = env("TAC_E2E_OTHER", "nobody");
    let l = local_dir();
    let src = l.join("f").to_string_lossy().to_string();
    std::fs::write(&src, "from admin").unwrap();
    sh(&format!(
        "mkdir {base}/mine {theirs}/conf; echo old > {theirs}/conf/f; ln -s {theirs}/conf/f {base}/mine/f; echo precious > {secret}/f; chown -R {who} {theirs}"
    ));
    xfer(&st, "root", "1", "upload", &src, &format!("{base}/mine"), true).await.0.unwrap();
    assert_eq!(sh(&format!("cat {theirs}/conf/f")), "from admin");
    sh(&format!("rm -r {theirs}/conf; ln -s {secret} {theirs}/conf; chown -h {who} {theirs}/conf"));
    let e = xfer(&st, "root", "2", "upload", &src, &format!("{base}/mine"), true).await.0.unwrap_err();
    assert_eq!((e.code, sh(&format!("cat {secret}/f")).as_str()), ("UNSAFE_LINK", "precious"));

    // the ordinary user hands something in
    open_sftp(&st, "u", req_pw(Some(&pass()))).await.unwrap();
    sh(&format!("mkdir {theirs}/drop; chown {who} {theirs}/drop; chmod 733 {theirs}/drop"));
    xfer(&st, "u", "3", "upload", &src, &format!("{theirs}/drop"), true).await.0.unwrap();
    assert_eq!(sh(&format!("cat {theirs}/drop/f; ls -A {theirs}/drop | wc -l")), "from admin1");
    sh(&format!("rm -rf {base}"));
    std::fs::remove_dir_all(&l).ok();
}

/// A server whose text is EUC-KR: on its disk the names are EUC-KR, and with them everything that TAC does by name,
/// also the question about access control lists.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_31_a_server_with_euc_kr() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let korean = |r| ConnectRequest { encoding: Some("euc-kr".into()), ..r };
    let (r, term) = open(&st, "t", korean(req_pw(Some(&pass()))), 200, 24).await;
    assert_eq!(r.unwrap().encoding, "euc-kr");
    let o = open_sftp(&st, "a", korean(req_pw(None))).await.unwrap();
    let dir = remote_dir(&st, "a", &o.home).await;
    let l = local_dir();
    std::fs::create_dir(l.join("보고서")).unwrap();
    std::fs::write(l.join("보고서/한글.txt"), "one").unwrap();
    let src = l.join("보고서").to_string_lossy().to_string();
    xfer(&st, "a", "1", "upload", &src, &dir, true).await.0.unwrap();
    assert_eq!(names(&st, "a", &dir).await, ["보고서"]);
    // what is really on the disk; the shell itself may use another character set
    send(&st, "t", &format!("cd {dir}; echo HEX_$(printf %s */* | od -An -v -tx1 | tr -d ' \\n')_\r")).await;
    assert!(term.wait_for("HEX_bab8b0edbcad2fc7d1b1db2e747874_", 5).await, "{}", term.text());

    // overwritten, with a list that only `ls` can see
    send(&st, "t", "setfacl -m u:mail:rw */* && echo ACL_$((1+1))\r").await;
    assert!(term.wait_for("ACL_2", 5).await, "{}", term.text());
    std::fs::write(l.join("보고서/한글.txt"), "two").unwrap();
    xfer(&st, "a", "2", "upload", &src, &dir, true).await.0.unwrap();
    send(&st, "t", "echo NOW_$(cat */*)_$(getfacl -c */* 2>/dev/null | grep -c mail)_\r").await;
    assert!(term.wait_for("NOW_two_1_", 5).await, "{}", term.text());

    // through the terminal, both ways; without echo, only `cat` can show it
    send(&st, "t", "stty -echo; echo READY_$((1+1)); cat > typed\r").await;
    assert!(term.wait_for("READY_2", 5).await);
    send(&st, "t", "가나다 한글🐱\r\x04").await;
    send(&st, "t", "stty echo; cat typed; echo HEX_$(od -An -v -tx1 typed | tr -d ' \\n')_\r").await;
    assert!(term.wait_for("HEX_b0a1b3aab4d920c7d1b1db5f0a_", 5).await, "{}", term.text());
    assert!(term.text().contains("가나다 한글_"), "{}", term.text());

    // back again, renamed, refused, deleted
    let back = l.join("back");
    std::fs::create_dir(&back).unwrap();
    xfer(&st, "a", "3", "download", &format!("{dir}/보고서"), &back.to_string_lossy(), true).await.0.unwrap();
    assert_eq!(std::fs::read_to_string(back.join("보고서/한글.txt")).unwrap(), "two");
    sftp::rename(&st, "a", &format!("{dir}/보고서/한글.txt"), &format!("{dir}/보고서/똠방각하.txt")).await.unwrap();
    assert_eq!(sftp::mkdir(&st, "a", &format!("{dir}/🐱")).await.unwrap_err().code, "BAD_NAME");
    assert_eq!(names(&st, "a", &format!("{dir}/보고서")).await, ["똠방각하.txt"]);
    sftp::remove(&st, "a", vec![dir.clone()]).await.unwrap();
    assert_eq!(sftp::list(&st, "a", &dir).await.unwrap_err().code, "NOT_FOUND");
    ssh::close_pane(&st, "t").await;
    std::fs::remove_dir_all(&l).ok();
}

/// `yes` in front of a screen that stands still: TAC stops reading, and goes on where it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_32_endless_output_waits_for_the_screen() {
    let (_server, request) = endpoint().await;
    let st = state();
    let sink = Sink::default();
    let messages = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (out, count) = (sink.out.clone(), messages.clone());
    let still = Channel::new(move |b| {
        if let InvokeResponseBody::Raw(v) = b {
            let mut out = out.lock();
            out.extend_from_slice(&v);
            count.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    });
    ssh::open_pane(&st, "t".into(), 0, request.clone(), (80, 24), still, sink.event_channel::<PaneEvent>(&st, true)).await.unwrap();
    send(&st, "t", "yes 0123456789\r").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let n = sink.out.lock().len();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(sink.out.lock().len(), n, "still reading");
    // every message counts a little more than what is in it
    assert!((512 * 1024..2 * 1024 * 1024).contains(&n), "{n}");
    // the other tabs do not notice
    let (r, other) = open(&st, "o", ConnectRequest { password: None, ..request.clone() }, 80, 24).await;
    r.unwrap();
    send(&st, "o", if enabled() { "echo OTHER_$((1+1))\r" } else { "OTHER_2\r" }).await;
    assert!(other.wait_for("OTHER_2", 5).await);
    // the screen goes on, and Ctrl+C gets through
    let mut drawn = 0;
    let mut draw = || {
        let out = sink.out.lock();
        let n = out.len();
        ssh::drawn(&st, "t", 0, n - drawn + messages.swap(0, Ordering::SeqCst) * ssh::MESSAGE);
        drawn = n;
        n
    };
    let end = Instant::now() + Duration::from_secs(20);
    while draw() < 20 * 1024 * 1024 {
        assert!(Instant::now() < end, "it does not go on");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let st2 = st.clone();
    let typing = tokio::spawn(async move { send(&st2, "t", "\x03").await });
    let mut quiet = 0;
    while quiet < 30 {
        assert!(Instant::now() < end, "Ctrl+C did not get through");
        let before = drawn_now(&sink);
        draw();
        tokio::time::sleep(Duration::from_millis(10)).await;
        quiet = if drawn_now(&sink) == before { quiet + 1 } else { 0 };
    }
    typing.await.unwrap();
    let out = sink.out.lock().clone();
    let lines = out.split(|c| *c == b'\n').filter(|l| l.starts_with(b"0123")).collect::<Vec<_>>();
    assert!(lines.len() > 1);
    assert!(lines[..lines.len() - 1].iter().all(|l| l == b"0123456789\r"), "something is missing in between");
    ssh::close_pane(&st, "t").await;
    ssh::close_pane(&st, "o").await;
}
fn drawn_now(sink: &Sink) -> usize {
    sink.out.lock().len()
}

/// Keys in PuTTY's own format, as `puttygen` writes them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_33_keys_of_putty() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    if !std::path::Path::new(&format!("{}/id_putty.ppk", keys())).exists() {
        panic!("requires id_putty.ppk");
    }
    let st = state();
    let (r, _) = open(&st, "1", req_key("id_putty.ppk", None), 80, 24).await;
    r.unwrap();
    let (r, _) = open(&st, "2", req_key("id_putty_enc.ppk", None), 80, 24).await;
    assert_eq!(r.err().unwrap().code, "NEED_PASSPHRASE");
    let (r, sink) = open(&st, "3", req_key("id_putty_enc.ppk", Some("keypass123")), 80, 24).await;
    r.unwrap();
    send(&st, "3", "echo PPK_$((1+1))\r").await;
    assert!(sink.wait_for("PPK_2", 5).await);
    for id in ["1", "3"] {
        ssh::close_pane(&st, id).await;
    }
}

/// A real server and a whole transfer: names that become the same on this PC, and a link to the top of the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TAC_E2E and the isolated OpenSSH fixture"]
async fn e2e_34_same_names_and_a_link_to_the_top() {
    assert!(enabled(), "set TAC_E2E only with the isolated OpenSSH fixture");
    let st = state();
    let home = open_sftp(&st, "s", req_pw(Some(&pass()))).await.unwrap().home;
    let d = remote_dir(&st, "s", &home).await;
    let local = local_dir();
    for (dir, file) in [("two", "a:b"), ("two", "a?b"), ("up", "tac_e2e_top")] {
        std::fs::create_dir_all(local.join(dir)).unwrap();
        std::fs::write(local.join(dir).join(file), file).unwrap();
    }
    let path = |p: &str| local.join(p).to_string_lossy().to_string();
    xfer(&st, "s", "1", "upload", &path("two"), &d, false).await.0.unwrap();
    std::fs::create_dir(local.join("got")).unwrap();
    // the second time everything is there already, and the user agreed to replace it
    for overwrite in [false, true] {
        let (r, ev) = xfer(&st, "s", "2", "download", &format!("{d}/two"), &path("got"), overwrite).await;
        assert_eq!(r.err().map(|e| e.code), Some("SAME_NAME"));
        let failed: Vec<_> = ev.iter().filter(|e| e["type"] == "failed").map(|e| e["file"].clone()).collect();
        assert_eq!(failed, [format!("{d}/two/a?b")]);
        assert_eq!(std::fs::read_to_string(local.join("got/two/a_b")).unwrap(), "a:b");
        assert_eq!(std::fs::read_dir(local.join("got/two")).unwrap().count(), 1);
    }
    // a folder that cannot be made, and a file of the same name after it: both are named
    for p in ["mix/a:b", "mix/a?b"] {
        let p = local.join(p);
        if p.ends_with("a:b") {
            std::fs::create_dir_all(&p).unwrap()
        } else {
            std::fs::write(&p, "x").unwrap()
        }
    }
    std::fs::write(local.join("mix/a\"b"), "x").unwrap();
    xfer(&st, "s", "4", "upload", &path("mix"), &d, false).await.0.unwrap();
    let (_, ev) = xfer(&st, "s", "5", "download", &format!("{d}/mix"), &path("got"), false).await;
    let failed: Vec<_> = ev.iter().filter(|e| e["type"] == "failed").map(|e| e["file"].clone()).collect();
    assert_eq!(failed, [format!("{d}/mix/a:b"), format!("{d}/mix/a?b")]);
    // files that the kernel makes up: new every time, and without a size that means anything
    for f in ["/proc/uptime", "/proc/meminfo", "/proc/version", "/sys/kernel/uevent_seqnum"] {
        let (r, ev) = xfer(&st, "s", "6", "download", f, &path("got"), false).await;
        r.unwrap_or_else(|e| panic!("{f}: {e}"));
        assert!(!ev.iter().any(|e| e["type"] == "note"), "{f}: {ev:?}");
        assert!(std::fs::metadata(local.join("got").join(f.rsplit('/').next().unwrap())).unwrap().len() > 0, "{f}");
    }
    // an ordinary user may not write to "/": it has to fail, and not end up in the home folder
    sh(&format!("ln -s / '{d}/up'"));
    let before = names(&st, "s", &home).await;
    let (r, _) = xfer(&st, "s", "3", "upload", &path("up"), &d, true).await;
    assert_eq!(r.err().map(|e| e.code), Some("PERMISSION_DENIED"));
    assert_eq!(names(&st, "s", &home).await, before);
    assert!(!std::path::Path::new("/tac_e2e_top").exists());
    sftp::remove(&st, "s", vec![d]).await.unwrap();
    sftp::close(&st, "s").await;
    std::fs::remove_dir_all(local).unwrap();
}
