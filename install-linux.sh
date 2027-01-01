#!/bin/sh
# Installs Byteshell for you alone, with its icon and an entry in the menu of apps.
# In the source folder it builds the program first. A download already has it.
# If something it needs is missing, it shows the command that adds it and asks before running it.
set -e
cd "$(dirname "$0")"

# Shows a command and runs it if you agree. Without anyone to ask, it does not run.
offer() {
  echo "$1"
  echo "  $2"
  answer=n
  if [ -t 0 ]; then
    printf 'Run this now? [y/N] '
    read -r answer || true
  fi
  case "$answer" in
    [Yy]*) sh -c "$2" ;;
    *) return 1 ;;
  esac
}

# Whether there is a driver for Vulkan, which draws the window.
has_vulkan() {
  for file in /usr/share/vulkan/icd.d/*.json /etc/vulkan/icd.d/*.json; do
    if [ -e "$file" ]; then return 0; fi
  done
  return 1
}

can_build() {
  command -v cc >/dev/null && command -v pkg-config >/dev/null &&
    pkg-config --exists fontconfig xkbcommon-x11 wayland-client
}

# rustup fetches the right version by itself. Rust from elsewhere has to be new enough.
has_rust() {
  command -v cargo >/dev/null || return 1
  if command -v rustup >/dev/null; then return 0; fi
  wanted="${version#*.}"
  found="$(cargo --version | cut -d. -f2)"
  [ "$found" -ge "${wanted%%.*}" ]
}

sudo=
if [ "$(id -u)" != 0 ]; then sudo="sudo "; fi
if command -v apt-get >/dev/null; then
  # One broken source should not stop the rest, and nothing you have may be removed for this.
  add="${sudo}apt-get update; ${sudo}apt-get install -y --no-remove"
  to_run="libfontconfig1 libxkbcommon-x11-0 mesa-vulkan-drivers"
  to_build="build-essential pkg-config libfontconfig-dev libxkbcommon-x11-dev libwayland-dev"
elif command -v dnf >/dev/null; then
  add="${sudo}dnf install -y"
  to_run="fontconfig libxkbcommon-x11 vulkan-loader mesa-vulkan-drivers"
  to_build="gcc gcc-c++ make pkgconf-pkg-config fontconfig-devel libxkbcommon-x11-devel wayland-devel"
else
  add=
fi
# Only if it is missing: Fedora's relatives come with a small one that does not go with the full one.
if ! command -v curl >/dev/null; then to_run="curl $to_run"; fi

if [ -f Cargo.toml ]; then
  if ! can_build; then
    if [ -z "$add" ]; then
      echo "First install a C compiler, pkg-config and the development files of fontconfig, xkbcommon-x11 and wayland."
      exit 1
    fi
    packages="$to_build"
    if ! has_vulkan; then packages="$packages $to_run"; fi
    offer "Some things needed to build Byteshell are missing. This adds them:" "$add $packages" || exit 1
  fi
  # Rust may be there already, but not yet known to this terminal.
  rust="${CARGO_HOME:-$HOME/.cargo}/env"
  if [ -f "$rust" ]; then . "$rust"; fi
  version="$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)"
  if ! has_rust; then
    if command -v curl >/dev/null; then
      get="curl --proto '=https' --tlsv1.2 -sSf"
    else
      get="wget -qO-"
    fi
    offer "Rust $version or newer is missing. This adds it for you alone, from rustup.rs:" \
      "$get https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain $version" || exit 1
    if [ -f "$rust" ]; then . "$rust"; fi
    if ! has_rust; then
      echo "Rust could not be installed."
      exit 1
    fi
  fi
  cargo build --release
  program=target/release/byteshell
else
  program=byteshell
fi
libraries="$(ldd "$program" 2>&1 || true)"
if echo "$libraries" | grep -q "version .* not found"; then
  echo "This system is too old for the download. Build Byteshell from its source instead:"
  echo "  https://github.com/pyshawon/byteshell#build-it-yourself"
  exit 1
fi
# Byteshell runs this itself to update. A version that cannot start must not take the place of one that can.
if [ ! -t 0 ] && echo "$libraries" | grep -q "=> not found"; then
  echo "This version needs something that is missing here:"
  echo "$libraries" | grep "=> not found"
  if [ -n "$add" ]; then echo "This adds it: $add $to_run"; fi
  exit 1
fi
# curl is for looking for new versions.
if ! has_vulkan || ! command -v curl >/dev/null || echo "$libraries" | grep -q "=> not found"; then
  if [ -n "$add" ]; then
    offer "Some things Byteshell needs to start are missing. This adds them:" "$add $to_run" ||
      echo "Going on without them. Byteshell may not start, or not update."
  else
    echo "Byteshell also needs curl, fontconfig, xkbcommon-x11 and a Vulkan driver for your graphics card."
  fi
fi
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin"
icons="$data/icons/hicolor"
mkdir -p "$bin" "$data/applications" "$icons/scalable/apps" "$icons/256x256/apps" "$icons/128x128/apps"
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
# The app itself comes last, so a failure before this leaves the old version as it was.
# Swapped in when it is complete: the old one may be running, and a full disk must not leave half of one.
trap 'rm -f "$bin/.byteshell.new"' EXIT
cp "$program" "$bin/.byteshell.new"
chmod 755 "$bin/.byteshell.new"
mv -f "$bin/.byteshell.new" "$bin/byteshell"
# These only make the icon appear sooner.
update-desktop-database "$data/applications" 2>/dev/null || true
touch "$icons" 2>/dev/null || true
# Only if there is one already: a new one would hide icons that other apps add later.
if [ -e "$icons/icon-theme.cache" ]; then
  gtk-update-icon-cache -t "$icons" 2>/dev/null || true
fi
echo "Installed $bin/byteshell"
