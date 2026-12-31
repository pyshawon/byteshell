#!/bin/sh
# Installs Byteshell for you alone, with its icon and an entry in the menu of apps.
# In the source folder it builds the program first. A download already has it.
set -e
cd "$(dirname "$0")"
if [ -f Cargo.toml ]; then
  cargo build --release
  program=target/release/byteshell
else
  program=byteshell
fi
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin"
icons="$data/icons/hicolor"
mkdir -p "$bin" "$data/applications" "$icons/scalable/apps" "$icons/256x256/apps" "$icons/128x128/apps"
# Not written over in place: the old one may be running.
rm -f "$bin/byteshell"
cp "$program" "$bin/"
cp assets/icon.svg "$icons/scalable/apps/byteshell.svg"
cp assets/icon-256.png "$icons/256x256/apps/byteshell.png"
cp assets/icon-128.png "$icons/128x128/apps/byteshell.png"
cat > "$data/applications/byteshell.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Byteshell
Comment=A small, fast terminal with tabs in the sidebar
Exec="$bin/byteshell"
Icon=byteshell
Terminal=false
Categories=System;TerminalEmulator;
Keywords=shell;prompt;command;ssh;
StartupWMClass=byteshell
DESKTOP
# These only make the icon appear sooner.
update-desktop-database "$data/applications" 2>/dev/null || true
touch "$icons"
# Only if there is one already: a new one would hide icons that other apps add later.
if [ -e "$icons/icon-theme.cache" ]; then
  gtk-update-icon-cache -t "$icons" 2>/dev/null || true
fi
echo "Installed $bin/byteshell"
