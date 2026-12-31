//! A small SSH server inside the tests, for what only shows with a whole connection. It listens on this PC only, and
//! only while a test runs. The account is u / p.
//!
//! Its "shell" knows a few words: `flood` (output without an end, until Ctrl+C), `drip` (the same byte by byte), `han`
//! (Korean in EUC-KR), `exit`.
//! Everything else comes back as it was typed.

use parking_lot::Mutex;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::server::{Auth, ChannelOpenHandle, Handler, Msg, Session};
use russh::{Channel, ChannelId, ChannelMsg};
use russh_sftp::protocol::{File, Name, SftpString, StatusCode};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub struct Seen {
    /// bytes of `flood` or `drip` that the connection took
    pub flooded: AtomicUsize,
    /// everything that was typed
    pub typed: Mutex<Vec<u8>>,
    /// connections that are open now
    pub open: AtomicUsize,
    /// variables that the client set
    pub env: Mutex<Vec<(String, String)>>,
    /// Close the transport during the next password exchange, before sending a reply.
    pub drop_login: AtomicBool,
    /// refuses SFTP
    pub no_sftp: AtomicBool,
    /// the files that it has (default: none, it only says where the user starts)
    pub files: Mutex<Option<Arc<Mutex<crate::chaos::World>>>>,
}

pub struct TestServer {
    pub port: u16,
    pub seen: Arc<Seen>,
    listening: tokio::task::JoinHandle<()>,
}
/// Otherwise each of them keeps its port to the end, and after some thousands there is none left.
impl Drop for TestServer {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

pub async fn start(port: u16) -> TestServer {
    let key = Ed25519Keypair::from_seed(uuid::Uuid::new_v4().simple().to_string().as_bytes().try_into().unwrap());
    let config = Arc::new(russh::server::Config { keys: vec![key.into()], ..Default::default() });
    let socket = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let seen = Arc::new(Seen::default());
    let s = seen.clone();
    let listening = tokio::spawn(async move {
        while let Ok((tcp, _)) = socket.accept().await {
            let (config, seen) = (config.clone(), s.clone());
            tokio::spawn(async move {
                seen.open.fetch_add(1, Ordering::SeqCst);
                if let Ok(session) = russh::server::run_stream(config, tcp, Client { seen: seen.clone(), channel: None }).await {
                    let _ = session.await;
                }
                seen.open.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    TestServer { port, seen, listening }
}

struct Client {
    seen: Arc<Seen>,
    channel: Option<Channel<Msg>>,
}

impl Handler for Client {
    type Error = russh::Error;
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.seen.drop_login.swap(false, Ordering::SeqCst) {
            return Err(russh::Error::Disconnect);
        }
        Ok(if (user, password) == ("u", "p") { Auth::Accept } else { Auth::reject() })
    }
    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }
    async fn env_request(&mut self, _: ChannelId, name: &str, value: &str, _: &mut Session) -> Result<(), Self::Error> {
        self.seen.env.lock().push((name.into(), value.into()));
        Ok(())
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        s.channel_success(id)
    }
    /// No commands here: whether a file has an access control list, nobody can tell. Said at once, or TAC waits for 20 s.
    async fn exec_request(&mut self, id: ChannelId, _: &[u8], s: &mut Session) -> Result<(), Self::Error> {
        s.channel_failure(id)?;
        s.close(id)
    }
    async fn subsystem_request(&mut self, id: ChannelId, name: &str, s: &mut Session) -> Result<(), Self::Error> {
        if self.seen.no_sftp.load(Ordering::SeqCst) || name != "sftp" {
            return s.channel_failure(id); // and the channel stays open, which is the harder case for TAC
        }
        s.channel_success(id)?;
        if let Some(ch) = self.channel.take() {
            let files = self.seen.files.lock().clone();
            match files {
                Some(files) => russh_sftp::server::run(ch.into_stream(), crate::chaos::Fs::new(files)).await,
                None => russh_sftp::server::run(ch.into_stream(), Home).await,
            }
        }
        Ok(())
    }
    async fn shell_request(&mut self, id: ChannelId, s: &mut Session) -> Result<(), Self::Error> {
        s.channel_success(id)?;
        if let Some(ch) = self.channel.take() {
            tokio::spawn(shell(ch, self.seen.clone()));
        }
        Ok(())
    }
}

/// Only says where the user starts: enough to open an SFTP tab.
struct Home;

impl russh_sftp::server::Handler for Home {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn realpath(&mut self, id: u32, _: SftpString) -> Result<Name, StatusCode> {
        Ok(Name { id, files: vec![File::dummy("/home/u")] })
    }
}

async fn shell(ch: Channel<Msg>, seen: Arc<Seen>) {
    let (mut read, write) = ch.split();
    let write = Arc::new(write);
    let mut flood: Option<(Arc<AtomicBool>, tokio::task::JoinHandle<()>)> = None;
    let mut line = Vec::new();
    let _ = write.data(&b"$ "[..]).await;
    while let Some(msg) = read.wait().await {
        let ChannelMsg::Data { data } = msg else { continue };
        seen.typed.lock().extend_from_slice(&data);
        for c in data.iter().copied() {
            match c {
                3 => {
                    if let Some((stop, task)) = flood.take() {
                        stop.store(true, Ordering::SeqCst);
                        let _ = task.await;
                    }
                    let _ = write.data(&b"^C\r\n$ "[..]).await;
                }
                b'\r' => {
                    let _ = write.data(&b"\r\n"[..]).await;
                    match &std::mem::take(&mut line)[..] {
                        word @ (b"flood" | b"drip" | b"yes 0123456789") => {
                            let text = b"\x1b[33m0123456789 abcdefghijklmnopqrstuvwxyz\x1b[0m\r\n".repeat(600);
                            let part = match word {
                                b"drip" => vec![b'.'],
                                b"yes 0123456789" => b"0123456789\r\n".repeat(2000),
                                _ => text,
                            };
                            let stop = Arc::new(AtomicBool::new(false));
                            let (stopped, write, seen) = (stop.clone(), write.clone(), seen.clone());
                            let task = tokio::spawn(async move {
                                while !stopped.load(Ordering::SeqCst) && write.data(&part[..]).await.is_ok() {
                                    seen.flooded.fetch_add(part.len(), Ordering::SeqCst);
                                }
                            });
                            flood = Some((stop, task));
                        }
                        b"han" => drop(write.data(&b"\xc7\xd1\xb1\xdb\r\n$ "[..]).await),
                        b"exit" => {
                            let _ = write.exit_status(0).await;
                            let _ = write.close().await;
                            return;
                        }
                        _ => drop(write.data(&b"$ "[..]).await),
                    }
                }
                0x7f => drop(line.pop()),
                c => {
                    line.push(c);
                    let _ = write.data(&[c][..]).await;
                }
            }
        }
    }
}
