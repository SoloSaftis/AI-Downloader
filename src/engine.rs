//! The background worker: downloads the queue top to bottom, a few files at a time.
//! Every free slot takes the next file in the list, so when one download is down to its
//! last file, the next one already starts and the line stays full.
//! Files are first written as `name.part`, carry on where they stopped after a restart,
//! are checked against the site's SHA-256 when there is one, and only then get their real name.
use crate::sources::{client, request};
use crate::store::{self, Item, RemoteFile, Status};
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use reqwest::{Client, StatusCode, header};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::task::{AbortHandle, Id, JoinSet};

/// Progress of one file. `received` is shared by all files, for the total speed.
#[derive(Default)]
pub struct Progress {
    pub received: Arc<AtomicU64>,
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

/// A file being downloaded.
struct Job {
    item: String,
    path: String,
    progress: Arc<Progress>,
    stop: AbortHandle,
}

type Jobs = Arc<Mutex<HashMap<Id, Job>>>;
type Problems = Arc<Mutex<HashMap<String, (Instant, String)>>>;

pub async fn work() -> Result<()> {
    let received = Arc::new(AtomicU64::new(0));
    let jobs: Jobs = Arc::default();
    let problems: Problems = Arc::default();
    tokio::spawn(report(received.clone(), jobs.clone(), problems.clone()));
    let client = client();
    let mut set: JoinSet<Result<()>> = JoinSet::new();
    // Downloads whose folder and free space were checked, so their files may start.
    let mut ready: HashSet<String> = HashSet::new();
    loop {
        let q = store::queue()?;
        let config = store::config()?;
        if q.paused {
            set.abort_all();
            return Ok(());
        }
        // Stop the files of downloads that were taken off the list.
        let open: HashSet<&str> = q.items.iter().filter(|i| !i.complete).map(|i| i.name.as_str()).collect();
        for job in jobs.lock().unwrap().values() {
            if !open.contains(job.item.as_str()) {
                job.stop.abort();
            }
        }
        ready.retain(|n| open.contains(n.as_str()));

        // Fill the free slots, top of the list first.
        let slots = config.parallel.clamp(1, 16);
        for item in q.items.iter().filter(|i| !i.complete) {
            if problems.lock().unwrap().get(&item.name).is_some_and(|(until, _)| *until > Instant::now()) {
                continue;
            }
            let dir = store::item_dir(&config, item);
            if !ready.contains(&item.name) {
                // Only start on a download when there is a free slot for it.
                if set.len() >= slots {
                    continue;
                }
                match prepare(&dir, item).await {
                    Ok(()) => {
                        ready.insert(item.name.clone());
                    }
                    Err(e) => {
                        fail(&problems, &item.name, e);
                        continue;
                    }
                }
            }
            let checked = store::checked_files(&dir);
            let running: HashSet<String> =
                jobs.lock().unwrap().values().filter(|j| j.item == item.name).map(|j| j.path.clone()).collect();
            let mut todo = item.files.iter().filter(|f| !checked.contains(&f.path) && !running.contains(&f.path)).peekable();
            if todo.peek().is_none() && running.is_empty() {
                finish(&dir, item)?;
                ready.remove(&item.name);
                problems.lock().unwrap().remove(&item.name);
                continue;
            }
            for f in todo {
                if set.len() >= slots {
                    break;
                }
                let dest = dir.join(store::safe_path(&f.path)?);
                let progress = Arc::new(Progress { received: received.clone(), checking: AtomicBool::new(false) });
                let (client, file, p) = (client.clone(), f.clone(), progress.clone());
                let handle = set.spawn(async move { fetch(&client, &file, &dest, &p).await.with_context(|| file.path.clone()) });
                jobs.lock()
                    .unwrap()
                    .insert(handle.id(), Job { item: item.name.clone(), path: f.path.clone(), progress, stop: handle });
            }
        }

        if set.is_empty() {
            if open.is_empty() {
                return Ok(());
            }
            // Everything left is waiting to be tried again.
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        // Wait for a file to finish, or look at the list again in a second.
        let done = tokio::select! {
            r = set.join_next_with_id() => r,
            _ = tokio::time::sleep(Duration::from_secs(1)) => None,
        };
        let Some(done) = done else { continue };
        let (id, result) = match done {
            Ok((id, r)) => (id, Some(r)),
            Err(e) => (e.id(), None),
        };
        let Some(job) = jobs.lock().unwrap().remove(&id) else { continue };
        match result {
            // Stopped because it was taken off the list.
            None => {}
            Some(Ok(())) => {
                if let Some(item) = q.items.iter().find(|i| i.name == job.item) {
                    let dir = store::item_dir(&config, item);
                    let mut c = store::checked_files(&dir);
                    c.insert(job.path);
                    store::save_checked_files(&dir, &c)?;
                }
            }
            Some(Err(e)) => {
                ready.remove(&job.item);
                fail(&problems, &job.item, e);
            }
        }
    }
}

fn fail(problems: &Problems, name: &str, e: anyhow::Error) {
    let text = format!("{e:#}");
    let wait = if text.contains("space") { 600 } else { 60 };
    problems.lock().unwrap().insert(name.to_string(), (Instant::now() + Duration::from_secs(wait), text));
}

/// Makes the folder and checks there is room, before the first file of a download starts.
async fn prepare(dir: &Path, item: &Item) -> Result<()> {
    tokio::fs::create_dir_all(dir).await.with_context(|| format!("cannot create {}", dir.display()))?;
    let need = item.size().saturating_sub(store::bytes_on_disk(dir, item));
    let free = store::free_space(dir);
    if need > free {
        bail!("Not enough disk space: {} more is needed", crate::human_size(need - free));
    }
    Ok(())
}

/// Every file of a download is there and checked: tidy up and mark it done.
fn finish(dir: &Path, item: &Item) -> Result<()> {
    // The new version is complete: the files of the old one can go.
    let mut c = store::checked_files(dir);
    for old in item.old_files.iter().filter(|o| !item.files.iter().any(|f| &f.path == *o)) {
        if let Ok(p) = store::safe_path(old) {
            let _ = std::fs::remove_file(dir.join(p));
        }
        c.remove(old);
    }
    store::save_checked_files(dir, &c)?;
    if let Some(name) = &item.lmstudio {
        link_into_lm_studio(dir, name);
    }
    store::edit_queue(|q| {
        if let Some(i) = q.items.iter_mut().find(|i| i.name == item.name) {
            i.complete = true;
            i.old_files.clear();
        }
        Ok(())
    })
}

/// Writes status.json once a second, with the speed over the last half minute.
async fn report(received: Arc<AtomicU64>, jobs: Jobs, problems: Problems) {
    let mut samples: VecDeque<(Instant, u64)> = VecDeque::new();
    loop {
        let now = Instant::now();
        let (active, checking) = {
            let jobs = jobs.lock().unwrap();
            let mut active: Vec<String> = Vec::new();
            for j in jobs.values() {
                if !active.contains(&j.item) {
                    active.push(j.item.clone());
                }
            }
            // A download is being checked when all its running files are.
            let checking = active
                .iter()
                .filter(|a| jobs.values().filter(|j| &j.item == *a).all(|j| j.progress.checking.load(Ordering::Relaxed)))
                .cloned()
                .collect();
            (active, checking)
        };
        if active.is_empty() {
            samples.clear();
        }
        samples.push_back((now, received.load(Ordering::Relaxed)));
        while samples.len() > 2 && now - samples[0].0 > Duration::from_secs(30) {
            samples.pop_front();
        }
        let span = now - samples[0].0;
        let speed =
            (span >= Duration::from_secs(8)).then(|| (samples.back().unwrap().1 - samples[0].1) as f64 / span.as_secs_f64());
        let status = Status {
            active,
            checking,
            speed,
            problems: problems.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.1.clone())).collect(),
        };
        let _ = store::save_status(&status);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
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
