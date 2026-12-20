//! The background worker: downloads the queue top to bottom, a few files at a time.
//! Files are first written as `name.part`, carry on where they stopped after a restart,
//! are checked against the site's SHA-256 when there is one, and only then get their real name.
use crate::sources::{client, request};
use crate::store::{self, Item, RemoteFile, Status};
use anyhow::{Context, Result, bail};
use futures_util::{StreamExt, stream};
use reqwest::{Client, StatusCode, header};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufWriter};

#[derive(Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub checking: AtomicBool,
}

pub fn run_worker() -> Result<()> {
    // Another copy may be checking whether a worker runs; give it a moment.
    let mut lock = None;
    for _ in 0..30 {
        lock = store::worker_lock()?;
        if lock.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(_lock) = lock else { return Ok(()) };
    // Keeps the computer from sleeping (the screen may still turn off) until this returns.
    let _awake = keepawake::Builder::default()
        .display(false)
        .idle(true)
        .sleep(true)
        .reason("Downloading AI models")
        .app_name("AI Downloader")
        .app_reverse_domain("io.github.solosaftis.ai-downloader")
        .create()
        .ok();
    let result = crate::runtime().block_on(work());
    let _ = store::save_status(&Status::default());
    result
}

async fn work() -> Result<()> {
    let progress = Arc::new(Progress::default());
    let active: Arc<Mutex<Option<String>>> = Arc::default();
    let problems: Arc<Mutex<HashMap<String, (Instant, String)>>> = Arc::default();
    tokio::spawn(report(progress.clone(), active.clone(), problems.clone()));
    let client = client();
    loop {
        let q = store::queue()?;
        if q.paused {
            return Ok(());
        }
        let open: Vec<&Item> = q.items.iter().filter(|i| !i.complete).collect();
        if open.is_empty() {
            return Ok(());
        }
        let next = {
            let p = problems.lock().unwrap();
            open.iter().find(|i| p.get(&i.name).is_none_or(|(until, _)| *until <= Instant::now())).map(|i| (*i).clone())
        };
        let Some(item) = next else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        *active.lock().unwrap() = Some(item.name.clone());
        let outcome = tokio::select! {
            r = download_item(&client, &item, &progress) => Some(r),
            _ = until_stopped(&item.name) => None,
        };
        *active.lock().unwrap() = None;
        progress.checking.store(false, Ordering::Relaxed);
        match outcome {
            None => {}
            Some(Ok(())) => {
                problems.lock().unwrap().remove(&item.name);
                store::edit_queue(|q| {
                    if let Some(i) = q.items.iter_mut().find(|i| i.name == item.name) {
                        i.complete = true;
                        i.old_files.clear();
                    }
                    Ok(())
                })?;
            }
            Some(Err(e)) => {
                let wait = if format!("{e:#}").contains("space") { 600 } else { 60 };
                problems
                    .lock()
                    .unwrap()
                    .insert(item.name.clone(), (Instant::now() + Duration::from_secs(wait), format!("{e:#}")));
            }
        }
    }
}

/// Returns when the user paused, or took this one off the list.
async fn until_stopped(name: &str) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Ok(q) = store::queue()
            && (q.paused || !q.items.iter().any(|i| i.name == name && !i.complete))
        {
            return;
        }
    }
}

/// Writes status.json once a second, with the speed over the last half minute.
async fn report(
    progress: Arc<Progress>,
    active: Arc<Mutex<Option<String>>>,
    problems: Arc<Mutex<HashMap<String, (Instant, String)>>>,
) {
    let mut samples: VecDeque<(Instant, u64)> = VecDeque::new();
    let mut last_active = None;
    loop {
        let now = Instant::now();
        let a = active.lock().unwrap().clone();
        if a != last_active {
            samples.clear();
            last_active = a.clone();
        }
        samples.push_back((now, progress.received.load(Ordering::Relaxed)));
        while samples.len() > 2 && now - samples[0].0 > Duration::from_secs(30) {
            samples.pop_front();
        }
        let span = now - samples[0].0;
        let speed =
            (span >= Duration::from_secs(8)).then(|| (samples.back().unwrap().1 - samples[0].1) as f64 / span.as_secs_f64());
        let status = Status {
            active: a,
            checking: progress.checking.load(Ordering::Relaxed),
            speed,
            problems: problems.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.1.clone())).collect(),
        };
        let _ = store::save_status(&status);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

pub async fn download_item(client: &Client, item: &Item, progress: &Progress) -> Result<()> {
    let config = store::config()?;
    let dir = store::item_dir(&config, item);
    tokio::fs::create_dir_all(&dir).await.with_context(|| format!("cannot create {}", dir.display()))?;
    let need = item.size().saturating_sub(store::bytes_on_disk(&dir, item));
    let free = store::free_space(&dir);
    if need > free {
        bail!("Not enough disk space: {} more is needed", crate::human_size(need - free));
    }

    let checked = Arc::new(Mutex::new(store::checked_files(&dir)));
    let jobs = item.files.iter().filter(|f| !checked.lock().unwrap().contains(&f.path)).map(|f| {
        let (dir, checked) = (dir.clone(), checked.clone());
        async move {
            let dest = dir.join(store::safe_path(&f.path)?);
            fetch(client, f, &dest, progress).await.with_context(|| f.path.clone())?;
            let mut c = checked.lock().unwrap();
            c.insert(f.path.clone());
            store::save_checked_files(&dir, &c)
        }
    });
    let results: Vec<Result<()>> = stream::iter(jobs).buffer_unordered(config.parallel.clamp(1, 16)).collect().await;
    results.into_iter().collect::<Result<()>>()?;
    // The new version is complete: the files of the old one can go.
    let mut c = checked.lock().unwrap().clone();
    for old in item.old_files.iter().filter(|o| !item.files.iter().any(|f| &f.path == *o)) {
        if let Ok(p) = store::safe_path(old) {
            let _ = std::fs::remove_file(dir.join(p));
        }
        c.remove(old);
    }
    store::save_checked_files(&dir, &c)?;
    if let Some(name) = &item.lmstudio {
        link_into_lm_studio(&dir, name);
    }
    Ok(())
}

/// Gets one file to `dest`, carrying on from an earlier `.part` when the server allows it.
pub async fn fetch(client: &Client, file: &RemoteFile, dest: &Path, progress: &Progress) -> Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    // Already there from before (for example downloaded by another program): keep it if it checks out.
    // Only with a checksum: without one, an old version with the same size could pass.
    if let Ok(m) = tokio::fs::metadata(dest).await
        && file.sha256.is_some()
        && file.size > 0
        && m.len() == file.size
        && verify(dest, file, progress).await.is_ok()
    {
        return Ok(());
    }
    let part = store::part_path(dest);
    let tag_file = PathBuf::from(format!("{}.etag", part.display()));
    let mut have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let tag = tokio::fs::read_to_string(&tag_file).await.ok();
    // Without a checksum, only carry on when the server can promise the file did not change.
    if have > 0 && file.sha256.is_none() && tag.is_none() {
        have = 0;
    }

    let mut req = request(client, &file.url);
    if have > 0 {
        req = req.header(header::RANGE, format!("bytes={have}-"));
        if let Some(t) = &tag {
            req = req.header(header::IF_RANGE, t.trim());
        }
    }
    let resp = req.send().await.context("could not connect")?;
    let total = match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            let range = resp.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).unwrap_or("");
            if !range.starts_with(&format!("bytes {have}-")) {
                bail!("the server sent the wrong part of the file");
            }
            range.rsplit('/').next().and_then(|n| n.parse::<u64>().ok())
        }
        StatusCode::OK => {
            have = 0;
            resp.content_length()
        }
        StatusCode::RANGE_NOT_SATISFIABLE if have > 0 && have == file.size => Some(have),
        StatusCode::RANGE_NOT_SATISFIABLE => {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("the file changed on the server; starting it again")
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            bail!("the site wants you to sign in (see \"Private and gated models\" in the README)")
        }
        StatusCode::NOT_FOUND => bail!("the file is no longer there"),
        s => bail!("the server answered {s}"),
    };
    if have == 0 {
        let strong = resp.headers().get(header::ETAG).and_then(|v| v.to_str().ok()).filter(|t| !t.starts_with("W/"));
        match strong {
            Some(t) => tokio::fs::write(&tag_file, t).await?,
            None => {
                let _ = tokio::fs::remove_file(&tag_file).await;
            }
        }
    }

    let out = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(have > 0)
        .truncate(have == 0)
        .open(&part)
        .await
        .with_context(|| format!("cannot write {}", part.display()))?;
    let mut out = BufWriter::with_capacity(1 << 20, out);
    let mut body = resp.bytes_stream();
    let mut got = have;
    while let Some(chunk) = body.next().await {
        let Ok(chunk) = chunk else {
            // Keep what arrived, so the next try carries on from there.
            out.flush().await?;
            bail!("the connection broke");
        };
        out.write_all(&chunk).await.context("cannot write to disk")?;
        got += chunk.len() as u64;
        progress.received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }
    out.flush().await?;
    drop(out);
    if let Some(t) = total
        && got != t
    {
        bail!("the download stopped early ({got} of {t} bytes)");
    }

    verify(&part, file, progress).await.inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })?;
    let _ = tokio::fs::remove_file(dest).await;
    tokio::fs::rename(&part, dest).await.with_context(|| format!("cannot rename {}", part.display()))?;
    let _ = tokio::fs::remove_file(&tag_file).await;
    Ok(())
}

async fn verify(path: &Path, file: &RemoteFile, progress: &Progress) -> Result<()> {
    let Some(want) = file.sha256.clone() else { return Ok(()) };
    progress.checking.store(true, Ordering::Relaxed);
    let path = path.to_path_buf();
    let got = tokio::task::spawn_blocking(move || -> Result<String> {
        let mut h = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&path)?, &mut h)?;
        Ok(format!("{:x}", h.finalize()))
    })
    .await??;
    progress.checking.store(false, Ordering::Relaxed);
    if !got.eq_ignore_ascii_case(&want) {
        bail!("the checksum is wrong, so the file is damaged; it will be downloaded again");
    }
    Ok(())
}

/// Lets LM Studio see a GGUF model without a second copy: a folder link in its models folder.
fn link_into_lm_studio(dir: &Path, name: &str) {
    let Some(models) = dirs::home_dir().map(|h| h.join(".lmstudio").join("models")) else { return };
    if !models.is_dir() {
        return;
    }
    let link = name.split('/').fold(models, |p, part| p.join(part));
    if link.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(link.parent().unwrap_or(&link));
    #[cfg(windows)]
    let _ = junction::create(dir, &link);
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(dir, &link);
}

/// Files this program checked, for tests.
pub fn checked(dir: &Path) -> HashSet<String> {
    store::checked_files(dir)
}
