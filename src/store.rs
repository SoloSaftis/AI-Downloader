//! Settings, the queue and its progress. Everything lives in small JSON files, so that the
//! window, the command line, the MCP server and the background worker can all work together.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RemoteFile {
    /// Path inside the model's folder, with forward slashes.
    pub path: String,
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    /// What the server says about the file's version (ETag or date), when there is no checksum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Where a download that is kept up to date comes from.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Source {
    pub link: String,
    /// Which files to take; empty means all of them.
    #[serde(default)]
    pub patterns: Vec<String>,
    /// Subfolder for these files, such as "windows".
    #[serde(default)]
    pub folder: String,
}

/// What happens when a new version comes out.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Download it, then remove the old version.
    #[default]
    Replace,
    /// Download it, and move the old version into `older/<date>/`.
    KeepOld,
    /// Do not look for new versions.
    Off,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Replace, Mode::KeepOld, Mode::Off];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Replace => "Download it and replace the old version",
            Mode::KeepOld => "Download it and keep the old versions too",
            Mode::Off => "Don't look for new versions",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Mode::Replace => "Replace old version",
            Mode::KeepOld => "Keep old versions too",
            Mode::Off => "Don't update",
        }
    }

    /// The word used on the command line and over MCP.
    pub fn word(self) -> &'static str {
        match self {
            Mode::Replace => "replace",
            Mode::KeepOld => "keep_old",
            Mode::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Result<Mode> {
        match s.trim().to_lowercase().replace('-', "_").as_str() {
            "replace" | "on" | "latest" => Ok(Mode::Replace),
            "keep_old" | "keep" | "keep_older" => Ok(Mode::KeepOld),
            "off" | "none" | "never" | "once" => Ok(Mode::Off),
            _ => bail!("Unknown choice {s:?}: use replace, keep_old or off."),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Update {
    pub sources: Vec<Source>,
    #[serde(default)]
    pub mode: Mode,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Item {
    /// Also the folder name.
    pub name: String,
    /// The page the files came from.
    pub page: String,
    pub files: Vec<RemoteFile>,
    #[serde(default)]
    pub complete: bool,
    /// `owner/model` when the finished folder should be linked into LM Studio.
    #[serde(default)]
    pub lmstudio: Option<String>,
    /// A program rather than a model: it goes to the apps folder.
    #[serde(default)]
    pub app: bool,
    /// Set when new versions should be downloaded by themselves.
    #[serde(default)]
    pub update: Option<Update>,
    /// Files of the previous version, removed once the new one is complete.
    #[serde(default)]
    pub old_files: Vec<String>,
    /// When the site was last asked for a new version (seconds since 1970).
    #[serde(default)]
    pub last_checked: u64,
}

impl Item {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Queue {
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub models_dir: PathBuf,
    /// Where programs (Ollama, LM Studio, ...) go.
    pub apps_dir: PathBuf,
    /// How often downloads that are kept up to date look for a new version.
    pub update_hours: u64,
    /// Files downloaded at the same time.
    pub parallel: usize,
    /// Closing the window leaves AI Downloader in the system tray.
    pub tray: bool,
    /// Set once start-at-sign-in was switched on the first time, so it is not forced again.
    pub autostart_offered: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            models_dir: dirs::home_dir().unwrap_or_default().join("AI-Models"),
            apps_dir: dirs::home_dir().unwrap_or_default().join("AI-Apps"),
            update_hours: 12,
            parallel: 4,
            tray: true,
            autostart_offered: false,
        }
    }
}

/// Written by the worker once a second.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// Downloads with files on the way, in list order.
    pub active: Vec<String>,
    /// Those of them whose files are all being checked.
    pub checking: Vec<String>,
    /// Bytes per second; none until there is enough to go on.
    pub speed: Option<f64>,
    /// Name and reason for downloads that will be tried again.
    pub problems: Vec<(String, String)>,
}

/// `AI_DOWNLOADER_HOME` moves the settings, for a portable copy or for tests.
pub fn home() -> PathBuf {
    match std::env::var_os("AI_DOWNLOADER_HOME") {
        Some(p) => p.into(),
        None => dirs::config_dir().unwrap_or_default().join("ai-downloader"),
    }
}

fn read<T: DeserializeOwned + Default>(name: &str) -> Result<T> {
    let path = home().join(name);
    match fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} is damaged", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn write(name: &str, value: &impl Serialize) -> Result<()> {
    let path = home().join(name);
    fs::create_dir_all(home())?;
    let temp = home().join(format!("{name}.{}.tmp", std::process::id()));
    fs::write(&temp, serde_json::to_vec_pretty(value)?)?;
    // On Windows the swap fails for a moment when another process is reading the file.
    for _ in 0..50 {
        if fs::rename(&temp, &path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    fs::rename(&temp, &path).with_context(|| format!("cannot write {}", path.display()))
}

pub fn config() -> Result<Config> {
    read("config.json")
}
pub fn save_config(c: &Config) -> Result<()> {
    write("config.json", c)
}
pub fn queue() -> Result<Queue> {
    read("queue.json")
}
pub fn status() -> Status {
    read("status.json").unwrap_or_default()
}
pub fn save_status(s: &Status) -> Result<()> {
    write("status.json", s)
}

fn lock_file(name: &str) -> Result<File> {
    fs::create_dir_all(home())?;
    Ok(File::options().create(true).truncate(false).write(true).open(home().join(name))?)
}

/// Changes the queue while no other process can.
pub fn edit_queue<R>(change: impl FnOnce(&mut Queue) -> Result<R>) -> Result<R> {
    let lock = lock_file("queue.lock")?;
    lock.lock()?;
    let mut q = queue()?;
    let r = change(&mut q)?;
    write("queue.json", &q)?;
    Ok(r)
}

/// Held by the worker for as long as it runs.
pub fn worker_lock() -> Result<Option<File>> {
    let f = lock_file("worker.lock")?;
    Ok(f.try_lock().is_ok().then_some(f))
}

pub fn worker_running() -> bool {
    matches!(worker_lock(), Ok(None))
}

/// Held by the window, so a second start shows the first window instead.
pub fn window_lock() -> Result<Option<File>> {
    let f = lock_file("window.lock")?;
    Ok(f.try_lock().is_ok().then_some(f))
}

pub fn request_show() -> Result<()> {
    Ok(fs::write(home().join("show-window"), b"")?)
}
pub fn take_show_request() -> bool {
    fs::remove_file(home().join("show-window")).is_ok()
}

/// Starts the background worker. If one is already running the new one exits by itself.
pub fn start_worker() -> Result<()> {
    let exe = std::env::current_exe()?;
    let spawn = |_flags: u32| {
        let mut c = std::process::Command::new(&exe);
        c.arg("worker");
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, _flags);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c.spawn()
    };
    // CREATE_NO_WINDOW, and out of the parent's job where that is allowed, so it outlives the parent.
    let mut child =
        spawn(0x0800_0000 | 0x0100_0000).or_else(|_| spawn(0x0800_0000)).context("cannot start the download worker")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn set_paused(paused: bool) -> Result<()> {
    edit_queue(|q| {
        q.paused = paused;
        Ok(())
    })?;
    if paused { Ok(()) } else { start_worker() }
}

/// Adds a download. `first` puts it ahead of everything that is still waiting.
/// `existing` allows a folder that already has files: those that check out are kept.
pub fn add(item: Item, first: bool, existing: bool) -> Result<()> {
    check_name(&item.name)?;
    if item.files.is_empty() {
        bail!("No files were chosen.");
    }
    for f in &item.files {
        safe_path(&f.path)?;
    }
    let dir = item_dir(&config()?, &item);
    if !existing && fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
        bail!("There is already a folder called {}. Choose another name.", item.name);
    }
    let active = if worker_running() { status().active } else { vec![] };
    let paused = edit_queue(|q| {
        if q.items.iter().any(|i| i.name.eq_ignore_ascii_case(&item.name)) {
            bail!("{} is already in the list.", item.name);
        }
        let end = q.items.len();
        let at = if first { q.items.iter().position(|i| !i.complete && !active.contains(&i.name)).unwrap_or(end) } else { end };
        q.items.insert(at, item);
        Ok(q.paused)
    })?;
    if paused { Ok(()) } else { start_worker() }
}

/// Changes what happens when a new version of a download comes out.
pub fn set_update_mode(name: &str, mode: Mode) -> Result<()> {
    edit_queue(|q| {
        let Some(item) = q.items.iter_mut().find(|i| i.name.eq_ignore_ascii_case(name)) else {
            bail!("{name} is not in the list.")
        };
        let Some(u) = &mut item.update else {
            bail!("{name} was added before new versions could be followed. Remove it and add it again to choose.")
        };
        u.mode = mode;
        Ok(())
    })
}

/// The folder of one download.
pub fn item_dir(config: &Config, item: &Item) -> PathBuf {
    if item.app { config.apps_dir.join(&item.name) } else { config.models_dir.join(&item.name) }
}

/// Takes a download off the list. Files stay on disk.
pub fn remove(name: &str) -> Result<()> {
    edit_queue(|q| {
        let before = q.items.len();
        q.items.retain(|i| i.name != name);
        if q.items.len() == before {
            bail!("{name} is not in the list.");
        }
        Ok(())
    })
}

pub fn check_name(name: &str) -> Result<()> {
    if name.contains(['/', '\\']) || safe_path(name).is_err() {
        bail!("\"{name}\" cannot be used as a folder name.");
    }
    Ok(())
}

/// Turns a path sent by a website into one that is sure to stay inside the model's folder.
pub fn safe_path(path: &str) -> Result<PathBuf> {
    let bad = |part: &str| {
        let stem = part.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.ends_with(|c: char| c.is_ascii_digit()));
        part.is_empty()
            || device
            || part.ends_with(['.', ' '])
            || part.chars().any(|c| c.is_control() || r#"<>:"|?*\"#.contains(c))
    };
    if path.split('/').any(bad) {
        bail!("Unsafe file name: {path:?}");
    }
    let p = PathBuf::from(path);
    if !p.components().all(|c| matches!(c, Component::Normal(_))) {
        bail!("Unsafe file name: {path:?}");
    }
    Ok(p)
}

/// Where a file is kept until it is complete and checked.
pub fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

/// Files that were downloaded and checked earlier.
pub fn checked_files(dir: &Path) -> HashSet<String> {
    fs::read(dir.join(".ai-downloader.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_checked_files(dir: &Path, files: &HashSet<String>) -> Result<()> {
    Ok(fs::write(dir.join(".ai-downloader.json"), serde_json::to_vec(files)?)?)
}

pub fn bytes_on_disk(dir: &Path, item: &Item) -> u64 {
    if item.complete {
        return item.size();
    }
    item.files
        .iter()
        .map(|f| {
            let Ok(p) = safe_path(&f.path) else { return 0 };
            let p = dir.join(p);
            let len = fs::metadata(&p).or_else(|_| fs::metadata(part_path(&p))).map(|m| m.len()).unwrap_or(0);
            if f.size > 0 { len.min(f.size) } else { len }
        })
        .sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Done,
    Downloading,
    Checking,
    Waiting,
    Retrying,
    Paused,
    Stopped,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Done => "Done",
            Phase::Downloading => "Downloading",
            Phase::Checking => "Checking files",
            Phase::Waiting => "Waiting",
            Phase::Retrying => "Will retry",
            Phase::Paused => "Paused",
            Phase::Stopped => "Stopped",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub name: String,
    pub page: String,
    pub phase: Phase,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Seconds from now until this one is finished.
    pub seconds_left: Option<f64>,
    pub problem: Option<String>,
    pub app: bool,
    /// What happens with new versions; none when this download cannot follow them.
    pub updates: Option<Mode>,
}

impl Row {
    pub fn status(&self) -> &'static str {
        let follows = matches!(self.updates, Some(Mode::Replace | Mode::KeepOld));
        if self.phase == Phase::Done && follows { "Up to date" } else { self.phase.label() }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    pub running: bool,
    pub paused: bool,
    pub bytes_per_second: Option<f64>,
    pub bytes_left: u64,
    pub free_bytes: u64,
    pub models_dir: PathBuf,
    pub apps_dir: PathBuf,
}

pub fn snapshot() -> Result<Snapshot> {
    let (config, q, running) = (config()?, queue()?, worker_running());
    let st = if running { status() } else { Status::default() };
    let speed = st.speed.filter(|s| *s > 1e4);
    // Downloads on the way share the speed and come first, whatever their place in the list;
    // the waiting ones follow in list order.
    let rest_of = |i: &Item| i.size().saturating_sub(bytes_on_disk(&item_dir(&config, i), i));
    let mut ahead: u64 = q.items.iter().filter(|i| !i.complete && st.active.contains(&i.name)).map(rest_of).sum();
    let mut before_me = 0;
    let mut left = 0;
    let rows = q
        .items
        .iter()
        .map(|i| {
            let done = bytes_on_disk(&item_dir(&config, i), i);
            let problem = st.problems.iter().find(|p| p.0 == i.name).map(|p| p.1.clone());
            let active = st.active.contains(&i.name);
            let phase = if i.complete {
                Phase::Done
            } else if q.paused {
                Phase::Paused
            } else if active {
                if st.checking.contains(&i.name) { Phase::Checking } else { Phase::Downloading }
            } else if !running {
                Phase::Stopped
            } else if problem.is_some() {
                Phase::Retrying
            } else {
                Phase::Waiting
            };
            let rest = i.size().saturating_sub(done);
            if !i.complete {
                left += rest;
                if active {
                    before_me += rest;
                } else {
                    ahead += rest;
                }
            }
            Row {
                name: i.name.clone(),
                page: i.page.clone(),
                phase,
                done_bytes: done,
                total_bytes: i.size(),
                problem,
                app: i.app,
                updates: i.update.as_ref().map(|u| u.mode),
                seconds_left: match phase {
                    Phase::Downloading | Phase::Checking => speed.map(|s| before_me as f64 / s),
                    Phase::Waiting => speed.map(|s| ahead as f64 / s),
                    _ => None,
                },
            }
        })
        .collect();
    Ok(Snapshot {
        rows,
        running,
        paused: q.paused,
        bytes_per_second: speed,
        bytes_left: left,
        free_bytes: free_space(&config.models_dir),
        models_dir: config.models_dir,
        apps_dir: config.apps_dir,
    })
}

/// Free space on the drive that holds `dir`, which need not exist yet.
pub fn free_space(dir: &Path) -> u64 {
    dir.ancestors().find(|p| p.exists()).and_then(|p| fs4::available_space(p).ok()).unwrap_or(0)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside() {
        for good in ["model.gguf", "a/b/c.json", ".gitattributes", "name with space.txt"] {
            assert!(safe_path(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "../x",
            "a/../../x",
            "/etc/passwd",
            "C:/x",
            "a\\b",
            "a//b",
            "nul",
            "CON.txt",
            "com1",
            "x:stream",
            "dot.",
            "a/./b",
        ] {
            assert!(safe_path(bad).is_err(), "{bad}");
        }
        assert!(check_name("a/b").is_err());
    }
}
