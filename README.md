<p align="center"><img src="assets/icon.svg" width="160" alt="The Byteshell logo: a shell of eight ribs with a cursor as its pearl"></p>

# Byteshell

A small terminal for Mac and Linux. Tabs and your SSH servers in a sidebar, two themes, and
nothing else: no accounts, no AI, no telemetry. It never goes online by itself; only the
servers you open are connected to, with your system's own `ssh` and `sftp`.

## Install

### Download

Get the file for your computer from [Releases](https://github.com/pyshawon/byteshell/releases).

| | File |
|---|---|
| Mac with an M1 or newer | `byteshell-mac-arm64.zip` |
| Mac with an Intel chip | `byteshell-mac-x86_64.zip` |
| Linux on Intel or AMD | `byteshell-linux-x86_64.tar.gz` |
| Linux on ARM | `byteshell-linux-aarch64.tar.gz` |

**Mac:** unzip it and drag `Byteshell.app` to Applications. macOS blocks it the first time,
because the app is not signed with a paid Apple developer account. To allow it:

1. Open Byteshell once and close the warning.
2. Go to System Settings → Privacy & Security, scroll down and press **Open Anyway**.

You do this once for each version you download. If you would rather not, build it yourself:
an app built on your own Mac opens normally.

**Linux:** unpack it and run the installer. It needs no root: the program goes to
`~/.local/bin`, with its icon and an entry in your menu of apps.

```
tar xzf byteshell-linux-x86_64.tar.gz
cd byteshell
./install-linux.sh
```

A normal desktop has all it needs. If something is missing on Debian, Ubuntu or Fedora, the installer
shows the command that adds it and asks before running it; only that part uses `sudo`. Saved server
passwords need a password store, such as GNOME Keyring or KWallet.

To check a download, compare `shasum -a 256 <file>` with `SHA256SUMS` on the same page.

### Build it yourself

```
git clone https://github.com/pyshawon/byteshell
cd byteshell
```

- **Mac:** needs [Rust](https://rustup.rs) and Apple's command line tools (`xcode-select --install`).
  Run `./bundle-mac.sh`, then drag `dist/Byteshell.app` to Applications.
- **Linux:** run `./install-linux.sh`. On Debian, Ubuntu and Fedora it offers to add what is missing,
  Rust too. It shows each command and asks first.
- **Only the program**, without an icon or a menu entry: `cargo build --release`, then run
  `target/release/byteshell`.

### Remove

- **Mac:** delete `Byteshell.app`.
- **Linux:** delete `~/.local/bin/byteshell`, `~/.local/share/applications/byteshell.desktop` and
  the `byteshell` icons in `~/.local/share/icons/hicolor`.

Your settings and servers are in `~/.config/byteshell`. Saved passwords are in the Mac's Keychain or
your Linux password store, under `byteshell-server`. To remove them too, delete those servers in the
app first.

## Keys

| | Mac | Linux |
|---|---|---|
| New window | Cmd+N | Ctrl+Shift+N |
| New tab, close tab | Cmd+T, Cmd+W | Ctrl+Shift+T, Ctrl+Shift+W |
| Rename the tab | Cmd+R, or double-click it | Ctrl+Shift+R, or double-click it |
| Go to a tab (9 is the last) | Cmd+1..9 | Alt+1..9 |
| Next, previous tab | Ctrl+Tab, Ctrl+Shift+Tab | the same |
| Copy, paste | Cmd+C, Cmd+V | Ctrl+Shift+C, Ctrl+Shift+V |
| Clear | Cmd+K | Ctrl+Shift+K |
| Fold the sidebar | Cmd+B | Ctrl+Shift+B |
| Text size | Cmd + - 0 | Ctrl + - 0 |
| Files | Cmd+E | Ctrl+Shift+E |
| Settings | Cmd+, | Ctrl+, |
| Find a server and connect | Cmd+P | Ctrl+Shift+P |

A new tab is called "New terminal" until you go to a folder or run something, and then it is named
after that. A tab you rename keeps its name until it closes; rename it to nothing to get the
automatic one back. The picture shows what runs in it, such as Claude Code, Docker or a server, and
an orange dot means it has finished or wants you. Closing the last tab opens a new one.

Each window has its own tabs. A new one is also in the right-click menu of the app in the Dock. The
app ends when you close its last window.

While you type, the rest of the last command that began the same way is shown in grey. Press → or End to
take it, or go on typing. It comes from the history your shell keeps on this computer, in zsh and bash.

Right-click the terminal to copy, paste, select all or clear. Right-click a tab, a server or a file
for more. Hold Shift to select text in a program that uses the mouse itself.

Rest the mouse on a web address or a path to open it or show it in its folder, or hold Cmd (Ctrl on
Linux) and click. Files that would run are only shown in their folder. On a server, only web
addresses work.

Drag the edge of the sidebar or of the files to change its width. A double click on it gives the
usual width back.

Claude Code normally redraws only the visible rows when the window changes size, which leaves broken
tables further up. This terminal has it write the whole conversation again. If something would be
lost, the old text stays as it was. That works for a Claude Code started on this computer.

When you scroll up, the line you type on (or the whole box of a program like Claude Code) stays at
the bottom, so you can read and type at once. Enter takes you back down. Full-screen programs scroll
by themselves, so this does not apply to them.

Cmd+Q, Cmd+W and the close button ask first if something is still running, in the background
too, or if you are still connected to a server. Quit in the Dock menu,
and logging out, do not.

## Files

The Files button shows the folder your shell is in, and follows it. Drag a file or folder to the
terminal to type its path, also into Claude Code. Files from Finder work the same way. Double-click
opens, and "cd here" takes the shell to the folder shown.

## Servers

A click on "Servers", above Settings, unfolds the list. Click a server to connect in a new tab; each
click opens another one. `···` beside it changes or deletes it. Names from `~/.ssh/config` are there too; `···` on one of
those makes it your own, so you can mark it as production. Production servers have a red header.

- **Key:** choose a file, or paste the key itself. A pasted key is kept in
  `~/.config/byteshell/keys`, readable only by you. Left empty, ssh uses your usual keys.
- **Password:** kept in the Mac's Keychain (on Linux, the system's password store), never in a
  file. It is sent to that server only, once per connection. If it is wrong, ssh asks in the
  terminal.
- **Files:** the Files button shows the server's files. Double-click opens a folder. Drop files
  on the terminal or the list to upload them. Downloads go to your Downloads folder, and never replace
  a file there.
- **Backup:** Settings, Servers has Export and Import. Passwords are never in the file, and keys you
  pasted only if you say so. Key files in `~/.ssh` need a backup of their own.
- If the connection is lost, the tab stays; press Enter to connect again.

Plain FTP is left out, because it sends passwords and files unencrypted.

## Settings

Press Cmd+, (Ctrl+, on Linux). Choices are saved in `~/.config/byteshell/config`,
which you can also edit yourself. It is read at start:

```
# auto, graphite or paper
theme = auto
font = Menlo
font_size = 13
# shown before each command in zsh and bash; any text, or "shell" to keep your own prompt
prompt = $
# lines kept per tab
scrollback = 10000
shell = /bin/zsh
# whether Option (Alt) works as Meta; off on a Mac, on for Linux
option_as_meta = false
# whether the list of servers is unfolded
show_servers = false
# keep the line you type on in view while you scroll up
pin_input = true
# put selected text on the clipboard at once
copy_on_select = false
# suggest the rest of a command while you type
suggestions = true
# how wide the sidebar and the files are
sidebar_width = 236
files_width = 300
```

## Contributing

Bug reports and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first; it says what
fits this project and how to report a security problem.

## Author

**Shaid Hasan Shawon**, Senior Software Engineer & Cyber Security Researcher

[GitHub](https://github.com/pyshawon) · [LinkedIn](https://www.linkedin.com/in/pyshawon/)

## Licence

MIT, see [LICENSE](LICENSE). Built with [GPUI](https://www.gpui.rs) and
[alacritty_terminal](https://github.com/alacritty/alacritty), both under the Apache 2.0 licence.
The small pictures for other programs are drawn for this app; the names belong to their owners.
