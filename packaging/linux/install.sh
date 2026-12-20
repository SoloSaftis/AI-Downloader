#!/bin/sh
# Installs AI Downloader for the current user. Run it from the unpacked folder.
set -e
cd "$(dirname "$0")"
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/256x256/apps"
install -m 755 ai-downloader ai-downloader-cli "$HOME/.local/bin/"
install -m 644 icon.png "$HOME/.local/share/icons/hicolor/256x256/apps/ai-downloader.png"
sed "s|^Exec=ai-downloader|Exec=$HOME/.local/bin/ai-downloader|" ai-downloader.desktop > "$HOME/.local/share/applications/ai-downloader.desktop"
echo "Installed. Start AI Downloader from your app menu, or run: ai-downloader"
