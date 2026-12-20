//! The worker fills every slot: when the first download has fewer files left than there are
//! slots, files of the next downloads run at the same time. Everything ends up checked and done.
use ai_downloader::store::{self, Item, RemoteFile};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Serves `/<n>` as 200 KB of bytes derived from n, slowly, and counts how many answers overlap.
fn serve(now: Arc<AtomicUsize>, most: Arc<AtomicUsize>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (now, most) = (now.clone(), most.clone());
            std::thread::spawn(move || {
                let mut path = String::new();
                for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(p) = line.strip_prefix("GET /") {
                        path = p.split(' ').next().unwrap_or("").to_string();
                    }
                }
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(n, Ordering::SeqCst);
                let b = body(path.parse().unwrap_or(0));
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
                let _ = stream.write_all(head.as_bytes());
                for chunk in b.chunks(20_000) {
                    std::thread::sleep(Duration::from_millis(40));
                    let _ = stream.write_all(chunk);
                }
                now.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    format!("http://{addr}")
}

fn body(n: u8) -> Vec<u8> {
    (0..200_000u32).map(|i| (i as u8).wrapping_mul(n).wrapping_add(n)).collect()
}

fn file(server: &str, n: u8, path: &str) -> RemoteFile {
    RemoteFile {
        path: path.into(),
        url: format!("{server}/{n}"),
        size: 200_000,
        sha256: Some(format!("{:x}", Sha256::digest(body(n)))),
        version: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn slots_go_to_the_next_download() {
    let home = std::env::temp_dir().join(format!("ai-downloader-scheduler-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    // This test runs in its own process, so changing the environment here is safe.
    unsafe { std::env::set_var("AI_DOWNLOADER_HOME", &home) };
    let config =
        store::Config { models_dir: home.join("models"), apps_dir: home.join("apps"), parallel: 4, ..Default::default() };
    store::save_config(&config).unwrap();

    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let server = serve(now, most.clone());
    let items = [
        ("first", vec![file(&server, 1, "a.bin"), file(&server, 2, "sub/b.bin")]),
        ("second", vec![file(&server, 3, "c.bin")]),
        ("third", vec![file(&server, 4, "d.bin")]),
    ];
    store::edit_queue(|q| {
        for (name, files) in &items {
            q.items.push(Item { name: name.to_string(), files: files.clone(), ..Default::default() });
        }
        Ok(())
    })
    .unwrap();

    tokio::time::timeout(Duration::from_secs(60), ai_downloader::engine::work()).await.expect("took too long").unwrap();

    let q = store::queue().unwrap();
    assert!(q.items.iter().all(|i| i.complete), "every download should be done");
    for (name, files) in &items {
        for f in files {
            let got = std::fs::read(config.models_dir.join(name).join(&f.path)).unwrap();
            assert_eq!(format!("{:x}", Sha256::digest(&got)), *f.sha256.as_ref().unwrap(), "{name}/{}", f.path);
        }
    }
    assert!(
        most.load(Ordering::SeqCst) >= 3,
        "files of several downloads should run at once, saw {}",
        most.load(Ordering::SeqCst)
    );
    let _ = std::fs::remove_dir_all(&home);
}
