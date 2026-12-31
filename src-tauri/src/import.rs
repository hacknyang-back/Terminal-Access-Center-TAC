//! Import existing sessions from Xshell (.xsh), PuTTY (registry) and OpenSSH config.
//!
//! Encrypted passwords stored by Xshell are deliberately NOT decrypted: the user re-enters them.

use crate::charset::Charset;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImportItem {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: String,
    pub key_path: Option<String>,
    pub group: String,
    /// "" (UTF-8) | "euc-kr"
    pub encoding: String,
    pub source: String,
    /// Things the user should know about this entry (unsupported directives, password not imported...)
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub items: Vec<ImportItem>,
    pub warnings: Vec<String>,
    pub source: String,
}

// ---------------------------------------------------------------- Xshell

pub fn default_xshell_dirs() -> Vec<PathBuf> {
    let mut out = vec![];
    if let Some(docs) = dirs::document_dir() {
        for v in ["8", "7", "6", "5"] {
            let p = docs.join("NetSarang Computer").join(v).join("Xshell").join("Sessions");
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out
}

pub fn decode_text(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(b).into_owned()
}

/// Minimal INI reader: returns (section, key, value) triples.
fn parse_ini(text: &str) -> Vec<(String, String, String)> {
    let mut sec = String::new();
    let mut out = vec![];
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with(';') || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            sec = l[1..l.len() - 1].to_string();
        } else if let Some((k, v)) = l.split_once('=') {
            out.push((sec.clone(), k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

pub fn parse_xsh(text: &str, name: &str, group: &str, source: &str) -> Result<ImportItem, String> {
    let kv = parse_ini(text);
    let get = |s: &str, k: &str| kv.iter().find(|(a, b, _)| a.eq_ignore_ascii_case(s) && b.eq_ignore_ascii_case(k)).map(|x| x.2.clone());
    let protocol = get("CONNECTION", "Protocol").unwrap_or_else(|| "SSH".into());
    if !protocol.eq_ignore_ascii_case("SSH") {
        return Err(format!("{name}: {protocol} 프로토콜은 지원하지 않습니다 (SSH만 지원)"));
    }
    let host = get("CONNECTION", "Host").unwrap_or_default();
    if host.is_empty() {
        return Err(format!("{name}: 호스트 정보가 없습니다"));
    }
    let port = get("CONNECTION", "Port").and_then(|p| p.parse().ok()).unwrap_or(22);
    let username = get("CONNECTION:AUTHENTICATION", "UserName").unwrap_or_default();
    let method = get("CONNECTION:AUTHENTICATION", "Method").unwrap_or_default();
    let user_key = get("CONNECTION:AUTHENTICATION", "UserKey").unwrap_or_default();
    let has_pw = get("CONNECTION:AUTHENTICATION", "Password").map(|p| !p.is_empty()).unwrap_or(false);
    let mut notes = vec![];
    // Xshell Method: 0=Password, 1=Public Key, 2=Keyboard Interactive, 3=GSSAPI ...
    let auth = if method == "1" { "key" } else { "password" };
    let mut key_path = None;
    if auth == "key" {
        if !user_key.is_empty() {
            notes.push(format!("Xshell 키 저장소의 키 \"{user_key}\"는 가져올 수 없습니다. 키 파일(.pem 등)을 지정해 주세요."));
        }
        key_path = None;
    }
    if method == "2" {
        notes.push("Keyboard-interactive는 비밀번호 방식으로 가져왔습니다".into());
    }
    if has_pw {
        notes.push("저장된 비밀번호는 가져오지 않습니다. 첫 접속 때 입력하세요.".into());
    }
    Ok(ImportItem {
        name: name.to_string(),
        host,
        port,
        username,
        auth: auth.into(),
        key_path,
        group: group.to_string(),
        encoding: String::new(),
        source: source.to_string(),
        notes,
    })
}

pub fn scan_xshell(root: &Path) -> ImportPreview {
    let mut items = vec![];
    let mut warnings = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            warnings.push(format!("폴더를 읽을 수 없습니다: {}", dir.display()));
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if !p.extension().map(|x| x.eq_ignore_ascii_case("xsh")).unwrap_or(false) {
                continue;
            }
            let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let group = p
                .parent()
                .and_then(|par| par.strip_prefix(root).ok())
                .map(|rel| rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/"))
                .unwrap_or_default();
            match std::fs::read(&p) {
                Ok(bytes) => match parse_xsh(&decode_text(&bytes), &name, &group, &p.to_string_lossy()) {
                    Ok(it) => items.push(it),
                    Err(w) => warnings.push(w),
                },
                Err(e) => warnings.push(format!("{}: {e}", p.display())),
            }
        }
    }
    items.sort_by(|a, b| (a.group.clone(), a.name.clone()).cmp(&(b.group.clone(), b.name.clone())));
    ImportPreview { items, warnings, source: root.to_string_lossy().into() }
}

// ---------------------------------------------------------------- OpenSSH

pub fn default_ssh_config() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".ssh").join("config")).filter(|p| p.is_file())
}

const UNSUPPORTED: &[&str] =
    &["proxyjump", "proxycommand", "include", "match", "localforward", "remoteforward", "dynamicforward", "certificatefile", "forwardagent"];

/// Splits a config line into keyword and arguments: `Key value`, `Key=value`, "quoted value", trailing # comment.
fn config_words(line: &str) -> Vec<String> {
    let mut words = vec![];
    let mut cur: Option<String> = None;
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.get_or_insert_with(String::new);
            }
            '#' if !quoted && cur.is_none() => break,
            // "=" separates only the keyword from its first argument
            c if !quoted && (c.is_whitespace() || (c == '=' && words.is_empty())) => words.extend(cur.take()),
            '=' if !quoted && words.len() == 1 && cur.is_none() => {}
            c => cur.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(cur);
    words
}

/// A path on another computer (`\\server\share`, `//server/share`), also behind `~/`, or one of Windows' special
/// spellings (`\\?\`, `\\.\`). Only opening such a path makes Windows log in to that computer with the user's account.
pub fn is_network_path(path: &str) -> bool {
    let p = path.trim();
    if p.starts_with(r"\??\") {
        return true;
    }
    let p = p.strip_prefix('~').and_then(|r| r.strip_prefix(['/', '\\'])).unwrap_or(p);
    let mut c = p.chars();
    matches!((c.next(), c.next()), (Some('/' | '\\'), Some('/' | '\\')))
}

/// OpenSSH host pattern: `*` any text, `?` any one character.
fn wildcard(pat: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star = None; // the last `*`, and how much of the text it stands for so far
    while t < text.len() {
        if pat.get(p) == Some(&'*') {
            star = Some((p, t));
            p += 1;
        } else if pat.get(p).is_some_and(|c| *c == '?' || *c == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((at, upto)) = star {
            // does not fit: let that star stand for one more character. Going back to earlier stars is never needed.
            star = Some((at, upto + 1));
            (p, t) = (at + 1, upto + 1);
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|c| *c == '*')
}

fn host_matches(patterns: &[String], alias: &str) -> bool {
    let chars = |s: &str| s.to_lowercase().chars().collect::<Vec<_>>();
    let hit = |p: &str| wildcard(&chars(p), &chars(alias));
    patterns.iter().any(|p| !p.starts_with('!') && hit(p)) && !patterns.iter().any(|p| p.strip_prefix('!').is_some_and(hit))
}

pub fn parse_ssh_config(text: &str, source: &str) -> ImportPreview {
    #[derive(Default)]
    struct Block {
        patterns: Vec<String>,
        hostname: Option<String>,
        user: Option<String>,
        port: Option<u16>,
        identity: Option<String>,
        notes: Vec<String>,
    }
    // options before the first Host line apply to every host
    let mut blocks: Vec<Block> = vec![Block { patterns: vec!["*".into()], ..Default::default() }];
    let mut warnings = vec![];
    let mut in_match = false;
    for raw in text.lines() {
        let mut words = config_words(raw).into_iter();
        let Some(k) = words.next().map(|k| k.to_lowercase()) else { continue };
        let args: Vec<String> = words.collect();
        let v = args.join(" ");
        match k.as_str() {
            "host" => {
                in_match = false;
                blocks.push(Block { patterns: args, ..Default::default() });
            }
            "match" => {
                in_match = true;
                warnings.push(format!("Match 블록은 지원하지 않아 무시했습니다: {v}"));
            }
            "include" => warnings.push(format!("Include는 지원하지 않아 무시했습니다: {v}")),
            _ if in_match => {}
            _ => {
                let b = blocks.last_mut().expect("there is always the global block");
                let first = args.into_iter().next().filter(|a| !a.is_empty());
                // as in OpenSSH, the first value given for an option wins
                match k.as_str() {
                    "hostname" => b.hostname = b.hostname.take().or(first),
                    "user" => b.user = b.user.take().or(first),
                    "port" => b.port = b.port.or(first.and_then(|p| p.parse().ok())),
                    "identityfile" => b.identity = b.identity.take().or(first.filter(|f| !f.eq_ignore_ascii_case("none"))),
                    other if UNSUPPORTED.contains(&other) => b.notes.push(format!("{k} 미지원 (무시됨)")),
                    _ => {}
                }
            }
        }
    }
    let mut items: Vec<ImportItem> = vec![];
    for b in &blocks {
        for pat in &b.patterns {
            if pat.contains('*') || pat.contains('?') || pat.starts_with('!') {
                continue; // wildcard defaults, not a concrete host
            }
            if items.iter().any(|i| i.name == *pat) {
                continue; // the same alias in a second Host block: its options are already merged below
            }
            // every block that matches this alias contributes, in file order ("Host *" usually holds the defaults)
            let hits: Vec<&Block> = blocks.iter().filter(|b| host_matches(&b.patterns, pat)).collect();
            let host = hits.iter().find_map(|b| b.hostname.clone()).unwrap_or_else(|| pat.clone());
            if host.contains('%') {
                warnings.push(format!("{pat}: HostName의 % 토큰은 지원하지 않아 건너뛰었습니다"));
                continue;
            }
            let mut notes: Vec<String> = hits.iter().flat_map(|b| b.notes.clone()).collect();
            let username = hits.iter().find_map(|b| b.user.clone()).unwrap_or_default();
            if username.is_empty() {
                notes.push("User가 없어 접속 시 입력이 필요합니다".into());
            }
            let mut identity = hits.iter().find_map(|b| b.identity.clone());
            if let Some(p) = identity.take_if(|p| is_network_path(p)) {
                notes.push(format!("다른 컴퓨터에 있는 키 파일은 가져오지 않습니다: {p}. 필요하면 세션 편집에서 직접 지정하세요"));
            }
            items.push(ImportItem {
                name: pat.clone(),
                host,
                port: hits.iter().find_map(|b| b.port).unwrap_or(22),
                username,
                auth: if identity.is_some() { "key".into() } else { "password".into() },
                key_path: identity,
                group: "OpenSSH".into(),
                encoding: String::new(),
                source: source.into(),
                notes,
            });
        }
    }
    ImportPreview { items, warnings, source: source.into() }
}

// ---------------------------------------------------------------- PuTTY

/// PuTTY writes the names of its sessions with "%20" and the like, in the character set of this Windows.
fn putty_name(key: &str) -> String {
    let mut out = Vec::with_capacity(key.len());
    let mut rest = key;
    while let Some(c) = rest.chars().next() {
        let code = rest.strip_prefix('%').and_then(|r| r.get(..2)).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
        if let Some(byte) = code.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            out.push(byte);
            rest = &rest[3..];
        } else {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            rest = &rest[c.len_utf8()..];
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| Charset::EucKr.text(e.as_bytes()))
}

/// One session of PuTTY. `text` and `number` look up its settings (empty / 0 if there is none).
/// `None`: not a session but PuTTY's template for new ones.
fn parse_putty(key: &str, text: impl Fn(&str) -> String, number: impl Fn(&str) -> u32) -> Option<Result<ImportItem, String>> {
    let name = putty_name(key);
    if name == "Default Settings" {
        return None;
    }
    let protocol = text("Protocol");
    if !protocol.is_empty() && !protocol.eq_ignore_ascii_case("ssh") {
        return Some(Err(format!("{name}: {protocol} 프로토콜은 지원하지 않습니다 (SSH만 지원)")));
    }
    let mut notes = vec![];
    // PuTTY takes "user@host" as the host too, and then this user is the one that counts
    let typed = text("HostName");
    let (user, host) = match typed.trim().rsplit_once('@') {
        Some((user, host)) => (user.trim().to_string(), host.trim().to_string()),
        None => (text("UserName").trim().to_string(), typed.trim().to_string()),
    };
    if host.is_empty() {
        return Some(Err(format!("{name}: 호스트 정보가 없습니다")));
    }
    // "user:password@host" does not work in PuTTY, but some people write it down that way
    let username = user.split(':').next().unwrap_or_default().to_string();
    if username != user {
        notes.push("사용자 이름에 비밀번호로 보이는 내용이 붙어 있어 이름만 가져왔습니다".into());
    }
    if username.is_empty() {
        notes.push("사용자 이름이 없어 접속 시 입력이 필요합니다".into());
    }
    let mut key_path = Some(text("PublicKeyFile")).filter(|p| !p.trim().is_empty());
    if let Some(p) = key_path.take_if(|p| is_network_path(p)) {
        notes.push(format!("다른 컴퓨터에 있는 키 파일은 가져오지 않습니다: {p}. 필요하면 세션 편집에서 직접 지정하세요"));
    }
    let set = text("LineCodePage");
    let mut encoding = String::new();
    if set.contains("949") || set.to_lowercase().contains("euc-kr") {
        encoding = "euc-kr".into();
        notes.push("문자 인코딩: EUC-KR".into());
    } else if !set.to_lowercase().starts_with("utf-8") {
        // empty: older versions of PuTTY take what Windows uses, which is EUC-KR on a Korean PC
        let what = if set.is_empty() { "문자 집합이 정해져 있지 않아".into() } else { format!("문자 집합 \"{set}\" 대신") };
        notes.push(format!("{what} UTF-8로 가져왔습니다. 한글이 깨지면 세션 편집에서 EUC-KR로 바꾸세요"));
    }
    if number("ProxyMethod") != 0 {
        notes.push("프록시 설정은 지원하지 않습니다 (무시됨)".into());
    }
    if !text("PortForwardings").is_empty() {
        notes.push("포트 포워딩은 지원하지 않습니다 (무시됨)".into());
    }
    if !text("RemoteCommand").is_empty() {
        notes.push("접속할 때 실행하는 명령은 지원하지 않습니다 (무시됨)".into());
    }
    Some(Ok(ImportItem {
        name,
        host,
        port: u16::try_from(number("PortNumber")).ok().filter(|p| *p != 0).unwrap_or(22),
        username,
        auth: if key_path.is_some() { "key".into() } else { "password".into() },
        key_path,
        group: "PuTTY".into(),
        encoding,
        source: "PuTTY".into(),
        notes,
    }))
}

/// `None`: there are no sessions of PuTTY on this PC.
#[cfg(not(windows))]
pub fn scan_putty() -> Option<ImportPreview> {
    None
}
#[cfg(windows)]
pub fn scan_putty() -> Option<ImportPreview> {
    let root = registry::Key::current_user().open(r"Software\SimonTatham\PuTTY\Sessions")?;
    Some(putty_sessions(&root))
}
#[cfg(windows)]
fn putty_sessions(root: &registry::Key) -> ImportPreview {
    let (mut items, mut warnings) = (vec![], vec![]);
    for key in root.names() {
        let Some(s) = root.open(&key) else {
            warnings.push(format!("{}: 읽을 수 없습니다", putty_name(&key)));
            continue;
        };
        match parse_putty(&key, |v| s.text(v).unwrap_or_default(), |v| s.number(v).unwrap_or_default()) {
            Some(Ok(it)) => items.push(it),
            Some(Err(w)) => warnings.push(w),
            None => {}
        }
    }
    items.sort_by_key(|i| i.name.to_lowercase());
    ImportPreview { items, warnings, source: "PuTTY".into() }
}

/// Reads the registry. There is nothing here that could write to it.
#[cfg(windows)]
mod registry {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;

    pub struct Key(pub HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) }; // does nothing for HKEY_CURRENT_USER
        }
    }

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    impl Key {
        pub fn current_user() -> Key {
            Key(HKEY_CURRENT_USER)
        }

        pub fn open(&self, path: &str) -> Option<Key> {
            let mut key = null_mut();
            let r = unsafe { RegOpenKeyExW(self.0, wide(path).as_ptr(), 0, KEY_READ, &mut key) };
            (r == ERROR_SUCCESS).then_some(Key(key))
        }

        /// the keys below this one
        pub fn names(&self) -> Vec<String> {
            let mut out = vec![];
            loop {
                let mut name = [0u16; 256]; // Windows allows 255
                let mut len = name.len() as u32;
                let r = unsafe { RegEnumKeyExW(self.0, out.len() as u32, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut()) };
                if r != ERROR_SUCCESS {
                    return out;
                }
                out.push(String::from_utf16_lossy(&name[..len as usize]));
            }
        }

        pub fn text(&self, value: &str) -> Option<String> {
            let mut buf = vec![0u16; 32 * 1024]; // more than any path, host or list of forwarded ports
            let mut bytes = (buf.len() * 2) as u32;
            let r = unsafe { RegGetValueW(self.0, null(), wide(value).as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut bytes) };
            if r != ERROR_SUCCESS {
                return None;
            }
            buf.truncate(bytes as usize / 2);
            let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..end]))
        }

        pub fn number(&self, value: &str) -> Option<u32> {
            let (mut n, mut bytes) = (0u32, 4u32);
            let r = unsafe { RegGetValueW(self.0, null(), wide(value).as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut n as *mut u32).cast(), &mut bytes) };
            (r == ERROR_SUCCESS).then_some(n)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn putty(key: &str, values: &[(&str, &str)]) -> Option<Result<ImportItem, String>> {
        let get = |v: &str| values.iter().find(|(k, _)| *k == v).map(|(_, x)| x.to_string()).unwrap_or_default();
        parse_putty(key, get, |v| get(v).parse().unwrap_or(0))
    }

    #[test]
    fn putty_sessions_are_read() {
        let it = putty(
            "%EC%9B%B9%20%EC%84%9C%EB%B2%84",
            &[
                ("HostName", "10.0.0.5"),
                ("PortNumber", "2222"),
                ("Protocol", "ssh"),
                ("UserName", "moon"),
                ("PublicKeyFile", r"C:\keys\lab.ppk"),
                ("LineCodePage", "UTF-8"),
            ],
        );
        let it = it.unwrap().unwrap();
        assert_eq!((it.name.as_str(), it.host.as_str(), it.port, it.username.as_str()), ("웹 서버", "10.0.0.5", 2222, "moon"));
        assert_eq!((it.auth.as_str(), it.key_path.as_deref(), it.encoding.as_str()), ("key", Some(r"C:\keys\lab.ppk"), ""));
        assert!(it.notes.is_empty(), "{:?}", it.notes);

        // the user can be part of the host; the character set of older Korean servers
        let it = putty("old", &[("HostName", "root@lab@h"), ("UserName", "other"), ("LineCodePage", "CP949"), ("ProxyMethod", "3")]).unwrap().unwrap();
        assert_eq!((it.host.as_str(), it.username.as_str(), it.port, it.auth.as_str(), it.encoding.as_str()), ("h", "root@lab", 22, "password", "euc-kr"));
        assert!(it.notes.iter().any(|n| n.contains("프록시")));

        let it = putty("x", &[("HostName", "root:secret@h"), ("LineCodePage", "Win1252 (Western)")]).unwrap().unwrap();
        assert_eq!((it.username.as_str(), it.encoding.as_str()), ("root", ""));
        assert!(putty("y", &[("HostName", "h")]).unwrap().unwrap().notes.iter().any(|n| n.contains("정해져 있지 않아")));
        assert!(it.notes.iter().any(|n| n.contains("Win1252")) && !format!("{it:?}").contains("secret"), "{it:?}");
    }

    #[test]
    fn what_is_no_ssh_session_of_putty_is_left_out() {
        assert!(putty("Default%20Settings", &[("HostName", "h")]).is_none());
        assert!(putty("t", &[("HostName", "h"), ("Protocol", "telnet")]).unwrap().unwrap_err().contains("telnet"));
        assert!(putty("e", &[("Protocol", "ssh")]).unwrap().unwrap_err().starts_with("e: "));
        // opening it would log in to that computer
        let it = putty("n", &[("HostName", "h"), ("PublicKeyFile", r"\\evil\s\id.ppk")]).unwrap().unwrap();
        assert_eq!((it.key_path, it.auth.as_str()), (None, "password"));
        assert!(it.notes.iter().any(|n| n.contains("다른 컴퓨터")));
    }

    #[test]
    fn names_as_putty_writes_them() {
        for (key, name) in [
            ("a%20b", "a b"),
            ("100%25", "100%"),
            ("%C7%D1%B1%DB", "한글"),
            ("%2", "%2"),
            ("%zz", "%zz"),
            ("%한글", "%한글"),
            ("%", "%"),
            ("한%20글", "한 글"),
            ("%2Ehidden", ".hidden"),
        ] {
            assert_eq!(putty_name(key), name, "{key}");
        }
    }

    /// The real functions of Windows, on a registry file of the test: the one of the user is not touched.
    #[cfg(windows)]
    #[test]
    fn putty_sessions_from_a_registry() {
        use registry::{wide, Key};
        use windows_sys::Win32::System::Registry::*;
        let file = std::env::temp_dir().join(format!("tac-test-{}.hiv", uuid::Uuid::new_v4()));
        let mut root = std::ptr::null_mut();
        let r = unsafe { RegLoadAppKeyW(wide(&file.to_string_lossy()).as_ptr(), &mut root, KEY_ALL_ACCESS, 0, 0) };
        assert_eq!(r, 0);
        let root = Key(root);
        let set = |key: &str, name: &str, kind: u32, data: &[u8]| {
            let r = unsafe { RegSetKeyValueW(root.0, wide(key).as_ptr(), wide(name).as_ptr(), kind, data.as_ptr().cast(), data.len() as u32) };
            assert_eq!(r, 0);
        };
        let text = |key: &str, name: &str, v: &str| set(key, name, REG_SZ, &wide(v).iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<_>>());
        for i in 0..20 {
            text(&format!("lab%20{i:02}"), "HostName", &format!("10.0.0.{i}"));
        }
        text("lab%2007", "UserName", "사용자");
        set("lab%2007", "PortNumber", REG_DWORD, &2222u32.to_le_bytes());
        set("lab%2008", "PortNumber", REG_SZ, &wide("22").iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<_>>()); // not a number
        text("lab%2009", "HostName", &"x".repeat(100_000));
        text("Default%20Settings", "HostName", "h");
        let p = putty_sessions(&root);
        assert_eq!(p.items.len(), 19);
        let it = p.items.iter().find(|i| i.name == "lab 07").unwrap();
        assert_eq!((it.host.as_str(), it.port, it.username.as_str()), ("10.0.0.7", 2222, "사용자"));
        assert_eq!(p.items.iter().find(|i| i.name == "lab 08").unwrap().port, 22);
        assert_eq!(p.warnings, ["lab 09: 호스트 정보가 없습니다"]);
        drop(root);
        for ext in ["", ".LOG1", ".LOG2"] {
            std::fs::remove_file(format!("{}{ext}", file.display())).ok();
        }
    }

    #[test]
    fn key_files_on_other_computers_are_not_imported() {
        for p in [r"\\evil\s\id", "//evil/s/id", r"\/evil\s\id", r"~/\\evil\s\id", r"~\//evil/s/id", r"\\?\UNC\evil\s\id", r"\\.\pipe\x", r"\??\UNC\evil\s\id"]
        {
            assert!(is_network_path(p), "{p}");
            let it = parse_ssh_config(&format!("Host a\n IdentityFile \"{p}\"\n"), "x").items.remove(0);
            assert_eq!((it.key_path, it.auth.as_str()), (None, "password"), "{p}");
            assert!(it.notes.iter().any(|n| n.contains("다른 컴퓨터")), "{:?}", it.notes);
        }
        for p in ["~/.ssh/id", r"C:\keys\id", "/home/u/id", "id", "~", ""] {
            assert!(!is_network_path(p), "{p}");
        }
    }

    #[test]
    fn a_pattern_full_of_stars_does_not_hang_the_import() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        let t = std::time::Instant::now();
        assert!(!wildcard(&c(&format!("{}b", "*a".repeat(30))), &c(&"a".repeat(60))));
        assert!(t.elapsed() < std::time::Duration::from_millis(100), "{:?}", t.elapsed());
        for (p, s, hit) in [
            ("*", "", true),
            ("a*b*c", "aXbXbc", true),
            ("a*b*c", "aXbX", false),
            ("?", "", false),
            ("web-??", "web-01", true),
            ("**x", "x", true),
            ("", "", true),
            ("a", "ab", false),
        ] {
            assert_eq!(wildcard(&c(p), &c(s)), hit, "{p} {s}");
        }
    }

    #[test]
    fn xsh_utf16() {
        let ini = "[CONNECTION]\r\nHost=192.168.56.10\r\nPort=2222\r\nProtocol=SSH\r\n[CONNECTION:AUTHENTICATION]\r\nUserName=moon\r\nMethod=0\r\nPassword=abcdEncrypted==\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        for u in ini.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let it = parse_xsh(&decode_text(&bytes), "웹서버", "Lab/VM", "x").unwrap();
        assert_eq!(it.host, "192.168.56.10");
        assert_eq!(it.port, 2222);
        assert_eq!(it.username, "moon");
        assert_eq!(it.auth, "password");
        assert_eq!(it.group, "Lab/VM");
        assert!(it.notes.iter().any(|n| n.contains("비밀번호는 가져오지")));
    }

    #[test]
    fn xsh_non_ssh_rejected() {
        assert!(parse_xsh("[CONNECTION]\nHost=a\nProtocol=TELNET\n", "t", "", "x").is_err());
    }

    #[test]
    fn ssh_config() {
        let cfg = "Host *\n  ServerAliveInterval 30\n\nHost web db\n  HostName 10.0.0.5\n  User ubuntu\n  Port 2200\n  IdentityFile ~/.ssh/id_ed25519\n  ProxyJump bastion\n\nHost bastion\n  HostName bastion.example.com\nInclude conf.d/*\nMatch host foo\n  User x\n";
        let p = parse_ssh_config(cfg, "cfg");
        assert_eq!(p.items.len(), 3);
        let web = &p.items[0];
        assert_eq!((web.name.as_str(), web.host.as_str(), web.port), ("web", "10.0.0.5", 2200));
        assert_eq!(web.auth, "key");
        assert!(web.notes.iter().any(|n| n.contains("proxyjump")));
        assert!(p.warnings.iter().any(|w| w.contains("Include")));
        assert!(p.warnings.iter().any(|w| w.contains("Match")));
        assert_eq!(p.items[2].host, "bastion.example.com");
    }

    #[test]
    fn ssh_config_comments_quotes_and_equals() {
        let cfg = "Host web # production\n  HostName = 10.0.0.2 # web\n  User=\"deploy\"\n  IdentityFile \"~/my keys/id\"\n";
        let p = parse_ssh_config(cfg, "cfg");
        assert_eq!(p.items.len(), 1);
        let w = &p.items[0];
        assert_eq!((w.name.as_str(), w.host.as_str(), w.username.as_str()), ("web", "10.0.0.2", "deploy"));
        assert_eq!(w.key_path.as_deref(), Some("~/my keys/id"));
    }

    #[test]
    fn ssh_config_defaults_apply_like_openssh() {
        let cfg = "Host web\n  HostName 10.0.0.5\n  Port 2200\n  Port 1\nHost db !web\n  HostName 10.0.0.6\n  User postgres\nHost *\n  User ubuntu\n  Port 2222\n  IdentityFile ~/.ssh/lab\n";
        let p = parse_ssh_config(cfg, "cfg");
        let get = |n: &str| p.items.iter().find(|i| i.name == n).unwrap();
        assert_eq!((get("web").username.as_str(), get("web").port, get("web").auth.as_str()), ("ubuntu", 2200, "key"));
        assert_eq!((get("db").username.as_str(), get("db").port), ("postgres", 2222));
        assert_eq!(p.items.len(), 2);
    }
}
