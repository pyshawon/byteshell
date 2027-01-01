//! Saved servers, and connecting to them with the system's own `ssh`.
//!
//! The list is in `~/.config/byteshell/servers`. Passwords are never in it: they are in the
//! Keychain (Secret Service on Linux). A key you paste gets a file of its own that only you can read.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use std::{env, fs};

use crate::config;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    /// You have not said. It must not look safe, because it may be anything.
    #[default]
    Unmarked,
    Production,
    Testing,
    Personal,
}

impl Kind {
    /// The ones to choose from.
    pub const ALL: [Self; 3] = [Self::Production, Self::Testing, Self::Personal];

    pub fn name(self) -> &'static str {
        match self {
            Self::Unmarked => "",
            Self::Production => "Production",
            Self::Testing => "Testing",
            Self::Personal => "Personal",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Server {
    /// Stays the same when everything else is edited. The password and pasted key are found by it.
    pub id: String,
    pub name: String,
    pub host: String,
    /// Empty for ssh's own choice, like the two below.
    pub user: String,
    pub port: Option<u16>,
    /// The key's file.
    pub key: String,
    /// Sign in with a password instead of a key.
    pub password: bool,
    pub kind: Kind,
    /// A name from `~/.ssh/config`, which is where its details stay.
    pub from_ssh: bool,
}

impl Server {
    pub fn new_id() -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        format!("{:x}", now.as_nanos())
    }

    pub fn address(&self) -> String {
        if self.user.is_empty() { self.host.clone() } else { format!("{}@{}", self.user, self.host) }
    }

    /// What its password is saved under.
    pub fn password_name(&self) -> String {
        format!("byteshell-server:{}", self.id)
    }

    /// Where a key pasted for this server is kept.
    pub fn key_file(&self) -> Option<PathBuf> {
        Some(config::folder()?.join("keys").join(&self.id))
    }

    fn arguments(&self, control: &Path) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        let mut option = |value: String| args.extend(["-o".into(), value]);
        // File transfers go through this connection too, so they never have to sign in again.
        option("ControlMaster=yes".into());
        option(format!("ControlPath={}", literal(&control.to_string_lossy())));
        option("ControlPersist=no".into());
        // Notices a dead connection within a minute.
        option("ServerAliveInterval=15".into());
        option("ServerAliveCountMax=3".into());
        if self.password {
            option("PubkeyAuthentication=no".into());
            option("PreferredAuthentications=keyboard-interactive,password".into());
        } else if !self.key.is_empty() {
            // Servers hang up after a few wrong keys, so only this one is offered.
            option("IdentitiesOnly=yes".into());
            // Not `-i`, which looks for the file before it reads the codes.
            let key = literal(&expand(&self.key)).replace('\\', "\\\\").replace('"', "\\\"");
            option(format!("IdentityFile=\"{key}\""));
        }
        if let Some(port) = self.port {
            args.extend(["-p".into(), port.to_string()]);
        }
        if !self.user.is_empty() {
            args.extend(["-l".into(), self.user.clone()]);
        }
        args.extend(["--".into(), self.host.clone()]);
        args
    }
}

/// `/Users/me/key` for `~/key`.
fn expand(path: &str) -> String {
    match (path.strip_prefix("~/"), env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into(),
        _ => path.into(),
    }
}

/// ssh reads `%` in a path as the start of a code.
pub fn literal(path: &str) -> String {
    path.replace('%', "%%")
}

// The list

fn file() -> io::Result<PathBuf> {
    Ok(config::folder().ok_or_else(|| io::Error::other("no home folder"))?.join("servers"))
}

pub fn load() -> io::Result<Vec<Server>> {
    match fs::read_to_string(file()?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        text => Ok(parse(&text?)),
    }
}

/// Changes the list as it is on disk now. A list that cannot be read is never written over.
pub fn update(change: impl FnOnce(&mut Vec<Server>) -> io::Result<()>) -> io::Result<Vec<Server>> {
    config::alone(|| {
        let mut servers = load()?;
        let path = file()?;
        path.parent().map_or(Ok(()), fs::create_dir_all)?;
        // One with a mistake in it is not in the list, and would be gone from the file.
        let text = fs::read_to_string(&path).unwrap_or_default();
        if text.lines().filter(|line| line.trim().starts_with('[')).count() > servers.len() {
            save_backup(&path.with_extension("old"), &text)?;
        }
        change(&mut servers)?;
        config::replace(&path, &write(&servers))?;
        Ok(servers)
    })
}

/// Where a server is in the list, or nothing for a new one. Fails if it is not as it was `before`.
fn unchanged(servers: &[Server], id: &str, before: Option<&Server>) -> io::Result<Option<usize>> {
    let place = servers.iter().position(|known| known.id == id);
    if place.map(|place| &servers[place]) != before {
        return Err(io::Error::other(
            "it was changed or deleted in another window. Close this and open it again",
        ));
    }
    Ok(place)
}

/// Whether `store` can work, to know before anything else is changed.
pub fn check(server: &Server, before: Option<&Server>) -> io::Result<()> {
    unchanged(&load()?, &server.id, before).map(drop)
}

/// Saves a new or changed server, and the `key` you pasted for it. If that fails, the old key stays.
pub fn store(server: &Server, before: Option<&Server>, key: Option<&str>) -> io::Result<Vec<Server>> {
    let key = key.and_then(|key| Some((key, server.key_file()?)));
    let mut old_key = None;
    let saved = update(|servers| {
        let place = unchanged(servers, &server.id, before)?;
        if let Some((key, path)) = &key {
            old_key = Some(fs::read_to_string(path).ok());
            save_key(path, key)?;
        }
        match place {
            Some(place) => servers[place] = server.clone(),
            None => servers.push(server.clone()),
        }
        Ok(())
    });
    if let (Err(_), Some(old), Some((_, path))) = (&saved, old_key, &key) {
        let _ = match old {
            Some(old) => save_key(path, &old),
            None => fs::remove_file(path),
        };
    }
    saved
}

fn parse(text: &str) -> Vec<Server> {
    parse_with_keys(text).into_iter().map(|(server, _)| server).collect()
}

/// A backup can hold the keys you pasted as well.
fn parse_with_keys(text: &str) -> Vec<(Server, Option<String>)> {
    let mut servers: Vec<(Server, Option<String>)> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.starts_with('#')) {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            servers.push((Server { id: name.into(), name: name.into(), ..Default::default() }, None));
            continue;
        }
        let (Some((server, pasted)), Some((name, value))) = (servers.last_mut(), line.split_once('=')) else {
            continue;
        };
        let value = value.trim();
        match name.trim() {
            "id" => server.id = value.into(),
            "address" => server.host = value.into(),
            "user" => server.user = value.into(),
            "port" => server.port = value.parse().ok(),
            "key" => server.key = value.into(),
            "pasted_key" => *pasted = Some(value.replace("\\n", "\n")),
            "sign_in" => server.password = value == "password",
            "kind" => {
                let found = Kind::ALL.into_iter().find(|kind| kind.name().eq_ignore_ascii_case(value));
                server.kind = found.unwrap_or_default();
            }
            _ => {}
        }
    }
    // The id becomes a file's name, so it must not point anywhere else.
    servers.retain(|(server, _)| !server.host.is_empty() && !server.id.contains('/') && server.id != "..");
    servers
}

fn write(servers: &[Server]) -> String {
    let mut text = String::from("# Written by byteshell. Passwords are not kept here.\n");
    for server in servers {
        text += &entry(server);
    }
    text
}

fn entry(server: &Server) -> String {
    let port = server.port.map(|port| port.to_string()).unwrap_or_default();
    let sign_in = if server.password { "password" } else { "key" };
    let mut text = format!("\n[{}]\n", server.name);
    for (name, value) in [
        ("id", server.id.as_str()),
        ("address", &server.host),
        ("user", &server.user),
        ("port", &port),
        ("sign_in", sign_in),
        ("key", &server.key),
        ("kind", server.kind.name()),
    ] {
        if !value.is_empty() {
            text += &format!("{name} = {value}\n");
        }
    }
    text
}

// Backup

/// Whether a key of this server was pasted into the app.
pub fn has_pasted_key(server: &Server) -> bool {
    server.key_file().is_some_and(|path| path.to_string_lossy() == server.key && path.exists())
}

/// All servers as text to keep elsewhere, and what to know about it. This may take a moment.
pub fn export(servers: &[Server], with_keys: bool) -> io::Result<(String, String)> {
    let mut text = String::from("# Servers from byteshell. Passwords are not in here.\n");
    let (mut count, mut left_out, mut without_key) = (0, Vec::new(), 0);
    let (mut needs_config, mut more_keys) = (Vec::new(), Vec::new());
    let from_config = from_ssh_config();
    for server in servers {
        let mut server = server.clone();
        // One you edited here can still get its address from there.
        if server.from_ssh || from_config.iter().any(|known| known.host == server.host) {
            // Your new computer may not have these settings, so the backup says what they mean.
            match resolve(&server) {
                Some((found, all_keys)) => {
                    server = found;
                    if !all_keys {
                        more_keys.push(server.name.clone());
                    }
                }
                None if !server.from_ssh => needs_config.push(server.name.clone()),
                None => {
                    left_out.push(server.name);
                    continue;
                }
            }
        }
        let mut pasted = None;
        if has_pasted_key(&server) {
            match with_keys {
                true => pasted = Some(fs::read_to_string(&server.key)?),
                false => without_key += 1,
            }
            server.key.clear();
        }
        server.id = format!("{}", count + 1);
        text += &entry(&server);
        if let Some(key) = pasted {
            text += &format!("pasted_key = {}\n", key.trim().replace('\n', "\\n"));
        }
        count += 1;
    }
    let mut note = format!("Saved {count} {}.", if count == 1 { "server" } else { "servers" });
    if without_key > 0 {
        note += &format!(" {without_key} without the pasted key.");
    }
    if !left_out.is_empty() {
        note += &format!(" Left out {}: only ~/.ssh/config describes how to reach it.", left_out.join(", "));
    }
    if !needs_config.is_empty() {
        note += &format!(" Keep a copy of ~/.ssh/config too, for {}.", needs_config.join(", "));
    }
    if !more_keys.is_empty() {
        note += &format!(" Only the first of several keys was kept for {}.", more_keys.join(", "));
    }
    Ok((text, note))
}

/// What a name in `~/.ssh/config` stands for, and whether that is all of its keys. Nothing if it
/// needs more than this app can keep.
fn resolve(server: &Server) -> Option<(Server, bool)> {
    let ask = |args: Vec<String>| {
        let mut ssh = Command::new("ssh");
        let output = ssh.arg("-G").args(args).envs(login_environment()).stdin(Stdio::null()).output().ok()?;
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let usual = ask(["-F", "/dev/null", "--", "any"].map(String::from).into())?;
    resolve_in(server, &ask(server.arguments(Path::new("none")))?, &usual)
}

/// `usual` is what ssh says when nothing is set.
fn resolve_in(server: &Server, settings: &str, usual: &str) -> Option<(Server, bool)> {
    let all = |wanted: &'static str| {
        let lines = settings.lines().filter_map(|line| line.split_once(' '));
        lines.filter(move |(name, _)| *name == wanted).map(|(_, value)| value.to_string())
    };
    if all("proxyjump").chain(all("proxycommand")).any(|value| value != "none") {
        return None;
    }
    // Without one of your own, ssh lists every usual key.
    let mut keys: Vec<String> = all("identityfile").collect();
    let is_usual = usual.lines().filter_map(|line| line.strip_prefix("identityfile ")).eq(&keys);
    if is_usual || server.password || !server.key.is_empty() {
        keys = vec![server.key.clone()];
    }
    let resolved = Server {
        host: all("hostname").next()?,
        user: all("user").next().unwrap_or_default(),
        port: all("port").next().and_then(|port| port.parse().ok()).filter(|port| *port != 22),
        key: keys.first().cloned().unwrap_or_default(),
        from_ssh: false,
        ..server.clone()
    };
    Some((resolved, keys.len() < 2))
}

/// Writes a backup only you can read, because it may hold keys.
pub fn save_backup(path: &Path, text: &str) -> io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(format!(".{}.new", std::process::id()));
    let new = PathBuf::from(new);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&new, path));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

/// Adds the servers of a backup to the list. Ones you already have stay as they are.
pub fn import(path: &Path) -> Result<(Vec<Server>, String), String> {
    let problem = |error: io::Error| error.to_string();
    if fs::metadata(path).map_err(problem)?.len() > 5_000_000 {
        return Err("This is not a backup of servers.".into());
    }
    let text = fs::read(path).map_err(problem)?;
    let found = parse_with_keys(&String::from_utf8_lossy(&text));
    if found.is_empty() {
        return Err("There are no servers in this file.".into());
    }
    let saved = load().map_err(problem)?;
    let mut known = saved.clone();
    // A backup has the real address of a name from ssh's settings, so these are compared by it too.
    let real = |server: Server| resolve(&server).map_or(server, |(server, _)| server);
    let mut from_ssh = from_ssh_config();
    let aliases: Vec<Server> =
        known.iter().filter(|old| from_ssh.iter().any(|ssh| ssh.host == old.host)).cloned().collect();
    known.extend(aliases.into_iter().map(real));
    from_ssh.retain(|ssh| {
        // The list does not show one that a server of your own takes the place of.
        !saved.iter().any(|own| own.name == ssh.name || own.host == ssh.host)
            && found.iter().any(|(server, _)| server.name == ssh.name)
    });
    let from_ssh: Vec<Server> = from_ssh.into_iter().map(real).collect();
    let count = found.len();
    let new = only_new(found, &known, &from_ssh);
    let mut saved: Vec<PathBuf> = Vec::new();
    let add = || -> io::Result<Vec<Server>> {
        let mut servers = Vec::new();
        for (mut server, key) in new {
            if let Some((key, path)) = key.filter(|key| is_key(key)).zip(server.key_file()) {
                saved.push(path.clone());
                save_key(&path, &key)?;
                server.key = path.to_string_lossy().into();
            }
            servers.push(server);
        }
        update(|list| {
            list.extend(servers.iter().cloned());
            Ok(())
        })
        .map(|_| servers)
    };
    let added = match add() {
        Ok(added) => added,
        Err(error) => {
            saved.iter().for_each(|path| drop(fs::remove_file(path)));
            return Err(error.to_string());
        }
    };
    let mut note = format!("Added {}.", added.len());
    if count > added.len() {
        note += &format!(" {} you already had.", count - added.len());
    }
    if added.iter().any(|server| server.password) {
        note += " Passwords are asked for when you connect, or add them with ···.";
    }
    let gone = |server: &&Server| !server.key.is_empty() && !Path::new(&expand(&server.key)).exists();
    let gone: Vec<&str> = added.iter().filter(gone).map(|server| server.name.as_str()).collect();
    if !gone.is_empty() {
        note += &format!(" The key file is not on this computer for {}.", gone.join(", "));
    }
    Ok((load().map_err(problem)?, note))
}

/// `from_ssh` is what the names in ssh's settings stand for.
fn only_new(
    found: Vec<(Server, Option<String>)>,
    known: &[Server],
    from_ssh: &[Server],
) -> Vec<(Server, Option<String>)> {
    let same = |a: &Server, b: &Server| {
        a.name == b.name
            && a.host == b.host
            && a.user == b.user
            && a.port.unwrap_or(22) == b.port.unwrap_or(22)
    };
    let mut new: Vec<(Server, Option<String>)> = Vec::new();
    for (mut server, key) in found {
        let is_in_ssh = |old: &Server| same(old, &server) && expand(&old.key) == expand(&server.key);
        let is_known = known.iter().chain(new.iter().map(|(server, _)| server)).any(|old| same(old, &server))
            // ssh's own settings know nothing of these.
            || server.kind == Kind::default()
                && !server.password
                && key.is_none()
                && from_ssh.iter().any(is_in_ssh);
        if !is_known {
            // An id names files, so one from outside is never used.
            server.id = format!("{}{:x}", Server::new_id(), new.len());
            new.push((server, key));
        }
    }
    new
}

/// The names in `~/.ssh/config`.
pub fn from_ssh_config() -> Vec<Server> {
    let path = env::home_dir().map(|home| home.join(".ssh/config"));
    path.and_then(|path| fs::read_to_string(path).ok()).map(|text| ssh_names(&text)).unwrap_or_default()
}

fn ssh_names(text: &str) -> Vec<Server> {
    // Places to push code to, not servers to work on.
    let for_code =
        |name: &str| ["github.com", "gitlab.com", "bitbucket.org"].iter().any(|end| name.ends_with(end));
    let mut names: Vec<(String, bool)> = Vec::new();
    let mut block = 0;
    for line in text.lines() {
        let (word, rest) = line.trim().split_once([' ', '\t', '=']).unwrap_or_default();
        let rest = rest.trim_start_matches([' ', '\t', '=']);
        if word.eq_ignore_ascii_case("host") || word.eq_ignore_ascii_case("match") {
            block = names.len();
        }
        if word.eq_ignore_ascii_case("host") {
            let plain = rest.split_whitespace().filter(|name| !name.contains(['*', '?', '!', '"']));
            names.extend(plain.map(|name| (name.to_string(), !for_code(name))));
        } else if word.eq_ignore_ascii_case("user") && rest.trim() == "git"
            || word.eq_ignore_ascii_case("hostname") && for_code(rest.trim())
        {
            names[block..].iter_mut().for_each(|(_, wanted)| *wanted = false);
        }
    }
    let server =
        |name: String| Server { name: name.clone(), host: name, from_ssh: true, ..Default::default() };
    names.into_iter().filter(|(_, wanted)| *wanted).map(|(name, _)| server(name)).collect()
}

// Keys

pub fn is_key(text: &str) -> bool {
    text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----")
}

/// Keeps a pasted key where only you can read it.
pub fn save_key(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    // ssh refuses a key with Windows line ends, or without the last one.
    let text = text.trim().lines().map(|line| line.trim_end().to_string() + "\n").collect::<String>();
    // A new file, so that no older one passes on its permissions.
    let new = path.with_extension("new");
    let _ = fs::remove_file(&new);
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?.write_all(text.as_bytes())?;
    fs::rename(&new, path)
}

// Connecting

/// Everything needed to start `ssh`.
pub struct Connection {
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    /// Where `sftp` joins the connection.
    pub control: PathBuf,
    pub secret: Option<Secret>,
}

/// What has to be found out before connecting. This takes a moment, so not in the window's thread.
#[derive(Default)]
pub struct Login {
    password: Option<Vec<u8>>,
    /// How ssh will name the account when it asks, such as `me@10.0.0.1`.
    whose: String,
    env: HashMap<String, String>,
}

impl Login {
    pub fn prepare(server: &Server, password: Option<Vec<u8>>) -> Self {
        let env = login_environment().clone();
        let whose = password.as_ref().and_then(|_| account(server, &env));
        // Without knowing whose it is, it is safer not to offer the password.
        Self { password: password.filter(|_| whose.is_some()), whose: whose.unwrap_or_default(), env }
    }
}

/// Asks ssh, because your ssh settings can change both the user and the host.
fn account(server: &Server, env: &HashMap<String, String>) -> Option<String> {
    let args = server.arguments(Path::new("none"));
    let output = Command::new("ssh").arg("-G").args(args).envs(env).stdin(Stdio::null()).output().ok()?;
    account_in(&String::from_utf8_lossy(&output.stdout))
}

fn account_in(settings: &str) -> Option<String> {
    let find = |wanted: &str| {
        let mut lines = settings.lines().filter_map(|line| line.split_once(' '));
        lines.find(|(name, _)| *name == wanted).map(|(_, value)| value)
    };
    let host = find("hostkeyalias").filter(|alias| *alias != "none").or_else(|| find("hostname"))?;
    Some(format!("{}@{host}", find("user")?))
}

/// Mac apps start without your PATH, which programs that ssh starts may need. A login shell knows it.
fn login_environment() -> &'static HashMap<String, String> {
    static FOUND: OnceLock<HashMap<String, String>> = OnceLock::new();
    FOUND.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return HashMap::new();
        }
        let shell = env::var("SHELL").ok().filter(|shell| !shell.is_empty()).unwrap_or("/bin/zsh".into());
        let text = settings_of(&shell, Duration::from_secs(5));
        let lines = text.lines().filter_map(|line| line.split_once('='));
        let wanted = lines.filter(|(name, _)| ["PATH", "SSH_AUTH_SOCK"].contains(name));
        wanted.map(|(name, value)| (name.into(), value.into())).collect()
    })
}

/// Stops at the end of what `env` prints, or after `limit`. Your own files may start something that
/// keeps the output open, or wait for something that never comes.
fn settings_of(shell: &str, limit: Duration) -> String {
    const END: &str = "byteshell-end";
    let command = format!("/usr/bin/env; echo {END}");
    let (null, pipe) = (Stdio::null, Stdio::piped);
    let started =
        Command::new(shell).args(["-l", "-c", &command]).stdin(null()).stderr(null()).stdout(pipe()).spawn();
    let Ok(mut child) = started else { return String::new() };
    let output = child.stdout.take();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        for line in
            output.into_iter().flat_map(|output| BufReader::new(output).split(b'\n')).map_while(Result::ok)
        {
            let line = String::from_utf8_lossy(&line);
            if line == END {
                break;
            }
            text += &line;
            text.push('\n');
        }
        let _ = sender.send(text);
    });
    let text = receiver.recv_timeout(limit).unwrap_or_default();
    // It has nothing left to do, and without this it would stay behind as a dead entry.
    let _ = child.kill();
    let _ = child.wait();
    text
}

pub fn connection(server: &Server, login: Login) -> io::Result<Connection> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let folder = private_folder()?;
    let control = folder.join(number.to_string());
    let mut env = login.env;
    let mut secret = None;
    if let Some(password) = login.password.filter(|_| server.password) {
        let path = folder.join(format!("{number}p"));
        // ssh runs this app to ask for the password. See `askpass`.
        env.insert("SSH_ASKPASS".into(), program()?.to_string_lossy().into());
        env.insert("SSH_ASKPASS_REQUIRE".into(), "force".into());
        env.insert(ASKPASS.into(), path.to_string_lossy().into());
        env.insert(ASKPASS_FOR.into(), login.whose);
        secret = Some(Secret::offer(password, path)?);
    }
    Ok(Connection { args: server.arguments(&control), env, control, secret })
}

/// Where this app is. Ask at the start: Linux gives another answer once an update has replaced it.
pub fn program() -> io::Result<&'static Path> {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    if let Some(program) = PROGRAM.get() {
        return Ok(program);
    }
    let program = env::current_exe()?;
    Ok(PROGRAM.get_or_init(|| program))
}

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// A folder for this run's sockets that no one else can look into.
fn private_folder() -> io::Result<&'static Path> {
    if let Some(folder) = FOLDER.get() {
        return Ok(folder);
    }
    let base = socket_folder();
    fs::create_dir_all(&base)?;
    remove_left_over(&base, "byteshell-");
    let mut tries = 0;
    let folder = loop {
        let folder = base.join(format!("byteshell-{}-{tries}", std::process::id()));
        match fs::DirBuilder::new().mode(0o700).create(&folder) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && tries < 100 => tries += 1,
            made => break made.map(|()| folder)?,
        }
    };
    Ok(FOLDER.get_or_init(|| folder))
}

/// Not the system's temporary folder if possible: macOS clears that after three days, even while
/// a connection still needs it.
fn socket_folder() -> PathBuf {
    let run = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_absolute());
    let own = config::folder().map(|folder| folder.join("run"));
    // A socket's path may not be longer than about 100 letters, and ssh adds some of its own.
    let short = |path: &PathBuf| path.as_os_str().len() <= 50;
    run.into_iter().chain(own).find(short).unwrap_or_else(env::temp_dir)
}

/// Removes folders of runs that ended without cleaning up, such as after a power cut.
/// Only names that are exactly `prefix`, a process id, `-` and a number as this app makes them.
pub fn remove_left_over(base: &Path, prefix: &str) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let parts = name.to_str().and_then(|name| name.strip_prefix(prefix)?.split_once('-'));
        let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit());
        if parts.is_some_and(|(pid, number)| is_number(number) && is_gone(pid)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Whether this is the process id of a program that has ended.
pub fn is_gone(pid: &str) -> bool {
    // SAFETY: signal 0 is never sent. This only asks whether the program is there.
    pid.parse().is_ok_and(|pid: i32| pid > 0 && unsafe { libc::kill(pid, 0) } != 0)
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

pub fn remove_private_folder() {
    if let Some(folder) = FOLDER.get() {
        let _ = fs::remove_dir_all(folder);
    }
}

/// A password waiting for ssh to ask for it. It is given out once, and forgotten when dropped.
pub struct Secret {
    path: PathBuf,
}

impl Secret {
    fn offer(password: Vec<u8>, path: PathBuf) -> io::Result<Self> {
        let listener = UnixListener::bind(&path)?;
        let secret = Self { path: path.clone() };
        std::thread::Builder::new().name("password".into()).spawn(move || {
            let caller = listener.accept();
            // Gone before the answer, so a second question goes to you instead.
            let _ = fs::remove_file(&path);
            if let Ok((mut caller, _)) = caller {
                let _ = caller.write_all(&password);
            }
        })?;
        Ok(secret)
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // Ends the thread if ssh never asked.
        let _ = UnixStream::connect(&self.path);
    }
}

const ASKPASS: &str = "BYTESHELL_ASKPASS";
const ASKPASS_FOR: &str = "BYTESHELL_ASKPASS_FOR";

/// When ssh runs this app to ask something, answers it and returns true.
pub fn askpass() -> bool {
    let Some(socket) = env::var_os(ASKPASS) else { return false };
    let question = env::args().nth(1).unwrap_or_default();
    let whose = env::var(ASKPASS_FOR).unwrap_or_default();
    let saved = if wants_password(&question, &whose) { fetch(&socket) } else { None };
    match saved.map_or_else(|| ask_in_terminal(&question), Ok) {
        Ok(answer) => println!("{answer}"),
        Err(_) => std::process::exit(1),
    }
    true
}

/// Only for this very server. ssh may also ask about one it passes through on the way, and the
/// words of some questions come from that one, so what counts is how ssh itself starts them.
fn wants_password(question: &str, whose: &str) -> bool {
    let (question, whose) = (question.to_lowercase(), whose.to_lowercase());
    let question = question.trim_end().trim_end_matches(':');
    if question == format!("{whose}'s password") {
        return true;
    }
    // Here the rest is the server's own, and it may also want a new password or a one-time code.
    let asked = question.strip_prefix(&format!("({whose}) "));
    asked.is_some_and(|asked| {
        // `Password:`, or `Password for me@host:` on FreeBSD.
        (asked.ends_with("password") || asked.starts_with("password for ")) && !asked.contains("new password")
    })
}

fn fetch(socket: &OsStr) -> Option<String> {
    let mut password = String::new();
    UnixStream::connect(socket).ok()?.read_to_string(&mut password).ok()?;
    (!password.is_empty()).then_some(password)
}

fn ask_in_terminal(question: &str) -> io::Result<String> {
    let mut terminal = fs::OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    let descriptor = terminal.as_raw_fd();
    // SAFETY: the struct is plain data, and the descriptor is open for as long as `terminal`.
    let mut before: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(descriptor, &mut before) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut quiet = before;
    if !question.contains("(yes/no") {
        quiet.c_lflag &= !libc::ECHO;
        quiet.c_lflag |= libc::ECHONL;
    }
    terminal.write_all(question.as_bytes())?;
    // SAFETY: as above, and both settings came from this terminal.
    unsafe { libc::tcsetattr(descriptor, libc::TCSANOW, &quiet) };
    let mut answer = String::new();
    let read = BufReader::new(&terminal).read_line(&mut answer);
    unsafe { libc::tcsetattr(descriptor, libc::TCSANOW, &before) };
    if read? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(answer.trim_end_matches(['\n', '\r']).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_survives_saving() {
        let servers = vec![
            Server {
                id: "1a".into(),
                name: "Shop [live] = 1".into(),
                host: "shop.example.com".into(),
                user: "deploy".into(),
                port: Some(2222),
                key: "~/.ssh/my key.pem".into(),
                password: false,
                kind: Kind::Production,
                from_ssh: false,
            },
            Server {
                id: "2b".into(),
                name: "Home".into(),
                host: "::1".into(),
                password: true,
                ..Default::default()
            },
        ];
        assert_eq!(parse(&write(&servers)), servers);
        assert_eq!(parse("[a]\nid = ../../x\naddress = h\n[b]\nuser = no address\n"), []);
    }

    #[test]
    fn names_from_ssh_config() {
        let text = "Host *\n  User me\nHost github.com\n\tIdentityFile x\nHost work\n HostName github.com\nHost code\n\tUser git\n\nHost web db\n  HostName 10.0.0.1\nhost=old\nHost *.lan !x\n  User git\n";
        let names: Vec<_> = ssh_names(text).into_iter().map(|server| server.name).collect();
        assert_eq!(names, ["web", "db", "old"]);
    }

    #[test]
    fn arguments() {
        let mut server =
            Server { host: "-oops".into(), key: "/k".into(), port: Some(22), ..Default::default() };
        let args = server.arguments(Path::new("/c")).join(" ");
        assert!(args.ends_with("-o IdentitiesOnly=yes -o IdentityFile=\"/k\" -p 22 -- -oops"), "{args}");
        server.key = "/my%20key".into();
        assert!(server.arguments(Path::new("/c")).contains(&"IdentityFile=\"/my%%20key\"".to_string()));
        server.password = true;
        assert!(!server.arguments(Path::new("/c")).join(" ").contains("IdentityFile"));
    }

    #[test]
    fn the_password_goes_to_its_own_server_only() {
        let me = "deploy@shop.example.com";
        assert!(wants_password("deploy@shop.example.com's password: ", me));
        assert!(wants_password("(deploy@shop.example.com) Password: ", me));
        assert!(wants_password("(deploy@shop.example.com) Password for deploy@shop:", me));
        assert!(wants_password("deploy@SHOP.example.com's password: ", me));
        for question in [
            "deploy@jump.example.com's password: ",
            // The words after the brackets are chosen by the server that asks.
            "(me@jump.example.com) deploy@shop.example.com's password: ",
            "(me@jump.example.com) (deploy@shop.example.com) Password: ",
            "xdeploy@shop.example.com's password: ",
            "xdeploy@shop.example.com.evil's password: ",
            "(deploy@shop.example.com) Verification code: ",
            "(deploy@shop.example.com) New password: ",
            "Enter passphrase for key '/deploy@shop.example.com': ",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
        ] {
            assert!(!wants_password(question, me), "{question}");
        }
    }

    #[test]
    fn a_login_shell_cannot_hold_things_up() {
        let folder = env::temp_dir().join(format!("byteshell-shell-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let shell = |name: &str, first: &str| {
            let path = folder.join(name);
            fs::write(&path, format!("#!/bin/sh\n{first}\neval \"$3\"\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let start = std::time::Instant::now();
        // It leaves something running that holds on to the output.
        assert!(settings_of(&shell("busy", "sleep 8 &"), Duration::from_secs(5)).contains("PATH="));
        assert_eq!(settings_of(&shell("stuck", "exec sleep 8"), Duration::from_millis(300)), "");
        assert!(start.elapsed().as_secs() < 5);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_backup_comes_back() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\ndef\n-----END OPENSSH PRIVATE KEY-----";
        let shop = Server {
            id: "../../evil".into(),
            name: "Shop [eu]".into(),
            host: "10.0.0.1".into(),
            user: "deploy".into(),
            port: Some(2222),
            kind: Kind::Production,
            ..Default::default()
        };
        let text =
            format!("{}pasted_key = {}\n", entry(&shop), key.replace('\n', "\\n")).replace("../../evil", "7");
        let found = parse_with_keys(&text);
        assert_eq!(found[0].1.as_deref(), Some(key));
        let new = only_new(found.clone(), &[], &[]);
        assert_eq!(new[0].0, Server { id: new[0].0.id.clone(), ..shop.clone() });
        assert!(new[0].0.id != "7" && new[0].0.id.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(only_new(found.clone(), &[shop], &[]).is_empty());
        // Twice in one file is once.
        let twice = only_new([found.clone(), found].concat(), &[], &[]);
        assert_eq!(twice.len(), 1);
        // The same name in ssh's settings does not have your mark, password or pasted key.
        let plain = Server { name: "shop".into(), host: "10.0.0.1".into(), ..Default::default() };
        let ssh = plain.clone();
        let marked = Server { kind: Kind::Production, ..plain.clone() };
        let count = |server: &Server, known: &[Server]| {
            only_new(vec![(server.clone(), None)], known, std::slice::from_ref(&ssh)).len()
        };
        assert_eq!((count(&plain, &[]), count(&marked, &[])), (0, 1));
        assert_eq!(count(&marked, std::slice::from_ref(&marked)), 0);
        // Nor what you changed.
        for changed in [
            Server { port: Some(2222), ..plain.clone() },
            Server { user: "root".into(), ..plain.clone() },
            Server { host: "10.0.0.2".into(), ..plain.clone() },
            Server { key: "~/other".into(), ..plain.clone() },
        ] {
            assert_eq!(count(&changed, &[]), 1);
        }
    }

    #[test]
    fn names_from_ssh_are_explained_in_a_backup() {
        let alias = Server { name: "shop".into(), host: "shop".into(), from_ssh: true, ..Default::default() };
        let settings =
            "user deploy\nhostname 10.0.0.1\nport 22\nidentityfile ~/.ssh/shop\nproxycommand none\n";
        let usual = "user me\nidentityfile ~/.ssh/id_a\nidentityfile ~/.ssh/id_b\n";
        let (found, all_keys) = resolve_in(&alias, settings, usual).unwrap();
        assert!(all_keys);
        assert_eq!((found.host.as_str(), found.port, found.key.as_str()), ("10.0.0.1", None, "~/.ssh/shop"));
        let (found, all_keys) =
            resolve_in(&alias, &format!("{settings}identityfile ~/.ssh/b\n"), usual).unwrap();
        assert_eq!((found.key.as_str(), all_keys), ("~/.ssh/shop", false));
        let (found, all_keys) = resolve_in(&alias, &format!("hostname a\n{usual}"), usual).unwrap();
        assert_eq!((found.key.as_str(), all_keys), ("", true));
        // What you set in the app stays.
        let own = Server { key: "~/mine".into(), kind: Kind::Production, from_ssh: false, ..alias.clone() };
        let (found, all_keys) = resolve_in(&own, settings, usual).unwrap();
        assert_eq!((found.key.as_str(), found.kind, all_keys), ("~/mine", Kind::Production, true));
        assert_eq!(resolve_in(&alias, "hostname a\nproxyjump b\n", usual), None);
    }

    #[test]
    fn accounts() {
        let settings = "user deploy\nhostname 10.0.0.1\nport 22\nhostkeyalias none\n";
        assert_eq!(account_in(settings).as_deref(), Some("deploy@10.0.0.1"));
        assert_eq!(account_in("user me\nhostname a\nhostkeyalias b\n").as_deref(), Some("me@b"));
        let server = Server { host: "Shop.example.com".into(), user: "deploy".into(), ..Default::default() };
        assert_eq!(account(&server, &HashMap::new()).as_deref(), Some("deploy@shop.example.com"));
    }

    #[test]
    fn a_password_is_given_once() {
        let path = private_folder().unwrap().join("test");
        let secret = Secret::offer(b"pass word".to_vec(), path.clone()).unwrap();
        assert_eq!(fetch(path.as_os_str()).as_deref(), Some("pass word"));
        assert_eq!(fetch(path.as_os_str()), None);
        drop(secret);
        drop(Secret::offer(b"unused".to_vec(), path.clone()).unwrap());
        let start = std::time::Instant::now();
        while path.exists() {
            assert!(start.elapsed().as_secs() < 5);
            std::thread::yield_now();
        }
        remove_private_folder();
    }

    #[test]
    fn an_old_form_changes_nothing() {
        let one = Server { id: "1".into(), host: "a".into(), ..Default::default() };
        let other = Server { host: "b".into(), ..one.clone() };
        let list = [one.clone()];
        assert_eq!(unchanged(&list, "1", Some(&one)).unwrap(), Some(0));
        assert_eq!(unchanged(&list, "2", None).unwrap(), None);
        // Changed, deleted, or saved already.
        assert!(unchanged(&list, "1", Some(&other)).is_err());
        assert!(unchanged(&[], "1", Some(&one)).is_err());
        assert!(unchanged(&list, "1", None).is_err());
    }

    #[test]
    fn left_over_folders() {
        let base = env::temp_dir().join(format!("byteshell-left-{}", std::process::id()));
        // No program has this number: it is above the highest one on a Mac and on Linux.
        let old = ".byteshell-99999999-1a";
        let own = format!(".byteshell-{}-1a", std::process::id());
        // The others could be your own.
        let keep = [
            own.as_str(),
            "byteshell-99999999-main",
            ".byteshell-notes",
            ".byteshell-99999999",
            ".byteshell-99999999-notes",
            "photos",
        ];
        for name in keep.iter().chain(&[old]) {
            fs::create_dir_all(base.join(name)).unwrap();
        }
        remove_left_over(&base, ".byteshell-");
        assert!(!base.join(old).exists());
        assert!(keep.iter().all(|name| base.join(name).exists()));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn pasted_keys() {
        let folder = env::temp_dir().join(format!("byteshell-keys-{}", std::process::id()));
        let path = folder.join("keys/1a");
        let text = "-----BEGIN OPENSSH PRIVATE KEY-----\r\nabc\r\n-----END OPENSSH PRIVATE KEY-----";
        assert!(is_key(text) && !is_key("ssh-ed25519 AAAA"));
        save_key(&path, "old").unwrap();
        save_key(&path, text).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text.replace('\r', "") + "\n");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(folder).unwrap();
    }
}
