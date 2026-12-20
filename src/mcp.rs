//! A small MCP server over standard input and output, so AI assistants can use AI Downloader.
//! Start it with `ai-downloader-cli mcp`.
use crate::sources::{self, Found};
use crate::store::{self, Item};
use crate::{apps, updates};
use crate::{human_size, human_time};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn serve() -> Result<()> {
    let rt = crate::runtime();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&rt, &msg),
            Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}})),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// Answers one JSON-RPC message; notifications get no answer.
pub fn handle(rt: &tokio::runtime::Runtime, msg: &Value) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or_default();
            Ok(json!({
                "protocolVersion": VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "ai-downloader", "title": "AI Downloader", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Downloads AI models to this computer in the background. Use inspect_link to see the files behind a link, then add_download. Large downloads take hours; use list_downloads to follow them."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let args = msg["params"]["arguments"].clone();
            let r = call(rt, msg["params"]["name"].as_str().unwrap_or_default(), if args.is_object() { args } else { json!({}) });
            Ok(match r {
                Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
                Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}),
            })
        }
        _ => Err(json!({"code": -32601, "message": format!("Unknown method {method}")})),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    })
}

fn tools() -> Value {
    let link = json!({"type": "string", "description": format!("A link to a model: {}", sources::SITES)});
    let updates_param = json!({"type": "string", "enum": ["replace", "keep_old", "off"],
        "description": "What happens when a new version comes out (looked for every 12 hours): replace = download it and remove the old version, keep_old = download it and keep the old versions in an older/<date> folder, off = nothing. Default: off for models, replace for apps."});
    json!([
        {"name": "list_downloads", "title": "List downloads", "description": "Shows every download with its progress, speed and time left, and the free disk space.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}},
        {"name": "inspect_link", "title": "Look at a link", "description": "Lists the files behind a link with their sizes, without downloading anything.",
         "inputSchema": {"type": "object", "properties": {"url": link}, "required": ["url"]}, "annotations": {"readOnlyHint": true, "openWorldHint": true}},
        {"name": "add_download", "title": "Add a download", "description": "Adds a model to the download list; it downloads in the background. When the link has the same model in several .gguf sizes, `files` must say which ones (see inspect_link).",
         "inputSchema": {"type": "object", "properties": {
            "url": link,
            "files": {"type": "array", "items": {"type": "string"}, "description": "File paths or patterns such as \"*Q4_K_M*\". Leave out to get every file."},
            "name": {"type": "string", "description": "Folder name. Leave out to use the model's name."},
            "first": {"type": "boolean", "description": "Download it before everything that is still waiting."},
            "updates": updates_param.clone()
         }, "required": ["url"]}, "annotations": {"openWorldHint": true}},
        {"name": "search_models", "title": "Search models", "description": "Searches the models on Hugging Face. Gives the links that inspect_link and add_download take.",
         "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string", "description": "Words to look for, such as \"qwen 8b\". Leave out to see what is popular."},
            "sort": {"type": "string", "enum": ["trending", "downloads", "likes", "newest"], "description": "Default trending."},
            "gguf_only": {"type": "boolean", "description": "Only models with .gguf files, which run in LM Studio, Ollama and llama.cpp. Default true."}
         }}, "annotations": {"readOnlyHint": true, "openWorldHint": true}},
        {"name": "list_apps", "title": "List apps", "description": "Lists programs that run AI models offline (Ollama, LM Studio, llama.cpp, ...) that can be downloaded and kept up to date.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}},
        {"name": "add_app", "title": "Add an app", "description": "Downloads the newest version of an app from list_apps, and by default keeps it up to date.",
         "inputSchema": {"type": "object", "properties": {
            "name": {"type": "string", "description": "The app's name from list_apps."},
            "platforms": {"type": "array", "items": {"type": "string", "enum": ["windows", "linux", "mac"]}, "description": "Which systems to download it for. Leave out for this computer's system."},
            "updates": updates_param
         }, "required": ["name"]}, "annotations": {"openWorldHint": true}},
        {"name": "set_updates", "title": "Choose what happens with new versions", "description": "Changes what happens when a new version of a download or app comes out.",
         "inputSchema": {"type": "object", "properties": {
            "name": {"type": "string"},
            "updates": {"type": "string", "enum": ["replace", "keep_old", "off"]}
         }, "required": ["name", "updates"]}, "annotations": {"idempotentHint": true}},
        {"name": "check_updates", "title": "Look for new versions", "description": "Looks now for new versions of everything that is kept up to date, and downloads them.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": {"openWorldHint": true}},
        {"name": "pause_downloads", "title": "Pause", "description": "Pauses all downloads. Finished files are kept and partly downloaded files carry on later.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": {"idempotentHint": true}},
        {"name": "resume_downloads", "title": "Resume", "description": "Carries on with the downloads.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": {"idempotentHint": true}},
        {"name": "remove_download", "title": "Remove from the list", "description": "Takes a download off the list. Files already downloaded stay on disk.",
         "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}, "annotations": {"destructiveHint": false}}
    ])
}

fn call(rt: &tokio::runtime::Runtime, tool: &str, a: Value) -> Result<String> {
    let text = |k: &str| a[k].as_str().map(str::to_string);
    match tool {
        "list_downloads" => Ok(list_text(&store::snapshot()?)),
        "inspect_link" => {
            let f = rt.block_on(sources::inspect(&text("url").unwrap_or_default()))?;
            Ok(files_text(&f))
        }
        "add_download" => {
            let wanted: Vec<String> = a["files"]
                .as_array()
                .map(|v| v.iter().filter_map(|s| s.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let mode = text("updates").map(|m| store::Mode::parse(&m)).transpose()?.filter(|m| *m != store::Mode::Off);
            let item = prepare(rt, &text("url").unwrap_or_default(), &wanted, text("name"), mode)?;
            let (name, size) = (item.name.clone(), item.size());
            let dir = store::item_dir(&store::config()?, &item);
            store::add(item, a["first"].as_bool().unwrap_or(false), false)?;
            Ok(format!("Added {name} ({}). It is downloading in the background to {}.", human_size(size), dir.display()))
        }
        "search_models" => {
            let sort = sources::Sort::parse(&text("sort").unwrap_or_default())?;
            let found = rt.block_on(sources::search_models(
                &text("query").unwrap_or_default(),
                sort,
                a["gguf_only"].as_bool().unwrap_or(true),
                25,
            ))?;
            Ok(models_text(&found))
        }
        "list_apps" => Ok(apps_text()),
        "add_app" => {
            let name = text("name").unwrap_or_default();
            let platforms: Vec<String> = a["platforms"]
                .as_array()
                .map(|v| v.iter().filter_map(|s| s.as_str().map(String::from)).collect())
                .unwrap_or_else(|| vec![apps::this_platform().to_string()]);
            let mode = text("updates").map(|m| store::Mode::parse(&m)).transpose()?.unwrap_or_default();
            add_app(rt, &name, &platforms, mode)
        }
        "set_updates" => {
            let (name, mode) = (text("name").unwrap_or_default(), store::Mode::parse(&text("updates").unwrap_or_default())?);
            store::set_update_mode(&name, mode)?;
            Ok(format!("{name}: {}.", mode.label().to_lowercase()))
        }
        "check_updates" => {
            let news = rt.block_on(updates::check(true))?;
            Ok(if news.is_empty() { "Everything is up to date.".into() } else { news.join("\n") })
        }
        "pause_downloads" => {
            store::set_paused(true)?;
            Ok("Paused.".into())
        }
        "resume_downloads" => {
            store::set_paused(false)?;
            Ok("Downloading again.".into())
        }
        "remove_download" => {
            let n = text("name").unwrap_or_default();
            store::remove(&n)?;
            Ok(format!("Removed {n} from the list. Its files are still on disk."))
        }
        _ => bail!("Unknown tool {tool}"),
    }
}

/// Shared by MCP and the command line.
pub fn prepare(
    rt: &tokio::runtime::Runtime,
    url: &str,
    wanted: &[String],
    name: Option<String>,
    updates: Option<store::Mode>,
) -> Result<Item> {
    let found = rt.block_on(sources::inspect(url))?;
    let files = if wanted.is_empty() {
        if found.several_sizes() {
            bail!(
                "This link has the same model in several sizes. Say which files you want, for example \"*Q4_K_M*\".\n\n{}",
                files_text(&found)
            );
        }
        found.files.clone()
    } else {
        sources::pick(&found.files, wanted)?
    };
    let gguf = files.iter().any(|f| f.path.to_lowercase().ends_with(".gguf"));
    let update = updates.map(|mode| store::Update {
        sources: vec![store::Source { link: url.trim().into(), patterns: wanted.to_vec(), folder: String::new() }],
        mode,
    });
    Ok(Item {
        name: name.unwrap_or(found.name),
        page: found.page,
        files,
        lmstudio: found.lmstudio.filter(|_| gguf),
        update,
        last_checked: store::now(),
        ..Default::default()
    })
}

/// Shared by MCP and the command line.
pub fn add_app(rt: &tokio::runtime::Runtime, name: &str, platforms: &[String], mode: store::Mode) -> Result<String> {
    let Some(app) = apps::find(name) else { bail!("There is no app called {name:?}.\n\n{}", apps_text()) };
    let platforms: Vec<&str> = platforms.iter().map(String::as_str).collect();
    if let Some(bad) = platforms.iter().find(|p| !apps::PLATFORMS.iter().any(|(id, _)| id == *p)) {
        bail!("Unknown system {bad:?}: use windows, linux or mac.");
    }
    let item = rt.block_on(apps::prepare(app, &platforms, mode))?;
    let (size, dir) = (item.size(), store::item_dir(&store::config()?, &item));
    store::add(item, true, true)?;
    Ok(format!(
        "Added {} ({}) for {}. It downloads to {}{}.",
        app.name,
        human_size(size),
        platforms.join(", "),
        dir.display(),
        match mode {
            store::Mode::Replace => " and is kept up to date",
            store::Mode::KeepOld => " and is kept up to date; old versions are kept in older/",
            store::Mode::Off => "",
        }
    ))
}

pub fn models_text(found: &[sources::ModelInfo]) -> String {
    if found.is_empty() {
        return "No models found.".into();
    }
    let mut s = String::new();
    for m in found {
        s += &format!(
            "{}  ({} downloads, {} likes, made {}{})\n",
            m.link(),
            sources::human_count(m.downloads),
            sources::human_count(m.likes),
            m.made,
            m.task.as_ref().map(|t| format!(", {t}")).unwrap_or_default()
        );
    }
    s
}

pub fn apps_text() -> String {
    let have: Vec<String> =
        store::queue().map(|q| q.items.into_iter().filter(|i| i.app).map(|i| i.name).collect()).unwrap_or_default();
    let mut s = String::from("Apps that run AI models offline:\n");
    for a in apps::APPS {
        s += &format!("  {:<10} {}{}\n", a.name, a.about, if have.iter().any(|h| h == a.name) { " (in your list)" } else { "" });
    }
    s
}

pub fn files_text(f: &Found) -> String {
    let mut s = format!(
        "{} ({}), {} files, {} in all:\n",
        f.name,
        f.page,
        f.files.len(),
        human_size(f.files.iter().map(|f| f.size).sum())
    );
    for file in f.files.iter().take(300) {
        s += &format!("  {}  {}\n", file.path, human_size(file.size));
    }
    if f.files.len() > 300 {
        s += &format!("  ... and {} more\n", f.files.len() - 300);
    }
    s
}

pub fn list_text(s: &store::Snapshot) -> String {
    let mut t = String::new();
    if s.rows.is_empty() {
        t += "Nothing in the list.\n";
    }
    for r in &s.rows {
        let pct = if r.total_bytes > 0 { r.done_bytes as f64 * 100.0 / r.total_bytes as f64 } else { 0.0 };
        t += &format!(
            "{:<40} {:>5.1}%  {:>9} of {:>9}  {:<14} {}\n",
            r.name,
            pct.floor(),
            human_size(r.done_bytes),
            human_size(r.total_bytes),
            r.status(),
            r.seconds_left.map(|s| format!("done in {}", human_time(s))).or_else(|| r.problem.clone()).unwrap_or_default()
        );
    }
    t += &format!(
        "\n{} to go{}. {} free in {}.",
        human_size(s.bytes_left),
        s.bytes_per_second.map(|b| format!(" at {:.1} MB/s", b / 1e6)).unwrap_or_default(),
        human_size(s.free_bytes),
        s.models_dir.display()
    );
    if s.paused {
        t += " Paused.";
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaks_mcp() {
        let rt = crate::runtime();
        let init =
            handle(&rt, &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}))
                .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(handle(&rt, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        let list = handle(&rt, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 11);
        let bad = handle(&rt, &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "nope"}})).unwrap();
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(handle(&rt, &json!({"jsonrpc": "2.0", "id": 4, "method": "x"})).unwrap()["error"]["code"], -32601);
    }
}
