//! "Keep up to date": looks again at where a download came from, and when there is a new
//! version, downloads it and then removes the files of the old one.
use crate::sources::{self, Found, Kind};
use crate::store::{self, Mode, RemoteFile, Source};
use anyhow::{Result, bail};
use std::collections::HashSet;

/// The files behind the sources, each under its own folder.
pub async fn resolve(list: &[Source]) -> Result<(String, Vec<RemoteFile>)> {
    let mut page = String::new();
    let mut files = Vec::new();
    for s in list {
        let found = sources::inspect(&s.link).await?;
        if page.is_empty() {
            page = found.page.clone();
        }
        let chosen = if s.patterns.is_empty() { found.files } else { sources::pick(&found.files, &s.patterns)? };
        for mut f in chosen {
            if !s.folder.is_empty() {
                f.path = format!("{}/{}", s.folder, f.path);
            }
            if files.iter().any(|g: &RemoteFile| g.path == f.path) {
                bail!("Two files would be called {}", f.path);
            }
            files.push(f);
        }
    }
    Ok((page, files))
}

/// How to find the same files again later. Names on GitHub and direct links usually carry
/// a version number, so the numbers become wildcards there.
pub fn source_for(link: &str, found: &Found, chosen: &[RemoteFile]) -> Source {
    let versioned = matches!(sources::classify(link), Ok(Kind::GitHub { .. } | Kind::Direct(_)));
    let patterns = if chosen.len() == found.files.len() {
        vec![]
    } else if versioned {
        chosen.iter().map(|f| loose(&f.path)).collect()
    } else {
        chosen.iter().map(|f| f.path.clone()).collect()
    };
    Source { link: link.trim().to_string(), patterns, folder: String::new() }
}

/// "Jan_0.8.8_x64-setup.exe" becomes "Jan_*_x64-setup.exe".
pub fn loose(name: &str) -> String {
    let c: Vec<char> = name.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i].is_ascii_digit() {
            // A run of digits, with dots only between digits ("0.8.8"), becomes one "*".
            while i < c.len() && (c[i].is_ascii_digit() || (c[i] == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()))) {
                i += 1;
            }
            out.push('*');
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

fn key(f: &RemoteFile) -> (&str, u64, Option<&str>, Option<&str>) {
    (&f.path, f.size, f.sha256.as_deref(), f.version.as_deref())
}

pub fn changed(old: &[RemoteFile], new: &[RemoteFile]) -> bool {
    let a: HashSet<_> = old.iter().map(key).collect();
    let b: HashSet<_> = new.iter().map(key).collect();
    a != b
}

/// Looks for new versions of everything that should be kept up to date.
/// Without `now`, only those not checked in the last `update_hours`.
/// Returns one line per download that has something to say.
pub async fn check(now: bool) -> Result<Vec<String>> {
    let config = store::config()?;
    let q = store::queue()?;
    let due = |i: &store::Item| now || store::now().saturating_sub(i.last_checked) >= config.update_hours.max(1) * 3600;
    let mut news = Vec::new();
    let mut found = Vec::new();
    let follows = |i: &store::Item| i.update.as_ref().is_some_and(|u| u.mode != Mode::Off);
    for item in q.items.iter().filter(|i| i.complete && follows(i) && due(i)) {
        let rule = item.update.as_ref().unwrap();
        match resolve(&rule.sources).await {
            Ok((_, files)) if changed(&item.files, &files) => {
                news.push(format!("{}: a new version is downloading.", item.name));
                found.push((item.name.clone(), Some(files)));
            }
            Ok(_) => found.push((item.name.clone(), None)),
            Err(e) => {
                news.push(format!("{}: could not look for a new version ({e:#}).", item.name));
                found.push((item.name.clone(), None));
            }
        }
    }
    if found.is_empty() {
        return Ok(news);
    }
    let any_new = store::edit_queue(|q| {
        let mut any = false;
        for (name, files) in &found {
            let Some(item) = q.items.iter_mut().find(|i| &i.name == name) else { continue };
            item.last_checked = store::now();
            let Some(files) = files else { continue };
            // Files that stay exactly the same are not downloaded again.
            let dir = store::item_dir(&config, item);
            let mut checked = store::checked_files(&dir);
            checked.retain(|p| {
                let old = item.files.iter().find(|f| &f.path == p);
                let new = files.iter().find(|f| &f.path == p);
                matches!((old, new), (Some(a), Some(b)) if key(a) == key(b))
            });
            let _ = store::save_checked_files(&dir, &checked);
            if item.update.as_ref().is_some_and(|u| u.mode == Mode::KeepOld) {
                // Files whose name stays the same would be overwritten: move them aside first.
                // Files whose name changes simply stay where they are.
                let older = format!("older/{}", date(store::now()));
                for f in item.files.iter().filter(|f| files.iter().any(|n| n.path == f.path && key(n) != key(f))) {
                    let (Ok(from), Ok(to)) = (store::safe_path(&f.path), store::safe_path(&format!("{older}/{}", f.path))) else {
                        continue;
                    };
                    let (from, to) = (dir.join(from), dir.join(to));
                    if from.exists() {
                        let _ = to.parent().map(std::fs::create_dir_all);
                        let _ = std::fs::rename(&from, &to);
                    }
                }
            } else {
                let mut old: Vec<String> =
                    item.files.iter().filter(|f| !files.iter().any(|n| n.path == f.path)).map(|f| f.path.clone()).collect();
                old.append(&mut item.old_files);
                item.old_files = old;
            }
            item.files = files.clone();
            item.complete = false;
            any = true;
        }
        Ok(any && !q.paused)
    })?;
    if any_new {
        store::start_worker()?;
    }
    Ok(news)
}

/// "2026-12-20" for a time in seconds since 1970 (UTC).
pub fn date(secs: u64) -> String {
    // Howard Hinnant's days-to-civil.
    let z = (secs / 86400) as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_798_243_200), "2026-12-26");
        assert_eq!(date(951_782_400), "2000-02-29");
    }

    #[test]
    fn loose_names() {
        assert_eq!(loose("Jan_0.8.8_x64-setup.exe"), "Jan_*_x*-setup.exe");
        assert_eq!(loose("LM-Studio-0.4.32-3-x64.exe"), "LM-Studio-*-*-x*.exe");
        assert_eq!(loose("model.gguf"), "model.gguf");
        let f = |p: &str| RemoteFile { path: p.into(), ..Default::default() };
        assert!(sources::pick(&[f("Jan_0.9.1_x64-setup.exe")], &[loose("Jan_0.8.8_x64-setup.exe")]).is_ok());
    }

    #[test]
    fn spots_changes() {
        let f = |p: &str, s: u64| RemoteFile { path: p.into(), size: s, ..Default::default() };
        assert!(!changed(&[f("a", 1), f("b", 2)], &[f("b", 2), f("a", 1)]));
        assert!(changed(&[f("a", 1)], &[f("a", 2)]));
        assert!(changed(&[f("a", 1)], &[f("a", 1), f("b", 1)]));
    }
}
