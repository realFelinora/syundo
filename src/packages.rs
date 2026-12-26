//! Finds the old package files: pacman cache, yay/paru cache, Arch archive.

use crate::log::Packages;
use crate::msg;
use crate::util::{self, output, Res};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const ARCHIVE: &str = "https://archive.archlinux.org/packages";

pub struct Found {
    pub files: Vec<PathBuf>,
    /// Names of packages whose old version does not exist anywhere.
    pub missing: Vec<String>,
}

/// Finds a file for every wanted package. Downloads and copies go to `store`.
pub fn find(wanted: &Packages, store: &Path) -> Res<Found> {
    util::mkdir(store)?;
    let cached = list_files(&cache_dirs()?);
    let built = list_files(&helper_dirs());

    let mut files = Vec::new();
    let mut missing = Vec::new();
    let mut to_download = Vec::new();
    for (name, version) in wanted {
        if let Some(f) = pick(&cached, name, version) {
            files.push(f.clone());
        } else if let Some(f) = pick(&built, name, version) {
            // This one belongs to a normal user, so work on our own copy.
            let copy = store.join(f.file_name().unwrap());
            fs::copy(f, &copy).map_err(|e| format!("{}: {e}", f.display()))?;
            files.push(copy);
        } else {
            to_download.push((name.as_str(), version.as_str()));
        }
    }

    if !to_download.is_empty() {
        util::say(msg!(
            "Downloading {} old packages from the Arch archive...",
            "{} eski paket Arch arşivinden indiriliyor...",
            to_download.len()
        ));
        let found = download_all(&to_download, store)?;
        files.extend(found.files);
        missing = found.missing;
    }

    for f in &mut files {
        // The cache may be a symlink to another disk; the rehearsal needs to know.
        *f = fs::canonicalize(&*f).map_err(|e| format!("{}: {e}", f.display()))?;
        check_identity(f, wanted)?;
    }
    files.sort();
    Ok(Found { files, missing })
}

fn cache_dirs() -> Res<Vec<PathBuf>> {
    Ok(output("pacman-conf", &["CacheDir"])?.lines().map(PathBuf::from).collect())
}

/// Where yay and paru leave the packages they built.
fn helper_dirs() -> Vec<PathBuf> {
    let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let mut dirs = Vec::new();
    for line in passwd.lines() {
        let f: Vec<&str> = line.split(':').collect();
        let normal_user = f.get(2).and_then(|u| u.parse::<u32>().ok()).is_some_and(|u| (1000..60000).contains(&u));
        if let (true, Some(home)) = (normal_user, f.get(5)) {
            for cache in [".cache/yay", ".cache/paru/clone"] {
                if let Ok(entries) = fs::read_dir(Path::new(home).join(cache)) {
                    dirs.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
                }
            }
        }
    }
    dirs
}

fn list_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    dirs.iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect()
}

fn pick<'a>(files: &'a [PathBuf], name: &str, version: &str) -> Option<&'a PathBuf> {
    files.iter().find(|f| {
        f.file_name().and_then(|n| n.to_str()).is_some_and(|n| is_package_file(n, name, version))
    })
}

/// name-version-arch.pkg.tar.*, and not a signature or a partial download.
fn is_package_file(file: &str, name: &str, version: &str) -> bool {
    let rest = file
        .strip_prefix(name)
        .and_then(|r| r.strip_prefix('-'))
        .and_then(|r| r.strip_prefix(version))
        .and_then(|r| r.strip_prefix('-'));
    let Some((arch, ending)) = rest.and_then(|r| r.split_once(".pkg.tar")) else {
        return false;
    };
    !arch.contains('-') && matches!(ending, "" | ".zst" | ".xz" | ".gz" | ".bz2" | ".lz4" | ".lzo" | ".lrz")
}

fn download_all(wanted: &[(&str, &str)], store: &Path) -> Res<Found> {
    let queue = Mutex::new(wanted.iter());
    let files = Mutex::new(Vec::new());
    let missing = Mutex::new(Vec::new());
    let error = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| loop {
                let Some((name, version)) = queue.lock().unwrap().next() else { break };
                match download(name, version, store) {
                    Ok(Some(f)) => files.lock().unwrap().push(f),
                    Ok(None) => missing.lock().unwrap().push(name.to_string()),
                    Err(e) => *error.lock().unwrap() = Some(e),
                }
                if error.lock().unwrap().is_some() {
                    break; // the others would only fail the same way
                }
            });
        }
    });
    if let Some(e) = error.into_inner().unwrap() {
        return Err(e);
    }
    let mut missing = missing.into_inner().unwrap();
    missing.sort();
    Ok(Found { files: files.into_inner().unwrap(), missing })
}

/// Ok(None): the archive does not have this package.
fn download(name: &str, version: &str, store: &Path) -> Res<Option<PathBuf>> {
    for ending in ["x86_64.pkg.tar.zst", "any.pkg.tar.zst", "x86_64.pkg.tar.xz", "any.pkg.tar.xz"] {
        let file = format!("{name}-{version}-{ending}");
        let target = store.join(&file);
        let signature = store.join(format!("{file}.sig"));
        let url = format!("{ARCHIVE}/{}/{name}/{}", &name[..1], file.replace(':', "%3A").replace('+', "%2B"));
        if !(target.exists() && signature.exists()) {
            let found = fetch(&url, &target)? && fetch(&format!("{url}.sig"), &signature)?;
            if !found {
                continue;
            }
        }
        if let Err(e) = output("pacman-key", &["--verify", path(&signature), path(&target)]) {
            let _ = fs::remove_file(&target);
            let _ = fs::remove_file(&signature);
            return Err(msg!(
                "{} has a bad signature, nothing was changed: {}",
                "{} paketinin imzası doğrulanamadı, hiçbir şey değiştirilmedi: {}",
                file,
                e
            ));
        }
        return Ok(Some(target));
    }
    Ok(None)
}

/// Ok(false): the server has no such file.
fn fetch(url: &str, target: &Path) -> Res<bool> {
    let unreachable = |e: &str| {
        msg!("cannot reach the Arch archive, nothing was changed: {}", "Arch arşivine ulaşılamıyor, hiçbir şey değiştirilmedi: {}", e)
    };
    let part = format!("{}.part", target.display());
    let o = util::command("curl")
        .args(["-fsSL", "--retry", "2", "--connect-timeout", "15", "--speed-limit", "1000", "--speed-time", "30"])
        .args(["-w", "%{http_code} %{num_redirects}", "-o", &part, url])
        .output()
        .map_err(|e| unreachable(&e.to_string()))?;
    if o.status.success() {
        fs::rename(&part, target).map_err(|e| format!("{}: {e}", target.display()))?;
        return Ok(true);
    }
    let _ = fs::remove_file(&part);
    if is_missing(&String::from_utf8_lossy(&o.stdout)) {
        return Ok(false);
    }
    let e = String::from_utf8_lossy(&o.stderr);
    Err(unreachable(e.trim().lines().last().unwrap_or("curl")))
}

/// The archive sends every file it does not have to archive.org, which
/// answers 503 (not 404) if it has never heard of the package.
fn is_missing(code_and_redirects: &str) -> bool {
    match code_and_redirects.split_once(' ') {
        Some(("404", _)) => true,
        Some(("403" | "503", redirects)) => redirects != "0",
        _ => false,
    }
}

/// The file name could lie, .PKGINFO is what pacman will believe.
fn check_identity(file: &Path, wanted: &Packages) -> Res<()> {
    let info = output("bsdtar", &["-xOqf", path(file), ".PKGINFO"])?;
    let field = |key: &str| {
        info.lines().find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix(" = "))).unwrap_or("")
    };
    if wanted.get(field("pkgname")).map(String::as_str) == Some(field("pkgver")) {
        return Ok(());
    }
    Err(msg!("{} is damaged or not the package it claims to be.", "{} bozuk ya da adındaki paket değil.", file.display()))
}

pub fn path(p: &Path) -> &str {
    p.to_str().expect("package paths are UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_a_missing_package_from_a_broken_server() {
        assert!(is_missing("404 0"));
        assert!(is_missing("503 1"));
        assert!(!is_missing("503 0"));
        assert!(!is_missing("000 0"));
        assert!(!is_missing("000 1"));
    }

    #[test]
    fn matches_only_the_exact_package() {
        assert!(is_package_file("openssl-1:3.6-1-x86_64.pkg.tar.zst", "openssl", "1:3.6-1"));
        assert!(!is_package_file("openssl-1:3.6-1-x86_64.pkg.tar.zst.sig", "openssl", "1:3.6-1"));
        assert!(!is_package_file("openssl-1:3.6-1-x86_64.pkg.tar.zst.part", "openssl", "1:3.6-1"));
        assert!(!is_package_file("openssl-1:3.6-10-x86_64.pkg.tar.zst", "openssl", "1:3.6-1"));
        assert!(!is_package_file("gtk-3-docs-1-1-any.pkg.tar.zst", "gtk", "3"));
        assert!(is_package_file("libstdc++5-3.3-1-any.pkg.tar.xz", "libstdc++5", "3.3-1"));
    }
}
