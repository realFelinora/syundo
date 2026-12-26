//! Small helpers: messages in two languages, running commands, files.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

pub type Res<T> = Result<T, String>;

pub fn turkish() -> bool {
    static TR: OnceLock<bool> = OnceLock::new();
    *TR.get_or_init(|| {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .is_some_and(|v| v.starts_with("tr"))
    })
}

/// msg!("english {}", "türkçe {}", value)
#[macro_export]
macro_rules! msg {
    ($en:literal, $tr:literal $(, $a:expr)* $(,)?) => {
        if $crate::util::turkish() { format!($tr $(, $a)*) } else { format!($en $(, $a)*) }
    };
}

/// Like println!, but a closed terminal must not kill us in the middle of an undo.
pub fn say(text: impl AsRef<str>) {
    let mut o = std::io::stdout();
    let _ = writeln!(o, "{}", text.as_ref());
    let _ = o.flush();
}

pub fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env("LC_ALL", "C").env_remove("LANGUAGE").stdin(Stdio::null());
    c
}

/// Runs a command and returns its stdout, or an error with its last lines.
pub fn output(program: &str, args: &[&str]) -> Res<String> {
    let o = command(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if o.status.success() {
        return Ok(String::from_utf8_lossy(&o.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&o.stderr);
    let mut tail: Vec<&str> = err.trim().lines().rev().take(3).collect();
    tail.reverse();
    Err(format!("{program} {}: {}", args.join(" "), tail.join(" / ")))
}

pub fn write(path: &Path, data: impl AsRef<[u8]>) -> Res<()> {
    fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn read(path: &Path) -> Res<String> {
    fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub fn mkdir(path: &Path) -> Res<()> {
    fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Removes a directory tree. A missing one is fine.
pub fn remove_tree(path: &Path) -> Res<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Flushes one file or directory to the disk.
pub fn fsync(path: &Path) -> Res<()> {
    File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))
}

extern "C" {
    fn syncfs(fd: i32) -> i32;
    fn signal(signum: i32, handler: usize) -> usize;
}

/// Flushes the filesystems that hold packages to the disk. Not a plain
/// sync(): that would also wait for every slow USB stick.
pub fn sync_system() {
    use std::os::fd::AsRawFd;
    for dir in ["/", "/usr", "/etc", "/opt", "/var", "/var/lib/pacman", "/var/lib/syundo", "/boot", "/efi", "/boot/efi"] {
        if let Ok(d) = File::open(dir) {
            unsafe { syncfs(d.as_raw_fd()) };
        }
    }
}

/// Ctrl+C, a closed terminal or a logout must not stop a running undo.
pub fn ignore_signals() {
    const SIG_IGN: usize = 1;
    for s in [1, 2, 3, 13, 15, 20] {
        unsafe { signal(s, SIG_IGN) };
    }
}

pub fn is_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}
