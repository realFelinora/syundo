//! Everything one undo needs, stored under /var/lib/syundo so that
//! `syundo --resume` can finish the job after a power cut.

use crate::log::{Packages, TRANSITION};
use crate::packages::path;
use crate::util::{self, output, Res};
use std::fs;
use std::path::{Path, PathBuf};

pub const BASE: &str = "/var/lib/syundo";
/// Kit, database backup, plan. Deleted after a successful undo.
pub const WORK: &str = "/var/lib/syundo/work";
/// Exists only while the real system is being changed.
pub const ACTIVE: &str = "/var/lib/syundo/work/active";

pub struct Plan {
    /// Package files to install.
    pub files: Vec<PathBuf>,
    /// Packages that did not exist before and have to go.
    pub remove: Packages,
    /// Packages that were removed and come back.
    pub returning: Vec<String>,
    /// The complete package list the undo has to end with.
    pub target: Packages,
}

pub fn installed() -> Res<Packages> {
    output("pacman", &["-Q"]).map(|o| parse_list(&o))
}

pub fn parse_list(text: &str) -> Packages {
    text.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect()
}

pub fn config() -> PathBuf {
    Path::new(WORK).join("pacman.conf")
}

impl Plan {
    pub fn save(&self) -> Res<()> {
        let mut t = String::new();
        for f in &self.files {
            t += &format!("file\t{}\n", path(f));
        }
        for (n, v) in &self.remove {
            t += &format!("remove\t{n} {v}\n");
        }
        for n in &self.returning {
            t += &format!("returning\t{n}\n");
        }
        for (n, v) in &self.target {
            t += &format!("target\t{n} {v}\n");
        }
        util::write(&Path::new(WORK).join("plan"), t)?;
        write_config()?;
        if !self.remove.is_empty() {
            write_transition(&self.remove)?;
        }
        Ok(())
    }

    pub fn load() -> Res<Plan> {
        let text = util::read(&Path::new(WORK).join("plan"))?;
        let all = |key: &str| {
            let key = format!("{key}\t");
            text.lines().filter_map(|l| l.strip_prefix(key.as_str())).map(String::from).collect::<Vec<_>>()
        };
        Ok(Plan {
            files: all("file").into_iter().map(PathBuf::from).collect(),
            remove: parse_list(&all("remove").join("\n")),
            returning: all("returning"),
            target: parse_list(&all("target").join("\n")),
        })
    }

    /// What `pacman -U` gets.
    pub fn install_paths(&self) -> Vec<PathBuf> {
        let mut f = self.files.clone();
        if !self.remove.is_empty() {
            f.push(transition_file());
        }
        f
    }
}

/// The user's pacman.conf without repositories and ignored packages:
/// pacman must do exactly what the plan says and nothing else.
/// Signatures are off because packages.rs has already checked them, and gpg
/// may not run while the libraries are being swapped.
fn write_config() -> Res<()> {
    let full = output("pacman-conf", &[])?;
    let mut conf = String::from("[options]\nSigLevel = Never\nLocalFileSigLevel = Never\n");
    for line in full.lines().skip(1).take_while(|l| !l.starts_with('[')) {
        let key = line.split(' ').next().unwrap_or("");
        let skip = ["SigLevel", "LocalFileSigLevel", "RemoteFileSigLevel", "IgnorePkg", "IgnoreGroup", "DownloadUser", "GPGDir", "Color"];
        if !skip.contains(&key) {
            conf += line;
            conf.push('\n');
        }
    }
    util::write(&config(), conf)
}

fn transition_file() -> PathBuf {
    Path::new(WORK).join(format!("{TRANSITION}-1-1-any.pkg.tar"))
}

/// pacman cannot install and remove in one transaction, and doing it in two
/// steps can deadlock (openssl 4 -> 3 with openssl-3 installed). So we install
/// an empty package that conflicts with everything that has to go.
fn write_transition(remove: &Packages) -> Res<()> {
    let mut info = format!(
        "pkgname = {TRANSITION}\npkgbase = {TRANSITION}\npkgver = 1-1\npkgdesc = Temporary helper of syundo\n\
         url = https://github.com/realFelinora/syundo\nbuilddate = 1\npackager = syundo\nsize = 0\narch = any\n"
    );
    for (n, v) in remove {
        info += &format!("conflict = {n}={v}\n");
    }
    let info_file = Path::new(WORK).join(".PKGINFO");
    util::write(&info_file, info)?;
    let file = transition_file();
    output("bsdtar", &["--uid", "0", "--gid", "0", "-cf", path(&file), "-C", WORK, ".PKGINFO"])?;
    let _ = fs::remove_file(info_file);
    Ok(())
}
