//! Starts AI Downloader in the tray when you sign in, so downloads carry on after a restart.
use anyhow::Result;

const NAME: &str = "AI Downloader";

fn command() -> Result<String> {
    Ok(format!("\"{}\" --background", std::env::current_exe()?.display()))
}

#[cfg(windows)]
fn key() -> std::io::Result<winreg::RegKey> {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .map(|(k, _)| k)
}

#[cfg(windows)]
pub fn enabled() -> bool {
    key().and_then(|k| k.get_value::<String, _>(NAME)).is_ok()
}

#[cfg(windows)]
pub fn set(on: bool) -> Result<()> {
    let k = key()?;
    if on {
        k.set_value(NAME, &command()?)?;
    } else {
        let _ = k.delete_value(NAME);
    }
    Ok(())
}

#[cfg(not(windows))]
fn file() -> std::path::PathBuf {
    dirs::config_dir().unwrap_or_default().join("autostart").join("ai-downloader.desktop")
}

#[cfg(not(windows))]
pub fn enabled() -> bool {
    file().exists()
}

#[cfg(not(windows))]
pub fn set(on: bool) -> Result<()> {
    if on {
        std::fs::create_dir_all(file().parent().unwrap())?;
        std::fs::write(
            file(),
            format!(
                "[Desktop Entry]\nType=Application\nName={NAME}\nExec={}\nIcon=ai-downloader\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
                command()?
            ),
        )?;
    } else {
        let _ = std::fs::remove_file(file());
    }
    Ok(())
}
