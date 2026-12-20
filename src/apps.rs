//! Programs that run AI models offline, ready to add with one click.
//! Each one is fetched from where its makers publish it, per platform.
use crate::store::{Item, Mode, Source, Update};
use crate::updates;
use anyhow::{Result, bail};

pub struct App {
    pub name: &'static str,
    pub about: &'static str,
    /// Platform folder, link, and the files to take from that link.
    pub sources: &'static [(&'static str, &'static str, &'static [&'static str])],
}

/// Folder name and label.
pub const PLATFORMS: [(&str, &str); 3] = [("windows", "Windows"), ("linux", "Linux"), ("mac", "macOS")];

pub fn this_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "linux"
    }
}

const GH_OLLAMA: &str = "https://github.com/ollama/ollama/releases";
const GH_LLAMA: &str = "https://github.com/ggml-org/llama.cpp/releases";
const GH_JAN: &str = "https://github.com/janhq/jan/releases";
const GH_KOBOLD: &str = "https://github.com/LostRuins/koboldcpp/releases";
const GH_ARTCRAFT: &str = "https://github.com/storytold/artcraft/releases";

pub const APPS: &[App] = &[
    App {
        name: "Ollama",
        about: "Runs models with one command and has a simple chat window. The easiest place to start.",
        sources: &[
            ("windows", GH_OLLAMA, &["OllamaSetup.exe"]),
            ("linux", GH_OLLAMA, &["ollama-linux-amd64.tar.zst"]),
            ("mac", GH_OLLAMA, &["Ollama.dmg"]),
        ],
    },
    App {
        name: "LM Studio",
        about: "A desktop app to find, download and chat with GGUF models.",
        sources: &[
            ("windows", "https://lmstudio.ai/download/latest/win32/x64", &[]),
            ("linux", "https://lmstudio.ai/download/latest/linux/x64", &[]),
            ("mac", "https://lmstudio.ai/download/latest/darwin/arm64", &[]),
        ],
    },
    App {
        name: "llama.cpp",
        about: "The engine inside most of these apps: command-line tools and a local web chat. New builds every day.",
        sources: &[
            (
                "windows",
                GH_LLAMA,
                &["llama-*-bin-win-vulkan-x64.zip", "llama-*-bin-win-sycl-x64.zip", "llama-*-bin-win-cpu-x64.zip"],
            ),
            ("linux", GH_LLAMA, &["llama-*-bin-ubuntu-vulkan-x64.tar.gz", "llama-*-bin-ubuntu-x64.tar.gz"]),
            ("mac", GH_LLAMA, &["llama-*-bin-macos-arm64.tar.gz"]),
        ],
    },
    App {
        name: "Jan",
        about: "A friendly chat app, much like ChatGPT, that runs models offline.",
        sources: &[
            ("windows", GH_JAN, &["Jan_*_x64-setup.exe"]),
            ("linux", GH_JAN, &["Jan_*_amd64.AppImage"]),
            ("mac", GH_JAN, &["Jan_*_universal.dmg"]),
        ],
    },
    App {
        name: "KoboldCpp",
        about: "One file, nothing to install. Popular for stories and role-play.",
        sources: &[
            ("windows", GH_KOBOLD, &["koboldcpp.exe", "koboldcpp-nocuda.exe"]),
            ("linux", GH_KOBOLD, &["koboldcpp-linux-x64", "koboldcpp-linux-x64-nocuda"]),
            ("mac", GH_KOBOLD, &["koboldcpp-mac-arm64"]),
        ],
    },
    App {
        name: "ArtCraft",
        about: "Makes and edits pictures and video with AI models.",
        sources: &[
            ("windows", GH_ARTCRAFT, &["ArtCraft_*_x64-setup.exe", "ArtCraft_*_x64_en-US.msi"]),
            (
                "linux",
                GH_ARTCRAFT,
                &[
                    "artcraft-*-linux-x86_64.AppImage",
                    "artcraft-*-linux-x86_64.deb",
                    "artcraft-*-linux-x86_64.rpm",
                    "artcraft-*-linux-x86_64.flatpak",
                    "artcraft-*-linux-x86_64.tar.gz",
                ],
            ),
            ("mac", GH_ARTCRAFT, &["ArtCraft_*_universal.dmg"]),
        ],
    },
];

pub fn find(name: &str) -> Option<&'static App> {
    APPS.iter().find(|a| a.name.eq_ignore_ascii_case(name))
}

/// Where the app comes from on the chosen platforms; each platform gets its own folder.
pub fn update_rule(app: &App, platforms: &[&str], mode: Mode) -> Update {
    let sources = app
        .sources
        .iter()
        .filter(|s| platforms.contains(&s.0))
        .map(|(platform, link, patterns)| Source {
            link: link.to_string(),
            patterns: patterns.iter().map(|p| p.to_string()).collect(),
            folder: platform.to_string(),
        })
        .collect();
    Update { sources, mode }
}

/// Looks up the newest files of an app, ready to add to the list.
pub async fn prepare(app: &App, platforms: &[&str], mode: Mode) -> Result<Item> {
    let rule = update_rule(app, platforms, mode);
    if rule.sources.is_empty() {
        bail!("Choose at least one of Windows, Linux or macOS.");
    }
    let (page, files) = updates::resolve(&rule.sources).await?;
    Ok(Item {
        name: app.name.into(),
        page,
        files,
        app: true,
        update: Some(rule),
        last_checked: crate::store::now(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::pick;
    use crate::store::RemoteFile;

    fn names(list: &[&str]) -> Vec<RemoteFile> {
        list.iter().map(|n| RemoteFile { path: n.to_string(), ..Default::default() }).collect()
    }

    #[test]
    fn patterns_pick_the_right_files() {
        let llama = names(&[
            "llama-b13555-bin-win-vulkan-x64.zip",
            "llama-b13555-bin-win-sycl-x64.zip",
            "llama-b13555-bin-win-cpu-x64.zip",
            "llama-b13555-bin-win-cpu-arm64.zip",
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
            "llama-b13555-bin-ubuntu-vulkan-x64.tar.gz",
            "llama-b13555-bin-ubuntu-x64.tar.gz",
            "llama-b13555-bin-ubuntu-vulkan-arm64.tar.gz",
            "llama-b13555-bin-macos-arm64.tar.gz",
        ]);
        let app = find("llama.cpp").unwrap();
        let got = |platform: &str| {
            let p: Vec<String> = app.sources.iter().find(|s| s.0 == platform).unwrap().2.iter().map(|s| s.to_string()).collect();
            pick(&llama, &p).unwrap().into_iter().map(|f| f.path).collect::<Vec<_>>()
        };
        assert_eq!(got("windows").len(), 3);
        assert_eq!(got("linux"), ["llama-b13555-bin-ubuntu-vulkan-x64.tar.gz", "llama-b13555-bin-ubuntu-x64.tar.gz"]);
        assert_eq!(got("mac"), ["llama-b13555-bin-macos-arm64.tar.gz"]);
        let rule = update_rule(find("ollama").unwrap(), &["windows", "mac"], Mode::KeepOld);
        assert_eq!(rule.sources.len(), 2);
        assert!(APPS.iter().all(|a| a.sources.len() == 3 && crate::store::check_name(a.name).is_ok()));
    }
}
