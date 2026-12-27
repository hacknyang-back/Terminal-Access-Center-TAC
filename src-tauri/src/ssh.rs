//! SSH connection core.
//!
//! Every terminal pane owns its own TCP connection and its own tokio task, so a
//! frozen or dropped server can never block another pane or the UI thread.

use crate::charset::Charset;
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
    /// for this connection, in place of what the session says
    pub encoding: Option<String>,
    /// what the session said when the tab was opened: it may have been deleted since
    pub session_encoding: Option<String>,
    /// The user was asked about a key file on another computer and wants it.
    #[serde(default)]
    pub allow_network_key: bool,
}

/// Settings key: key files on other computers that the user agreed to, one per line.
const NETWORK_KEYS: &str = "networkKeys";

/// Opening such a file makes Windows log in to that computer, so nobody but the user may decide it. Sessions imported
/// up to 1.2.1 can have a path that the user never saw.
fn network_key_allowed(state: &AppState, path: &str) -> CmdResult<bool> {
    Ok(!crate::import::is_network_path(path) || state.store.get_setting(NETWORK_KEYS)?.is_some_and(|s| s.lines().any(|l| l == path)))
}

pub fn allow_network_key(state: &AppState, path: &str) -> CmdResult<()> {
    if path.contains(['\n', '\r']) {
        return Err(CmdError::new("BAD_REQUEST", "키 파일 경로가 올바르지 않습니다"));
    }
    if !network_key_allowed(state, path)? {
        let known = state.store.get_setting(NETWORK_KEYS)?.unwrap_or_default();
        state.store.set_setting(NETWORK_KEYS, &format!("{known}{path}\n"))?;
    }
    Ok(())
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
    pub charset: Charset,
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
    /// see `Questions`; the user interface has the words for every topic
    #[serde(rename_all = "camelCase")]
    Question { request_id: String, topic: &'static str, path: String },
    /// nobody waits for the answer any more
    #[serde(rename_all = "camelCase")]
    QuestionOver { request_id: String },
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

/// Other questions to the user in the middle of some work, with more answers than yes and no.
#[derive(Default)]
pub struct Questions {
    pending: PMutex<HashMap<String, oneshot::Sender<String>>>,
}

impl Questions {
    pub fn answer(&self, request_id: &str, answer: String) {
        if let Some(tx) = self.pending.lock().remove(request_id) {
            let _ = tx.send(answer);
        }
    }

    /// `None`: the user does not want any of it, or there is nobody.
    pub async fn ask(&self, ev: &Channel<PaneEvent>, topic: &'static str, path: &str) -> Option<String> {
        struct Pending<'a>(&'a Questions, String, &'a Channel<PaneEvent>);
        impl Drop for Pending<'_> {
            fn drop(&mut self) {
                if self.0.pending.lock().remove(&self.1).is_some() {
                    let _ = self.2.send(PaneEvent::QuestionOver { request_id: self.1.clone() });
                }
            }
        }
        let (tx, rx) = oneshot::channel();
        let q = Pending(self, new_request_id(), ev);
        self.pending.lock().insert(q.1.clone(), tx);
        ev.send(PaneEvent::Question { request_id: q.1.clone(), topic, path: path.to_string() }).ok()?;
        tokio::time::timeout(Duration::from_secs(300), rx).await.ok()?.ok().filter(|a| !a.is_empty())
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

#[cfg(test)]
impl CredCache {
    pub fn remember_password(&self, account: &str, password: &str) {
        self.passwords.lock().insert(account.into(), password.into());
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
    /// how much text the server may still show before the login
    banners: usize,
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
        // nobody waits for the screen here, and a server can send these without an end
        self.banners = self.banners.saturating_sub(banner.len() + MESSAGE);
        if let Some(ev) = self.events.as_ref().filter(|_| self.banners > 0) {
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
    let encoding = req.encoding.as_deref().or(saved.as_ref().map(|s| &s.encoding[..])).or(req.session_encoding.as_deref());
    let charset = Charset::named(encoding.unwrap_or_default());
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
            charset,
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
            charset,
        }
    };
    if let Some(key) = r.key_path.as_deref().filter(|_| r.auth != "password") {
        if req.allow_network_key {
            allow_network_key(state, key)?;
        }
        if !network_key_allowed(state, key)? {
            return Err(CmdError::new("NEED_KEY_OK", key.to_string()));
        }
    }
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
                        // A portable copy on another PC, or Windows cannot do it at this moment (its keys are not
                        // loaded yet, the profile is broken). Nobody can tell which, so what is stored stays: the user
                        // is asked, and a new password that is saved takes its place.
                        Err(_) => {}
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
        banners: 256 * 1024,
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

/// NEED_PASSPHRASE: the user has to type one, or another one.
fn open_key(path: &std::path::Path, passphrase: Option<&str>) -> CmdResult<russh::keys::PrivateKey> {
    use russh::keys::{ssh_key, Error};
    // PuTTY's own format (.ppk) reports it in a way of its own, with a type that the library does not show
    let locked = |e: &Error| match e {
        Error::KeyIsEncrypted => true,
        Error::SshKey(ssh_key::Error::Ppk(e)) => format!("{e:?}") == "Encrypted",
        _ => false,
    };
    match russh::keys::load_secret_key(path, passphrase) {
        Ok(k) => Ok(k),
        Err(e) if locked(&e) => Err(CmdError::new("NEED_PASSPHRASE", format!("키 암호가 필요합니다: {}", path.display()))),
        Err(e) if passphrase.is_some() => Err(CmdError::new("NEED_PASSPHRASE", format!("키를 열 수 없습니다 (암호가 틀렸을 수 있음): {e}"))),
        Err(e) => Err(CmdError::new("KEY_ERROR", format!("키 파일을 읽을 수 없습니다: {}: {e}", path.display()))),
    }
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
        let key = match open_key(path, r.passphrase.as_deref()) {
            Ok(k) => k,
            Err(e) if explicit => {
                r.passphrase = None; // a wrong one must be re-asked, not cached
                return Err(e);
            }
            Err(_) => continue, // auto mode: silently skip encrypted default keys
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

/// What the user reads when a password was not stored. The reason follows.
pub const NOT_STORED: &str = "비밀번호를 저장하지 못했습니다";

/// From now on the database refuses to change a session, as on a full disk.
#[cfg(test)]
pub fn storing_passwords_fails(state: &AppState) {
    let db = rusqlite::Connection::open(state.store.data_dir.join("tac.db")).unwrap();
    db.execute_batch("CREATE TRIGGER full BEFORE UPDATE ON sessions BEGIN SELECT RAISE(FAIL, 'database or disk is full'); END").unwrap();
}

/// Persist a password the user typed with "save" checked. DPAPI only.
pub fn maybe_save_password(state: &AppState, r: &Resolved, req: &ConnectRequest) -> Option<String> {
    if !req.save_password {
        return None;
    }
    let pw = req.password.as_ref()?;
    let Some(id) = &r.session_id else {
        // the tab of a deleted session still offers to store it
        return req.session_id.as_ref().filter(|s| !s.is_empty()).map(|_| format!("{NOT_STORED}: 세션이 없습니다"));
    };
    match secret::protect_str(pw) {
        Ok(blob) => state.store.set_password_blob(id, Some(blob)).err().map(|e| format!("{NOT_STORED}: {e}")),
        Err(e) => Some(format!("{NOT_STORED}: {e}")),
    }
}

/// An error that comes after the login takes the warning of `maybe_save_password` along.
pub fn with_warning(error: String, warning: &Option<String>) -> String {
    match warning {
        Some(w) => format!("{error}. {w}"),
        None => error,
    }
}

/// Asks the server's `ls -ld` for the first 11 characters that it says about a path ("-rw-r-----+"), and `df` for the
/// kind of file system it is on ("ext4"), in a session next to whatever else the connection does.
///
/// The command is always the same, and the paths go to its input: somebody else may have chosen a name in them, and we
/// do not know which shell the account has, so no quoting is safe (cmd.exe, PowerShell and fish all differ from `sh`).
/// Every question has a number that nobody can guess, and only the line with that number is its answer: login scripts
/// may print something at any time, and a link can lead to a "path" of several lines.
/// A path is only sent once the command has answered to a first number. An account can have a program of its own in place
/// of every command, and a shell there would run whatever it reads.
/// BusyBox and Toybox do not show access control lists: there it says nothing.
/// The `df` of old Linux systems (CentOS 6) does not know `--output`. If nothing helps there it says "unknown": no word
/// at all would mean a system whose `ls` shows every list.
const LISTER: &str = r#"/bin/sh -c 'case "$(ls --help 2>&1)" in *[Bb]usy[Bb]ox*|*[Tt]oybox*) exit;; esac; s=$(uname -s 2>/dev/null); read -r n; echo "TAC $n"; while IFS= read -r n && IFS= read -r p; do a=$(ls -ld -- "$p" 2>/dev/null | head -n 1 | cut -c 1-11); t=$(df --output=fstype -- "$p" 2>/dev/null | tail -n 1); [ -n "$t" ] || case "$s" in Linux|"") t=$(df -PT -- "$p" 2>/dev/null | tail -n 1 | { read -r x y z; echo "${y:-unknown}"; });; esac; printf "\nTAC %s %s %s\n" "$n" "$a" "$t"; done'"#;
/// The answer may wait behind data of another transfer on a slow link.
const LISTER_LIMIT: Duration = Duration::from_secs(20);

type Question = (String, Vec<u8>, oneshot::Sender<String>);

#[derive(Default)]
pub enum Lister {
    #[default]
    NotStarted,
    Running(tokio::sync::mpsc::Sender<Question>),
    /// this account may not run commands, or there is no such `ls`
    None,
}

impl Lister {
    /// `None`: nobody can tell.
    pub async fn ask(&mut self, handle: &SshHandle, path: &str, charset: Charset) -> Option<String> {
        if path.contains(['\n', '\r', '\0']) {
            return None;
        }
        let path = charset.name(path)?.into_owned();
        if matches!(self, Lister::NotStarted) {
            *self = Lister::start(handle).await.unwrap_or(Lister::None);
        }
        let work = async {
            let Lister::Running(tx) = self else { return None };
            let (answer, got) = oneshot::channel();
            tx.send((uuid::Uuid::new_v4().simple().to_string(), path, answer)).await.ok()?;
            got.await.ok()
        };
        let answer = tokio::time::timeout(LISTER_LIMIT, work).await.ok().flatten();
        if answer.is_none() {
            *self = Lister::None;
        }
        answer
    }

    async fn start(handle: &SshHandle) -> Option<Lister> {
        let mut ch = tokio::time::timeout(LISTER_LIMIT, handle.channel_open_session()).await.ok()?.ok()?;
        let hello = async {
            ch.exec(true, LISTER).await.ok()?;
            greeted(&mut ch).await
        };
        if tokio::time::timeout(LISTER_LIMIT, hello).await.ok().flatten().is_none() {
            let _ = ch.close().await; // whatever runs there must not go on until the tab is closed
            return None;
        }
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tokio::spawn(answer_questions(ch, rx));
        Some(Lister::Running(tx))
    }
}

/// Waits until the command has shown that it runs.
async fn greeted(ch: &mut russh::Channel<client::Msg>) -> Option<()> {
    let n = uuid::Uuid::new_v4().simple().to_string();
    ch.data(format!("{n}\n").as_bytes()).await.ok()?;
    let mark = format!("TAC {n}\n");
    let mut out = Vec::new();
    loop {
        match ch.wait().await? {
            ChannelMsg::Data { data } => out.extend_from_slice(&data),
            ChannelMsg::Failure | ChannelMsg::Eof | ChannelMsg::Close => return None,
            _ => {}
        }
        if out.windows(mark.len()).any(|w| w == mark.as_bytes()) {
            return Some(());
        }
        if out.len() > 64 * 1024 {
            out.drain(..out.len() - mark.len());
        }
    }
}

/// Ends when the tab is closed or the command ends. Always reads what the command prints: if nobody did, the whole
/// connection would stand still after a while.
async fn answer_questions(ch: russh::Channel<client::Msg>, mut questions: tokio::sync::mpsc::Receiver<Question>) {
    let (mut read, write) = ch.split();
    let mut open: Option<(String, oneshot::Sender<String>)> = None;
    let mut buf = Vec::new();
    loop {
        tokio::select! {
            q = questions.recv() => {
                let Some((n, path, answer)) = q else { break };
                if write.data(&[n.as_bytes(), b"\n", &path, b"\n"].concat()[..]).await.is_err() {
                    break;
                }
                open = Some((format!("TAC {n} "), answer));
            }
            msg = read.wait() => match msg {
                Some(ChannelMsg::Data { data }) => {
                    buf.extend_from_slice(&data);
                    while let Some(end) = buf.iter().position(|c| *c == b'\n') {
                        let line: Vec<u8> = buf.drain(..=end).collect();
                        let line = String::from_utf8_lossy(&line[..end]);
                        if let Some((mark, answer)) = open.take_if(|(mark, _)| line.starts_with(mark.as_str())) {
                            let _ = answer.send(line[mark.len()..].to_string());
                        }
                    }
                    if buf.len() > 64 * 1024 {
                        buf.clear();
                    }
                }
                None | Some(ChannelMsg::Failure | ChannelMsg::Eof | ChannelMsg::Close) => break,
                _ => {}
            },
        }
    }
    let _ = write.close().await;
}

// ---------------------------------------------------------------- terminal panes

pub struct Pane {
    write: russh::ChannelWriteHalf<client::Msg>,
    handle: Arc<SshHandle>,
    /// number of the connection, given by the user interface: it counts what it has drawn for each of them
    attempt: u32,
    flow: Arc<Flow>,
    /// the user can change it while the connection is open
    charset: Arc<PMutex<Charset>>,
}

/// Output that is on its way to the screen. A server can send faster than a terminal can draw; without a limit
/// everything in between piles up in the memory. Above `MOST` TAC does not read on: then the server's own output waits,
/// as it would on a slow line.
#[derive(Default)]
struct Flow {
    undrawn: PMutex<usize>,
    /// something was drawn, or the tab is closed
    news: tokio::sync::Notify,
    closed: AtomicBool,
}

/// Enough for a fast link: what is drawn in about 50 ms.
const MOST: usize = 1024 * 1024;
/// The user interface tells in steps of 128 KB (`ACK_STEP` in terminal.ts); this has to be more.
const GO_ON: usize = MOST / 2;
/// What a message to the user interface costs besides its content. The user interface counts the same (`MESSAGE` in
/// terminal.ts). Otherwise a server that sends byte by byte could have a million messages waiting.
pub(crate) const MESSAGE: usize = 1024;
/// Output that comes in small parts right after each other is put together for this long. (Windows makes about 15 ms of it.)
const GATHER: Duration = Duration::from_millis(4);

impl Flow {
    fn drawn(&self, bytes: usize) {
        {
            let mut n = self.undrawn.lock();
            *n = n.saturating_sub(bytes);
        }
        self.news.notify_one();
    }

    /// Nobody looks at the output any more. While TAC does not read, russh cannot do anything else for this connection
    /// either, not even end it.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.news.notify_one();
    }

    fn full(&self) -> bool {
        *self.undrawn.lock() >= MOST
    }

    /// Waits until there is room again. `false`: the tab is closed.
    async fn room(&self, below: usize) -> bool {
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return false;
            }
            if *self.undrawn.lock() < below {
                return true;
            }
            self.news.notified().await;
        }
    }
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
    /// "utf-8" | "euc-kr"
    pub encoding: &'static str,
    pub warning: Option<String>,
}

pub async fn open_pane(
    state: &AppState,
    pane_id: String,
    attempt: u32,
    req: ConnectRequest,
    cols: u32,
    rows: u32,
    on_data: Channel<InvokeResponseBody>,
    on_event: Channel<PaneEvent>,
) -> CmdResult<OpenResult> {
    // a reconnect re-uses the pane id: drop any previous connection first
    if let Some(old) = state.panes.map.lock().remove(&pane_id) {
        old.flow.close();
        tokio::spawn(async move {
            let _ = old.handle.disconnect(Disconnect::ByApplication, "", "en").await;
        });
    }
    let request_id = new_request_id();
    let work = open_shell(state, &request_id, &req, cols, rows, on_event.clone());
    let keep = |(channel, handle, charset, result): (russh::Channel<client::Msg>, SshHandle, Charset, OpenResult)| {
        let (read, write) = channel.split();
        let (handle, flow, charset) = (Arc::new(handle), Arc::new(Flow::default()), Arc::new(PMutex::new(charset)));
        let pane = Arc::new(Pane { write, handle, attempt, flow, charset });
        state.panes.map.lock().insert(pane_id.clone(), pane.clone());
        (read, pane, result)
    };
    let opened = state.attempts.run(&pane_id, work, keep).await;
    if opened.is_err() {
        state.prompts.answer(&request_id, false); // a host-key question of a cancelled attempt is void
    }
    let (read, pane, result) = opened?;
    pump_output(state.panes_arc(), pane_id, read, &pane, on_data, on_event);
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
) -> CmdResult<(russh::Channel<client::Msg>, SshHandle, Charset, OpenResult)> {
    let resolved = resolve(state, req)?;
    let Connected { handle, resolved } = connect(state, resolved, Some(on_event), request_id.to_string()).await?;
    let warning = maybe_save_password(state, &resolved, req);
    let failed = |text: String| CmdError::new("CHANNEL_FAILED", with_warning(text, &warning));

    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| failed(format!("세션 채널을 열 수 없습니다: {e}")))?;
    channel
        .request_pty(true, "xterm-256color", cols.max(2), rows.max(2), 0, 0, &[])
        .await
        .map_err(|e| failed(format!("PTY 요청 실패: {e}")))?;
    if resolved.charset == Charset::Utf8 {
        let _ = channel.set_env(false, "LANG", "en_US.UTF-8").await; // most sshd ignore unless AcceptEnv
    }
    let _ = channel.set_env(false, "COLORTERM", "truecolor").await;
    channel
        .request_shell(true)
        .await
        .map_err(|e| failed(format!("셸 실행 실패: {e}")))?;

    let charset = resolved.charset;
    let result = OpenResult { host: resolved.host, port: resolved.port, username: resolved.username, encoding: charset.id(), warning };
    Ok((channel, handle, charset, result))
}

/// Forwards everything the shell prints to the UI until the connection ends.
fn pump_output(
    panes: Arc<Panes>,
    pid: String,
    mut read: russh::ChannelReadHalf,
    pane: &Pane,
    on_data: Channel<InvokeResponseBody>,
    on_event: Channel<PaneEvent>,
) {
    // not the pane itself: it holds the other half of the channel, and that has to go when the pane is closed
    let (handle, flow, charset) = (pane.handle.clone(), pane.flow.clone(), pane.charset.clone());
    let show = move |data: Vec<u8>, flow: &Flow| {
        *flow.undrawn.lock() += data.len() + MESSAGE;
        let _ = on_data.send(InvokeResponseBody::Raw(data));
    };
    tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut now = *charset.lock();
        let mut text = now.stream();
        let mut exit_status = None;
        let mut deadline: Option<tokio::time::Instant> = None;
        let mut shown: Option<tokio::time::Instant> = None;
        let reason;
        loop {
            // `buf` waits as well: that is no more than one part
            if flow.full() && !flow.room(GO_ON).await || flow.closed.load(Ordering::SeqCst) {
                reason = "세션이 종료되었습니다";
                break;
            }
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
                            let wanted = *charset.lock();
                            if wanted != now {
                                (now, text) = (wanted, wanted.stream());
                            }
                            let data = text.utf8(&data);
                            if data.is_empty() {
                                continue; // nothing at all, or the first half of a character
                            }
                            // Small chunks right after idle (typing echo) go out immediately;
                            // everything else is put together for a moment to keep the UI smooth.
                            let now = tokio::time::Instant::now();
                            if buf.is_empty() && data.len() < 1024 && shown.is_none_or(|at| now - at >= GATHER) {
                                show(data.into_owned(), &flow);
                                shown = Some(now);
                            } else {
                                buf.extend_from_slice(&data);
                                if buf.len() >= 256 * 1024 {
                                    show(std::mem::take(&mut buf), &flow);
                                    (deadline, shown) = (None, Some(now));
                                } else if deadline.is_none() {
                                    deadline = Some(now + GATHER);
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
                        show(std::mem::take(&mut buf), &flow);
                    }
                    (deadline, shown) = (None, Some(tokio::time::Instant::now()));
                }
            }
        }
        if !buf.is_empty() {
            show(buf, &flow);
        }
        drop(read); // whatever still comes is thrown away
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

pub async fn write_pane(state: &AppState, pane_id: &str, text: &str) -> CmdResult<()> {
    let pane = state.panes.get(pane_id)?;
    let bytes = { pane.charset.lock().typed(text) };
    pane.write
        .data(&bytes[..])
        .await
        .map_err(|e| CmdError::new("WRITE_FAILED", format!("전송 실패: {e}")))
}

pub fn set_charset(state: &AppState, pane_id: &str, charset: Charset) -> CmdResult<()> {
    *state.panes.get(pane_id)?.charset.lock() = charset;
    Ok(())
}

/// The user interface has drawn this much of what connection `attempt` sent.
pub fn drawn(state: &AppState, pane_id: &str, attempt: u32, bytes: usize) {
    if let Some(pane) = state.panes.map.lock().get(pane_id).filter(|p| p.attempt == attempt) {
        pane.flow.drawn(bytes);
    }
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
        p.flow.close();
        let _ = p.write.close().await;
        let _ = p.handle.disconnect(Disconnect::ByApplication, "", "en").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever goes wrong when a password is stored, the user hears about it: in the terminal and in SFTP (sftp.rs).
    #[test]
    fn a_password_that_was_not_stored_is_told() {
        let st = crate::e2e::state();
        let session = serde_json::json!({ "name": "s", "host": "h", "port": 22, "username": "u", "auth": "password", "group": "", "description": "" });
        let id = st.store.save_session(&serde_json::from_value(session).unwrap(), None, None).unwrap();
        let req: ConnectRequest = serde_json::from_value(serde_json::json!({ "sessionId": id, "password": "p", "savePassword": true })).unwrap();
        let r = resolve(&st, &req).unwrap();
        let told = |what: &str| {
            let w = maybe_save_password(&st, &r, &req).unwrap_or_default();
            assert!(w.contains(NOT_STORED), "{what}: {w:?}");
        };
        if cfg!(windows) {
            assert_eq!(maybe_save_password(&st, &r, &req), None);
        }
        st.store.delete_session(&id).unwrap();
        told("the session was deleted while TAC was connecting");
        let mut later = req.clone();
        (later.host, later.username) = ("h".into(), "u".into());
        let gone = resolve(&st, &later).unwrap();
        let w = maybe_save_password(&st, &gone, &later).unwrap_or_default();
        assert!(w.contains(NOT_STORED), "the session was deleted before, and its tab is still open: {w:?}");
        st.store.save_session(&serde_json::from_value(serde_json::json!({ "id": id, "name": "s", "host": "h", "port": 22, "username": "u", "auth": "password", "group": "", "description": "" })).unwrap(), None, None).unwrap();
        storing_passwords_fails(&st);
        told("the disk is full");
    }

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
            encoding: String::new(),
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
            encoding: None,
            session_encoding: None,
            save_password: false,
            allow_network_key: false,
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
    /// Sessions of PuTTY bring their keys along. (Example keys of the ssh-key library: everybody knows them.)
    #[test]
    fn keys_of_putty_are_opened_and_ask_for_their_passphrase() {
        const PLAIN: &str = "PuTTY-User-Key-File-3: ssh-ed25519\n\
            Encryption: none\n\
            Comment: user@example.com\n\
            Public-Lines: 2\n\
            AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XF\n\
            Sqti\n\
            Private-Lines: 1\n\
            AAAAILYGwiLRDBba4WxwpNRRc0cuxhfgXGVpINJuVsCPtZHt\n\
            Private-MAC: 94140d0344fad6aa1bf7b71e9c93db11ccac8a232f8a51e11c024869d608c82d\n";
        const LOCKED: &str = "PuTTY-User-Key-File-3: ssh-ed25519\n\
            Encryption: aes256-cbc\n\
            Comment: user@example.com\n\
            Public-Lines: 2\n\
            AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XF\n\
            Sqti\n\
            Key-Derivation: Argon2id\n\
            Argon2-Memory: 8192\n\
            Argon2-Passes: 34\n\
            Argon2-Parallelism: 1\n\
            Argon2-Salt: 63d1d43f7bf7700720496646a2f5ec17\n\
            Private-Lines: 1\n\
            DyWtExZ3dxFutnb12tIwXBC6kWdozrvP+r6faHKBGDb4+qEar9XBiC0BmGySMHUi\n\
            Private-MAC: 52fd00d4ef47ebc506e4e709486c0c6bc0606e24fe2c6cb1b3d168f4da238a66\n";
        let path = std::env::temp_dir().join(format!("tac-암호-{}.ppk", uuid::Uuid::new_v4()));
        let open = |text: &str, passphrase| {
            std::fs::write(&path, text.replace('\n', "\r\n")).unwrap();
            open_key(&path, passphrase).map(|k| k.algorithm().to_string()).map_err(|e| e.code)
        };
        assert_eq!(open(PLAIN, None).as_deref(), Ok("ssh-ed25519"));
        assert_eq!(open(LOCKED, None), Err("NEED_PASSPHRASE"));
        assert_eq!(open(LOCKED, Some("wrong")), Err("NEED_PASSPHRASE"));
        assert_eq!(open(LOCKED, Some("123")).as_deref(), Ok("ssh-ed25519"));
        assert_eq!(open("no key", None), Err("KEY_ERROR"), "whatever the name of the file is");
        std::fs::remove_file(path).ok();
    }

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
            encoding: None,
            session_encoding: None,
            save_password: false,
            allow_network_key: false,
        };
        st.creds.passphrases.lock().insert((cache_key("u", "h", 22), Some("a".into())), "for-a".into());
        assert_eq!(resolve(&st, &req("a")).unwrap().passphrase.as_deref(), Some("for-a"));
        assert_eq!(resolve(&st, &req("b")).unwrap().passphrase, None);
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;
    use crate::testserver::{self, TestServer};
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    /// The rest may be what the messages cost: how many there are depends on how the network cuts the output.
    const PLENTY: usize = MOST / 2;

    /// A terminal that draws only what the test lets it draw.
    struct Screen {
        st: Arc<AppState>,
        shown: Arc<PMutex<Vec<u8>>>,
        messages: Arc<AtomicUsize>,
        drawn: usize,
        attempt: u32,
    }

    impl Screen {
        async fn open(st: &Arc<AppState>, server: &TestServer, attempt: u32, encoding: &str) -> Self {
            let req = serde_json::json!({ "host": "127.0.0.1", "port": server.port, "username": "u", "auth": "password", "password": "p", "encoding": encoding });
            let shown = Arc::new(PMutex::new(Vec::new()));
            let messages = Arc::new(AtomicUsize::new(0));
            let (out, count, prompts) = (shown.clone(), messages.clone(), st.prompts.clone());
            let on_data = Channel::new(move |b| {
                if let InvokeResponseBody::Raw(v) = b {
                    assert!(!v.is_empty());
                    let mut out = out.lock();
                    out.extend_from_slice(&v);
                    count.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            });
            let on_event = Channel::new(move |b| {
                if let InvokeResponseBody::Json(s) = b {
                    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
                    if v["type"] == "hostKey" {
                        prompts.answer(v["requestId"].as_str().unwrap(), true);
                    }
                }
                Ok(())
            });
            open_pane(st, "p".into(), attempt, serde_json::from_value(req).unwrap(), 80, 24, on_data, on_event).await.unwrap();
            Self { st: st.clone(), shown, messages, drawn: 0, attempt }
        }
        fn len(&self) -> usize {
            self.shown.lock().len()
        }
        fn end(&self) -> String {
            let shown = self.shown.lock();
            String::from_utf8_lossy(&shown[shown.len().saturating_sub(100)..]).into_owned()
        }
        fn draw(&mut self) {
            let shown = self.shown.lock();
            drawn(&self.st, "p", self.attempt, shown.len() - self.drawn + self.messages.swap(0, Ordering::SeqCst) * MESSAGE);
            self.drawn = shown.len();
        }
        async fn typed(&self, s: &str) {
            write_pane(&self.st, "p", s).await.unwrap();
        }
        /// waits until nothing more comes
        async fn quiet(&self) -> usize {
            loop {
                let n = self.len();
                assert!(n < 100 * MOST, "this never ends, and all of it is in the memory");
                tokio::time::sleep(Duration::from_millis(400)).await;
                if n == self.len() {
                    return n;
                }
            }
        }
    }

    async fn soon(what: &str, mut is: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !is() {
            assert!(Instant::now() < end, "{what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn korean_on_a_server_with_euc_kr() {
        let (st, server) = (crate::e2e::state(), testserver::start(0).await);
        let screen = Screen::open(&st, &server, 1, "euc-kr").await;
        assert!(server.seen.env.lock().iter().all(|(name, _)| name != "LANG"), "UTF-8 is not what this server speaks");
        screen.typed("han\r").await;
        soon("the answer", || screen.end().ends_with("한글\r\n$ ")).await;
        screen.typed("ls 한글🐱\r").await;
        soon("what was typed", || server.seen.typed.lock().ends_with(b"ls \xc7\xd1\xb1\xdb_\r")).await;
        // the user finds out that it was UTF-8 after all, or the other way round
        soon("the prompt", || screen.end().ends_with("\r\n$ ")).await;
        set_charset(&st, "p", Charset::Utf8).unwrap();
        screen.typed("han\r").await;
        soon("the bytes as they are", || screen.shown.lock().ends_with(b"han\r\n\xc7\xd1\xb1\xdb\r\n$ ")).await;
        screen.typed("한").await;
        soon("UTF-8", || server.seen.typed.lock().ends_with("한".as_bytes())).await;
        close_pane(&st, "p").await;
        assert_eq!(set_charset(&st, "p", Charset::EucKr).unwrap_err().code, "NOT_CONNECTED");
        std::fs::remove_dir_all(&st.store.data_dir).ok();
    }

    /// Another key than last time, or no way to know: never without the user.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn another_host_key_is_never_taken_in_silence() {
        let (st, server) = (crate::e2e::state(), testserver::start(0).await);
        let open = |answer: Option<bool>| {
            let asked = Arc::new(PMutex::new(Vec::new()));
            let (prompts, log, st) = (st.prompts.clone(), asked.clone(), st.clone());
            let on_event = Channel::new(move |b| {
                if let InvokeResponseBody::Json(s) = b {
                    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
                    if v["type"] == "hostKey" {
                        log.lock().push(v["status"].as_str().unwrap().to_string());
                        prompts.answer(v["requestId"].as_str().unwrap(), answer.expect("nobody should be asked"));
                    }
                }
                Ok(())
            });
            let req = serde_json::json!({ "host": "127.0.0.1", "port": server.port, "username": "u", "auth": "password", "password": "p" });
            async move {
                let r = open_pane(&st, "p".into(), 1, serde_json::from_value(req).unwrap(), 80, 24, Channel::new(|_| Ok(())), on_event).await;
                close_pane(&st, "p").await;
                let asked = asked.lock().clone();
                (r.is_ok(), asked)
            }
        };
        assert_eq!(open(Some(true)).await, (true, vec!["new".into()]));
        assert_eq!(open(None).await, (true, vec![]));
        st.store.trust_host("127.0.0.1", server.port, "ssh-ed25519", "SHA256:other").unwrap();
        assert_eq!(open(Some(false)).await, (false, vec!["changed".into()]));
        assert_eq!(st.store.known_host("127.0.0.1", server.port).unwrap().unwrap().fingerprint, "SHA256:other");
        st.store.break_known_hosts();
        assert_eq!(open(None).await, (false, vec![]));
        std::fs::remove_dir_all(&st.store.data_dir).ok();
    }

    /// The limit is about messages as well: each one costs far more than the byte in it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn output_byte_by_byte_waits_for_the_screen_too() {
        let (st, server) = (crate::e2e::state(), testserver::start(0).await);
        let mut screen = Screen::open(&st, &server, 1, "").await;
        screen.typed("drip\r").await;
        let mut taken = 0;
        for _ in 0..3 {
            soon("the server has to wait", || {
                let before = std::mem::replace(&mut taken, server.seen.flooded.load(Ordering::SeqCst));
                std::thread::sleep(Duration::from_millis(300));
                taken > 0 && before == taken
            })
            .await;
            let n = screen.messages.load(Ordering::SeqCst);
            assert!(n <= MOST / MESSAGE + 1, "{n} messages are waiting to be drawn");
            screen.draw();
        }
        close_pane(&st, "p").await;
        soon("the connection goes away", || server.seen.open.load(Ordering::SeqCst) == 0).await;
        std::fs::remove_dir_all(&st.store.data_dir).ok();
    }

    /// Up to 1.3.0 TAC took everything that the server sent, as fast as it came, and the window had to keep what it
    /// could not draw yet.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn output_without_an_end_waits_for_the_screen() {
        let (st, server) = (crate::e2e::state(), testserver::start(0).await);
        let mut screen = Screen::open(&st, &server, 1, "").await;
        screen.typed("flood\r").await;
        soon("output", || screen.len() > PLENTY).await;
        let n = screen.quiet().await;
        assert!(n <= MOST + 512 * 1024, "{n} bytes are waiting to be drawn");
        let sent = server.seen.flooded.load(Ordering::SeqCst);
        assert!(sent < 64 * 1024 * 1024, "the server is not slowed down: {sent}");
        // another connection's drawing does not count
        drawn(&st, "p", 7, usize::MAX);
        assert_eq!(screen.quiet().await, n);
        // it goes on with the screen
        for _ in 0..100 {
            let n = screen.len();
            screen.draw();
            soon("more output", || screen.len() > n).await;
        }
        // Ctrl+C gets through while the screen goes on drawing, and what comes after it is there
        let s = st.clone();
        tokio::spawn(async move {
            for key in ["\x03", "done"] {
                write_pane(&s, "p", key).await.unwrap();
            }
        });
        let end = Instant::now() + Duration::from_secs(20);
        while !screen.end().ends_with("^C\r\n$ done") {
            assert!(Instant::now() < end, "Ctrl+C got lost: {:?}", screen.end());
            screen.draw();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        for _ in 0.."done".len() {
            screen.typed("\x7f").await; // comes back like everything else
        }
        screen.typed("\r").await;

        // While TAC does not read, russh cannot do anything for this connection. It ends all the same.
        screen.draw();
        screen.typed("flood\r").await;
        soon("output", || screen.len() > screen.drawn + PLENTY).await;
        screen.quiet().await;
        let screen = Screen::open(&st, &server, 2, "").await; // reconnect
        soon("the old connection goes away", || server.seen.open.load(Ordering::SeqCst) == 1).await;
        screen.typed("flood\r").await;
        soon("output", || screen.len() > PLENTY).await;
        screen.quiet().await;
        close_pane(&st, "p").await;
        soon("the connection goes away", || server.seen.open.load(Ordering::SeqCst) == 0).await;
        std::fs::remove_dir_all(&st.store.data_dir).ok();
    }
}

#[cfg(all(test, unix))]
mod lister_tests {
    use super::LISTER;
    use std::io::Write;
    use std::process::{Command, Stdio};

    /// The command itself, with the shell of this machine in place of the server's.
    #[test]
    fn every_question_gets_its_own_answer_whatever_the_names_are() {
        let dir = std::env::temp_dir().join(format!("tac-ls-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let names = ["plain", "it's; touch RAN; '", "$(touch RAN)", "back\\slash", " spaces "];
        for n in names {
            std::fs::write(dir.join(n), "").unwrap();
        }
        // looks like the answers to the next questions
        std::os::unix::fs::symlink("x\nTAC 1 -rw-rw-rw-+\nTAC 2 -rw-rw-rw-+", dir.join("trap")).unwrap();
        let mut child = Command::new("sh").arg("-c").arg(LISTER).current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut ask = String::from("hello\n0\ntrap\n");
        for (i, n) in names.iter().chain(&["missing"]).enumerate() {
            ask += &format!("{}\n{n}\n", i + 1);
        }
        child.stdin.take().unwrap().write_all(ask.as_bytes()).unwrap();
        let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
        let out = out.strip_prefix("TAC hello\n").expect("the greeting comes first");
        let lines: Vec<_> = out.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 7, "{out}");
        assert!(lines[0].starts_with("TAC 0 l"));
        for (i, l) in lines[1..6].iter().enumerate() {
            assert!(l.starts_with(&format!("TAC {} -rw", i + 1)) && !l.contains('+'), "{l}");
            let kind = &l["TAC 1 -rw-r--r-- ".len()..];
            assert!(!cfg!(target_os = "linux") || kind.trim().chars().all(|c| c.is_ascii_alphanumeric()) && !kind.trim().is_empty(), "{l}");
        }
        assert!(["TAC 6", "TAC 6  unknown"].contains(&lines[6].trim()), "{}", lines[6]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), names.len() + 1, "nothing ran");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Coreutils before 8.21 (CentOS 6) have a `df` without `--output`. No file system at all must not look like a system
    /// whose `ls` shows every list.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_old_df_still_tells_the_file_system() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("tac-df-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("f"), "").unwrap();
        let ask = |df: Option<&str>| {
            if let Some(df) = df {
                std::fs::write(dir.join("df"), format!("#!/bin/sh\n{df}\n")).unwrap();
                std::fs::set_permissions(dir.join("df"), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
            let mut child = Command::new("sh").arg("-c").arg(LISTER).env("PATH", path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(format!("hello\n1\n{}\n", dir.join("f").display()).as_bytes()).unwrap();
            let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
            let line = out.lines().find(|l| l.starts_with("TAC 1 ")).unwrap().to_string();
            line.rsplit(' ').next().unwrap().to_string()
        };
        let real = ask(None);
        assert!(!real.is_empty() && real != "unknown", "{real}");
        let old = r#"case "$*" in *--output*) echo "unrecognized option" >&2; exit 1;; esac; PATH=${PATH#*:}; exec df "$@""#;
        assert_eq!(ask(Some(old)), real);
        assert_eq!(ask(Some("exit 1")), "unknown");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
