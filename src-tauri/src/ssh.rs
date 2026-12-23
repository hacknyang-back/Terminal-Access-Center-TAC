//! SSH connection core.
//!
//! Every terminal pane owns its own TCP connection and its own tokio task, so a
//! frozen or dropped server can never block another pane or the UI thread.

use crate::store::Store;
use crate::{secret, AppState};
use parking_lot::Mutex as PMutex;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg};
use russh::{client, ChannelMsg, Disconnect};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::ipc::{Channel, InvokeResponseBody};
use tokio::sync::oneshot;

// ---------------------------------------------------------------- errors

#[derive(Debug, Serialize, Clone)]
pub struct CmdError {
    pub code: &'static str,
    pub message: String,
}

impl CmdError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl From<anyhow::Error> for CmdError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(c) = e.downcast_ref::<CmdError>() {
            return c.clone();
        }
        CmdError::new("ERROR", format!("{e:#}"))
    }
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for CmdError {}

pub type CmdResult<T> = Result<T, CmdError>;

// ---------------------------------------------------------------- requests

/// How the UI asks for a connection. Either a saved session (`session_id`) or a quick target.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    pub session_id: Option<String>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: String,
    /// "password" | "key" | "auto"
    #[serde(default)]
    pub auth: Option<String>,
    pub key_path: Option<String>,
    /// Typed by the user just now (one-way UI -> core). Never echoed back.
    pub password: Option<String>,
    pub passphrase: Option<String>,
    #[serde(default)]
    pub save_password: bool,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub session_id: Option<String>,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: String,
    pub key_path: Option<String>,
    pub password: Option<String>,
    pub passphrase: Option<String>,
}

impl Resolved {
    pub fn cache_key(&self) -> String {
        cache_key(&self.username, &self.host, self.port)
    }
}

#[derive(Debug, Serialize, Clone)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PaneEvent {
    #[serde(rename_all = "camelCase")]
    HostKey {
        request_id: String,
        status: &'static str, // "new" | "changed"
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        old_fingerprint: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Banner { message: String },
    #[serde(rename_all = "camelCase")]
    Closed { reason: String, exit_status: Option<u32> },
}

/// Pending host-key questions waiting for the user's answer.
#[derive(Default)]
pub struct HostKeyPrompts {
    pending: PMutex<HashMap<String, oneshot::Sender<bool>>>,
}

impl HostKeyPrompts {
    pub fn answer(&self, request_id: &str, accept: bool) {
        if let Some(tx) = self.pending.lock().remove(request_id) {
            let _ = tx.send(accept);
        }
    }
}

/// Passwords/passphrases that worked during this app run, kept in memory only so that
/// tab duplicate / reconnect / SFTP do not ask again. Never persisted unless the user
/// chose "save" (then DPAPI).
#[derive(Default)]
pub struct CredCache {
    passwords: PMutex<HashMap<String, String>>,
    /// by account and key file: two sessions on one account may use different keys
    passphrases: PMutex<HashMap<(String, Option<String>), String>>,
}

impl CredCache {
    /// The user stored another password/passphrase for this account: what was typed earlier no longer counts.
    /// Without a user name (typed at connect time) that means every account on this server.
    pub fn forget(&self, username: &str, host: &str, port: u16) {
        let key = cache_key(username, host, port);
        let hit = |k: &str| if username.is_empty() { k.ends_with(&key) } else { k == key };
        self.passwords.lock().retain(|k, _| !hit(k));
        self.passphrases.lock().retain(|(k, _), _| !hit(k));
    }
}

fn cache_key(username: &str, host: &str, port: u16) -> String {
    format!("{username}@{}:{port}", host.to_lowercase())
}

/// Id of one attempt's host-key question (a pane can have a new attempt while an old one is being torn down).
pub fn new_request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Connection attempts that are still running, by pane / SFTP tab id. Starting a new attempt with the same id or
/// closing the tab cancels the old one, so a slow server can never bring a closed tab back to life.
#[derive(Default)]
pub struct Attempts {
    seq: AtomicU64,
    map: PMutex<HashMap<String, (u64, oneshot::Sender<()>)>>,
}

impl Attempts {
    fn begin(&self, id: &str) -> (u64, oneshot::Receiver<()>) {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.map.lock().insert(id.to_string(), (n, tx)); // dropping an older sender cancels that attempt
        (n, rx)
    }

    pub fn cancel(&self, id: &str) {
        self.map.lock().remove(id);
    }

    /// Runs `work`; its result only counts if the attempt was not cancelled in the meantime. `keep` stores the new
    /// connection and runs under the same lock as `cancel`, so a tab closed right now cannot slip through.
    pub async fn run<T, R>(&self, id: &str, work: impl Future<Output = CmdResult<T>>, keep: impl FnOnce(T) -> R) -> CmdResult<R> {
        let cancelled = || CmdError::new("CANCELLED", "연결을 취소했습니다");
        let (n, stop) = self.begin(id);
        let res = tokio::select! {
            r = work => r,
            _ = stop => return Err(cancelled()),
        };
        let mut map = self.map.lock();
        if map.get(id).map(|a| a.0) != Some(n) {
            return Err(cancelled());
        }
        map.remove(id);
        res.map(keep)
    }
}

// ---------------------------------------------------------------- handler

pub struct Client {
    store: Arc<Store>,
    prompts: Arc<HostKeyPrompts>,
    events: Option<Channel<PaneEvent>>,
    request_id: String,
    host: String,
    port: u16,
    pub reject_reason: Arc<PMutex<Option<String>>>,
    /// true while the host-key question is on screen: that time does not count as a slow server
    waiting_for_user: Arc<AtomicBool>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pk = server_public_key.public_key();
        let fp = pk.fingerprint(HashAlg::Sha256).to_string();
        let alg = pk.algorithm().to_string();
        let known = match self.store.known_host(&self.host, self.port) {
            Ok(k) => k,
            Err(e) => {
                // never treat "cannot read" as "never seen": a changed key would look like a new server
                *self.reject_reason.lock() = Some(format!("저장된 호스트 키를 읽을 수 없어 연결을 중단했습니다: {e}"));
                return Ok(false);
            }
        };
        let (status, old) = match known {
            Some(k) if k.fingerprint == fp => return Ok(true),
            Some(k) => ("changed", Some(k.fingerprint)),
            None => ("new", None),
        };
        let Some(ev) = &self.events else {
            *self.reject_reason.lock() = Some("호스트 키를 확인할 수 없어 연결을 중단했습니다".into());
            return Ok(false);
        };
        let (tx, rx) = oneshot::channel();
        self.prompts.pending.lock().insert(self.request_id.clone(), tx);
        let _ = ev.send(PaneEvent::HostKey {
            request_id: self.request_id.clone(),
            status,
            host: self.host.clone(),
            port: self.port,
            algorithm: alg.clone(),
            fingerprint: fp.clone(),
            old_fingerprint: old,
        });
        self.waiting_for_user.store(true, Ordering::SeqCst);
        let accepted = matches!(tokio::time::timeout(Duration::from_secs(300), rx).await, Ok(Ok(true)));
        self.waiting_for_user.store(false, Ordering::SeqCst);
        self.prompts.pending.lock().remove(&self.request_id);
        if accepted {
            let _ = self.store.trust_host(&self.host, self.port, &alg, &fp);
            Ok(true)
        } else {
            *self.reject_reason.lock() = Some(if status == "changed" {
                "호스트 키가 변경되어 연결을 차단했습니다".into()
            } else {
                "호스트 키를 신뢰하지 않아 연결을 취소했습니다".into()
            });
            Ok(false)
        }
    }

    async fn auth_banner(&mut self, banner: &str, _session: &mut client::Session) -> Result<(), Self::Error> {
        if let Some(ev) = &self.events {
            let _ = ev.send(PaneEvent::Banner { message: banner.to_string() });
        }
        Ok(())
    }
}

pub type SshHandle = client::Handle<Client>;

// ---------------------------------------------------------------- resolve + connect

pub fn resolve(state: &AppState, req: &ConnectRequest) -> CmdResult<Resolved> {
    let saved = match req.session_id.as_deref().filter(|s| !s.is_empty()) {
        Some(id) => match state.store.get_session(id)? {
            Some(s) => Some(s),
            // deleted while its tab was open: the tab still knows where it was connected
            None if !req.host.trim().is_empty() => None,
            None => return Err(CmdError::new("NOT_FOUND", "세션을 찾을 수 없습니다")),
        },
        None => None,
    };
    let mut r = if let Some(s) = saved {
        Resolved {
            session_id: Some(s.id),
            host: s.host,
            port: s.port,
            // sessions may be saved without a user name (imports): then the one typed at connect time is used
            username: if s.username.is_empty() { req.username.trim().to_string() } else { s.username },
            auth: s.auth,
            key_path: s.key_path,
            password: None,
            passphrase: None,
        }
    } else {
        if req.host.trim().is_empty() {
            return Err(CmdError::new("BAD_REQUEST", "호스트를 입력하세요"));
        }
        Resolved {
            session_id: None,
            host: req.host.trim().to_string(),
            port: req.port.unwrap_or(22),
            username: req.username.trim().to_string(),
            auth: req.auth.clone().unwrap_or_else(|| "auto".into()),
            key_path: req.key_path.clone().filter(|k| !k.trim().is_empty()),
            password: None,
            passphrase: None,
        }
    };
    if r.username.is_empty() {
        return Err(CmdError::new("NEED_USERNAME", "사용자 이름이 필요합니다"));
    }

    // 1) freshly typed  2) worked earlier in this run  3) saved (DPAPI)
    // The cache comes before the saved value: when a server password changed, the one the user typed is the good one.
    let cached_pw = state.creds.passwords.lock().get(&r.cache_key()).cloned();
    let cached_pp = state.creds.passphrases.lock().get(&(r.cache_key(), r.key_path.clone())).cloned();
    r.password = req.password.clone().filter(|p| !p.is_empty()).or(cached_pw);
    r.passphrase = req.passphrase.clone().filter(|p| !p.is_empty()).or(cached_pp);
    if let Some(id) = &r.session_id {
        if r.password.is_none() || r.passphrase.is_none() {
            let (pw, pp) = state.store.get_secret_blobs(id)?;
            if r.password.is_none() {
                if let Some(b) = pw {
                    match secret::unprotect_str(&b) {
                        Ok(p) => r.password = Some(p),
                        Err(_) => {
                            // e.g. portable copy on another PC: drop the useless blob and ask again
                            let _ = state.store.clear_password(id);
                        }
                    }
                }
            }
            if r.passphrase.is_none() {
                if let Some(b) = pp {
                    if let Ok(p) = secret::unprotect_str(&b) {
                        r.passphrase = Some(p);
                    }
                }
            }
        }
    }
    Ok(r)
}

fn default_key_paths() -> Vec<std::path::PathBuf> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|n| home.join(".ssh").join(n)).filter(|p| p.exists()).collect()
}

fn expand_tilde(p: &str) -> std::path::PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest);
        }
    }
    std::path::PathBuf::from(p)
}

pub struct Connected {
    pub handle: SshHandle,
    pub resolved: Resolved,
}

/// How long a server may take for the SSH handshake after TCP is up (a hung sshd never answers).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Resolves when the handshake took too long. Time the user spends on the host-key question is not counted.
async fn handshake_overdue(waiting_for_user: Arc<AtomicBool>) {
    const STEP: Duration = Duration::from_millis(250);
    let mut spent = Duration::ZERO;
    while spent < HANDSHAKE_TIMEOUT {
        tokio::time::sleep(STEP).await;
        if !waiting_for_user.load(Ordering::SeqCst) {
            spent += STEP;
        }
    }
}

/// Shuts the socket down when a connection attempt is dropped half-way. russh runs the handshake in its own task,
/// which would otherwise keep the socket open.
struct ShutdownOnDrop(Option<std::net::TcpStream>);

impl Drop for ShutdownOnDrop {
    fn drop(&mut self) {
        if let Some(s) = self.0.take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

pub async fn connect(
    state: &AppState,
    mut r: Resolved,
    events: Option<Channel<PaneEvent>>,
    request_id: String,
) -> CmdResult<Connected> {
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        nodelay: true,
        window_size: 8 * 1024 * 1024,
        maximum_packet_size: 65535,
        ..Default::default()
    });
    let reject_reason = Arc::new(PMutex::new(None));
    let waiting_for_user = Arc::new(AtomicBool::new(false));
    let handler = Client {
        store: state.store.clone(),
        prompts: state.prompts.clone(),
        events,
        request_id,
        host: r.host.clone(),
        port: r.port,
        reject_reason: reject_reason.clone(),
        waiting_for_user: waiting_for_user.clone(),
    };

    let addr = (r.host.clone(), r.port);
    let tcp = tokio::time::timeout(Duration::from_secs(10), tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| CmdError::new("CONNECT_FAILED", format!("{}:{} 연결 시간 초과 (10초)", r.host, r.port)))?
        .map_err(|e| CmdError::new("CONNECT_FAILED", format!("{}:{} 에 연결할 수 없습니다: {e}", r.host, r.port)))?;
    let _ = tcp.set_nodelay(true);
    let io_err = |e: std::io::Error| CmdError::new("CONNECT_FAILED", format!("{}:{} 연결 오류: {e}", r.host, r.port));
    let std_tcp = tcp.into_std().map_err(io_err)?;
    let mut guard = ShutdownOnDrop(Some(std_tcp.try_clone().map_err(io_err)?));
    let tcp = tokio::net::TcpStream::from_std(std_tcp).map_err(io_err)?;

    let handshake = tokio::select! {
        r = client::connect_stream(config, tcp, handler) => r,
        _ = handshake_overdue(waiting_for_user) => {
            return Err(CmdError::new(
                "CONNECT_FAILED",
                format!("{}:{} 서버가 SSH 응답을 하지 않습니다 ({}초)", r.host, r.port, HANDSHAKE_TIMEOUT.as_secs()),
            ));
        }
    };
    let mut handle = match handshake {
        Ok(h) => h,
        Err(e) => {
            if let Some(reason) = reject_reason.lock().clone() {
                return Err(CmdError::new("HOSTKEY_REJECTED", reason));
            }
            return Err(CmdError::new("CONNECT_FAILED", format!("SSH 협상 실패: {e}")));
        }
    };

    let account = r.cache_key();
    match authenticate(&mut handle, &mut r).await {
        // remember what worked for this run only (duplicate / reconnect / SFTP)
        Ok(Proof::Password) => {
            if let Some(pw) = &r.password {
                state.creds.passwords.lock().insert(account, pw.clone());
            }
        }
        Ok(Proof::Key) => {
            if let Some(pp) = &r.passphrase {
                state.creds.passphrases.lock().insert((account, r.key_path.clone()), pp.clone());
            }
        }
        Err(e) => {
            // never offer again what was refused
            if e.code == "NEED_PASSPHRASE" {
                state.creds.passphrases.lock().remove(&(account, r.key_path.clone()));
            } else if e.code == "AUTH_FAILED" && r.auth != "key" {
                // russh reports a connection lost during login as a refusal: then the password may still be right
                tokio::time::sleep(Duration::from_millis(50)).await;
                if !handle.is_closed() {
                    state.creds.passwords.lock().remove(&account);
                }
            }
            return Err(e);
        }
    }
    guard.0 = None; // connected: from here on the handle owns the socket
    Ok(Connected { handle, resolved: r })
}

/// What the server accepted.
enum Proof {
    Key,
    Password,
}

async fn authenticate(handle: &mut SshHandle, r: &mut Resolved) -> CmdResult<Proof> {
    let user = r.username.clone();

    // --- public key
    let mut key_paths: Vec<std::path::PathBuf> = vec![];
    if r.auth == "key" {
        match &r.key_path {
            Some(p) => key_paths.push(expand_tilde(p)),
            None => key_paths = default_key_paths(),
        }
        if key_paths.is_empty() {
            return Err(CmdError::new("KEY_ERROR", "개인 키 파일을 지정하세요"));
        }
    } else if r.auth == "auto" {
        key_paths = default_key_paths();
    }

    let mut key_err: Option<CmdError> = None;
    for path in &key_paths {
        let explicit = r.auth == "key";
        let key = match russh::keys::load_secret_key(path, r.passphrase.as_deref()) {
            Ok(k) => k,
            Err(russh::keys::Error::KeyIsEncrypted) => {
                if explicit {
                    return Err(CmdError::new("NEED_PASSPHRASE", format!("키 암호가 필요합니다: {}", path.display())));
                }
                continue; // auto mode: silently skip encrypted default keys
            }
            Err(e) => {
                if explicit {
                    let msg = if r.passphrase.is_some() {
                        format!("키를 열 수 없습니다 (암호가 틀렸을 수 있음): {e}")
                    } else {
                        format!("키 파일을 읽을 수 없습니다: {}: {e}", path.display())
                    };
                    // wrong passphrase must be re-asked, not cached
                    r.passphrase = None;
                    return Err(CmdError::new(if msg.contains("암호") { "NEED_PASSPHRASE" } else { "KEY_ERROR" }, msg));
                }
                continue;
            }
        };
        let hash = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
        match handle.authenticate_publickey(user.clone(), PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await {
            Ok(res) if res.success() => return Ok(Proof::Key),
            Ok(_) => key_err = Some(CmdError::new("AUTH_FAILED", "서버가 공개 키를 거부했습니다")),
            Err(e) => return Err(CmdError::new("CONNECT_FAILED", format!("인증 중 연결 끊김: {e}"))),
        }
    }
    if r.auth == "key" {
        return Err(key_err.unwrap_or_else(|| CmdError::new("AUTH_FAILED", "공개 키 인증 실패")));
    }

    // --- password (with keyboard-interactive fallback for servers that only offer that)
    let Some(pw) = r.password.clone() else {
        return Err(CmdError::new("NEED_PASSWORD", "비밀번호가 필요합니다"));
    };
    match handle.authenticate_password(user.clone(), pw.clone()).await {
        Ok(res) if res.success() => return Ok(Proof::Password),
        Ok(_) => {}
        Err(e) => return Err(CmdError::new("CONNECT_FAILED", format!("인증 중 연결 끊김: {e}"))),
    }
    if kbd_interactive_password(handle, &user, &pw).await {
        return Ok(Proof::Password);
    }
    r.password = None;
    Err(CmdError::new("AUTH_FAILED", "사용자 이름 또는 비밀번호가 올바르지 않습니다"))
}

async fn kbd_interactive_password(handle: &mut SshHandle, user: &str, pw: &str) -> bool {
    use client::KeyboardInteractiveAuthResponse as K;
    let Ok(mut resp) = handle.authenticate_keyboard_interactive_start(user.to_string(), None).await else {
        return false;
    };
    for _ in 0..4 {
        match resp {
            K::Success => return true,
            K::Failure { .. } => return false,
            K::InfoRequest { prompts, .. } => {
                // Only answer the classic single hidden "Password:" prompt. Anything else (OTP etc.)
                // is out of v1.0 scope.
                if prompts.len() > 1 || prompts.iter().any(|p| p.echo) {
                    return false;
                }
                let answers = prompts.iter().map(|_| pw.to_string()).collect();
                match handle.authenticate_keyboard_interactive_respond(answers).await {
                    Ok(r) => resp = r,
                    Err(_) => return false,
                }
            }
        }
    }
    false
}

/// Persist a password the user typed with "save" checked. DPAPI only.
pub fn maybe_save_password(state: &AppState, r: &Resolved, req: &ConnectRequest) -> Option<String> {
    if !req.save_password {
        return None;
    }
    let (Some(id), Some(pw)) = (&r.session_id, &req.password) else { return None };
    match secret::protect_str(pw) {
        Ok(blob) => {
            let _ = state.store.set_password_blob(id, Some(blob));
            None
        }
        Err(e) => Some(e.to_string()),
    }
}

// ---------------------------------------------------------------- terminal panes

pub struct Pane {
    write: russh::ChannelWriteHalf<client::Msg>,
    handle: Arc<SshHandle>,
}

#[derive(Default)]
pub struct Panes {
    map: PMutex<HashMap<String, Arc<Pane>>>,
}

impl Panes {
    fn get(&self, id: &str) -> CmdResult<Arc<Pane>> {
        self.map.lock().get(id).cloned().ok_or_else(|| CmdError::new("NOT_CONNECTED", "연결되어 있지 않습니다"))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenResult {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub warning: Option<String>,
}

pub async fn open_pane(
    state: &AppState,
    pane_id: String,
    req: ConnectRequest,
    cols: u32,
    rows: u32,
    on_data: Channel<InvokeResponseBody>,
    on_event: Channel<PaneEvent>,
) -> CmdResult<OpenResult> {
    // a reconnect re-uses the pane id: drop any previous connection first
    if let Some(old) = state.panes.map.lock().remove(&pane_id) {
        tokio::spawn(async move {
            let _ = old.handle.disconnect(Disconnect::ByApplication, "", "en").await;
        });
    }
    let request_id = new_request_id();
    let work = open_shell(state, &request_id, &req, cols, rows, on_event.clone());
    let keep = |(channel, handle, result): (russh::Channel<client::Msg>, SshHandle, OpenResult)| {
        let (read, write) = channel.split();
        let handle = Arc::new(handle);
        state.panes.map.lock().insert(pane_id.clone(), Arc::new(Pane { write, handle: handle.clone() }));
        (read, handle, result)
    };
    let opened = state.attempts.run(&pane_id, work, keep).await;
    if opened.is_err() {
        state.prompts.answer(&request_id, false); // a host-key question of a cancelled attempt is void
    }
    let (read, handle, result) = opened?;
    pump_output(state.panes_arc(), pane_id, read, handle, on_data, on_event);
    Ok(result)
}

/// Connect, authenticate and start a shell on a PTY.
async fn open_shell(
    state: &AppState,
    request_id: &str,
    req: &ConnectRequest,
    cols: u32,
    rows: u32,
    on_event: Channel<PaneEvent>,
) -> CmdResult<(russh::Channel<client::Msg>, SshHandle, OpenResult)> {
    let resolved = resolve(state, req)?;
    let Connected { handle, resolved } = connect(state, resolved, Some(on_event), request_id.to_string()).await?;
    let warning = maybe_save_password(state, &resolved, req);

    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("세션 채널을 열 수 없습니다: {e}")))?;
    channel
        .request_pty(true, "xterm-256color", cols.max(2), rows.max(2), 0, 0, &[])
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("PTY 요청 실패: {e}")))?;
    let _ = channel.set_env(false, "LANG", "en_US.UTF-8").await; // most sshd ignore unless AcceptEnv
    let _ = channel.set_env(false, "COLORTERM", "truecolor").await;
    channel
        .request_shell(true)
        .await
        .map_err(|e| CmdError::new("CHANNEL_FAILED", format!("셸 실행 실패: {e}")))?;

    Ok((channel, handle, OpenResult { host: resolved.host, port: resolved.port, username: resolved.username, warning }))
}

/// Forwards everything the shell prints to the UI until the connection ends.
fn pump_output(
    panes: Arc<Panes>,
    pid: String,
    mut read: russh::ChannelReadHalf,
    handle: Arc<SshHandle>,
    on_data: Channel<InvokeResponseBody>,
    on_event: Channel<PaneEvent>,
) {
    tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut exit_status = None;
        let mut deadline: Option<tokio::time::Instant> = None;
        let reason;
        loop {
            let sleep = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                msg = read.wait() => {
                    match msg {
                        Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                            // Small chunks right after idle (typing echo) go out immediately;
                            // bulk output is coalesced for up to 4 ms to keep the UI smooth.
                            if buf.is_empty() && data.len() < 1024 {
                                let _ = on_data.send(InvokeResponseBody::Raw(data.to_vec()));
                            } else {
                                buf.extend_from_slice(&data);
                                if buf.len() >= 256 * 1024 {
                                    let _ = on_data.send(InvokeResponseBody::Raw(std::mem::take(&mut buf)));
                                    deadline = None;
                                } else if deadline.is_none() {
                                    deadline = Some(tokio::time::Instant::now() + Duration::from_millis(4));
                                }
                            }
                        }
                        Some(ChannelMsg::ExitStatus { exit_status: s }) => exit_status = Some(s),
                        Some(ChannelMsg::Eof) => {}
                        Some(ChannelMsg::Close) | None => {
                            reason = if exit_status.is_some() { "셸이 종료되었습니다" } else if handle.is_closed() { "서버와의 연결이 끊어졌습니다" } else { "세션이 종료되었습니다" };
                            break;
                        }
                        _ => {}
                    }
                }
                _ = sleep => {
                    if !buf.is_empty() {
                        let _ = on_data.send(InvokeResponseBody::Raw(std::mem::take(&mut buf)));
                    }
                    deadline = None;
                }
            }
        }
        if !buf.is_empty() {
            let _ = on_data.send(InvokeResponseBody::Raw(buf));
        }
        // only remove if this pane id still points at *this* connection
        {
            let mut m = panes.map.lock();
            if m.get(&pid).map(|p| Arc::ptr_eq(&p.handle, &handle)).unwrap_or(false) {
                m.remove(&pid);
            }
        }
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        let _ = on_event.send(PaneEvent::Closed { reason: reason.into(), exit_status });
    });
}

pub async fn write_pane(state: &AppState, pane_id: &str, data: &[u8]) -> CmdResult<()> {
    let pane = state.panes.get(pane_id)?;
    pane.write
        .data(data)
        .await
        .map_err(|e| CmdError::new("WRITE_FAILED", format!("전송 실패: {e}")))
}

pub async fn resize_pane(state: &AppState, pane_id: &str, cols: u32, rows: u32) -> CmdResult<()> {
    let pane = state.panes.get(pane_id)?;
    pane.write
        .window_change(cols.max(2), rows.max(2), 0, 0)
        .await
        .map_err(|e| CmdError::new("WRITE_FAILED", format!("{e}")))
}

pub async fn close_pane(state: &AppState, pane_id: &str) {
    state.attempts.cancel(pane_id); // still connecting: give up now
    let pane = state.panes.map.lock().remove(pane_id);
    if let Some(p) = pane {
        let _ = p.write.close().await;
        let _ = p.handle.disconnect(Disconnect::ByApplication, "", "en").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server password changed, the user typed the new one without saving it: SFTP, duplicate and reconnect must
    /// use the typed one, not the outdated stored one. Storing another password makes the typed one void.
    #[test]
    fn password_that_worked_wins_over_the_stored_one() {
        let st = crate::e2e::state();
        let input = crate::store::SessionInput {
            id: None,
            name: "s".into(),
            host: "Host.example".into(),
            port: 22,
            username: "u".into(),
            auth: "password".into(),
            key_path: None,
            group: String::new(),
            description: String::new(),
            password: None,
            passphrase: None,
        };
        // a real DPAPI blob on Windows; elsewhere storing is refused, so any bytes will do
        let blob = secret::protect_str("stored-old").unwrap_or_else(|_| vec![1, 2, 3]);
        let id = st.store.save_session(&input, Some(Some(blob)), None).unwrap();
        st.creds.passwords.lock().insert(cache_key("u", "host.example", 22), "typed-new".into());
        let req = ConnectRequest {
            session_id: Some(id.clone()),
            host: String::new(),
            port: None,
            username: String::new(),
            auth: None,
            key_path: None,
            password: None,
            passphrase: None,
            save_password: false,
        };
        assert_eq!(resolve(&st, &req).unwrap().password.as_deref(), Some("typed-new"));
        assert!(st.store.get_session(&id).unwrap().unwrap().has_password, "the stored one is left alone");

        st.creds.forget("u", "HOST.example", 22);
        let expected = if secret::is_supported() { Some("stored-old") } else { None };
        assert_eq!(resolve(&st, &req).unwrap().password.as_deref(), expected);

        // a session saved without a user name: the name was typed, so storing a password there names no account
        st.creds.passwords.lock().insert(cache_key("u", "host.example", 22), "typed-new".into());
        st.creds.passwords.lock().insert(cache_key("u", "other-host.example", 22), "other".into());
        st.creds.forget("", "host.example", 22);
        assert_eq!(resolve(&st, &req).unwrap().password.as_deref(), expected);
        assert_eq!(st.creds.passwords.lock().len(), 1, "other servers are not affected");
    }

    /// Two sessions on one account with different encrypted keys must not get each other's key passphrase.
    #[test]
    fn a_passphrase_belongs_to_its_key() {
        let st = crate::e2e::state();
        let req = |key: &str| ConnectRequest {
            session_id: None,
            host: "h".into(),
            port: None,
            username: "u".into(),
            auth: Some("key".into()),
            key_path: Some(key.into()),
            password: None,
            passphrase: None,
            save_password: false,
        };
        st.creds.passphrases.lock().insert((cache_key("u", "h", 22), Some("a".into())), "for-a".into());
        assert_eq!(resolve(&st, &req("a")).unwrap().passphrase.as_deref(), Some("for-a"));
        assert_eq!(resolve(&st, &req("b")).unwrap().passphrase, None);
    }
}
