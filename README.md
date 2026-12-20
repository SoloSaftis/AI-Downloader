<p align="center"><img src="assets/icon.png" width="96" alt=""></p>

# AI Downloader

A simple download manager for AI models, for Windows and Linux. Paste a link, choose the files you want, and it downloads in the background, even for days, while the computer stays awake. It has a window, a system tray icon, a command line and an MCP server, so AI assistants can use it too.

![AI Downloader](assets/screenshot.png)

- **Browse models:** search Hugging Face from the app, sorted by trending, downloads, likes or newest, and pick the files you want.
- **Keeps the line full:** a few files download at once, and when one download is nearly done the next one already starts.
- **MCP server** for AI assistants: Settings has ready-made setup lines to copy.
- **Links from** Hugging Face (models and datasets, and mirrors like hf-mirror.com), ModelScope, Civitai, GitHub releases, or a direct link to any file.
- **Carries on where it stopped.** Files resume after a lost connection, a restart, or Pause and Resume.
- **Checks every file** against the SHA-256 the site publishes, when it publishes one.
- **Lives in the system tray.** Closing the window keeps it running; the tray tooltip shows the progress.
- **Keeps the computer awake** while it downloads (the screen can still turn off), and starts again when you sign in.
- **Shows the real progress:** speed, time left for each download, and free disk space.
- **Apps to run the models:** Ollama, LM Studio, llama.cpp, Jan, KoboldCpp and ArtCraft for Windows, Linux and macOS, straight from their makers.
- **New versions:** apps, and any download you choose, look for a new version twice a day. You pick what happens: download it and replace the old version, download it and keep the old versions too (in an `older` folder, by date), or nothing.
- **LM Studio:** GGUF models can be linked into LM Studio's models folder, without a second copy.

## Install

Download the latest release from the [Releases page](../../releases).

**Windows:** unzip it anywhere, for example in `C:\Program Files\AI Downloader`, and start `ai-downloader.exe`.

**Linux:** unpack it and run `./install.sh`. That puts the programs in `~/.local/bin` and AI Downloader in your app menu. It needs GTK 3 and a tray (AppIndicator) library, which most desktops have:

```sh
sudo apt install libgtk-3-0 libxdo3 libayatana-appindicator3-1 libxkbcommon-x11-0   # Debian, Ubuntu
sudo dnf install gtk3 libxdo libayatana-appindicator-gtk3 libxkbcommon-x11         # Fedora
```

On GNOME, the tray icon needs the "AppIndicator and KStatusNotifierItem Support" extension. Without a tray, closing the window just closes it; downloads carry on either way.

## Use

1. Press **Browse models** and search for a model, then **Choose files**. Or press **Add download** and paste a link, for example `https://huggingface.co/Qwen/Qwen3-0.6B`.
2. Tick the files you want. When a page has the same model in several sizes (several `.gguf` files), nothing is ticked at first: bigger files give better answers but need more memory.
3. Press **Add**. That's it.

Each download gets its own folder in the models folder, which is `AI-Models` in your home folder unless you change it in **Settings**. The **×** takes a download off the list; files already downloaded stay on disk.

**Apps** lists programs that run the models offline. Tick the systems you want each one for (this computer's is ticked) and press **Add**. Under **When a new version comes out** choose to replace the old version, keep the old versions too, or do nothing; apps already in the list have the same choice next to them. **Add download** suggests the apps as well. Apps go to `AI-Apps` in your home folder, one folder per app with a folder per system inside; Settings can change that, and has **Look now** to look for new versions straight away.

## Command line

```text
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
```

## MCP server

`ai-downloader-cli mcp` is an MCP server over stdio. Its tools are `list_downloads`, `search_models`, `inspect_link`, `add_download`, `pause_downloads`, `resume_downloads`, `remove_download`, `list_apps`, `add_app`, `set_updates` and `check_updates`. Downloads it adds show up in the window as well.

Claude Code:

```sh
claude mcp add ai-downloader -- /path/to/ai-downloader-cli mcp
```

Other clients (Claude Desktop, Cursor, and so on):

```json
{
  "mcpServers": {
    "ai-downloader": { "command": "/path/to/ai-downloader-cli", "args": ["mcp"] }
  }
}
```

## Private and gated models

Some models need you to sign in and accept their terms first. AI Downloader uses the token of the site the link points to, and only sends it to that site:

| Site | Token |
| --- | --- |
| Hugging Face | `HF_TOKEN`, or the token saved by `hf auth login` |
| Civitai | `CIVITAI_API_TOKEN` |
| GitHub | `GITHUB_TOKEN` |
| ModelScope | `MODELSCOPE_API_TOKEN` |

Set environment variables in your system settings (not just in one terminal) so the background downloads see them too.

## How it works

The window, the tray, the command line and the MCP server all share one download list. A separate background process does the downloading: it starts by itself when there is something to download, and stops when everything is done or paused. Files are written as `name.part` and renamed once they are complete and checked.

Settings and the list live in `%APPDATA%\ai-downloader` on Windows and `~/.config/ai-downloader` on Linux. Set `AI_DOWNLOADER_HOME` to keep them somewhere else, for example for a portable copy.

## Build

```sh
cargo build --release
```

On Linux you need `libgtk-3-dev libxdo-dev libayatana-appindicator3-dev` first. The icon is drawn from `assets/icon.svg` with `cargo run --example icon`.

## License

MIT
