//! New versions: finding out that there is one, and putting it in the place of this one. Nothing is
//! asked or fetched unless you press a button or have said yes to a look once a day. Your system's
//! own `curl` does the fetching.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use futures::channel::oneshot;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Global, Task, Window, div};

use crate::saved::{self, SavedWindow};
use crate::servers;
use crate::settings::button;
use crate::theme::{hsla, ui};
use crate::view::Look;
use crate::{MAC, Workspace};

const PAGE: &str = "https://github.com/pyshawon/byteshell/releases";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long it says that you have the newest version.
const ANSWER: Duration = Duration::from_secs(60);
/// After a look that failed, as without a connection.
const SOON: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, Default, PartialEq)]
enum State {
    #[default]
    Unknown,
    Looking,
    Newest,
    /// There is this one.
    Found(String),
    /// You do not want to hear about it now.
    Later(String),
    Fetching(String),
    /// In place, and used from the next start.
    Ready(String),
    /// What went wrong, and the version if it was while fetching.
    Failed(String, Option<String>),
}

#[derive(Default)]
struct Updates {
    state: State,
    /// Takes the answer away again.
    fading: Option<Task<()>>,
    daily: Option<Task<()>>,
}

impl Global for Updates {}

fn set(state: State, cx: &mut App) {
    // The next version may come out while the app is open, and then this would be wrong.
    let fading = (state == State::Newest).then(|| {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ANSWER).await;
            cx.update(|cx| {
                cx.default_global::<Updates>().state = State::Unknown;
                cx.refresh_windows();
            });
        })
    });
    let updates = cx.default_global::<Updates>();
    // An earlier one ends here, so it cannot take away what is new.
    (updates.state, updates.fading) = (state, fading);
    cx.refresh_windows();
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Fetches only from a secure address, also when it is sent on to another one.
fn curl(page: &str) -> Command {
    let mut curl = Command::new("curl");
    // The tests have a page of their own.
    let kind = if cfg!(test) && page.starts_with("http:") { "=http" } else { "=https" };
    curl.args(["-q", "--proto", kind, "--silent", "--show-error", "--connect-timeout", "20"]);
    curl.stdin(Stdio::null());
    curl
}

/// Runs it, and gives what it printed or why it failed.
fn run(command: &mut Command) -> io::Result<String> {
    let output = command.output().map_err(|error| {
        let name = command.get_program().to_string_lossy().into_owned();
        // The kind says whether it is missing.
        io::Error::new(error.kind(), format!("{name} could not be started: {error}"))
    })?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        return Ok(text);
    }
    let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(io::Error::other(if why.is_empty() { text } else { why }))
}

/// The newest version. GitHub sends its address to the page of that one, so nothing else is read.
fn newest(page: &str) -> io::Result<String> {
    let mut curl = curl(page);
    curl.args(["--max-time", "30", "--output", "/dev/null", "--write-out", "%{redirect_url}"]);
    let address = run(curl.arg(format!("{page}/latest")))?;
    let version = address.rsplit_once("/tag/v").map(|(_, version)| version);
    let version = version.filter(|version| numbers(version).is_some());
    version
        .map(str::to_string)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "No version has been released yet."))
}

/// How this app can be replaced.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    /// The whole app on a Mac.
    Bundle(PathBuf),
    /// What the installer for Linux puts there.
    Installed(PathBuf),
}

fn place(program: &Path, home: &Path) -> Option<Place> {
    if cfg!(target_os = "macos") {
        let bundle =
            program.ancestors().nth(3).filter(|path| path.extension().is_some_and(|e| e == "app"))?;
        return Some(Place::Bundle(bundle.into()));
    }
    let installed = home.join(".local/bin/byteshell");
    // The system tells where the program really is, also if the home folder is reached through a link.
    let is_installed = program == installed || fs::canonicalize(&installed).is_ok_and(|real| real == program);
    is_installed.then(|| Place::Installed(program.into()))
}

fn own_place() -> Option<Place> {
    place(servers::program().ok()?, &std::env::home_dir()?)
}

fn file_name() -> String {
    // macOS has another name for this processor.
    let machine = if MAC && cfg!(target_arch = "aarch64") { "arm64" } else { std::env::consts::ARCH };
    if MAC { format!("byteshell-mac-{machine}.zip") } else { format!("byteshell-linux-{machine}.tar.gz") }
}

/// A folder that is removed again, whatever happens.
struct Work(PathBuf);

impl Work {
    fn new(parent: &Path) -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let folder = parent.join(format!(".byteshell-update-{}", std::process::id()));
        remove_left_over(parent);
        // This fails if it is there already, so it is always one of our own.
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Self(folder))
    }
}

/// Folders of a Byteshell that ended while it was fetching.
fn remove_left_over(parent: &Path) {
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let owner = name.to_str().and_then(|name| name.strip_prefix(".byteshell-update-"));
        if owner.is_some_and(servers::is_gone) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Puts each in the place of the other in one step, so there is an app at any moment.
#[cfg(target_os = "macos")]
fn swap(one: &Path, two: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let (one, two) = (CString::new(one.as_os_str().as_bytes())?, CString::new(two.as_os_str().as_bytes())?);
    // SAFETY: both are paths that end with a zero byte.
    match unsafe { libc::renamex_np(one.as_ptr(), two.as_ptr(), libc::RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(target_os = "linux")]
fn swap(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Fetches a version, checks that it arrived whole, and puts it in the place of this one.
fn install(page: &str, version: &str, place: &Place) -> io::Result<()> {
    // For a Mac beside the app, because it can only be swapped on the same disk.
    let work = match place {
        Place::Bundle(app) => {
            let parent = app.parent().unwrap_or(app);
            Work::new(parent).map_err(|error| {
                let why = "Byteshell cannot be changed where it is. Drag it to Applications and try again.";
                io::Error::other(format!("{why} ({error})"))
            })?
        }
        Place::Installed(_) => Work::new(&std::env::temp_dir())?,
    };
    let name = file_name();
    for file in [name.as_str(), "SHA256SUMS"] {
        let mut curl = curl(page);
        // Slow is fine, but not standing still.
        curl.args(["--fail", "--location", "--speed-limit", "100", "--speed-time", "60", "--output"]);
        run(curl.arg(work.0.join(file)).arg(format!("{page}/download/v{version}/{file}")))?;
    }
    let file = work.0.join(&name);
    let mut sum = if MAC { Command::new("shasum") } else { Command::new("sha256sum") };
    if MAC {
        sum.args(["-a", "256"]);
    }
    let sum = run(sum.arg(&file))?;
    let sum = sum.split_whitespace().next().unwrap_or_default();
    let sums = fs::read_to_string(work.0.join("SHA256SUMS"))?;
    let is_whole = sums.lines().any(|line| {
        let mut parts = line.split_whitespace();
        parts.next() == Some(sum) && parts.next().map(|name| name.trim_start_matches('*')) == Some(&name)
    });
    if !is_whole {
        return Err(io::Error::other("The download is damaged. Please try again."));
    }
    match place {
        Place::Bundle(app) => {
            run(Command::new("ditto").args(["-x", "-k"]).arg(&file).arg(&work.0))?;
            let new = work.0.join("Byteshell.app");
            run(Command::new("codesign").args(["--verify", "--strict"]).arg(&new))?;
            // The old one goes to the folder that is removed.
            swap(&new, app).map_err(|error| match error.kind() {
                io::ErrorKind::PermissionDenied => io::Error::other(
                    "macOS did not allow it. Turn Byteshell on in System Settings, Privacy & Security, App \
                     Management, or drag the new version to Applications yourself.",
                ),
                _ => error,
            })
        }
        Place::Installed(_) => {
            run(Command::new("tar").arg("xzf").arg(&file).arg("-C").arg(&work.0))?;
            let script = work.0.join("byteshell/install-linux.sh");
            run(Command::new("sh").arg(script).stdin(Stdio::null())).map(drop)
        }
    }
}

/// Starts or stops the look once a day, as the settings say.
pub fn daily(cx: &mut App) {
    let wanted = cx.global::<Look>().config.check_updates == Some(true);
    let task = wanted.then(|| {
        cx.spawn(async move |cx| {
            // Not while the app starts.
            cx.background_executor().timer(Duration::from_secs(5)).await;
            loop {
                let (done, is_done) = oneshot::channel();
                cx.update(|cx| look(Some(done), cx));
                // Nothing is said if there was no need to look now.
                let again = is_done.await.unwrap_or(DAY);
                cx.background_executor().timer(again).await;
            }
        })
    });
    cx.default_global::<Updates>().daily = task;
}

/// Looks for a new version. For the `daily` one, which wants to know when to look again, only a new
/// version is worth a word.
fn look(daily: Option<oneshot::Sender<Duration>>, cx: &mut App) {
    let asked = daily.is_none();
    let before = cx.default_global::<Updates>().state.clone();
    if matches!(before, State::Looking | State::Fetching(_) | State::Ready(_)) {
        return;
    }
    set(State::Looking, cx);
    let found = cx.background_executor().spawn(async { newest(PAGE) });
    cx.spawn(async move |cx| {
        let found = found.await;
        cx.update(|cx| {
            // A look too early may work in a while, but a missing curl or release takes longer.
            let is_soon = found.as_ref().is_err_and(|error| {
                !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData)
            });
            if let Some(daily) = daily {
                let _ = daily.send(if is_soon { SOON } else { DAY });
            }
            let state = match found {
                Ok(version) if numbers(&version) <= numbers(env!("CARGO_PKG_VERSION")) => State::Newest,
                Ok(version) if !asked && before == State::Later(version.clone()) => before,
                Ok(version) => State::Found(version),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    State::Failed("This needs curl, which is missing here.".into(), None)
                }
                Err(error) if asked => State::Failed(error.to_string(), None),
                Err(_) => before,
            };
            set(state, cx);
        });
    })
    .detach();
}

fn fetch(version: String, cx: &mut App) {
    let Some(place) = own_place() else {
        // Built from source, or kept somewhere of your own.
        return cx.open_url(&format!("{PAGE}/tag/v{version}"));
    };
    set(State::Fetching(version.clone()), cx);
    let new = version.clone();
    let done = cx.background_executor().spawn(async move { install(PAGE, &new, &place) });
    cx.spawn(async move |cx| {
        let done = done.await;
        cx.update(|cx| {
            let failed = |error: io::Error| State::Failed(error.to_string(), Some(version.clone()));
            set(done.map_or_else(failed, |()| State::Ready(version.clone())), cx);
        });
    })
    .detach();
}

/// What quitting would stop now.
pub fn running(cx: &App) -> Option<String> {
    let state = &cx.try_global::<Updates>()?.state;
    matches!(state, State::Fetching(_)).then(|| "the update".into())
}

/// Starts the app that is in the place of this one now, with the same tabs. Not if those would be lost.
pub fn restart(own: SavedWindow, cx: &mut App) -> io::Result<()> {
    let arguments = saved::hand_over(own, cx)?;
    cx.set_restart_arguments(arguments);
    if let Some(Place::Bundle(path) | Place::Installed(path)) = own_place() {
        cx.set_restart_path(path);
    }
    cx.restart();
    Ok(())
}

impl Workspace {
    fn answer_updates(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.change("check_updates", if yes { "true" } else { "false" }, window, cx);
    }

    /// At the bottom of the sidebar, while there is something to say.
    pub fn update_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.global::<Look>().theme;
        let state = cx.try_global::<Updates>().map(|updates| updates.state.clone()).unwrap_or_default();
        let press = |id: &'static str, text: &str, first: bool| button(id, text.into(), first, theme);
        let (text, buttons) = match state {
            State::Found(version) => {
                let (new, later) = (version.clone(), version.clone());
                (
                    format!("Version {version} is out."),
                    vec![
                        press("update", if own_place().is_some() { "Update" } else { "Show" }, true)
                            .on_click(move |_, _, cx| fetch(new.clone(), cx)),
                        press("later", "Later", false)
                            .on_click(move |_, _, cx| set(State::Later(later.clone()), cx)),
                    ],
                )
            }
            State::Fetching(version) => (format!("Getting version {version}…"), vec![]),
            State::Ready(version) => (
                format!("Version {version} is installed."),
                vec![
                    press("restart", "Restart", true)
                        .on_click(cx.listener(|this, _, window, cx| this.quit(true, window, cx))),
                ],
            ),
            State::Failed(why, Some(version)) => (
                format!("The update did not work. {why}"),
                vec![
                    press("get", "Download", true).on_click(move |_, _, cx| cx.open_url(PAGE)),
                    press("drop", "Later", false)
                        .on_click(move |_, _, cx| set(State::Later(version.clone()), cx)),
                ],
            ),
            // While you were not looking at the page that has the button for it.
            State::Failed(why, None) if self.settings.is_none() => (
                format!("No look for a new version. {why}"),
                vec![press("seen", "OK", false).on_click(|_, _, cx| set(State::Unknown, cx))],
            ),
            _ if cx.global::<Look>().config.check_updates.is_none() => (
                "Look for new versions once a day?".into(),
                vec![
                    press("updates-yes", "Yes", true)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_updates(true, window, cx))),
                    press("updates-no", "No", false)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_updates(false, window, cx))),
                ],
            ),
            _ if MAC && cx.global::<Look>().config.notify.is_none() => (
                "Tell you when something is done while you are in another app?".into(),
                vec![
                    press("notify-yes", "Yes", true).on_click(
                        cx.listener(|this, _, window, cx| this.change("notify", "true", window, cx)),
                    ),
                    press("notify-no", "No", false).on_click(
                        cx.listener(|this, _, window, cx| this.change("notify", "false", window, cx)),
                    ),
                ],
            ),
            _ => return None,
        };
        Some(
            div()
                .flex_none()
                .mb_2()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_lg()
                .bg(hsla(theme.active))
                .text_size(ui(13.))
                .child(div().min_w_0().child(text))
                .when(!buttons.is_empty(), |note| {
                    note.child(div().flex().flex_wrap().gap_2().children(buttons))
                })
                .into_any_element(),
        )
    }

    /// The button on the About page, and what came of it.
    pub fn update_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<Look>().theme;
        let state = cx.try_global::<Updates>().map(|updates| updates.state.clone()).unwrap_or_default();
        let note = match &state {
            State::Unknown => String::new(),
            State::Looking => "Looking…".into(),
            State::Newest => "You have the newest version.".into(),
            State::Found(version) | State::Later(version) => format!("Version {version} is out."),
            State::Fetching(version) => format!("Getting version {version}…"),
            State::Ready(version) => format!("Version {version} is installed."),
            State::Failed(why, _) => why.clone(),
        };
        let action = match state {
            State::Looking | State::Fetching(_) => None,
            State::Found(version) | State::Later(version) => {
                let text = if own_place().is_some() { "Update" } else { "Show" };
                let press = button("about-update", text.into(), true, theme);
                Some(press.on_click(move |_, _, cx| fetch(version.clone(), cx)))
            }
            State::Ready(_) => Some(
                button("about-restart", "Restart".into(), true, theme)
                    .on_click(cx.listener(|this, _, window, cx| this.quit(true, window, cx))),
            ),
            _ => Some(button("look", "Check now".into(), false, theme).on_click(|_, _, cx| look(None, cx))),
        };
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap_3()
            .child(div().min_w_0().text_size(ui(12.)).text_color(hsla(theme.dim)).child(note))
            .children(action.map(|action| action.flex_none()))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A page with these files, as GitHub would have them.
    fn serve(files: Vec<(String, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let page = format!("http://{}", listener.local_addr().unwrap());
        let own = page.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 2000];
                let length = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default();
                let answer = match files.iter().find(|(name, _)| path == format!("/download/v9.0.1/{name}")) {
                    _ if path == "/latest" => format!(
                        "HTTP/1.1 302 Found\r\nLocation: {own}/tag/v9.0.1\r\nContent-Length: 0\r\n\r\n"
                    )
                    .into_bytes(),
                    Some((_, data)) => {
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", data.len());
                        [head.into_bytes(), data.clone()].concat()
                    }
                    None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
                };
                stream.write_all(&answer).unwrap();
            }
        });
        page
    }

    #[test]
    fn versions() {
        assert!(numbers("0.10.0") > numbers("0.9.12"));
        assert_eq!(numbers("1.2"), None);
        assert_eq!(numbers("1.2.x"), None);
        assert_eq!(newest(&serve(vec![])).unwrap(), "9.0.1");
        assert!(newest("http://127.0.0.1:1").is_err());
        let _ = numbers(env!("CARGO_PKG_VERSION")).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replaces_the_app() {
        let folder = std::env::temp_dir().join(format!("byteshell-update-test-{}", std::process::id()));
        let make = |app: &Path, text: &str| {
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            fs::copy("/usr/bin/true", app.join("Contents/MacOS/byteshell")).unwrap();
            let info = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>byteshell</string>\
                <key>CFBundleIdentifier</key><string>test</string></dict></plist>";
            fs::write(app.join("Contents/Info.plist"), info).unwrap();
            fs::create_dir_all(app.join("Contents/Resources")).unwrap();
            fs::write(app.join("Contents/Resources/text"), text).unwrap();
            run(Command::new("codesign").args(["--force", "--sign", "-"]).arg(app)).unwrap();
        };
        let (new, own) = (folder.join("new/Byteshell.app"), folder.join("Apps/My Shell.app"));
        make(&new, "new");
        make(&own, "old");
        let zip = folder.join(file_name());
        run(Command::new("ditto").args(["-c", "-k", "--keepParent"]).arg(&new).arg(&zip)).unwrap();
        let data = fs::read(&zip).unwrap();
        let sum = run(Command::new("shasum").args(["-a", "256"]).arg(&zip)).unwrap();
        let sums = format!("{}  {}\n", sum.split(' ').next().unwrap(), file_name());
        let place = place(&own.join("Contents/MacOS/byteshell"), Path::new("/")).unwrap();
        assert_eq!(place, Place::Bundle(own.clone()));
        let text = || fs::read_to_string(own.join("Contents/Resources/text")).unwrap();
        // Left over from a process that is long gone.
        fs::create_dir_all(folder.join("Apps/.byteshell-update-999999999")).unwrap();
        let count = || fs::read_dir(folder.join("Apps")).unwrap().count();

        let damaged =
            serve(vec![(file_name(), data[1..].to_vec()), ("SHA256SUMS".into(), sums.clone().into())]);
        assert!(install(&damaged, "9.0.1", &place).unwrap_err().to_string().contains("damaged"));
        assert!(install(&serve(vec![]), "9.0.1", &place).is_err());
        assert_eq!((text().as_str(), count()), ("old", 1));

        let good = serve(vec![(file_name(), data), ("SHA256SUMS".into(), sums.into())]);
        install(&good, "9.0.1", &place).unwrap();
        assert_eq!((text().as_str(), count()), ("new", 1));
        fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runs_the_installer() {
        let folder = std::env::temp_dir().join(format!("byteshell-update-test-{}", std::process::id()));
        fs::create_dir_all(folder.join("byteshell")).unwrap();
        let (script, out) = (folder.join("byteshell/install-linux.sh"), folder.join("out"));
        let tar = folder.join(file_name());
        let pack = |text: &str| {
            fs::write(&script, text).unwrap();
            run(Command::new("tar").arg("czf").arg(&tar).arg("-C").arg(&folder).arg("byteshell")).unwrap();
            let sum = run(Command::new("sha256sum").arg(&tar)).unwrap();
            let sums = format!("{}  {}\n", sum.split(' ').next().unwrap(), file_name());
            serve(vec![(file_name(), fs::read(&tar).unwrap()), ("SHA256SUMS".into(), sums.into())])
        };
        let home = Path::new("/home/me");
        let place = place(&home.join(".local/bin/byteshell"), home).unwrap();
        install(&pack(&format!("echo done > {}", out.display())), "9.0.1", &place).unwrap();
        assert_eq!(fs::read_to_string(&out).unwrap(), "done\n");
        let error = install(&pack("echo too old; exit 1"), "9.0.1", &place).unwrap_err();
        assert_eq!(error.to_string(), "too old");
        fs::remove_dir_all(folder).unwrap();
    }
}
