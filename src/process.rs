//! What a tab is doing: the shell's folder, its Git branch and the program in front.

use std::fs;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub folder: Option<PathBuf>,
    pub branch: Option<String>,
    /// The folder of the Git repository, or else the same as `folder`. Nothing for your home folder.
    pub project: Option<PathBuf>,
    /// The program running in front, or `None` while the shell waits for a command.
    pub program: Option<String>,
}

pub fn info(terminal: &OwnedFd, shell: u32) -> Info {
    let folder = folder(shell);
    let branch = folder.as_deref().and_then(branch);
    let project = folder.as_deref().and_then(project);
    Info { folder, branch, project, program: program(terminal, shell) }
}

pub fn program(terminal: &OwnedFd, shell: u32) -> Option<String> {
    // SAFETY: the descriptor is open for as long as `terminal` is borrowed.
    let group = unsafe { libc::tcgetpgrp(terminal.as_raw_fd()) };
    if group <= 0 || group as u32 == shell {
        return None;
    }
    Some(name(group as u32).unwrap_or_else(|| "Running".into()))
}

/// Everything the shell has started that is still there, in the background or suspended too.
pub fn jobs(shell: u32) -> Vec<u32> {
    // It all belongs to the shell's session.
    // SAFETY: getsid only looks up a number.
    let ours = |pid: &u32| *pid != shell && unsafe { libc::getsid(*pid as i32) } == shell as i32;
    processes().into_iter().filter(ours).collect()
}

/// One of the shell's jobs, leaving out the `helpers` its startup files had started.
pub fn job(shell: u32, helpers: &[u32]) -> Option<String> {
    // One that is ending has no name left to read.
    jobs(shell).into_iter().filter(|pid| !helpers.contains(pid)).find_map(name)
}

/// What took the place of the shell, as after `exec vim`. Another shell does not count.
pub fn replaced(shell: u32, before: &str) -> Option<String> {
    const SHELLS: [&str; 9] = ["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "nu", "xonsh"];
    name(shell).filter(|now| now != before && !SHELLS.contains(&now.as_str()))
}

pub fn name(pid: u32) -> Option<String> {
    match arguments(pid) {
        Some(args) => label(&args),
        None => short_name(pid),
    }
}

/// A short name from a command line. Programs written in JavaScript or Python run as
/// `node /path/codex`, so for those it is the script that has the useful name.
fn label(args: &[String]) -> Option<String> {
    let base = |arg: &String| {
        let name = arg.trim_start_matches('-').rsplit('/').next().unwrap_or_default();
        (!name.is_empty()).then(|| name.to_string())
    };
    let first = base(args.first()?)?;
    let hosted = first == "node" || first == "bun" || first.starts_with("python");
    let name = args.get(1).filter(|arg| hosted && !arg.starts_with('-')).and_then(base).unwrap_or(first);
    let name = [".js", ".mjs", ".cjs", ".py"].iter().find_map(|end| name.strip_suffix(end)).unwrap_or(&name);
    Some(match name {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "agy" => "Antigravity".into(),
        name => name.chars().filter(|c| !c.is_control()).take(40).collect(),
    })
}

fn project(folder: &Path) -> Option<PathBuf> {
    // Some keep their settings in a repository that is their whole home folder.
    let mut around = folder.ancestors().filter(|folder| !is_home(folder));
    let project = around.find(|folder| folder.join(".git").exists()).unwrap_or(folder);
    (!is_home(project)).then(|| project.to_owned())
}

/// The branch name, or a short commit id when no branch is checked out. Reads `.git`
/// directly, which is far cheaper than running `git` after every command.
pub fn branch(folder: &Path) -> Option<String> {
    let dot_git = folder.ancestors().map(|dir| dir.join(".git")).find(|path| path.exists())?;
    let dir = if dot_git.is_file() {
        // A worktree or submodule: the file points at the real folder.
        let text = fs::read_to_string(&dot_git).ok()?;
        dot_git.parent()?.join(text.trim().strip_prefix("gitdir:")?.trim())
    } else {
        dot_git
    };
    let head = fs::read_to_string(dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref:") {
        Some(name) => {
            let name = name.trim();
            Some(name.strip_prefix("refs/heads/").unwrap_or(name).to_string())
        }
        None => Some(head.chars().take(7).collect()),
    }
}

#[cfg(target_os = "linux")]
fn folder(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "linux")]
fn arguments(pid: u32) -> Option<Vec<String>> {
    let bytes = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(split_arguments(&bytes, 2))
}

#[cfg(target_os = "linux")]
fn processes() -> Vec<u32> {
    let entries = fs::read_dir("/proc").into_iter().flatten().flatten();
    entries.filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
}

#[cfg(target_os = "macos")]
fn processes() -> Vec<u32> {
    // SAFETY: without a buffer this only returns how many there are.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Some may start in between.
    let mut pids = vec![0u32; count.max(0) as usize + 64];
    let bytes = std::mem::size_of_val(&pids[..]) as libc::c_int;
    // SAFETY: `bytes` is the real size of the buffer.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(count.max(0) as usize);
    pids
}

#[cfg(target_os = "macos")]
fn folder(pid: u32) -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the struct is plain data, `size` is its real size, and the kernel ends the
    // path with a zero byte. It is only read when the kernel filled in all of it.
    unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let filled = libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut info).cast(),
            size,
        );
        if filled != size {
            return None;
        }
        let path = CStr::from_ptr((&raw const info.pvi_cdir.vip_path).cast());
        (!path.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(path.to_bytes())))
    }
}

/// Linux shows everyone's arguments, so there this is never needed.
#[cfg(target_os = "linux")]
fn short_name(_: u32) -> Option<String> {
    None
}

/// macOS hides the arguments of programs run with sudo, but not their short name.
#[cfg(target_os = "macos")]
fn short_name(pid: u32) -> Option<String> {
    let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    // SAFETY: the struct is plain data and `size` is its real size.
    let info = unsafe {
        let mut info: libc::proc_bsdshortinfo = std::mem::zeroed();
        let kind = libc::PROC_PIDT_SHORTBSDINFO;
        let filled = libc::proc_pidinfo(pid as libc::c_int, kind, 0, (&raw mut info).cast(), size);
        (filled == size).then_some(info)?
    };
    let name = info.pbsi_comm.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect::<Vec<_>>();
    label(&[String::from_utf8_lossy(&name).into_owned()])
}

#[cfg(target_os = "macos")]
fn arguments(pid: u32) -> Option<Vec<String>> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    let mut size = 0usize;
    let mut call = |buffer: *mut libc::c_void, size: &mut usize| {
        // SAFETY: `name` has three entries, and `size` is the length of `buffer`.
        unsafe { libc::sysctl(name.as_mut_ptr(), 3, buffer, size, std::ptr::null_mut(), 0) == 0 }
    };
    if !call(std::ptr::null_mut(), &mut size) {
        return None;
    }
    let mut buffer = vec![0u8; size];
    if !call(buffer.as_mut_ptr().cast(), &mut size) {
        return None;
    }
    buffer.truncate(size);
    // Layout: the argument count, the program's path, zero padding, then the arguments.
    let count = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
    let rest = &buffer[4..];
    let rest = &rest[rest.iter().position(|&byte| byte == 0)?..];
    let rest = &rest[rest.iter().position(|&byte| byte != 0)?..];
    Some(split_arguments(rest, count.clamp(0, 2) as usize))
}

fn split_arguments(bytes: &[u8], count: usize) -> Vec<String> {
    bytes
        .split(|&byte| byte == 0)
        .take(count)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .filter(|arg| !arg.is_empty())
        .collect()
}

/// Your home folder, and where it really is if it is reached through a link. A shell tells the second.
fn homes() -> &'static [PathBuf] {
    static HOMES: OnceLock<Vec<PathBuf>> = OnceLock::new();
    HOMES.get_or_init(|| {
        let home = std::env::home_dir();
        let real = home.as_ref().and_then(|home| fs::canonicalize(home).ok());
        home.into_iter().chain(real).collect()
    })
}

fn is_home(folder: &Path) -> bool {
    homes().iter().any(|home| home == folder)
}

/// `~/code/shop` instead of `/Users/me/code/shop`.
pub fn short_path(path: &Path) -> String {
    match homes().iter().find_map(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let name = |args: &[&str]| label(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(name(&["claude", "--resume"]).as_deref(), Some("Claude Code"));
        assert_eq!(name(&["node", "/opt/bin/codex"]).as_deref(), Some("Codex"));
        assert_eq!(name(&["node", "--inspect"]).as_deref(), Some("node"));
        assert_eq!(name(&["/usr/bin/vim"]).as_deref(), Some("vim"));
        assert_eq!(name(&[]), None);
    }

    #[test]
    fn branches() {
        let root = std::env::temp_dir().join(format!("byteshell-git-{}", std::process::id()));
        let (repo, tree) = (root.join("repo"), root.join("tree"));
        fs::create_dir_all(repo.join(".git/worktrees/tree")).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/fix/total\n").unwrap();
        fs::write(repo.join(".git/worktrees/tree/HEAD"), "0123456789abcdef\n").unwrap();
        fs::write(tree.join(".git"), "gitdir: ../repo/.git/worktrees/tree\n").unwrap();
        assert_eq!(branch(&repo.join("src")).as_deref(), Some("fix/total"));
        assert_eq!(branch(&tree).as_deref(), Some("0123456"));
        assert_eq!(branch(&root), None);
        assert_eq!(project(&repo.join("src")).as_deref(), Some(&*repo));
        assert_eq!(project(&root).as_deref(), Some(&*root));
        assert_eq!(std::env::home_dir().and_then(|home| project(&home)), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_this_process() {
        let me = std::process::id();
        assert_eq!(folder(me), std::env::current_dir().ok());
        assert!(!arguments(me).unwrap().is_empty());
        // The system's first process belongs to someone else.
        assert!(name(1).is_some());
    }
}
