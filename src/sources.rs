//! Turns a link into a list of files. Knows Hugging Face (and its mirrors), ModelScope, Civitai,
//! GitHub releases, and plain links to a single file on any website.
use crate::store::RemoteFile;
use anyhow::{Context, Result, anyhow, bail};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use reqwest::{Client, StatusCode, header};
use serde_json::Value;
use url::Url;

pub const SITES: &str = "Hugging Face, ModelScope, Civitai, GitHub releases, or a direct link to a file";

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Found {
    pub name: String,
    pub page: String,
    pub files: Vec<RemoteFile>,
    /// `owner/model`, for linking GGUF models into LM Studio.
    pub lmstudio: Option<String>,
}

impl Found {
    /// Several .gguf files are usually one model in several sizes: then nothing is ticked at first.
    /// True when the link holds the same model in several sizes, so someone has to choose.
    /// The image part (mmproj) is not a size, and a model split into parts counts once.
    pub fn several_sizes(&self) -> bool {
        let mut sizes = std::collections::HashSet::new();
        for f in &self.files {
            let name = f.path.to_lowercase();
            let file = name.rsplit('/').next().unwrap_or(&name);
            if !file.ends_with(".gguf") || file.contains("mmproj") {
                continue;
            }
            // "model-Q8_0-00001-of-00003.gguf" and its other parts are one size.
            let stem = file.trim_end_matches(".gguf");
            let stem = match stem.rsplit_once("-of-") {
                Some((before, last)) if last.chars().all(|c| c.is_ascii_digit()) => {
                    before.rsplit_once('-').map(|(s, _)| s).unwrap_or(before)
                }
                _ => stem,
            };
            // Parts may also sit in a folder per size: "Q8_0/model-00001-of-00002.gguf".
            let folder = name.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            sizes.insert(format!("{folder}/{stem}"));
        }
        sizes.len() > 1
    }
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    HuggingFace { base: String, kind: &'static str, repo: String, rev: Option<String>, path: Option<String> },
    ModelScope { base: String, repo: String, path: Option<String> },
    Civitai { model: Option<String>, version: Option<String> },
    GitHub { repo: String, tag: Option<String> },
    Direct(Url),
}

const SEGMENT: &AsciiSet =
    &CONTROLS.add(b' ').add(b'"').add(b'#').add(b'%').add(b'<').add(b'>').add(b'?').add(b'`').add(b'{').add(b'}').add(b'/');

fn enc(path: &str) -> String {
    path.split('/').map(|s| utf8_percent_encode(s, SEGMENT).to_string()).collect::<Vec<_>>().join("/")
}

/// Reads what kind of link this is, without going online.
pub fn classify(link: &str) -> Result<Kind> {
    let link = link.trim();
    // "owner/model" on its own means Hugging Face.
    let bits: Vec<&str> = link.trim_matches('/').split('/').collect();
    if !link.contains("://") && bits.len() == 2 && !bits[0].contains('.') && bits.iter().all(|b| !b.is_empty()) {
        return Ok(Kind::HuggingFace {
            base: "https://huggingface.co".into(),
            kind: "models",
            repo: bits.join("/"),
            rev: None,
            path: None,
        });
    }
    let url = Url::parse(link).or_else(|_| Url::parse(&format!("https://{link}"))).map_err(|_| anyhow!("That is not a link."))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("Only http and https links can be downloaded.");
    }
    let host = url.host_str().unwrap_or("").trim_start_matches("www.").to_lowercase();
    let parts: Vec<String> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).map(|p| percent_decode_str(p).decode_utf8_lossy().into_owned()).collect())
        .unwrap_or_default();
    let base = format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""));
    let rest = |from: usize| (parts.len() > from).then(|| parts[from..].join("/"));

    if host == "huggingface.co" || host == "hf.co" || host == "hf-mirror.com" {
        let (kind, p) = match parts.first().map(String::as_str) {
            Some("datasets") => ("datasets", &parts[1..]),
            Some("spaces") => bail!("Hugging Face Spaces are apps, not downloads."),
            _ => ("models", &parts[..]),
        };
        if p.len() < 2 {
            bail!("Open the model's page on Hugging Face and copy that link.");
        }
        let repo = format!("{}/{}", p[0], p[1]);
        let (rev, path) = match p.get(2).map(String::as_str) {
            Some("tree" | "blob" | "resolve") if p.len() > 3 => (Some(p[3].clone()), (p.len() > 4).then(|| p[4..].join("/"))),
            _ => (None, None),
        };
        let base = if host == "hf.co" { "https://huggingface.co".to_string() } else { base };
        return Ok(Kind::HuggingFace { base, kind, repo, rev, path });
    }
    if host == "modelscope.cn" || host == "modelscope.ai" {
        if parts.first().map(String::as_str) != Some("models") || parts.len() < 3 {
            bail!("Open the model's page on ModelScope and copy that link.");
        }
        let path = match parts.get(3).map(String::as_str) {
            Some("resolve") if parts.len() > 5 => rest(5),
            _ => None,
        };
        return Ok(Kind::ModelScope { base, repo: format!("{}/{}", parts[1], parts[2]), path });
    }
    if host == "civitai.com" || host == "civitai.green" {
        let version = url.query_pairs().find(|(k, _)| k == "modelVersionId").map(|(_, v)| v.into_owned());
        return match parts.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["models", id, ..] => Ok(Kind::Civitai { model: Some(id.into()), version }),
            ["api", "download", "models", v, ..] => Ok(Kind::Civitai { model: None, version: Some(v.into()) }),
            _ => bail!("Open the model's page on Civitai and copy that link."),
        };
    }
    if host == "github.com"
        && parts.get(2).map(String::as_str) == Some("releases")
        && parts.get(3).map(String::as_str) != Some("download")
    {
        let tag = match parts.get(3).map(String::as_str) {
            Some("tag") => parts.get(4).cloned(),
            _ => None,
        };
        return Ok(Kind::GitHub { repo: format!("{}/{}", parts[0], parts[1]), tag });
    }
    Ok(Kind::Direct(url))
}

pub fn client() -> Client {
    Client::builder()
        .user_agent(concat!("ai-downloader/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .http1_only()
        .build()
        .expect("http client")
}

/// A token for the site, from the usual environment variable or the Hugging Face login file.
/// Only ever sent to that site.
pub fn token(url: &str) -> Option<String> {
    let host = Url::parse(url).ok()?.host_str()?.to_lowercase();
    let env = |n: &str| std::env::var(n).ok().filter(|t| !t.trim().is_empty()).map(|t| t.trim().to_string());
    match host.as_str() {
        "huggingface.co" => env("HF_TOKEN").or_else(|| {
            let home = std::env::var_os("HF_HOME")
                .map(Into::into)
                .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".cache").join("huggingface"));
            std::fs::read_to_string(home.join("token")).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
        }),
        "civitai.com" | "civitai.green" => env("CIVITAI_API_TOKEN").or_else(|| env("CIVITAI_TOKEN")),
        "api.github.com" | "github.com" => env("GITHUB_TOKEN"),
        "modelscope.cn" | "modelscope.ai" => env("MODELSCOPE_API_TOKEN"),
        _ => None,
    }
}

pub fn request(client: &Client, url: &str) -> reqwest::RequestBuilder {
    let r = client.get(url);
    match token(url) {
        Some(t) => r.bearer_auth(t),
        None => r,
    }
}

async fn json(client: &Client, url: &str) -> Result<Value> {
    let r = request(client, url).send().await.with_context(|| format!("Could not reach {}", host(url)))?;
    match r.status() {
        s if s.is_success() => Ok(r.json().await?),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            bail!("{} needs you to sign in for this one. See \"Private and gated models\" in the README.", host(url))
        }
        StatusCode::NOT_FOUND => bail!("Nothing found at that link. Check that it is right and public."),
        s => bail!("{} answered {}", host(url), s),
    }
}

/// How to order the results of a model search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Trending,
    Downloads,
    Likes,
    Newest,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Trending, Sort::Downloads, Sort::Likes, Sort::Newest];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Trending => "Trending",
            Sort::Downloads => "Most downloaded",
            Sort::Likes => "Most liked",
            Sort::Newest => "Newest",
        }
    }

    pub fn parse(s: &str) -> Result<Sort> {
        Ok(match s.trim().to_lowercase().as_str() {
            "" | "trending" => Sort::Trending,
            "downloads" | "most_downloaded" => Sort::Downloads,
            "likes" | "most_liked" => Sort::Likes,
            "newest" | "new" | "latest" => Sort::Newest,
            _ => bail!("Unknown order {s:?}: use trending, downloads, likes or newest."),
        })
    }

    fn api(self) -> &'static str {
        match self {
            Sort::Trending => "trendingScore",
            Sort::Downloads => "downloads",
            Sort::Likes => "likes",
            Sort::Newest => "createdAt",
        }
    }
}

/// One model from a search on Hugging Face.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ModelInfo {
    /// "owner/name"
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    /// The day it was made, as "2026-12-20".
    pub made: String,
    /// What it does, such as "text-generation", when the page says.
    pub task: Option<String>,
}

impl ModelInfo {
    pub fn link(&self) -> String {
        format!("https://huggingface.co/{}", self.id)
    }
}

/// Searches the models on Hugging Face. `gguf_only` keeps the ones with .gguf files,
/// which run in LM Studio, Ollama, llama.cpp, Jan and KoboldCpp.
pub async fn search_models(query: &str, sort: Sort, gguf_only: bool, limit: usize) -> Result<Vec<ModelInfo>> {
    let mut url = Url::parse("https://huggingface.co/api/models")?;
    {
        let mut q = url.query_pairs_mut();
        if !query.trim().is_empty() {
            q.append_pair("search", query.trim());
        }
        q.append_pair("sort", sort.api());
        q.append_pair("direction", "-1");
        q.append_pair("limit", &limit.clamp(1, 100).to_string());
        if gguf_only {
            q.append_pair("filter", "gguf");
        }
    }
    let list = json(&client(), url.as_str()).await?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(ModelInfo {
                id: m["id"].as_str()?.to_string(),
                downloads: m["downloads"].as_u64().unwrap_or(0),
                likes: m["likes"].as_u64().unwrap_or(0),
                made: m["createdAt"].as_str().unwrap_or("").chars().take(10).collect(),
                task: m["pipeline_tag"].as_str().map(String::from),
            })
        })
        .collect())
}

/// 9379864 becomes "9.4 M".
pub fn human_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1} K", n as f64 / 1e3),
        _ => format!("{:.1} M", n as f64 / 1e6),
    }
}

fn host(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
}

pub async fn inspect(link: &str) -> Result<Found> {
    let client = client();
    let found = match classify(link)? {
        Kind::HuggingFace { base, kind, repo, rev, path } => hugging_face(&client, &base, kind, &repo, rev, path).await?,
        Kind::ModelScope { base, repo, path } => modelscope(&client, &base, &repo, path).await?,
        Kind::Civitai { model, version } => civitai(&client, model, version).await?,
        Kind::GitHub { repo, tag } => github(&client, &repo, tag).await?,
        Kind::Direct(url) => direct(&client, url).await?,
    };
    if found.files.is_empty() {
        bail!("There are no files to download at that link.");
    }
    Ok(found)
}

async fn hugging_face(
    client: &Client,
    base: &str,
    kind: &'static str,
    repo: &str,
    rev: Option<String>,
    path: Option<String>,
) -> Result<Found> {
    let info = json(
        client,
        &format!("{base}/api/{kind}/{repo}{}", rev.as_ref().map(|r| format!("/revision/{}", enc(r))).unwrap_or_default()),
    )
    .await?;
    let repo = info["id"].as_str().unwrap_or(repo).to_string();
    let sha = info["sha"].as_str().context("Hugging Face did not say which version this is")?.to_string();
    let prefix = if kind == "datasets" { format!("{base}/datasets/{repo}") } else { format!("{base}/{repo}") };
    let mut files = Vec::new();
    let mut next = Some(format!(
        "{base}/api/{kind}/{repo}/tree/{sha}{}?recursive=true&limit=1000",
        path.as_ref().map(|p| format!("/{}", enc(p))).unwrap_or_default()
    ));
    while let Some(url) = next.take() {
        let r = request(client, &url).send().await?.error_for_status().map_err(|e| anyhow!("Could not list the files: {e}"))?;
        next = r.headers().get(header::LINK).and_then(|l| l.to_str().ok()).and_then(|l| {
            l.split(',').find(|p| p.contains("rel=\"next\"")).and_then(|p| p.split(['<', '>']).nth(1)).map(String::from)
        });
        let list: Value = r.json().await?;
        for f in list.as_array().into_iter().flatten().filter(|f| f["type"] == "file") {
            let p = f["path"].as_str().unwrap_or_default().to_string();
            files.push(RemoteFile {
                url: format!("{prefix}/resolve/{sha}/{}", enc(&p)),
                size: f["size"].as_u64().unwrap_or(0),
                sha256: f["lfs"]["oid"].as_str().map(String::from),
                version: None,
                path: p,
            });
        }
    }
    // A link to one file: just that file.
    if let Some(p) = &path
        && (files.is_empty() || files.iter().all(|f| &f.path == p))
    {
        files.retain(|f| &f.path == p);
    }
    let gguf = files.iter().any(|f| f.path.to_lowercase().ends_with(".gguf"));
    Ok(Found {
        name: tidy_name(repo.split('/').next_back().unwrap_or(&repo)),
        page: prefix,
        files,
        lmstudio: gguf.then(|| repo.clone()),
    })
}

async fn modelscope(client: &Client, base: &str, repo: &str, path: Option<String>) -> Result<Found> {
    let v = json(client, &format!("{base}/api/v1/models/{repo}/repo/files?Revision=master&Recursive=true")).await?;
    let rev = "master";
    let mut files: Vec<RemoteFile> = v["Data"]["Files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["Type"] == "blob")
        .map(|f| {
            let p = f["Path"].as_str().unwrap_or_default().to_string();
            RemoteFile {
                url: format!("{base}/models/{repo}/resolve/{rev}/{}", enc(&p)),
                size: f["Size"].as_u64().unwrap_or(0),
                sha256: f["Sha256"].as_str().filter(|s| s.len() == 64).map(String::from),
                version: None,
                path: p,
            }
        })
        .collect();
    if let Some(p) = &path {
        files.retain(|f| &f.path == p);
    }
    let gguf = files.iter().any(|f| f.path.to_lowercase().ends_with(".gguf"));
    Ok(Found {
        name: tidy_name(repo.split('/').next_back().unwrap_or(repo)),
        page: format!("{base}/models/{repo}"),
        files,
        lmstudio: gguf.then(|| repo.to_string()),
    })
}

async fn civitai(client: &Client, model: Option<String>, version: Option<String>) -> Result<Found> {
    let api = "https://civitai.com/api/v1";
    let (name, page, v) = match (model, version) {
        (Some(m), version) => {
            let info = json(client, &format!("{api}/models/{m}")).await?;
            let versions = info["modelVersions"].as_array().cloned().unwrap_or_default();
            let v = match &version {
                Some(id) => versions
                    .into_iter()
                    .find(|v| v["id"].as_u64().is_some_and(|n| n.to_string() == *id))
                    .context("That version of the model was not found")?,
                None => versions.into_iter().next().context("This model has no versions to download")?,
            };
            let name = format!("{} {}", info["name"].as_str().unwrap_or(&m), v["name"].as_str().unwrap_or(""));
            (name, format!("https://civitai.com/models/{m}?modelVersionId={}", v["id"]), v)
        }
        (None, Some(id)) => {
            let v = json(client, &format!("{api}/model-versions/{id}")).await?;
            let name = format!("{} {}", v["model"]["name"].as_str().unwrap_or("Civitai model"), v["name"].as_str().unwrap_or(""));
            (name, format!("https://civitai.com/models/{}?modelVersionId={id}", v["modelId"]), v)
        }
        _ => bail!("Open the model's page on Civitai and copy that link."),
    };
    let files = v["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| RemoteFile {
            path: f["name"].as_str().unwrap_or("model").to_string(),
            url: f["downloadUrl"].as_str().unwrap_or_default().to_string(),
            // Civitai gives sizes in KB, rounded: only a guide. The checksum is what counts.
            size: (f["sizeKB"].as_f64().unwrap_or(0.0) * 1024.0).round() as u64,
            sha256: f["hashes"]["SHA256"].as_str().map(|s| s.to_lowercase()),
            version: None,
        })
        .collect();
    Ok(Found { name: tidy_name(&name), page, files, lmstudio: None })
}

async fn github(client: &Client, repo: &str, tag: Option<String>) -> Result<Found> {
    let which = tag.as_ref().map(|t| format!("tags/{}", enc(t))).unwrap_or_else(|| "latest".into());
    let mut r = json(client, &format!("https://api.github.com/repos/{repo}/releases/{which}")).await?;
    // Some projects (llama.cpp) only publish pre-releases, and their "latest" holds next to nothing.
    if tag.is_none() && r["assets"].as_array().is_none_or(|a| a.len() <= 1) {
        let list = json(client, &format!("https://api.github.com/repos/{repo}/releases?per_page=10")).await?;
        if let Some(newest) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|x| x["draft"] != true && x["assets"].as_array().is_some_and(|a| a.len() > 1))
        {
            r = newest.clone();
        }
    }
    let files = r["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| RemoteFile {
            path: a["name"].as_str().unwrap_or_default().to_string(),
            url: a["browser_download_url"].as_str().unwrap_or_default().to_string(),
            size: a["size"].as_u64().unwrap_or(0),
            sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(String::from),
            version: None,
        })
        .collect();
    let name = format!("{} {}", repo.split('/').next_back().unwrap_or(repo), r["tag_name"].as_str().unwrap_or(""));
    Ok(Found { name: tidy_name(&name), page: r["html_url"].as_str().unwrap_or_default().to_string(), files, lmstudio: None })
}

async fn direct(client: &Client, url: Url) -> Result<Found> {
    let r = request(client, url.as_str())
        .header(header::RANGE, "bytes=0-0")
        .send()
        .await
        .with_context(|| format!("Could not reach {}", url.host_str().unwrap_or("")))?;
    if !r.status().is_success() {
        bail!("{} answered {}", url.host_str().unwrap_or(""), r.status());
    }
    let h = r.headers();
    if h.get(header::CONTENT_TYPE).and_then(|c| c.to_str().ok()).is_some_and(|c| c.starts_with("text/html")) {
        bail!("That link is a web page, not a file. Supported: {SITES}.");
    }
    let size = h
        .get(header::CONTENT_RANGE)
        .and_then(|c| c.to_str().ok())
        .and_then(|c| c.rsplit('/').next())
        .and_then(|n| n.parse().ok())
        .or_else(|| (r.status() == StatusCode::OK).then(|| r.content_length()).flatten())
        .unwrap_or(0);
    let from_header = h.get(header::CONTENT_DISPOSITION).and_then(|c| c.to_str().ok()).and_then(|c| {
        c.split(';').map(str::trim).find_map(|p| {
            p.strip_prefix("filename*=UTF-8''")
                .map(|n| percent_decode_str(n).decode_utf8_lossy().into_owned())
                .or_else(|| p.strip_prefix("filename=").map(|n| n.trim_matches('"').to_string()))
        })
    });
    let final_url = r.url().clone();
    // The server's own word for this version of the file, so a new version can be noticed later.
    let version = h
        .get(header::ETAG)
        .or_else(|| h.get(header::LAST_MODIFIED))
        .and_then(|v| v.to_str().ok())
        .map(|v| format!("{} {v}", final_url.path()));
    let name = from_header
        .or_else(|| {
            final_url
                .path_segments()
                .and_then(|mut s| s.next_back())
                .map(|n| percent_decode_str(n).decode_utf8_lossy().into_owned())
        })
        .map(|n| n.replace(['/', '\\'], "_"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "download".into());
    let folder = tidy_name(name.rsplit_once('.').map(|(a, _)| a).unwrap_or(&name));
    Ok(Found {
        name: folder,
        page: url.to_string(),
        files: vec![RemoteFile { path: name, url: url.to_string(), size, sha256: None, version }],
        lmstudio: None,
    })
}

/// A folder name from a model name: without "-GGUF" and without characters Windows does not allow.
pub fn tidy_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '-' } else { c }).collect();
    let n = n.trim().trim_end_matches('.');
    let lower = n.to_lowercase();
    let n = if lower.ends_with("-gguf") && n.len() > 5 { &n[..n.len() - 5] } else { n };
    if n.is_empty() { "download".into() } else { n.chars().take(100).collect() }
}

/// For the command line and MCP: picks files by exact path or a simple `*` pattern.
pub fn pick(files: &[RemoteFile], wanted: &[String]) -> Result<Vec<RemoteFile>> {
    let mut out = Vec::new();
    for w in wanted {
        let hits: Vec<_> = files.iter().filter(|f| glob(&w.to_lowercase(), &f.path.to_lowercase())).collect();
        if hits.is_empty() {
            bail!("No file matches {w:?}");
        }
        for h in hits {
            if !out.contains(h) {
                out.push(h.clone());
            }
        }
    }
    Ok(out)
}

fn glob(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, tail)) => {
            text.starts_with(head)
                && (0..=text.len() - head.len())
                    .any(|i| text.is_char_boundary(head.len() + i) && glob(tail, &text[head.len() + i..]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_links() {
        let hf = |l: &str| match classify(l).unwrap() {
            Kind::HuggingFace { repo, rev, path, kind, .. } => (kind, repo, rev, path),
            k => panic!("{k:?}"),
        };
        assert_eq!(hf("https://huggingface.co/Org/Model-GGUF"), ("models", "Org/Model-GGUF".into(), None, None));
        assert_eq!(
            hf("http://huggingface.co/Org/Model-GGUF/tree/main"),
            ("models", "Org/Model-GGUF".into(), Some("main".into()), None)
        );
        assert_eq!(
            hf("https://huggingface.co/Org/M/blob/main/sub/a%20b.gguf?download=true"),
            ("models", "Org/M".into(), Some("main".into()), Some("sub/a b.gguf".into()))
        );
        assert_eq!(hf("huggingface.co/datasets/Org/D"), ("datasets", "Org/D".into(), None, None));
        assert_eq!(hf("Org/Model"), ("models", "Org/Model".into(), None, None));
        assert!(
            matches!(classify("https://modelscope.cn/models/Qwen/Q-GGUF/files").unwrap(), Kind::ModelScope { repo, path: None, .. } if repo == "Qwen/Q-GGUF")
        );
        assert_eq!(
            classify("https://civitai.com/models/7808/easynegative?modelVersionId=9208").unwrap(),
            Kind::Civitai { model: Some("7808".into()), version: Some("9208".into()) }
        );
        assert_eq!(
            classify("https://civitai.com/api/download/models/9208").unwrap(),
            Kind::Civitai { model: None, version: Some("9208".into()) }
        );
        assert_eq!(
            classify("https://github.com/o/r/releases/tag/v1").unwrap(),
            Kind::GitHub { repo: "o/r".into(), tag: Some("v1".into()) }
        );
        assert!(matches!(classify("https://github.com/o/r/releases/download/v1/x.zip").unwrap(), Kind::Direct(_)));
        assert!(matches!(classify("https://example.com/files/model.bin").unwrap(), Kind::Direct(_)));
        assert!(classify("https://huggingface.co/spaces/a/b").is_err());
        assert!(classify("ftp://example.com/x").is_err());
    }

    #[test]
    fn names_and_patterns() {
        assert_eq!(tidy_name("Muse-Glimmer-1.5-30B-Uncensored-GGUF"), "Muse-Glimmer-1.5-30B-Uncensored");
        assert_eq!(tidy_name("a:b/c?"), "a-b-c-");
        let f = |p: &str| RemoteFile { path: p.into(), ..Default::default() };
        let found = |names: &[&str]| Found { files: names.iter().map(|n| f(n)).collect(), ..Default::default() };
        assert!(!found(&["gemma-12b-q4_0.gguf", "mmproj-gemma-12b-q4_0.gguf", "README.md"]).several_sizes());
        assert!(!found(&["Q8_0/m-Q8_0-00001-of-00002.gguf", "Q8_0/m-Q8_0-00002-of-00002.gguf"]).several_sizes());
        assert!(
            !found(&["m-Q8_0-00001-of-00003.gguf", "m-Q8_0-00002-of-00003.gguf", "m-Q8_0-00003-of-00003.gguf"]).several_sizes()
        );
        assert!(found(&["m-Q4_K_M.gguf", "m-Q8_0.gguf", "mmproj-F16.gguf"]).several_sizes());
        assert!(found(&["Q4/m-00001-of-00002.gguf", "Q4/m-00002-of-00002.gguf", "Q8/m-00001-of-00002.gguf"]).several_sizes());
        let files = [f("m-Q4_K_M.gguf"), f("m-Q8_0.gguf"), f("mmproj-F16.gguf"), f("README.md")];
        assert_eq!(pick(&files, &["*q4_k_m*".into(), "mmproj*".into()]).unwrap().len(), 2);
        assert!(pick(&files, &["nothing".into()]).is_err());
        assert_eq!(enc("a b/c#d.gguf"), "a%20b/c%23d.gguf");
    }
}
