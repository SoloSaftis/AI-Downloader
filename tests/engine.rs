//! Downloads from a small local server that breaks the first connection halfway,
//! and checks that the second try carries on from there instead of starting over.
use ai_downloader::engine::{Progress, fetch};
use ai_downloader::store::RemoteFile;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

fn serve(body: Vec<u8>, ranges: Arc<Mutex<Vec<String>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for (n, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let mut range = None;
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some(r) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                    range = Some(r.trim_end_matches('-').parse::<usize>().unwrap());
                }
            }
            ranges.lock().unwrap().push(range.map(|r| r.to_string()).unwrap_or_default());
            let from = range.unwrap_or(0);
            let head = if range.is_some() {
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                    body.len() - from,
                    body.len() - 1,
                    body.len()
                )
            } else {
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n", body.len())
            };
            stream.write_all(head.as_bytes()).unwrap();
            // The first answer stops halfway, like a dropped connection.
            let end = if n == 0 { body.len() / 2 } else { body.len() };
            let _ = stream.write_all(&body[from..end]);
        }
    });
    format!("http://{addr}/model.bin")
}

#[tokio::test]
async fn resumes_and_checks() {
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let sha = format!("{:x}", Sha256::digest(&body));
    let ranges = Arc::new(Mutex::new(vec![]));
    let url = serve(body.clone(), ranges.clone());
    let dir = std::env::temp_dir().join(format!("ai-downloader-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let dest = dir.join("sub").join("model.bin");
    let file = RemoteFile { path: "sub/model.bin".into(), url, size: body.len() as u64, sha256: Some(sha), version: None };
    let client = ai_downloader::sources::client();
    let progress = Progress::default();

    assert!(fetch(&client, &file, &dest, &progress).await.is_err(), "the broken first try should fail");
    assert!(!dest.exists());
    fetch(&client, &file, &dest, &progress).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    assert_eq!(
        ranges.lock().unwrap().clone(),
        vec!["".to_string(), "1500000".to_string()],
        "the second try should carry on from the half that arrived"
    );
    assert_eq!(progress.received.load(Ordering::Relaxed), body.len() as u64);

    // A file that is already there and checks out is not downloaded again.
    fetch(&client, &file, &dest, &progress).await.unwrap();
    assert_eq!(ranges.lock().unwrap().len(), 2);

    // A wrong checksum is caught and the damaged file is not kept.
    std::fs::remove_file(&dest).unwrap();
    let bad = RemoteFile { sha256: Some("0".repeat(64)), ..file };
    assert!(fetch(&client, &bad, &dest, &progress).await.is_err());
    assert!(!dest.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
