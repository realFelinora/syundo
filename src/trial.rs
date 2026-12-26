//! The rehearsal: does the whole undo on a throwaway copy-on-write view of
//! the system, in its own mount, process and network namespaces.

use crate::plan::{parse_list, Plan, BASE};
use crate::util::{self, command, output, say, Res};
use crate::{checks, msg, pacman};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

const TRIAL: &str = "/var/lib/syundo/trial";
pub const LOG: &str = "/var/lib/syundo/trial.log";

pub struct Report {
    /// Reasons not to touch the real system.
    pub problems: Vec<String>,
    /// Things the user should know before agreeing.
    pub warnings: Vec<String>,
}

pub fn clean() {
    let _ = util::remove_tree(Path::new(TRIAL));
}

extern "C" {
    fn prctl(option: i32, ...) -> i32;
}

/// Runs `syundo __trial` in new namespaces and collects its report.
pub fn rehearse() -> Res<Report> {
    clean();
    util::mkdir(Path::new(TRIAL))?;
    let exe = fs::read_link("/proc/self/exe").map_err(|e| e.to_string())?;
    let mut c = command("unshare");
    c.args(["--mount", "--propagation", "private", "--pid", "--fork", "--kill-child", "--uts", "--ipc", "--net"])
        .arg(exe)
        .arg("__trial");
    // If we die (Ctrl+C), the rehearsal dies too.
    unsafe {
        c.pre_exec(|| {
            prctl(1, 9usize); // PR_SET_PDEATHSIG, SIGKILL
            Ok(())
        })
    };
    let status = c.status().map_err(|e| format!("unshare: {e}"))?;
    let lines = |name: &str| -> Vec<String> {
        fs::read_to_string(Path::new(TRIAL).join(name)).unwrap_or_default().lines().map(String::from).collect()
    };
    let mut report = Report { problems: lines("problems"), warnings: lines("warnings") };
    let finished = Path::new(TRIAL).join("finished").exists();
    if (!status.success() || !finished) && report.problems.is_empty() {
        report.problems.push(msg!("the rehearsal did not finish ({})", "prova bitmedi ({})", status));
    }
    clean();
    Ok(report)
}

/// The part that runs inside the namespaces.
pub fn inside() -> Res<()> {
    let mut problems = Vec::new();
    let mut warnings = Vec::new();
    if let Err(e) = perform(&mut problems, &mut warnings) {
        problems.push(e);
    }
    util::write(&Path::new(TRIAL).join("problems"), problems.join("\n"))?;
    util::write(&Path::new(TRIAL).join("warnings"), warnings.join("\n"))?;
    util::write(&Path::new(TRIAL).join("finished"), "")
}

fn perform(problems: &mut Vec<String>, warnings: &mut Vec<String>) -> Res<()> {
    let plan = Plan::load()?;
    let root = build_root(&plan)?;

    say(msg!("  checking how the system is now", "  sistemin şu anki hâline bakılıyor"));
    let serious = checks::serious(&root);
    let minor = checks::minor(&root)?;

    say(msg!("  swapping {} packages", "  {} paket değiştiriliyor", plan.files.len() + plan.remove.len()));
    let text = pacman::swap(Some(&root), &plan, false, Path::new(LOG))?;

    say(msg!("  checking the result", "  sonuç denetleniyor"));
    let result = parse_list(&output("chroot", &[root.to_str().unwrap(), "pacman", "-Q"])?);
    if result != plan.target {
        problems.push(msg!("the package list is not the expected one", "paket listesi beklenen listeyle aynı değil"));
    }
    problems.extend(checks::serious(&root).difference(&serious).cloned());
    let hooks = hook_errors(&text);
    problems.extend(hooks.serious);
    warnings.extend(hooks.minor);
    warnings.extend(checks::minor(&root)?.difference(&minor).cloned());
    Ok(())
}

#[derive(Default)]
pub struct HookErrors {
    /// The boot image or a kernel module could not be built.
    pub serious: Vec<String>,
    /// Any other hook. Some cannot work in the rehearsal (snapshots, for
    /// example), so the user decides.
    pub minor: Vec<String>,
}

pub fn hook_errors(text: &str) -> HookErrors {
    let mut found = HookErrors::default();
    let mut hook = "";
    for line in text.lines().map(str::trim) {
        if line.contains("==> ERROR:") || line.starts_with("Error! ") {
            found.serious.push(line.to_string());
        } else if line.starts_with("error:") {
            let boot = ["initcpio", "initramfs", "dracut", "dkms", "kernel"].iter().any(|w| hook.to_lowercase().contains(w));
            let list = if boot { &mut found.serious } else { &mut found.minor };
            list.push(format!("{line} {hook}").trim().to_string());
        } else if line.starts_with('(') && line.contains('/') && line.ends_with("...") {
            hook = line; // "( 3/16) Creating ..."
        }
    }
    found
}

#[derive(PartialEq, Debug)]
enum Kind {
    Overlay,
    Copy,
    Skip,
}

fn kind(mount_point: &str, fs_type: &str) -> Kind {
    let top = mount_point.split('/').nth(1).unwrap_or("");
    if !["usr", "var", "opt", "etc", "srv", "boot", "efi"].contains(&top) || mount_point.starts_with(BASE) {
        return Kind::Skip;
    }
    match fs_type {
        "ext2" | "ext3" | "ext4" | "btrfs" | "xfs" | "f2fs" | "zfs" | "bcachefs" | "jfs" => Kind::Overlay,
        "vfat" | "exfat" => Kind::Copy, // overlayfs refuses these
        _ => Kind::Skip,
    }
}

/// (mount point, filesystem type), parents first.
fn mounts() -> Res<Vec<(String, String)>> {
    // an automounted /boot only shows up after somebody looks at it
    for d in ["/boot", "/efi", "/boot/efi"] {
        let _ = fs::read_dir(d).map(|mut e| e.next().is_some());
    }
    let text = util::read(Path::new("/proc/self/mountinfo"))?;
    let mut all: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let (Some(point), Some(fs_type)) = (left.split(' ').nth(4), right.split(' ').next()) else { continue };
        let point = point.replace("\\040", " ");
        all.retain(|(p, _)| *p != point); // the last mount hides earlier ones
        all.push((point, fs_type.to_string()));
    }
    all.sort();
    Ok(all)
}

fn mount(args: &[&str]) -> Res<()> {
    output("mount", args).map(|_| ())
}

/// Builds the copy-on-write view and returns its path.
fn build_root(plan: &Plan) -> Res<PathBuf> {
    let root = Path::new(TRIAL).join("root");
    util::mkdir(&root)?;
    let all = mounts()?;
    overlay("/", &root, 0)?;
    for (i, (point, fs_type)) in all.iter().enumerate() {
        let target = root.join(point.trim_start_matches('/'));
        if point == "/" || !Path::new(point).is_dir() || !target.is_dir() {
            continue;
        }
        match kind(point, fs_type) {
            Kind::Overlay => overlay(point, &target, i + 1)?,
            Kind::Copy => {
                let copy = format!("{TRIAL}/copy-{i}");
                output("cp", &["-a", point, &copy])?;
                mount(&["--bind", &copy, target.to_str().unwrap()])?;
            }
            Kind::Skip => {}
        }
    }

    if let Some((_, fs_type)) = all.iter().find(|(p, _)| p == "/") {
        teach_mkinitcpio(&root, fs_type)?;
    }

    let at = |p: &str| root.join(p).to_str().unwrap().to_string();
    mount(&["-t", "proc", "proc", &at("proc"), "-o", "nosuid,noexec,nodev"])?;
    mount(&["--bind", "/proc/sys", &at("proc/sys")])?;
    mount(&["-o", "remount,bind,ro", &at("proc/sys")])?;
    // Without efivars, so a boot loader hook cannot touch the firmware.
    if mount(&["--bind", "/sys", &at("sys")]).is_err() {
        mount(&["--rbind", "/sys", &at("sys")])?; // containers only allow this
    }
    mount(&["-o", "remount,bind,ro", &at("sys")])?;
    // No real disks in /dev either.
    mount(&["-t", "tmpfs", "tmpfs", &at("dev"), "-o", "mode=755"])?;
    for d in ["full", "null", "random", "tty", "urandom", "zero"] {
        util::write(Path::new(&at(&format!("dev/{d}"))), "")?;
        mount(&["--bind", &format!("/dev/{d}"), &at(&format!("dev/{d}"))])?;
    }
    for (link, to) in [("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")] {
        std::os::unix::fs::symlink(to, at(&format!("dev/{link}"))).map_err(|e| e.to_string())?;
    }
    util::mkdir(Path::new(&at("dev/shm")))?;
    mount(&["-t", "tmpfs", "tmpfs", &at("run"), "-o", "mode=755"])?;
    // Not a tmpfs: mkinitcpio needs a lot of room there.
    let tmp = format!("{TRIAL}/tmp");
    util::mkdir(Path::new(&tmp))?;
    output("chmod", &["1777", &tmp])?;
    mount(&["--bind", &tmp, &at("tmp")])?;
    // The package cache may be on a disk that is not part of the copy.
    let folders: BTreeSet<&Path> = plan.files.iter().filter_map(|f| f.parent()).filter(|d| !d.starts_with(BASE)).collect();
    for dir in folders {
        let dir = dir.to_str().unwrap();
        let target = at(dir.trim_start_matches('/'));
        util::mkdir(Path::new(&target))?;
        mount(&["--bind", dir, &target])?;
        mount(&["-o", "remount,bind,ro", &target])?;
    }
    // The plan, the kit and the packages, read-only.
    mount(&["--bind", BASE, &at("var/lib/syundo")])?;
    mount(&["-o", "remount,bind,ro", &at("var/lib/syundo")])?;
    Ok(root)
}

/// mkinitcpio picks modules and checks by the type of the root filesystem.
/// In the copy that is "overlay", so tell it the real one. Its settings are a
/// bash script, which makes this possible without replacing findmnt.
fn teach_mkinitcpio(root: &Path, fs_type: &str) -> Res<()> {
    if !root.join("etc/mkinitcpio.conf").exists() {
        return Ok(());
    }
    let dir = root.join("etc/mkinitcpio.conf.d");
    util::mkdir(&dir)?;
    util::write(
        &dir.join("zz-syundo-rehearsal.conf"),
        format!("findmnt() {{ if [[ \"$*\" == *'fstype -T /' ]]; then echo {fs_type}; else command findmnt \"$@\"; fi; }}\n"),
    )
}

fn overlay(lower: &str, target: &Path, n: usize) -> Res<()> {
    let (upper, work) = (format!("{TRIAL}/upper-{n}"), format!("{TRIAL}/work-{n}"));
    util::mkdir(Path::new(&upper))?;
    util::mkdir(Path::new(&work))?;
    // the top directory's owner and mode come from the upper layer
    output("chmod", &["--reference", lower, &upper])?;
    output("chown", &["--reference", lower, &upper])?;
    let lower = lower.replace('\\', "\\\\").replace(':', "\\:").replace(',', "\\,");
    let mut options = format!("lowerdir={lower},upperdir={upper},workdir={work}");
    if in_container() {
        options += ",userxattr";
    }
    mount(&["-t", "overlay", "syundo", "-o", &options, target.to_str().unwrap()])
        .map_err(|e| msg!("cannot make a rehearsal copy of {}: {}", "{} için prova kopyası hazırlanamadı: {}", lower, e))
}

/// In a user namespace the kernel mounts an overlay without `userxattr` too,
/// but then deleting directories fails.
fn in_container() -> bool {
    let map = fs::read_to_string("/proc/self/uid_map").unwrap_or_default();
    map.split_whitespace().collect::<Vec<_>>() != ["0", "0", "4294967295"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_how_to_copy_each_mount() {
        assert_eq!(kind("/boot", "vfat"), Kind::Copy);
        assert_eq!(kind("/boot/efi", "vfat"), Kind::Copy);
        assert_eq!(kind("/var/cache/pacman/pkg", "btrfs"), Kind::Overlay);
        assert_eq!(kind("/home", "ext4"), Kind::Skip);
        assert_eq!(kind("/var/lib/docker/overlay2/x/merged", "overlay"), Kind::Skip);
        assert_eq!(kind("/var/lib/syundo", "ext4"), Kind::Skip);
    }

    #[test]
    fn finds_hook_errors() {
        let t = "(1/2) Updating linux initcpios...\n==> ERROR: module not found: 'x'\n(2/2) Making a snapshot...\nerror: command failed to execute correctly\nwarning: downgrading\n";
        let e = hook_errors(t);
        assert_eq!(e.serious, ["==> ERROR: module not found: 'x'"]);
        let t = "(4/4) Updating linux initcpios...\nerror: command failed to execute correctly\n";
        assert_eq!(hook_errors(t).serious.len(), 1);
        assert_eq!(e.minor, ["error: command failed to execute correctly (2/2) Making a snapshot..."]);
    }
}
