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
            let item = mcp::prepare(&ai_downloader::runtime(), &url, &wanted, option("--name"))?;
            let name = item.name.clone();
            store::add(item, args.iter().any(|a| a == "--first"), args.iter().any(|a| a == "--existing"))?;
            println!("Added {name}.");
        }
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
