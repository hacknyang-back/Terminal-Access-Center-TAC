//! End-to-end transport and pane isolation, including on PCs without an sshd.
//! Use only the throwaway server and store. Do not inherit TAC_E2E_* destinations.
use super::*;
use crate::testserver;

fn local(port: u16) -> ConnectRequest {
    serde_json::from_value(serde_json::json!({
        "host": "127.0.0.1", "port": port, "username": "u", "auth": "password", "password": "p"
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn separate_shells_release_their_connections() {
    let st = state();
    let server = testserver::start(0).await;
    for n in [1, 5, 12, 20, 30] {
        let mut panes = vec![];
        let start = Instant::now();
        for i in 0..n {
            let id = format!("pane-{i}");
            let (result, sink) = open(&st, &id, local(server.port), 100, 30).await;
            result.unwrap();
            panes.push((id, sink));
        }
        let opened = start.elapsed();
        assert_eq!(server.seen.open.load(Ordering::SeqCst), n);
        let (first, sink) = panes.remove(0);
        send(&st, &first, "exit\r").await;
        assert!(sink.wait_event("closed", 5).await.is_some());
        assert!(ssh::write_pane(&st, &first, "late").await.is_err());

        for (id, _) in &panes {
            ssh::resize_pane(&st, id, 125, 41).await.unwrap();
            send(&st, id, &format!("한글:{id}!\r")).await;
        }
        for (id, sink) in &panes {
            assert!(sink.wait_for("!\r\n$ ", 5).await, "{id}");
            assert_eq!(sink.text(), format!("$ 한글:{id}!\r\n$ "));
        }

        let start = Instant::now();
        for (id, _) in panes {
            ssh::close_pane(&st, &id).await;
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            while server.seen.open.load(Ordering::SeqCst) != 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a connection survived closing the workspace");
        println!(
            "loopback {n}: open {} ms, close remaining {} ms",
            opened.as_millis(),
            start.elapsed().as_millis()
        );
    }
    let path = st.store.data_dir.clone();
    drop(st);
    std::fs::remove_dir_all(path).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_a_silent_handshake_and_reuse_the_pane() {
    let st = state();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let pending = {
        let st = st.clone();
        tokio::spawn(async move { open(&st, "reuse", local(port), 80, 24).await })
    };
    let (_silent, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    ssh::close_pane(&st, "reuse").await;
    let server = testserver::start(0).await;
    let (opened, sink) = open(&st, "reuse", local(server.port), 80, 24).await;
    opened.unwrap();
    let (cancelled, _) = tokio::time::timeout(Duration::from_secs(3), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.err().unwrap().code, "CANCELLED");
    send(&st, "reuse", "새 연결\r").await;
    assert!(sink.wait_for("새 연결\r\n$ ", 5).await);
    ssh::close_pane(&st, "reuse").await;
    let path = st.store.data_dir.clone();
    drop(st);
    std::fs::remove_dir_all(path).ok();
}
