//! Exercise the real SFTP channel in both directions with a synthetic server filesystem.
use super::*;
use std::io::{Read, Write};

fn compare(path: &Path, expected: &[u8]) {
    let mut file = std::fs::File::open(path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), expected.len() as u64);
    let mut buf = vec![0; 128 * 1024];
    for chunk in expected.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()]).unwrap();
        assert!(&buf[..chunk.len()] == chunk, "different content: {path:?}");
    }
}

pub(crate) fn empty_world() -> Shared {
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
    for dir in ["/", "/home", "/dst"] {
        w.put(dir, true, vec![]);
    }
    Arc::new(Mutex::new(w))
}

async fn roundtrip(large: bool) {
    let world = empty_world();
    let server = crate::testserver::start(0).await;
    *server.seen.files.lock() = Some(world.clone());
    let st = crate::e2e::state();
    let request = serde_json::json!({"host":"127.0.0.1","port":server.port,"username":"u","password":"p","auth":"password"});
    sftp::open(&st, "test".into(), serde_json::from_value(request).unwrap(), None, user(&st, false)).await.unwrap();

    let root = st.store.data_dir.clone();
    let into = root.join("받은 파일");
    let from = (0..4).fold(root.clone(), |p, _| p.join("긴경로".repeat(20)));
    std::fs::create_dir_all(&from).unwrap();
    std::fs::create_dir(&into).unwrap();
    let mut files = vec![("빈 파일", 0), ("한글 🐱.bin", 1048577)];
    if large {
        files.push(("large.bin", 1 << 30));
    }
    for (name, size) in files {
        let (src, dst) = (from.join(name), into.join(name));
        let remote = format!("/dst/{name}");
        {
            let mut file = std::fs::File::create(&src).unwrap();
            for pos in (0..size).step_by(1 << 20) {
                file.write_all(&bytes(pos + 1, (size - pos).min(1 << 20))).unwrap();
            }
        }
        for (direction, path, dir) in [("upload", src.to_str().unwrap(), "/dst"), ("download", &remote, into.to_str().unwrap())] {
            let t = Instant::now();
            let retry = cfg!(windows) && direction == "download" && size == 1048577;
            let item = TransferItem { src: path.into(), dest_dir: dir.into(), overwrite: retry };
            #[cfg(windows)]
            if retry {
                use std::os::windows::fs::OpenOptionsExt;
                // A real sharing violation during replacement. The next attempt
                // must still be able to use exactly the same destination.
                std::fs::write(&dst, b"original").unwrap();
                let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&dst).unwrap();
                let events = Events::default();
                let overwrite = TransferItem { src: path.into(), dest_dir: dir.into(), overwrite: true };
                let failed = sftp::transfer(&st, "test".into(), "locked".into(), direction.into(), vec![overwrite], listen(&events)).await;
                drop(lock);
                assert!(failed.is_err());
                let log = events.lock();
                assert!(!log.iter().any(|e| e["type"] == "fileDone"), "{log:?}");
                assert!(log.iter().any(|e| e["type"] == "finished" && e["ok"] == false), "{log:?}");
                compare(&dst, b"original");
                assert_eq!(std::fs::read_dir(&into).unwrap().count(), 2);
            }
            let events = Events::default();
            sftp::transfer(&st, "test".into(), direction.into(), direction.into(), vec![item], listen(&events)).await.unwrap();
            let log = events.lock();
            assert!(log.iter().any(|v| v["type"] == "fileDone"), "{log:?}");
            assert!(log.iter().any(|v| v["type"] == "finished" && v["ok"] == true), "{log:?}");
            println!("{direction} {size} bytes: {:?}", t.elapsed());
        }
        let w = world.lock();
        let data = &w.inodes[w.names[&remote]].data;
        compare(&src, data);
        compare(&dst, data);
        assert!(!w.names.keys().any(|k| k.ends_with(".tacpart")));
        if large {
            // Independent streaming hashes. Node is already used for the frontend tests.
            let hash = std::process::Command::new("node")
                .args([
                    "-e",
                    r#"
                const { createReadStream } = require('node:fs');
                const { createHash } = require('node:crypto');
                async function hash(file) {
                    const h = createHash('sha256');
                    for await (const chunk of createReadStream(file)) h.update(chunk);
                    return h.digest('hex');
                }
                Promise.all(process.argv.slice(1).map(hash)).then(([a,b]) => {
                    console.log(a,b);
                    if (a !== b) process.exitCode = 1;
                });
            "#,
                ])
                .arg(&src)
                .arg(&dst)
                .output()
                .unwrap();
            assert!(hash.status.success(), "{}", String::from_utf8_lossy(&hash.stderr));
            println!("{name} SHA256 {}", String::from_utf8_lossy(&hash.stdout));
        }
    }
    assert!(std::fs::read_dir(&into).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tacpart")));
    sftp::close(&st, "test").await;
    drop(st);
    remove_fixture(&root).await;
}

// A Windows sharing violation can outlive the hash reader. Retry only teardown,
// never a transfer, a content check or the deliberately locked replacement.
async fn remove_fixture(root: &Path) {
    let mut retries = 0;
    loop {
        match std::fs::remove_dir_all(root) {
            Ok(()) => return,
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(32) && retries < 20 => {
                retries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => panic!("cannot remove SFTP test directory {}: {e}", root.display()),
        }
    }
}

#[cfg(windows)]
#[tokio::test]
async fn cleanup_after_a_sharing_violation() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = std::env::temp_dir().join(format!("tac-cleanup-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("locked.bin");
    let lock = std::fs::OpenOptions::new().create_new(true).write(true).share_mode(0).open(&file).unwrap();
    assert_eq!(std::fs::remove_file(&file).unwrap_err().raw_os_error(), Some(32));
    let release = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        drop(lock);
    };
    tokio::join!(remove_fixture(&dir), release);
    assert!(!dir.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_unicode_and_long_paths() {
    roundtrip(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs Node.js, 2 GiB disk and a 1 GiB in-memory SFTP filesystem"]
async fn gigabyte_sha256() {
    roundtrip(true).await;
}
