//! Runs the undo with a private copy of pacman ("the kit"). The installed
//! pacman may be unable to start while its libraries are being swapped.

use crate::log::TRANSITION;
use crate::packages::path;
use crate::plan::{config, Plan, WORK};
use crate::util::{self, command, output, say, Res};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn kit() -> PathBuf {
    Path::new(WORK).join("kit")
}

pub fn build_kit() -> Res<()> {
    let kit = kit();
    util::mkdir(&kit)?;
    let copy = |from: &str, name: &str| {
        fs::copy(from, kit.join(name)).map(|_| ()).map_err(|e| format!("{from}: {e}"))
    };
    copy("/usr/bin/pacman", "pacman")?;
    copy("/proc/self/exe", "syundo")?;
    for line in output("ldd", &["/usr/bin/pacman"])?.lines() {
        // "libz.so.1 => /usr/lib/libz.so.1 (0x...)" or "/lib64/ld-linux... (0x...)"
        let Some(file) = line.split_whitespace().find(|w| w.starts_with('/')) else { continue };
        copy(file, file.rsplit('/').next().unwrap())?;
    }
    if !kit.join("ld-linux-x86-64.so.2").exists() {
        return Err("ld-linux-x86-64.so.2 not found".into());
    }
    Ok(())
}

/// A pacman command from the kit, optionally inside `root`.
fn kit_pacman(root: Option<&Path>) -> Command {
    let kit = kit();
    let loader = kit.join("ld-linux-x86-64.so.2");
    let mut c = match root {
        Some(r) => {
            let mut c = command("chroot");
            c.arg(r).arg(&loader);
            c
        }
        None => command(path(&loader)),
    };
    c.env_clear()
        .envs([("PATH", "/usr/local/sbin:/usr/local/bin:/usr/bin"), ("HOME", "/root"), ("LC_ALL", "C"), ("TERM", "dumb")])
        .arg("--library-path")
        .arg(&kit)
        .arg(kit.join("pacman"))
        .arg("--config")
        .arg(config());
    c
}

/// Asks pacman something. An answer with an error in it is no answer.
pub fn query(root: Option<&Path>, args: &[&str]) -> Res<String> {
    let (out, err) = query_all(root, args)?;
    match err.lines().find(|l| l.starts_with("error:")) {
        Some(e) => Err(format!("pacman {}: {e}", args.join(" "))),
        None => Ok(out),
    }
}

/// Stdout and stderr. The exit code is useless here: -Dk and -Qt also use it
/// for "found something" and "found nothing".
pub fn query_all(root: Option<&Path>, args: &[&str]) -> Res<(String, String)> {
    let o = kit_pacman(root).args(args).output().map_err(|e| format!("pacman: {e}"))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Ok((text(&o.stdout), text(&o.stderr)))
}

/// Swaps the packages. Used by the rehearsal and by the real undo, so both
/// run the same commands. `overwrite` is for --resume only.
pub fn swap(root: Option<&Path>, plan: &Plan, overwrite: bool, log: &Path) -> Res<String> {
    let mut log = File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let show = root.is_none();

    let mut c = kit_pacman(root);
    if overwrite {
        c.args(["--overwrite", "*"]);
    }
    // --ask 4: answer yes to "remove the conflicting package?"
    c.args(["--noconfirm", "--noprogressbar", "--ask", "4", "-U"]).args(plan.install_paths());
    let mut text = run(c, show, &mut log)?;

    if !plan.remove.is_empty() {
        let mut c = kit_pacman(root);
        c.args(["--noconfirm", "--noprogressbar", "-R", TRANSITION]);
        text += &run(c, show, &mut log)?;
    }

    // The log does not say whether a removed package was a dependency.
    // If something needs it now, it was.
    if !plan.returning.is_empty() {
        let unneeded = query(root, &["-Qtq"])?;
        let deps: Vec<&String> = plan.returning.iter().filter(|p| !unneeded.lines().any(|l| l == *p)).collect();
        if !deps.is_empty() {
            let mut c = kit_pacman(root);
            c.args(["-D", "--asdeps"]).args(deps);
            text += &run(c, false, &mut log)?;
        }
    }
    Ok(text)
}

fn run(mut c: Command, show: bool, log: &mut File) -> Res<String> {
    let (reader, writer) = std::io::pipe().map_err(|e| e.to_string())?;
    let writer2 = writer.try_clone().map_err(|e| e.to_string())?;
    // Its own process group: Ctrl+C in the terminal does not reach pacman.
    c.stdin(Stdio::null()).stdout(writer).stderr(writer2).process_group(0);
    let mut child = c.spawn().map_err(|e| format!("pacman: {e}"))?;
    drop(c); // closes our ends of the pipe

    let mut text = String::new();
    let mut lines = BufReader::new(reader);
    let mut raw = Vec::new();
    while lines.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
        let line = String::from_utf8_lossy(&raw);
        let _ = log.write_all(line.as_bytes());
        if show {
            say(line.trim_end());
        }
        text += &line;
        raw.clear();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        return Ok(text);
    }
    let errors: Vec<&str> = text.lines().filter(|l| l.starts_with("error") || l.starts_with(":: ")).take(15).collect();
    Err(format!("pacman: {status}\n{}", errors.join("\n")))
}
