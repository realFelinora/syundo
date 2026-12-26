//! syundo: go back to the packages you had before a pacman transaction.

// A dynamic binary could not run --resume when the C library is half replaced.
#[cfg(not(target_feature = "crt-static"))]
compile_error!("build syundo with RUSTFLAGS=\"-C target-feature=+crt-static\"");

mod checks;
mod log;
mod packages;
mod pacman;
mod plan;
mod trial;
mod util;

use log::{Change, Packages, Transaction, REPAIRED, STARTED};
use plan::{installed, Plan, ACTIVE, BASE, WORK};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use util::{output, say, Res};

const LOG: &str = "/var/log/pacman.log";
const DATABASE: &str = "/var/lib/pacman/local";
const LOCK: &str = "/var/lib/pacman/db.lck";

#[derive(Default)]
struct Options {
    number: Option<usize>,
    list: bool,
    dry_run: bool,
    resume: bool,
    yes: bool,
    keep_missing: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "__trial") {
        finish(trial::inside());
    }
    let mut o = Options::default();
    for a in &args {
        match a.as_str() {
            "-l" | "--list" | "--liste" => o.list = true,
            "-n" | "--dry-run" | "--prova" => o.dry_run = true,
            "--resume" | "--devam" => o.resume = true,
            "-k" | "--keep-missing" | "--bulunmayani-birak" => o.keep_missing = true,
            "-y" | "--yes" | "--evet" => o.yes = true,
            "-h" | "--help" | "--yardim" => return help(),
            "-V" | "--version" | "--surum" => return say(concat!("syundo ", env!("CARGO_PKG_VERSION"))),
            _ => match a.parse() {
                Ok(n) if n > 0 && o.number.is_none() => o.number = Some(n),
                _ => finish(Err(msg!("unknown option: {} (see syundo --help)", "bilinmeyen seçenek: {} (bkz. syundo --yardim)", a))),
            },
        }
    }
    finish(match (o.list, o.resume) {
        (true, _) => list(o.number.unwrap_or(15)),
        (_, true) => resume(),
        _ => undo(&o),
    });
}

fn finish(r: Res<()>) -> ! {
    if let Err(e) = r {
        let _ = writeln!(std::io::stderr(), "syundo: {e}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn help() {
    say(msg!(
        "syundo - go back to the packages you had before a pacman transaction

  sudo syundo            choose from the last transactions
  sudo syundo 1          undo the last one (2: the last two, ...)
  sudo syundo -n 1       only rehearse, change nothing
  sudo syundo --resume   finish an undo that was cut off
  syundo --list [N]      show the last transactions

  -k, --keep-missing     if an old package can't be found anywhere, leave that
                         package at its current version
  -n, --dry-run   -y, --yes   -l, --list   -h, --help   -V, --version

Everything newer than the chosen transaction is undone with it. Every undo is
first rehearsed on a throwaway copy; the real system is only touched if that
works. Your files in /home and data of programs are never changed.",
        "syundo - bir pacman işleminden önceki paketlere geri döner

  sudo syundo            son işlemlerden seç
  sudo syundo 1          son işlemi geri al (2: son ikisini, ...)
  sudo syundo --prova 1  yalnızca prova yap, hiçbir şeyi değiştirme
  sudo syundo --devam    yarıda kalmış geri almayı bitir
  syundo --liste [N]     son işlemleri göster

  --bulunmayani-birak    eski hâli hiçbir yerde bulunamayan paketleri şimdiki
                         sürümünde bırak
  --prova   --evet   --liste   --yardim   --surum

Seçilenden yeni işlemler de onunla birlikte geri alınır. Her geri alma önce
geçici bir kopyada denenir; gerçek sisteme ancak o başarılıysa dokunulur.
/home içindeki dosyaların ve program verilerin hiç değiştirilmez."
    ));
}

/// Newest first.
fn transactions() -> Res<Vec<Transaction>> {
    let mut t = log::parse(&util::read(Path::new(LOG))?);
    t.reverse();
    Ok(t)
}

fn list(count: usize) -> Res<()> {
    let all = transactions()?;
    if all.is_empty() {
        say(msg!("pacman.log has no transactions.", "pacman.log içinde işlem yok."));
    }
    for (i, t) in all.iter().take(count).enumerate() {
        say(format!("{:>3}  {}  {}", i + 1, t.time.get(..16).unwrap_or(&t.time).replace('T', " "), summary(t)));
    }
    Ok(())
}

fn summary(t: &Transaction) -> String {
    let count = |f: fn(&Change) -> bool| t.changes.iter().filter(|c| f(c)).count();
    let up = count(|c| matches!(c, Change::Replaced { .. }));
    let new = count(|c| matches!(c, Change::Installed { .. }));
    let gone = count(|c| matches!(c, Change::Removed { .. }));
    let mut parts = Vec::new();
    if up > 0 {
        parts.push(msg!("{} changed", "{} değişti", up));
    }
    if new > 0 {
        parts.push(msg!("{} installed", "{} kuruldu", new));
    }
    if gone > 0 {
        parts.push(msg!("{} removed", "{} silindi", gone));
    }
    if !t.finished {
        parts.push(msg!("CUT OFF", "YARIDA KALMIŞ"));
    }
    let mut text = parts.join(", ");
    if t.changes.len() <= 3 {
        let names: Vec<&str> = t.changes.iter().map(|c| c.name()).collect();
        text += &format!(": {}", names.join(" "));
    }
    let command: String = t.command.chars().take(40).collect();
    format!("{text}  [{command}]")
}

fn undo(o: &Options) -> Res<()> {
    need_root()?;
    if Path::new(ACTIVE).exists() {
        return Err(msg!(
            "an earlier undo was cut off. Finish it first: sudo syundo --resume",
            "önceki geri alma yarıda kalmış. Önce onu bitir: sudo syundo --devam"
        ));
    }
    let all = transactions()?;
    let number = match o.number {
        Some(n) => n,
        None => {
            list(10)?;
            let a = ask(&msg!(
                "Undo which one? Everything above it is undone too. (number, empty: quit) ",
                "Hangisi geri alınsın? Üstündekiler de geri alınır. (numara, boş: çık) "
            ));
            match a.parse() {
                Ok(n) => n,
                Err(_) => return Ok(()),
            }
        }
    };
    if number == 0 || number > all.len() {
        return Err(msg!("there is no transaction {}", "{} numaralı işlem yok", number));
    }
    let mut chosen = all[..number].to_vec();
    chosen.reverse();

    precheck()?;
    let now = installed()?;
    let target = log::state_before(&now, &chosen)?;
    let plan = prepare(&now, target, o.keep_missing).inspect_err(|_| clean_up())?;
    show(&now, &plan);

    say(msg!("\nRehearsal on a throwaway copy:", "\nGeçici kopyada prova:"));
    let report = trial::rehearse().inspect_err(|_| clean_up())?;
    if !report.problems.is_empty() {
        clean_up();
        return Err(msg!(
            "the rehearsal failed, so your system was not touched:\n  {}\nFull output: {}",
            "prova başarısız oldu, sistemine dokunulmadı:\n  {}\nTüm çıktı: {}",
            shorten(&report.problems, 10).join("\n  "),
            trial::LOG
        ));
    }
    say(msg!("  the rehearsal worked", "  prova başarılı"));
    if !report.warnings.is_empty() {
        say(msg!("\nBut the rehearsal showed these problems:", "\nAma provada şu sorunlar çıktı:"));
        for w in shorten(&report.warnings, 20) {
            say(format!("  {w}"));
        }
        if report.warnings.iter().any(|w| w.starts_with("error: command failed")) {
            say(msg!(
                "Hooks that need the real disk (GRUB menu, snapshots) always fail in the rehearsal. They usually work in the real undo.",
                "Gerçek diske ihtiyaç duyan kancalar (GRUB menüsü, anlık görüntü) provada hep hata verir. Gerçek geri almada genelde çalışırlar."
            ));
        }
    }
    if o.dry_run {
        clean_up();
        say(msg!("Only a rehearsal: nothing was changed.", "Yalnızca provaydı, hiçbir şey değiştirilmedi."));
        return Ok(());
    }
    if o.yes {
        if !report.warnings.is_empty() {
            clean_up();
            return Err(msg!("--yes does not accept warnings, nothing was changed", "--evet uyarıları kabul etmez, hiçbir şey değiştirilmedi"));
        }
    } else {
        let a = ask(&msg!("\nUndo for real now? [y/N] ", "\nŞimdi gerçekten geri alınsın mı? [e/H] ")).to_lowercase();
        if !["y", "yes", "e", "evet"].contains(&a.as_str()) {
            clean_up();
            say(msg!("Nothing was changed.", "Hiçbir şey değiştirilmedi."));
            return Ok(());
        }
    }
    if installed()? != now || Path::new(LOCK).exists() {
        clean_up();
        return Err(msg!("packages changed in the meantime, please start again", "bu arada paketler değişmiş, baştan başlat"));
    }
    apply(&plan)
}

/// The first `max` lines and how many more there are.
fn shorten(lines: &[String], max: usize) -> Vec<String> {
    let mut short: Vec<String> = lines.iter().take(max).cloned().collect();
    if lines.len() > max {
        short.push(msg!("... and {} more", "... ve {} tane daha", lines.len() - max));
    }
    short
}

fn need_root() -> Res<()> {
    if util::is_root() {
        return Ok(());
    }
    Err(msg!("this needs root: sudo syundo", "bunun için root gerekli: sudo syundo"))
}

fn ask(question: &str) -> String {
    let mut o = std::io::stdout();
    let _ = write!(o, "{question}");
    let _ = o.flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    line.trim().to_string()
}

fn precheck() -> Res<()> {
    if Path::new(LOCK).exists() {
        return Err(msg!(
            "pacman is running, or was cut off earlier ({} exists)",
            "pacman şu an çalışıyor ya da daha önce yarıda kalmış ({} duruyor)",
            LOCK
        ));
    }
    let fstab = fs::read_to_string("/etc/fstab").unwrap_or_default();
    for line in fstab.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 || f[0].starts_with('#') || !["/boot", "/efi", "/boot/efi"].contains(&f[1]) || f[3].contains("noauto") {
            continue;
        }
        if output("mountpoint", &["-q", f[1]]).is_err() {
            return Err(msg!(
                "{} is not mounted. An undo now could leave you with a kernel that does not boot.",
                "{} bağlı değil. Şimdi geri almak, açılmayan bir çekirdek bırakabilir.",
                f[1]
            ));
        }
    }
    for dir in fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten() {
        let get = |f: &str| fs::read_to_string(dir.path().join(f)).unwrap_or_default().trim().to_string();
        // "Device" is the battery of a mouse or headset
        if get("type") == "Battery" && get("scope") != "Device" && get("status") == "Discharging" {
            if let Some(c) = get("capacity").parse::<u32>().ok().filter(|c| *c < 30) {
                return Err(msg!("the battery is at {}%, plug in the charger first", "pil %{}, önce şarja tak", c));
            }
        }
    }
    Ok(())
}

/// Finds the files and puts everything the undo needs into WORK.
fn prepare(now: &Packages, mut target: Packages, keep_missing: bool) -> Res<Plan> {
    let wanted: Packages =
        target.iter().filter(|(n, v)| now.get(*n) != Some(v)).map(|(n, v)| (n.clone(), v.clone())).collect();
    let remove: Packages =
        now.iter().filter(|(n, _)| !target.contains_key(*n)).map(|(n, v)| (n.clone(), v.clone())).collect();
    if wanted.is_empty() && remove.is_empty() {
        return Err(msg!("nothing to do: these transactions cancel each other out", "yapılacak bir şey yok: bu işlemler birbirini götürüyor"));
    }
    trial::clean();
    util::remove_tree(Path::new(WORK))?;
    util::mkdir(Path::new(WORK))?;
    output("chmod", &["700", BASE])?;
    let packages::Found { files, missing } = packages::find(&wanted, &Path::new(BASE).join("packages"))?;
    if !missing.is_empty() {
        if !keep_missing {
            return Err(msg!(
                "the old version of these packages could not be found, so nothing was changed:\n  {}\nThey are probably from the AUR and yay or paru has deleted the old build.\nTo leave them as they are now and undo the rest, add --keep-missing.",
                "şu paketlerin eski sürümü bulunamadı, hiçbir şey değiştirilmedi:\n  {}\nBüyük ihtimalle AUR'dan geliyorlar ve yay ya da paru eski derlemeyi silmiş.\nOnları şimdiki hâlinde bırakıp gerisini geri almak için --bulunmayani-birak ekle.",
                missing.join("\n  ")
            ));
        }
        for name in &missing {
            match now.get(name) {
                Some(v) => target.insert(name.clone(), v.clone()),
                None => target.remove(name),
            };
        }
        if files.is_empty() && remove.is_empty() {
            return Err(msg!("nothing is left to undo", "geri alınacak başka bir şey kalmadı"));
        }
        say(msg!("Left as they are: {}", "Olduğu gibi bırakılanlar: {}", missing.join(", ")));
    }
    check_space(&files)?;
    let returning = target.keys().filter(|n| !now.contains_key(*n)).cloned().collect();
    let plan = Plan { files, remove, returning, target };
    plan.save()?;
    pacman::build_kit()?;
    Ok(plan)
}

/// The rehearsal needs about as much room as the unpacked packages.
fn check_space(files: &[PathBuf]) -> Res<()> {
    let packed: u64 = files.iter().filter_map(|f| fs::metadata(f).ok()).map(|m| m.len()).sum();
    let needed = packed * 5 + (1 << 30);
    let free = output("df", &["-B1", "--output=avail", BASE])?;
    let free: u64 = free.lines().last().and_then(|l| l.trim().parse().ok()).unwrap_or(0);
    if free >= needed {
        return Ok(());
    }
    Err(msg!(
        "not enough free space: {} MB needed, {} MB free",
        "yeterli boş yer yok: {} MB gerekli, {} MB var",
        needed >> 20,
        free >> 20
    ))
}

fn show(now: &Packages, plan: &Plan) {
    say("");
    let mut lines = Vec::new();
    for (n, v) in &plan.target {
        match now.get(n) {
            Some(old) if old == v => {}
            Some(old) => lines.push(format!("  {n}  {old} -> {v}")),
            None => lines.push(msg!("  {}  {} comes back", "  {}  {} geri gelecek", n, v)),
        }
    }
    for (n, v) in &plan.remove {
        lines.push(msg!("  {}  {} will be removed", "  {}  {} silinecek", n, v));
    }
    for l in &lines {
        say(l);
    }
    say(msg!("{} packages", "{} paket", lines.len()));
}

fn database_backup() -> PathBuf {
    Path::new(WORK).join("database")
}

fn apply(plan: &Plan) -> Res<()> {
    let backup = database_backup();
    output("cp", &["-a", DATABASE, packages::path(&backup)])?;
    util::sync_system();
    say(msg!(
        "\nIf this is cut off (power, crash), run this as root afterwards, also from a live USB with chroot:\n  {}/kit/syundo --resume\n",
        "\nYarıda kesilirse (elektrik, çökme) sonra root olarak şunu çalıştır, canlı USB'den chroot ile de olur:\n  {}/kit/syundo --devam\n",
        WORK
    ));
    util::ignore_signals();
    let log_size = fs::metadata(LOG).map(|m| m.len()).unwrap_or(0);
    note(STARTED);
    mark_active()?;

    let result = pacman::swap(None, plan, false, &Path::new(BASE).join("last.log"));
    if let Err(e) = result {
        if !started_since(log_size) {
            clean_up();
            return Err(msg!("pacman refused, nothing was changed: {}", "pacman reddetti, hiçbir şey değiştirilmedi: {}", e));
        }
        return Err(cut_off(&e));
    }
    verify(plan, &result.unwrap())
}

/// Adds a line to pacman.log. log.rs needs it to understand a repaired undo.
fn note(event: &str) {
    let time = output("date", &["+%Y-%m-%dT%H:%M:%S%z"]).unwrap_or_default();
    let line = format!("[{}] {event}\n", time.trim());
    let _ = fs::OpenOptions::new().append(true).open(LOG).and_then(|mut f| f.write_all(line.as_bytes()));
}

fn mark_active() -> Res<()> {
    util::write(Path::new(ACTIVE), "")?;
    util::fsync(Path::new(ACTIVE))?;
    util::fsync(Path::new(WORK))?;
    util::fsync(Path::new(BASE))
}

/// Did pacman get past its own checks and start changing files?
fn started_since(offset: u64) -> bool {
    let mut text = Vec::new();
    let ok = fs::File::open(LOG).and_then(|mut f| {
        f.seek(SeekFrom::Start(offset))?;
        f.read_to_end(&mut text)
    });
    ok.is_err() || String::from_utf8_lossy(&text).contains("[ALPM] transaction started")
}

fn cut_off(e: &str) -> String {
    msg!(
        "the undo is not finished: {}\nDo not restart the computer yet. Run: {}/kit/syundo --resume",
        "geri alma bitmedi: {}\nBilgisayarı henüz yeniden başlatma. Şunu çalıştır: {}/kit/syundo --devam",
        e,
        WORK
    )
}

fn resume() -> Res<()> {
    need_root()?;
    if !Path::new(ACTIVE).exists() {
        say(msg!("There is no unfinished undo.", "Yarıda kalmış bir geri alma yok."));
        return Ok(());
    }
    if output("pgrep", &["-f", &format!("{WORK}/kit/pacman")]).is_ok() {
        return Err(msg!("the undo is still running", "geri alma hâlâ çalışıyor"));
    }
    let plan = Plan::load()?;
    util::ignore_signals();
    say(msg!("Finishing the undo...", "Geri alma tamamlanıyor..."));
    restore_database()?;
    let _ = fs::remove_file(LOCK);
    let text = pacman::swap(None, &plan, true, &Path::new(BASE).join("last.log")).map_err(|e| cut_off(&e))?;
    note(REPAIRED);
    verify(&plan, &text)
}

/// Puts the package database back to where it was before the undo, so that
/// pacman replaces every package again. Safe to repeat at any point.
fn restore_database() -> Res<()> {
    let err = |e: std::io::Error| format!("{DATABASE}: {e}");
    let fresh = Path::new("/var/lib/pacman/local.syundo");
    util::remove_tree(fresh)?;
    copy_tree(&database_backup(), fresh)?;
    util::sync_system();
    util::remove_tree(Path::new(DATABASE))?;
    fs::rename(fresh, DATABASE).map_err(err)?;
    util::sync_system();
    Ok(())
}

/// `cp` may not start in a half-changed system, so this one is ours.
/// The database only has plain files and directories owned by root.
fn copy_tree(from: &Path, to: &Path) -> Res<()> {
    let err = |e: std::io::Error| format!("{}: {e}", from.display());
    util::mkdir(to)?;
    fs::set_permissions(to, fs::metadata(from).map_err(err)?.permissions()).map_err(err)?;
    for entry in fs::read_dir(from).map_err(err)? {
        let entry = entry.map_err(err)?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(err)?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target).map_err(err)?;
        }
    }
    Ok(())
}

fn verify(plan: &Plan, text: &str) -> Res<()> {
    util::sync_system();
    let result = plan::parse_list(&pacman::query(None, &["-Q"])?);
    if result != plan.target {
        return Err(cut_off(&msg!("the package list is not the expected one", "paket listesi beklenen listeyle aynı değil")));
    }
    let mut problems: Vec<String> = checks::kernels(Path::new("/")).into_iter().collect();
    let hooks = trial::hook_errors(text);
    problems.extend(hooks.serious);
    problems.extend(hooks.minor);
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    clean_up();
    let _ = util::remove_tree(&Path::new(BASE).join("packages"));

    say(msg!("\nDone. The packages are back to how they were.", "\nBitti. Paketler eski hâline döndü."));
    let configs: Vec<&str> =
        text.lines().filter(|l| l.starts_with("warning:") && (l.contains(".pacnew") || l.contains(".pacsave"))).collect();
    if !configs.is_empty() {
        say(msg!("Settings files you had edited were kept, please compare them:", "Düzenlediğin ayar dosyaları korundu, karşılaştır:"));
        configs.iter().for_each(|c| say(format!("  {c}")));
    }
    if !problems.is_empty() {
        say(msg!("Look at these before you restart:", "Yeniden başlatmadan önce şunlara bak:"));
        problems.iter().for_each(|p| say(format!("  {p}")));
    }
    if !Path::new("/usr/lib/modules").join(kernel.trim()).exists() {
        say(msg!("The kernel changed: restart the computer now.", "Çekirdek değişti: bilgisayarı şimdi yeniden başlat."));
    } else {
        say(msg!("Restart the computer so that running programs use the old versions.", "Açık programlar da eski sürümlere geçsin diye bilgisayarı yeniden başlat."));
    }
    say(msg!(
        "Before you install anything new, do a full update (pacman -Syu). Until the bad package is fixed, you can hold it back with IgnorePkg in /etc/pacman.conf.",
        "Yeni bir şey kurmadan önce tam güncelleme yap (pacman -Syu). Sorunlu paket düzelene kadar onu /etc/pacman.conf içindeki IgnorePkg ile bekletebilirsin."
    ));
    Ok(())
}

fn clean_up() {
    let _ = fs::remove_file(ACTIVE);
    let _ = util::remove_tree(Path::new(WORK));
    trial::clean();
}
