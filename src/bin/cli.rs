//! Command line and MCP server for AI Downloader.
use ai_downloader::{engine, mcp, sources, store};
use anyhow::{Result, bail};

const HELP: &str = "AI Downloader

Usage:
  ai-downloader-cli list                         Show the downloads and their progress
  ai-downloader-cli inspect <link>               Show the files behind a link
  ai-downloader-cli add <link> [options]         Add a download
      --files <a,b,...>    Only these files (paths or patterns such as *Q4_K_M*)
      --name <folder>      Folder name (default: the model's name)
      --first              Before everything that is still waiting
      --existing           Use a folder that already has files (keeps those that check out)
      --updates <choice>   When a new version comes out: replace, keep-old or off (default off)
  ai-downloader-cli search [words] [options]     Search the models on Hugging Face
      --sort <order>       trending (default), downloads, likes or newest
      --all                Not only models with .gguf files
  ai-downloader-cli apps                         Show the apps that run models offline
  ai-downloader-cli add-app <name> [options]     Download an app and keep it up to date
      --platforms <a,b>    windows, linux and/or mac (default: this computer)
      --updates <choice>   When a new version comes out: replace (default), keep-old or off
  ai-downloader-cli set-updates <name> <choice>  Change that later
  ai-downloader-cli update                       Look for new versions now
  ai-downloader-cli apps-folder [path]           Show or change where apps go
  ai-downloader-cli pause | resume               Pause or carry on
  ai-downloader-cli remove <name>                Take one off the list (files stay)
  ai-downloader-cli folder [path]                Show or change where models go
  ai-downloader-cli mcp                          Run the MCP server (stdio)
  ai-downloader-cli worker                       Download now, in this window

Links: Hugging Face, ModelScope, Civitai, GitHub releases, or a direct link to a file.";

fn main() {
    if let Err(e) = run() {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned();
    let option = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned());
    match args.first().map(String::as_str) {
        Some("list") => println!("{}", mcp::list_text(&store::snapshot()?)),
        Some("inspect") => {
            let f = ai_downloader::runtime().block_on(sources::inspect(&arg(1).unwrap_or_default()))?;
            print!("{}", mcp::files_text(&f));
        }
        Some("add") => {
            let Some(url) = arg(1) else { bail!("Which link?") };
            let wanted: Vec<String> =
                option("--files").map(|f| f.split(',').map(|s| s.trim().to_string()).collect()).unwrap_or_default();
            let mut mode = option("--updates").map(|m| store::Mode::parse(&m)).transpose()?;
            if args.iter().any(|a| a == "--keep-updated") {
                mode = Some(store::Mode::Replace);
            }
            let mode = mode.filter(|m| *m != store::Mode::Off);
            let item = mcp::prepare(&ai_downloader::runtime(), &url, &wanted, option("--name"), mode)?;
            let name = item.name.clone();
            store::add(item, args.iter().any(|a| a == "--first"), args.iter().any(|a| a == "--existing"))?;
            println!("Added {name}.");
        }
        Some("search") => {
            let words: Vec<&str> = args[1..]
                .iter()
                .enumerate()
                .filter(|(i, a)| !a.starts_with("--") && (*i == 0 || args[*i] != "--sort"))
                .map(|(_, a)| a.as_str())
                .collect();
            let sort = sources::Sort::parse(&option("--sort").unwrap_or_default())?;
            let gguf = !args.iter().any(|a| a == "--all");
            let found = ai_downloader::runtime().block_on(sources::search_models(&words.join(" "), sort, gguf, 25))?;
            print!("{}", mcp::models_text(&found));
        }
        Some("apps") => print!("{}", mcp::apps_text()),
        Some("add-app") => {
            let Some(name) = arg(1) else { bail!("Which app? See: ai-downloader-cli apps") };
            let platforms: Vec<String> = option("--platforms")
                .map(|p| p.split(',').map(|s| s.trim().to_lowercase()).collect())
                .unwrap_or_else(|| vec![ai_downloader::apps::this_platform().to_string()]);
            let mut mode = option("--updates").map(|m| store::Mode::parse(&m)).transpose()?.unwrap_or_default();
            if args.iter().any(|a| a == "--no-updates") {
                mode = store::Mode::Off;
            }
            println!("{}", mcp::add_app(&ai_downloader::runtime(), &name, &platforms, mode)?);
        }
        Some("set-updates") => {
            let (Some(name), Some(mode)) = (arg(1), arg(2)) else { bail!("Usage: set-updates <name> replace|keep-old|off") };
            let mode = store::Mode::parse(&mode)?;
            store::set_update_mode(&name, mode)?;
            println!("{name}: {}.", mode.label().to_lowercase());
        }
        Some("update") => {
            let news = ai_downloader::runtime().block_on(ai_downloader::updates::check(true))?;
            println!("{}", if news.is_empty() { "Everything is up to date.".to_string() } else { news.join("\n") });
        }
        Some("apps-folder") => match arg(1) {
            None => println!("{}", store::config()?.apps_dir.display()),
            Some(p) => {
                let mut c = store::config()?;
                c.apps_dir = std::path::absolute(p)?;
                store::save_config(&c)?;
                println!("Apps now go to {}", c.apps_dir.display());
            }
        },
        Some("pause") => store::set_paused(true)?,
        Some("resume") => store::set_paused(false)?,
        Some("remove") => store::remove(&arg(1).unwrap_or_default())?,
        Some("folder") => match arg(1) {
            None => println!("{}", store::config()?.models_dir.display()),
            Some(p) => {
                let mut c = store::config()?;
                c.models_dir = std::path::absolute(p)?;
                store::save_config(&c)?;
                println!("Models now go to {}", c.models_dir.display());
            }
        },
        Some("mcp") => mcp::serve()?,
        Some("worker") => engine::run_worker()?,
        Some("--version" | "-V") => println!("ai-downloader {}", env!("CARGO_PKG_VERSION")),
        _ => println!("{HELP}"),
    }
    Ok(())
}
