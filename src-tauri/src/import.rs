//! Import existing sessions from Xshell (.xsh) and OpenSSH config.
//!
//! Encrypted passwords stored by Xshell are deliberately NOT decrypted: the user re-enters them.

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
    let get = |s: &str, k: &str| {
        kv.iter().find(|(a, b, _)| a.eq_ignore_ascii_case(s) && b.eq_ignore_ascii_case(k)).map(|x| x.2.clone())
    };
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

const UNSUPPORTED: &[&str] = &[
    "proxyjump",
    "proxycommand",
    "include",
    "match",
    "localforward",
    "remoteforward",
    "dynamicforward",
    "certificatefile",
    "forwardagent",
];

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_files_on_other_computers_are_not_imported() {
        for p in [r"\\evil\s\id", "//evil/s/id", r"\/evil\s\id", r"~/\\evil\s\id", r"~\//evil/s/id", r"\\?\UNC\evil\s\id", r"\\.\pipe\x", r"\??\UNC\evil\s\id"] {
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
        for (p, s, hit) in [("*", "", true), ("a*b*c", "aXbXbc", true), ("a*b*c", "aXbX", false), ("?", "", false), ("web-??", "web-01", true), ("**x", "x", true), ("", "", true), ("a", "ab", false)] {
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
