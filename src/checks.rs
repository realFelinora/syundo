//! Looks at a system (the real one or the rehearsal copy) for damage.

use crate::pacman;
use crate::util::{command, output, Res};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Programs without which a system cannot be repaired from inside.
const ESSENTIAL: &[&[&str]] = &[
    &["bash", "--version"],
    &["ls", "--version"],
    &["mount", "--version"],
    &["pacman", "--version"],
    &["systemctl", "--version"],
    &["sudo", "--version"],
    &["mkinitcpio", "--version"],
    &["gpg", "--version"],
    &["curl", "--version"],
];

/// Broken essential programs and kernels that do not match their modules.
pub fn serious(root: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for cmd in ESSENTIAL {
        if root.join("usr/bin").join(cmd[0]).exists() {
            let ok = command("chroot").arg(root).args(*cmd).output().is_ok_and(|o| o.status.success());
            if !ok {
                found.insert(format!("{} does not start", cmd[0]));
            }
        }
    }
    found.extend(kernels(root));
    found
}

/// /boot/vmlinuz-X has to be the kernel whose modules are installed.
pub fn kernels(root: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for dir in fs::read_dir(root.join("usr/lib/modules")).into_iter().flatten().flatten() {
        let Ok(base) = fs::read_to_string(dir.path().join("pkgbase")) else { continue };
        let base = base.trim();
        let boot = root.join(format!("boot/vmlinuz-{base}"));
        match (fs::read(dir.path().join("vmlinuz")), fs::read(&boot)) {
            (Ok(a), Ok(b)) if a == b => {}
            (Err(_), _) => {}
            (_, Err(_)) => {
                found.insert(format!("/boot/vmlinuz-{base} is missing"));
            }
            _ => {
                found.insert(format!("/boot/vmlinuz-{base} does not match its modules"));
            }
        }
    }
    found
}

/// Missing dependencies and libraries.
pub fn minor(root: &Path) -> Res<BTreeSet<String>> {
    let (out, err) = pacman::query_all(Some(root), &["-Dk"])?;
    if !out.contains("No database errors") && !err.contains("error: ") {
        return Err(format!("pacman -Dk: {err}"));
    }
    let mut found: BTreeSet<String> = err.lines().filter_map(|l| l.strip_prefix("error: ")).map(String::from).collect();

    // The loader lists libraries without running the program. The variable is set
    // with env because xargs itself must not see it.
    let scan = r#"find /usr/bin /usr/lib -maxdepth 1 -type f \( -name '*.so*' -o -perm /111 \) -print0 |
        xargs -0 -r -P4 -n1 env LD_TRACE_LOADED_OBJECTS=1 /usr/lib/ld-linux-x86-64.so.2 2>&1 | grep 'not found' | sort -u"#;
    let out = output("chroot", &[root.to_str().unwrap_or("/"), "/usr/bin/bash", "-c", scan])?;
    found.extend(out.lines().map(|l| l.trim().to_string()));
    Ok(found)
}
