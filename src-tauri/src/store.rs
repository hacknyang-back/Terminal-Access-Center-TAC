//! Local storage (SQLite). No network, no cloud.
//!
//! Secrets are stored only as DPAPI blobs and are never returned to the frontend:
//! `SessionInfo` carries `has_password` / `has_passphrase` flags instead.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    /// "password" | "key"
    pub auth: String,
    pub key_path: Option<String>,
    pub group: String,
    pub description: String,
    /// "" (UTF-8) | "euc-kr"
    #[serde(default)]
    pub encoding: String,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub has_passphrase: bool,
}

/// What the frontend sends when saving a session. Secrets travel one way only (UI -> core).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInput {
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: String,
    pub key_path: Option<String>,
    pub group: String,
    pub description: String,
    #[serde(default)]
    pub encoding: String,
    /// None = keep existing, Some("") = clear, Some(x) = store x
    pub password: Option<String>,
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownHost {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
}

pub struct Store {
    conn: Mutex<Connection>,
    pub data_dir: PathBuf,
}

impl Store {
    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let conn = Connection::open(data_dir.join("tac.db"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA secure_delete=ON;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS groups (name TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS sessions (
               id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               host TEXT NOT NULL,
               port INTEGER NOT NULL DEFAULT 22,
               username TEXT NOT NULL DEFAULT '',
               auth TEXT NOT NULL DEFAULT 'password',
               key_path TEXT,
               grp TEXT NOT NULL DEFAULT '',
               description TEXT NOT NULL DEFAULT '',
               password_blob BLOB,
               passphrase_blob BLOB,
               sort INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS known_hosts (
               host TEXT NOT NULL,
               port INTEGER NOT NULL,
               algorithm TEXT NOT NULL,
               fingerprint TEXT NOT NULL,
               PRIMARY KEY (host, port)
             );
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        // Up to 1.2.1, deleted secrets stayed in unused parts of the file: write it anew once.
        if conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 1 && conn.execute_batch("VACUUM").is_ok() {
            let _ = conn.execute_batch("PRAGMA user_version=1");
        }
        // since 1.4.0. Older versions go on working with the file: they do not look at this column.
        let known = "SELECT count(*) FROM pragma_table_info('sessions') WHERE name='encoding'";
        if conn.query_row(known, [], |r| r.get::<_, i64>(0))? == 0 {
            if let Err(e) = conn.execute_batch("ALTER TABLE sessions ADD COLUMN encoding TEXT NOT NULL DEFAULT ''") {
                // another TAC that started at the same moment may have been faster
                if conn.query_row(known, [], |r| r.get::<_, i64>(0))? == 0 {
                    return Err(e.into());
                }
            }
        }
        scrub(&conn); // also what the last run could not finish
        Ok(Self { conn: Mutex::new(conn), data_dir: data_dir.to_path_buf() })
    }

    pub fn list_sessions(&self) -> anyhow::Result<Vec<SessionInfo>> {
        let c = self.conn.lock();
        let mut st = c.prepare(
            "SELECT id,name,host,port,username,auth,key_path,grp,description,
                    password_blob IS NOT NULL, passphrase_blob IS NOT NULL, encoding
             FROM sessions ORDER BY grp COLLATE NOCASE, sort, name COLLATE NOCASE",
        )?;
        let rows = st.query_map([], row_to_info)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn get_session(&self, id: &str) -> anyhow::Result<Option<SessionInfo>> {
        let c = self.conn.lock();
        Ok(c.query_row(
            "SELECT id,name,host,port,username,auth,key_path,grp,description,
                    password_blob IS NOT NULL, passphrase_blob IS NOT NULL, encoding
             FROM sessions WHERE id=?1",
            [id],
            row_to_info,
        )
        .optional()?)
    }

    pub fn get_secret_blobs(&self, id: &str) -> anyhow::Result<(Option<Vec<u8>>, Option<Vec<u8>>)> {
        let c = self.conn.lock();
        Ok(c.query_row(
            "SELECT password_blob, passphrase_blob FROM sessions WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, None)))
    }

    pub fn clear_password(&self, id: &str) -> anyhow::Result<()> {
        let c = self.conn.lock();
        c.execute("UPDATE sessions SET password_blob=NULL WHERE id=?1", [id])?;
        scrub(&c);
        Ok(())
    }

    pub fn clear_passphrase(&self, id: &str) -> anyhow::Result<()> {
        let c = self.conn.lock();
        c.execute("UPDATE sessions SET passphrase_blob=NULL WHERE id=?1", [id])?;
        scrub(&c);
        Ok(())
    }

    pub fn set_password_blob(&self, id: &str, blob: Option<Vec<u8>>) -> anyhow::Result<()> {
        let c = self.conn.lock();
        let found = c.execute("UPDATE sessions SET password_blob=?2 WHERE id=?1", params![id, blob])?;
        anyhow::ensure!(found > 0, "세션이 없습니다");
        scrub(&c);
        Ok(())
    }

    /// Insert or update. `pw_blob`/`pp_blob`: None = keep, Some(None) = clear, Some(Some(b)) = set.
    pub fn save_session(
        &self,
        s: &SessionInput,
        pw_blob: Option<Option<Vec<u8>>>,
        pp_blob: Option<Option<Vec<u8>>>,
    ) -> anyhow::Result<String> {
        let id = s.id.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let group = clean_group(&s.group);
        let mut conn = self.conn.lock();
        // All or nothing. Otherwise a failure in the middle leaves the new address with the password of the old one, and
        // "could not be saved" about something that is half there.
        let c = conn.transaction()?;
        c.execute(
            "INSERT INTO sessions (id,name,host,port,username,auth,key_path,grp,description,encoding)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(id) DO UPDATE SET name=?2,host=?3,port=?4,username=?5,auth=?6,
               key_path=?7,grp=?8,description=?9,encoding=?10",
            params![
                id,
                s.name.trim(),
                s.host.trim(),
                s.port,
                s.username.trim(),
                s.auth,
                s.key_path.as_deref().map(str::trim).filter(|x| !x.is_empty()),
                group,
                s.description,
                s.encoding
            ],
        )?;
        let secrets = pw_blob.is_some() || pp_blob.is_some();
        if let Some(b) = pw_blob {
            c.execute("UPDATE sessions SET password_blob=?2 WHERE id=?1", params![id, b])?;
        }
        if let Some(b) = pp_blob {
            c.execute("UPDATE sessions SET passphrase_blob=?2 WHERE id=?1", params![id, b])?;
        }
        if !group.is_empty() {
            c.execute("INSERT OR IGNORE INTO groups(name) VALUES (?1)", [group])?;
        }
        c.commit()?;
        if secrets {
            scrub(&conn);
        }
        Ok(id)
    }

    pub fn duplicate_session(&self, id: &str) -> anyhow::Result<String> {
        let new_id = uuid::Uuid::new_v4().to_string();
        let c = self.conn.lock();
        // Credentials are copied as DPAPI blobs (same user, same PC) — never decrypted here.
        let copied = c.execute(
            "INSERT INTO sessions (id,name,host,port,username,auth,key_path,grp,description,encoding,password_blob,passphrase_blob)
             SELECT ?2, name || ' (복사본)', host,port,username,auth,key_path,grp,description,encoding,password_blob,passphrase_blob
             FROM sessions WHERE id=?1",
            params![id, new_id],
        )?;
        anyhow::ensure!(copied > 0, "세션이 없습니다");
        Ok(new_id)
    }

    pub fn delete_session(&self, id: &str) -> anyhow::Result<()> {
        let c = self.conn.lock();
        c.execute("DELETE FROM sessions WHERE id=?1", [id])?;
        scrub(&c);
        Ok(())
    }

    pub fn move_session(&self, id: &str, group: &str) -> anyhow::Result<()> {
        let group = clean_group(group);
        let mut conn = self.conn.lock();
        let c = conn.transaction()?;
        let moved = c.execute("UPDATE sessions SET grp=?2 WHERE id=?1", params![id, group])?;
        anyhow::ensure!(moved > 0, "세션이 없습니다");
        if !group.is_empty() {
            c.execute("INSERT OR IGNORE INTO groups(name) VALUES (?1)", [group])?;
        }
        c.commit()?;
        Ok(())
    }

    pub fn list_groups(&self) -> anyhow::Result<Vec<String>> {
        let c = self.conn.lock();
        let mut st = c.prepare(
            "SELECT name FROM groups UNION SELECT grp FROM sessions WHERE grp<>'' ORDER BY 1 COLLATE NOCASE",
        )?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn create_group(&self, name: &str) -> anyhow::Result<()> {
        let name = clean_group(name);
        if name.is_empty() {
            anyhow::bail!("그룹 이름이 비어 있습니다");
        }
        self.conn.lock().execute("INSERT OR IGNORE INTO groups(name) VALUES (?1)", [name])?;
        Ok(())
    }

    /// Renames a group together with its sub-groups, all or nothing.
    pub fn rename_group(&self, old: &str, new: &str) -> anyhow::Result<()> {
        let new = clean_group(new);
        if new.is_empty() {
            anyhow::bail!("그룹 이름이 비어 있습니다");
        }
        self.regroup(old, |rest| Some(format!("{new}{rest}")))
    }

    /// Deletes a group and its sub-groups. Never deletes sessions; they move to the root.
    pub fn delete_group(&self, name: &str) -> anyhow::Result<()> {
        self.regroup(name, |_| None)
    }

    /// Applies `to` to the group `name` and everything below it. It gets the part after `name` ("" or "/sub") and
    /// returns the new path, or None for "no group". Every row is looked at once, so nothing is moved twice.
    fn regroup(&self, name: &str, to: impl Fn(&str) -> Option<String>) -> anyhow::Result<()> {
        let name = clean_group(name);
        let target = |g: &str| {
            let g = clean_group(g);
            g.strip_prefix(&name).filter(|rest| rest.is_empty() || rest.starts_with('/')).map(&to)
        };
        let mut c = self.conn.lock();
        let tx = c.transaction()?;
        let texts = |sql: &str| -> rusqlite::Result<Vec<String>> { tx.prepare(sql)?.query_map([], |r| r.get(0))?.collect() };
        let groups = texts("SELECT name FROM groups")?;
        let used = texts("SELECT DISTINCT grp FROM sessions WHERE grp<>''")?;
        let sessions: Vec<(String, String)> =
            tx.prepare("SELECT id, grp FROM sessions WHERE grp<>''")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        for (id, grp) in &sessions {
            if let Some(new) = target(grp) {
                tx.execute("UPDATE sessions SET grp=?2 WHERE id=?1", params![id, new.unwrap_or_default()])?;
            }
        }
        let moved: Vec<(&String, Option<String>)> = groups.iter().chain(&used).filter_map(|g| Some((g, target(g)?))).collect();
        for (g, _) in &moved {
            tx.execute("DELETE FROM groups WHERE name=?1", [g])?;
        }
        for new in moved.iter().filter_map(|(_, new)| new.as_ref()) {
            tx.execute("INSERT OR IGNORE INTO groups(name) VALUES (?1)", [new])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Lets the database refuse a change, wherever it comes from.
    #[cfg(test)]
    pub fn refuse(&self, change: &str, table: &str) {
        self.conn.lock().execute_batch(&format!("CREATE TRIGGER no BEFORE {change} ON {table} BEGIN SELECT RAISE(ABORT, 'refused'); END")).unwrap();
    }

    /// stands in for a damaged database file
    #[cfg(test)]
    pub fn break_known_hosts(&self) {
        self.conn.lock().execute_batch("ALTER TABLE known_hosts RENAME TO gone").unwrap();
    }

    pub fn known_host(&self, host: &str, port: u16) -> anyhow::Result<Option<KnownHost>> {
        let c = self.conn.lock();
        Ok(c.query_row(
            "SELECT host,port,algorithm,fingerprint FROM known_hosts WHERE host=?1 AND port=?2",
            params![host.to_lowercase(), port],
            |r| Ok(KnownHost { host: r.get(0)?, port: r.get(1)?, algorithm: r.get(2)?, fingerprint: r.get(3)? }),
        )
        .optional()?)
    }

    pub fn trust_host(&self, host: &str, port: u16, alg: &str, fp: &str) -> anyhow::Result<()> {
        self.conn.lock().execute(
            "INSERT INTO known_hosts(host,port,algorithm,fingerprint) VALUES (?1,?2,?3,?4)
             ON CONFLICT(host,port) DO UPDATE SET algorithm=?3, fingerprint=?4",
            params![host.to_lowercase(), port, alg, fp],
        )?;
        Ok(())
    }

    pub fn list_known_hosts(&self) -> anyhow::Result<Vec<KnownHost>> {
        let c = self.conn.lock();
        let mut st = c.prepare("SELECT host,port,algorithm,fingerprint FROM known_hosts ORDER BY host")?;
        let rows = st.query_map([], |r| {
            Ok(KnownHost { host: r.get(0)?, port: r.get(1)?, algorithm: r.get(2)?, fingerprint: r.get(3)? })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn forget_host(&self, host: &str, port: u16) -> anyhow::Result<()> {
        self.conn.lock().execute(
            "DELETE FROM known_hosts WHERE host=?1 AND port=?2",
            params![host.to_lowercase(), port],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let c = self.conn.lock();
        Ok(c.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.conn.lock().execute(
            "INSERT INTO settings(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            params![key, value],
        )?;
        Ok(())
    }
}

/// Removes old versions of what was just changed from the write-ahead log. `secure_delete` takes care of the database
/// file. If it fails (another TAC is reading), the next start does it.
fn scrub(c: &Connection) {
    let _ = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
}

/// "/Lab//VM/ " and "Lab/VM" are the same place in the tree, so they are stored the same way.
fn clean_group(path: &str) -> String {
    path.split('/').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/")
}

fn row_to_info(r: &rusqlite::Row) -> rusqlite::Result<SessionInfo> {
    Ok(SessionInfo {
        id: r.get(0)?,
        name: r.get(1)?,
        host: r.get(2)?,
        port: r.get::<_, i64>(3)? as u16,
        username: r.get(4)?,
        auth: r.get(5)?,
        key_path: r.get(6)?,
        group: r.get(7)?,
        description: r.get(8)?,
        has_password: r.get(9)?,
        has_passphrase: r.get(10)?,
        encoding: r.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(id: Option<String>, host: &str, group: &str) -> SessionInput {
        let s = serde_json::json!({ "id": id, "name": "s", "host": host, "port": 22, "username": "u", "auth": "password", "group": group, "description": "" });
        serde_json::from_value(s).unwrap()
    }
    fn all(s: &Store) -> Vec<(String, String, bool, Option<Vec<u8>>)> {
        let l = s.list_sessions().unwrap();
        l.into_iter().map(|i| (i.host, i.group, i.has_password, s.get_secret_blobs(&i.id).unwrap().0)).collect()
    }

    /// Rule 11: a save that fails anywhere leaves everything as it was. Up to 1.4.2 the new address stayed, with the
    /// password of the old one.
    #[test]
    fn a_save_that_fails_changes_nothing() {
        // (what the database refuses, does moving fail as well?)
        for (change, table, moving) in [
            ("INSERT", "sessions", false),
            ("UPDATE", "sessions", true),
            ("UPDATE OF password_blob", "sessions", false),
            ("UPDATE OF passphrase_blob", "sessions", false),
            ("INSERT", "groups", true),
        ] {
            let s = Store::open(&std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()))).unwrap();
            let id = s.save_session(&input(None, "old", ""), Some(Some(vec![1])), None).unwrap();
            let before = all(&s);
            s.refuse(change, table);
            for one in [input(Some(id.clone()), "new", "G"), input(None, "another", "G")] {
                assert!(s.save_session(&one, Some(Some(vec![2])), Some(Some(vec![3]))).is_err(), "{change} {table}");
                assert_eq!(all(&s), before, "{change} {table}");
            }
            assert_eq!(s.move_session(&id, "G").is_err(), moving, "{change} {table}");
            assert_eq!(all(&s) == before, moving, "{change} {table}");
        }
    }

    /// Another TAC keeps the file locked: "saved" is not said, and nothing is lost.
    #[test]
    fn a_locked_database_says_so() {
        let dir = std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()));
        let s = Store::open(&dir).unwrap();
        s.save_session(&input(None, "old", ""), Some(Some(vec![1])), None).unwrap();
        s.conn.lock().busy_timeout(std::time::Duration::from_millis(50)).unwrap();
        let before = all(&s);
        let other = Connection::open(dir.join("tac.db")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE; UPDATE sessions SET name='x'").unwrap();
        assert!(s.save_session(&input(None, "new", "G"), None, None).is_err());
        assert!(s.trust_host("h", 22, "a", "b").is_err());
        assert!(s.set_setting("k", "v").is_err());
        assert_eq!(all(&s), before);
        other.execute_batch("ROLLBACK").unwrap();
        assert_eq!(all(&s), before);
        s.save_session(&input(None, "new", "G"), None, None).unwrap();
        assert_eq!(all(&s).len(), 2);
    }

    #[test]
    fn a_session_that_is_gone_cannot_be_copied_or_moved() {
        let s = Store::open(&std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()))).unwrap();
        assert!(s.duplicate_session("gone").is_err() && s.move_session("gone", "G").is_err());
        assert!(s.list_groups().unwrap().is_empty());
    }

    #[test]
    fn crud_and_groups() {
        let dir = std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()));
        let s = Store::open(&dir).unwrap();
        let input = SessionInput {
            id: None,
            name: "web01".into(),
            host: "10.0.0.5".into(),
            port: 22,
            username: "ubuntu".into(),
            auth: "password".into(),
            key_path: None,
            group: "Lab".into(),
            description: String::new(),
            encoding: "euc-kr".into(),
            password: None,
            passphrase: None,
        };
        let id = s.save_session(&input, Some(Some(vec![1, 2, 3])), None).unwrap();
        let all = s.list_sessions().unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].has_password);
        assert_eq!(s.list_groups().unwrap(), vec!["Lab".to_string()]);
        let dup = s.duplicate_session(&id).unwrap();
        let copy = s.get_session(&dup).unwrap().unwrap();
        assert!(copy.name.contains("복사본") && copy.encoding == "euc-kr");
        s.rename_group("Lab", "VMware").unwrap();
        assert!(s.list_sessions().unwrap().iter().all(|x| x.group == "VMware"));
        s.delete_group("VMware").unwrap();
        assert!(s.list_sessions().unwrap().iter().all(|x| x.group.is_empty()));
        s.delete_session(&id).unwrap();
        assert_eq!(s.list_sessions().unwrap().len(), 1);
        s.trust_host("Host.Example", 22, "ssh-ed25519", "SHA256:abc").unwrap();
        assert_eq!(s.known_host("host.example", 22).unwrap().unwrap().fingerprint, "SHA256:abc");
        std::fs::remove_dir_all(dir).ok();
    }

    fn temp_store() -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()));
        (Store::open(&dir).unwrap(), dir)
    }

    fn add(s: &Store, name: &str, group: &str) {
        let input = SessionInput {
            id: None,
            name: name.into(),
            host: "h".into(),
            port: 22,
            username: "u".into(),
            auth: "password".into(),
            key_path: None,
            group: group.into(),
            description: String::new(),
            encoding: "euc-kr".into(),
            password: None,
            passphrase: None,
        };
        s.save_session(&input, None, None).unwrap();
    }

    fn group_of(s: &Store, name: &str) -> String {
        s.list_sessions().unwrap().into_iter().find(|x| x.name == name).unwrap().group
    }

    /// Everything TAC has on the disk, to look for bytes that should be gone.
    fn on_disk(dir: &Path) -> Vec<u8> {
        std::fs::read_dir(dir).unwrap().flat_map(|e| std::fs::read(e.unwrap().path()).unwrap()).collect()
    }
    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn deleted_secrets_are_gone_from_the_disk() {
        let (s, dir) = temp_store();
        let secret = |n: u8| [b"SECRET-BLOB-".as_slice(), &[b'0' + n; 200]].concat();
        for (n, name) in ["a", "b", "c", "d"].iter().enumerate() {
            add(&s, name, "");
            let id = s.list_sessions().unwrap().into_iter().find(|x| x.name == *name).unwrap().id;
            s.set_password_blob(&id, Some(secret(n as u8))).unwrap();
        }
        assert!(has(&on_disk(&dir), &secret(0)), "the test looks in the right place");
        let id = |name: &str| s.list_sessions().unwrap().into_iter().find(|x| x.name == name).unwrap().id;
        s.clear_password(&id("a")).unwrap();
        s.delete_session(&id("b")).unwrap();
        s.set_password_blob(&id("c"), Some(vec![1])).unwrap();
        let disk = on_disk(&dir);
        for n in 0..3 {
            assert!(!has(&disk, &secret(n)), "secret {n} is still on the disk");
        }
        assert!(has(&disk, &secret(3)));

        // left in the log by a run that ended too early
        {
            let c = Connection::open(dir.join("tac.db")).unwrap();
            c.execute_batch("PRAGMA wal_autocheckpoint=0").unwrap();
            c.execute("UPDATE sessions SET description=?1 WHERE name='c'", [String::from_utf8(secret(4)).unwrap()]).unwrap();
            c.execute("UPDATE sessions SET description='' WHERE name='c'", []).unwrap();
            assert!(has(&on_disk(&dir), &secret(4)));
            Store::open(&dir).unwrap();
            assert!(!has(&on_disk(&dir), &secret(4)));
        }

        // one passphrase goes, the password stays
        s.conn.lock().execute("UPDATE sessions SET passphrase_blob=?1", [secret(5)]).unwrap();
        s.clear_passphrase(&id("d")).unwrap();
        assert_eq!(s.get_secret_blobs(&id("d")).unwrap(), (Some(secret(3)), None));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn secrets_deleted_by_an_older_version_are_removed_once() {
        let dir = std::env::temp_dir().join(format!("tac-test-{}", uuid::Uuid::new_v4()));
        let secret = [b"OLD-SECRET-".as_slice(), &[b'x'; 300]].concat();
        drop(Store::open(&dir).unwrap());
        {
            let c = Connection::open(dir.join("tac.db")).unwrap();
            c.execute_batch("PRAGMA secure_delete=OFF; PRAGMA user_version=0").unwrap();
            for id in ["a", "b"] {
                c.execute("INSERT INTO sessions (id,name,host,password_blob) VALUES (?1,?1,'h',?2)", params![id, secret]).unwrap();
            }
            c.execute("DELETE FROM sessions WHERE id='a'", []).unwrap();
            c.execute("UPDATE sessions SET password_blob=NULL", []).unwrap();
        }
        assert!(has(&on_disk(&dir), &secret), "this is what 1.2.1 left behind");
        let s = Store::open(&dir).unwrap();
        assert!(!has(&on_disk(&dir), &secret));
        assert_eq!(s.list_sessions().unwrap().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    /// The file of 1.3.0 gets the new column, and 1.3.0 can still write to it afterwards.
    #[test]
    fn a_database_without_encodings_goes_on_working_in_both_versions() {
        let (s, dir) = temp_store();
        add(&s, "korean", "");
        drop(s);
        let old = Connection::open(dir.join("tac.db")).unwrap();
        old.execute_batch("ALTER TABLE sessions DROP COLUMN encoding").unwrap();
        let insert = "INSERT INTO sessions (id,name,host,port,username,auth,key_path,grp,description) VALUES (?1,?1,'h',22,'u','key','','','')";
        old.execute(insert, ["before"]).unwrap();
        for _ in 0..2 {
            let s = Store::open(&dir).unwrap();
            assert!(s.list_sessions().unwrap().iter().all(|x| x.encoding.is_empty()));
        }
        old.execute(insert, ["after"]).unwrap();
        assert_eq!(Store::open(&dir).unwrap().list_sessions().unwrap().len(), 3);
        drop(old);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn renaming_a_group_into_its_own_subgroup_moves_each_session_once() {
        let (s, dir) = temp_store();
        add(&s, "top", "A");
        add(&s, "sub", "A/B");
        s.rename_group("A", "A/B").unwrap();
        assert_eq!(group_of(&s, "top"), "A/B");
        assert_eq!(group_of(&s, "sub"), "A/B/B");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn renaming_a_group_to_the_same_name_keeps_it() {
        let (s, dir) = temp_store();
        s.create_group("Empty").unwrap();
        s.rename_group("Empty", "Empty ").unwrap();
        assert_eq!(s.list_groups().unwrap(), vec!["Empty"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn oddly_written_group_paths_can_still_be_deleted() {
        let (s, dir) = temp_store();
        s.create_group("/Lab//VM/").unwrap();
        assert_eq!(s.list_groups().unwrap(), vec!["Lab/VM"]);
        // written by 1.2.0, which stored the path as typed
        s.conn.lock().execute("INSERT INTO groups(name) VALUES ('/Old')", []).unwrap();
        add(&s, "x", "Labs");
        s.delete_group("Old").unwrap();
        s.delete_group("Lab").unwrap();
        assert_eq!(s.list_groups().unwrap(), vec!["Labs"], "a group whose name only starts the same stays");
        std::fs::remove_dir_all(dir).ok();
    }
}
