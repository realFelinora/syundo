//! Reads /var/log/pacman.log and works out which packages were installed
//! before a given transaction.

use crate::msg;
use crate::util::Res;
use std::collections::BTreeMap;

/// Package name -> version.
pub type Packages = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Installed { name: String, version: String },
    Removed { name: String, version: String },
    Replaced { name: String, old: String, new: String },
}

#[derive(Debug, Clone, Default)]
pub struct Transaction {
    pub time: String,
    pub command: String,
    pub changes: Vec<Change>,
    pub finished: bool,
}

/// The helper package syundo installs for a moment. See plan.rs.
pub const TRANSITION: &str = "syundo-transition";
/// Written to pacman.log right before an undo.
pub const STARTED: &str = "[SYUNDO] undo started";
/// Written to pacman.log after `syundo --resume` repaired a cut-off undo.
pub const REPAIRED: &str = "[SYUNDO] interrupted undo completed";

fn is_self(name: &str) -> bool {
    matches!(name, "syundo" | "syundo-bin" | "syundo-git" | TRANSITION)
}

/// All transactions that changed something, oldest first.
pub fn parse(text: &str) -> Vec<Transaction> {
    let mut all: Vec<Transaction> = Vec::new();
    let mut open: Option<Transaction> = None;
    let mut command = String::new();
    let mut undo_start = None;

    for line in text.lines() {
        // A power cut can leave zero bytes in the log.
        let line = line.trim_start_matches('\0');
        let Some((time, rest)) = line.strip_prefix('[').and_then(|l| l.split_once("] ")) else {
            continue;
        };
        if rest == STARTED {
            all.extend(open.take());
            undo_start = Some(all.len());
        } else if rest == REPAIRED {
            // The repair started over from the database backup, so it alone
            // describes the whole undo. Forget the attempts before it.
            all.extend(open.take());
            if let Some(start) = undo_start.take() {
                let mut attempts = all.split_off(start);
                attempts.retain(|t| t.finished && t.changes.iter().any(|c| !is_self(c.name())));
                all.extend(attempts.pop());
            }
        } else if let Some(c) = rest.strip_prefix("[PACMAN] Running '") {
            command = c.trim_end_matches('\'').to_string();
            if command.contains("/var/lib/syundo/") {
                command = "syundo".into();
            }
        } else if let Some(event) = rest.strip_prefix("[ALPM] ") {
            match event {
                "transaction started" => {
                    all.extend(open.take());
                    open = Some(Transaction {
                        time: time.to_string(),
                        command: command.clone(),
                        ..Default::default()
                    });
                }
                "transaction completed" => {
                    if let Some(mut t) = open.take() {
                        t.finished = true;
                        all.push(t);
                    }
                }
                _ => {
                    if let (Some(t), Some(c)) = (open.as_mut(), parse_change(event)) {
                        t.changes.push(c);
                    }
                }
            }
        }
    }
    all.extend(open);

    // An unfinished transaction without changes may have been in the middle
    // of its first package, so it stays in the list.
    all.retain(|t| !t.finished || t.changes.iter().any(|c| !is_self(c.name())));
    all
}

fn parse_change(event: &str) -> Option<Change> {
    let (verb, rest) = event.split_once(' ')?;
    let (name, version) = rest.split_once(" (")?;
    let version = version.strip_suffix(')')?;
    let name = name.to_string();
    match verb {
        "installed" => Some(Change::Installed { name, version: version.into() }),
        "removed" => Some(Change::Removed { name, version: version.into() }),
        "upgraded" | "downgraded" => {
            let (old, new) = version.split_once(" -> ")?;
            Some(Change::Replaced { name, old: old.into(), new: new.into() })
        }
        _ => None,
    }
}

impl Change {
    pub fn name(&self) -> &str {
        match self {
            Change::Installed { name, .. } | Change::Removed { name, .. } | Change::Replaced { name, .. } => name,
        }
    }
}

/// Walks back over `undo` (oldest first) starting from what is installed now.
/// Stops if the log does not match the installed packages.
pub fn state_before(installed: &Packages, undo: &[Transaction]) -> Res<Packages> {
    let mut state = installed.clone();
    for t in undo.iter().rev() {
        if !t.finished {
            return Err(msg!(
                "The transaction of {} was cut off halfway. syundo cannot undo it safely yet.",
                "{} tarihli işlem yarıda kalmış. syundo bunu henüz güvenle geri alamıyor.",
                t.time
            ));
        }
        for c in t.changes.iter().rev().filter(|c| !is_self(c.name())) {
            let name = c.name().to_string();
            let (expected, before) = match c {
                Change::Installed { version, .. } => (Some(version), None),
                Change::Removed { version, .. } => (None, Some(version)),
                Change::Replaced { old, new, .. } => (Some(new), Some(old)),
            };
            if state.get(&name) != expected {
                let none = "-".to_string();
                return Err(msg!(
                    "pacman.log does not match the installed packages: {} should be {}, but it is {}.",
                    "pacman.log kurulu paketlerle tutmuyor: {} {} olmalıydı, ama {}.",
                    name,
                    expected.unwrap_or(&none),
                    state.get(&name).unwrap_or(&none)
                ));
            }
            match before {
                Some(v) => state.insert(name, v.clone()),
                None => state.remove(&name),
            };
        }
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packages(list: &[(&str, &str)]) -> Packages {
        list.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    const LOG: &str = "\
[2026-12-01T10:00:00+0300] [PACMAN] Running 'pacman -Syu'
[2026-12-01T10:00:01+0300] [ALPM] transaction started
[2026-12-01T10:00:02+0300] [ALPM] upgraded openssl (3.6-1 -> 1:4.0-1)
[2026-12-01T10:00:02+0300] [ALPM] installed openssl-3 (3.5-1)
[2026-12-01T10:00:02+0300] [ALPM] removed old (1-1)
[2026-12-01T10:00:03+0300] [ALPM] transaction completed
[2026-12-01T10:00:03+0300] [ALPM] running 'x.hook'...
[2026-12-02T10:00:00+0300] [PACMAN] Running 'pacman -S syundo'
[2026-12-02T10:00:01+0300] [ALPM] transaction started
[2026-12-02T10:00:02+0300] [ALPM] installed syundo (0.1.0-1)
[2026-12-02T10:00:03+0300] [ALPM] transaction completed
[2026-12-03T10:00:01+0300] [ALPM] transaction started
[2026-12-03T10:00:02+0300] [ALPM] reinstalled bash (5-1)
[2026-12-03T10:00:02+0300] [ALPM] downgraded openssl (1:4.0-1 -> 1:3.9-1)
[2026-12-03T10:00:03+0300] [ALPM] transaction completed
";

    #[test]
    fn walks_back_through_several_transactions() {
        let t = parse(LOG);
        assert_eq!(t.len(), 2, "installing syundo itself is not listed");
        assert_eq!(t[0].command, "pacman -Syu");
        let now = packages(&[("bash", "5-1"), ("openssl", "1:3.9-1"), ("openssl-3", "3.5-1"), ("syundo", "0.1.0-1")]);
        assert_eq!(
            state_before(&now, &t[1..]).unwrap(),
            packages(&[("bash", "5-1"), ("openssl", "1:4.0-1"), ("openssl-3", "3.5-1"), ("syundo", "0.1.0-1")])
        );
        assert_eq!(
            state_before(&now, &t).unwrap(),
            packages(&[("bash", "5-1"), ("old", "1-1"), ("openssl", "3.6-1"), ("syundo", "0.1.0-1")])
        );
    }

    #[test]
    fn reads_over_zero_bytes_from_a_power_cut() {
        let damaged = LOG.replacen("[2026-12-03", "\0\0\0[2026-12-03", 1);
        assert_eq!(parse(&damaged).len(), 2);
        assert_eq!(parse(&damaged)[1].changes, parse(LOG)[1].changes);
    }

    #[test]
    fn stops_when_the_log_and_the_system_disagree() {
        let t = parse(LOG);
        let now = packages(&[("openssl", "9-1"), ("openssl-3", "3.5-1")]);
        assert!(state_before(&now, &t).is_err());
    }

    #[test]
    fn stops_at_a_cut_off_transaction() {
        let cut = "[t1] [ALPM] transaction started\n[t1] [ALPM] upgraded a (1 -> 2)\n";
        let t = parse(cut);
        assert!(!t[0].finished);
        assert!(state_before(&packages(&[("a", "2")]), &t).is_err());
        // also when no package was logged yet, and when others follow
        let t = parse("[t1] [ALPM] transaction started\n[t2] [ALPM] transaction started\n[t2] [ALPM] installed b (1)\n[t2] [ALPM] transaction completed\n");
        assert_eq!(t.iter().map(|t| t.finished).collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn a_repaired_undo_counts_as_finished() {
        let log = format!(
            "[t0] [PACMAN] Running 'pacman -Syu'\n[t0] [ALPM] transaction started\n[t0] [ALPM] upgraded a (1 -> 2)\n[t0] [ALPM] transaction completed\n\
             [t1] {STARTED}\n[t1] [PACMAN] Running '/var/lib/syundo/work/kit/pacman -U'\n[t1] [ALPM] transaction started\n[t1] [ALPM] downgraded a (2 -> 1)\n\
             [t2] [PACMAN] Running '/var/lib/syundo/work/kit/pacman -U'\n[t2] [ALPM] transaction started\n[t2] [ALPM] downgraded a (2 -> 1)\n[t2] [ALPM] transaction completed\n[t3] {REPAIRED}\n"
        );
        let t = parse(&log);
        // the cut-off attempt and the repair both say "2 -> 1", only one counts
        assert_eq!(t.len(), 2);
        assert!(t.iter().all(|t| t.finished));
        assert_eq!(state_before(&packages(&[("a", "1")]), &t[1..]).unwrap(), packages(&[("a", "2")]));
        assert_eq!(state_before(&packages(&[("a", "1")]), &t).unwrap(), packages(&[("a", "1")]));
    }
}
