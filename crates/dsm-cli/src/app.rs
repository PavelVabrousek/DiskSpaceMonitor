use clap::{Args, Parser, Subcommand, ValueEnum};
use dsm_core::exclude::Exclusions;
use dsm_core::export::{Report, write_csv};
use dsm_core::path::WinPath;
use dsm_core::platform::VolumeProvider;
use dsm_core::scan::{CancelToken, Phase, Scan, ScanOptions, ScanSummary};
use dsm_core::stats;
use dsm_core::tree::{NodeId, SizeMode, Tree, flag};
use dsm_windows::Windows;
use std::error::Error;
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufWriter, IsTerminal, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

/// Shows which folders and file types use the space on a disk. Never changes or deletes files.
#[derive(Parser)]
#[command(name = "dsm", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List drives with their total, used and free space
    Drives,
    /// Scan drives or folders
    Scan(ScanArgs),
}

#[derive(Args)]
struct ScanArgs {
    /// Drives or folders, such as C:\ or C:\Users
    #[arg(required = true)]
    folders: Vec<OsString>,
    /// Leave out names (*.iso) or paths (C:\Games). Can be repeated
    #[arg(short = 'x', long, value_name = "PATTERN")]
    exclude: Vec<String>,
    /// Which size to show and sort by
    #[arg(long, value_enum, default_value = "allocated")]
    size: Mode,
    /// How many levels of folders to show
    #[arg(long, default_value_t = 2)]
    depth: usize,
    /// How many entries to show in each list
    #[arg(long, default_value_t = 15)]
    top: usize,
    /// Number of threads. Chosen automatically if left out
    #[arg(long)]
    threads: Option<usize>,
    /// Show every folder that could not be read
    #[arg(long)]
    skipped: bool,
    /// Write a summary to this new file
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
    /// Write one row per item to this new file
    #[arg(long, value_name = "FILE")]
    csv: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Allocated,
    Logical,
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    dsm_windows::show_cloud_placeholders();
    let result = match cli.command {
        Command::Drives => drives(),
        Command::Scan(a) => scan(&a),
    };
    result.unwrap_or_else(|e| {
        // A closed pipe, as in `dsm scan C:\ | more`, is not a failure.
        if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) {
            return ExitCode::SUCCESS;
        }
        eprintln!("dsm: {e}");
        ExitCode::FAILURE
    })
}

/// Sizes in units of 1024, as Windows Explorer shows them.
fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut unit = 0;
    while v >= 999.95 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    // One decimal of a terabyte would hide 50 GB.
    if unit >= 3 { format!("{v:.3} {}", UNITS[unit]) } else { format!("{v:.1} {}", UNITS[unit]) }
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 * 100.0 / whole as f64 }
}

fn drives() -> Result<ExitCode, Box<dyn Error>> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{:<6}{:>12}{:>12}{:>12}{:>7}  {:<7} Label", "Drive", "Total", "Used", "Free", "Used", "System")?;
    for v in Windows.volumes() {
        writeln!(
            out,
            "{:<6}{:>12}{:>12}{:>12}{:>6.1}%  {:<7} {}",
            v.root,
            human(v.total),
            human(v.used()),
            human(v.free),
            percent(v.used(), v.total),
            v.file_system,
            v.label
        )?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Reports go to new files only, so a typing mistake cannot destroy an existing file.
fn create(path: &Path) -> Result<BufWriter<File>, String> {
    File::create_new(path).map(BufWriter::new).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

fn scan(a: &ScanArgs) -> Result<ExitCode, Box<dyn Error>> {
    let mode = match a.size {
        Mode::Allocated => SizeMode::Allocated,
        Mode::Logical => SizeMode::Logical,
    };
    let folders: Vec<WinPath> =
        a.folders.iter().map(|f| WinPath::from_wide(&f.encode_wide().collect::<Vec<_>>())).collect();
    let options = ScanOptions { threads: a.threads, exclusions: Exclusions::new(&a.exclude)? };
    // Before the scan, so a bad file name is reported right away.
    let json = a.json.as_deref().map(create).transpose()?;
    let csv = a.csv.as_deref().map(create).transpose()?;

    let cancel = CancelToken::default();
    dsm_windows::cancel_on_ctrl_c(cancel.clone());
    let scan = Scan::start(Arc::new(Windows), &folders, options, cancel)?;
    let live = std::io::stderr().is_terminal();
    let mut ticks = 0u32;
    while !scan.is_finished() {
        std::thread::sleep(Duration::from_millis(20));
        ticks += 1;
        if !live && ticks.is_multiple_of(500) {
            let p = &scan.progress;
            eprintln!("{} s: {:?}, {} items, {}", ticks / 50, p.phase(), p.items(), human(p.allocated()));
        }
        if live && ticks.is_multiple_of(10) {
            let p = &scan.progress;
            match p.phase() {
                Phase::Reading => eprint!("\r{:>10} items, {:>10}  ", p.items(), human(p.allocated())),
                _ => eprint!("\r{:>10} items, checking sizes  ", p.items()),
            }
        }
    }
    if live {
        eprint!("\r{:50}\r", "");
    }
    let tree = scan.tree.clone();
    let summary = scan.wait()?;
    let tree = tree.read().unwrap_or_else(PoisonError::into_inner);
    print(&tree, &summary, a, mode)?;
    if let Some(mut f) = json {
        Report::new(&tree, &summary, mode, 1000).write_json(&mut f)?;
        f.flush()?;
    }
    if let Some(mut f) = csv {
        write_csv(&tree, &mut f)?;
        f.flush()?;
    }
    Ok(if summary.cancelled { ExitCode::from(3) } else { ExitCode::SUCCESS })
}

fn print(t: &Tree, s: &ScanSummary, a: &ScanArgs, mode: SizeMode) -> std::io::Result<()> {
    let mut out = BufWriter::new(std::io::stdout().lock());
    let all = t.totals(NodeId::TOP);
    if s.cancelled {
        writeln!(out, "CANCELLED: the figures below cover only part of the disk.\n")?;
    }
    writeln!(
        out,
        "{} files and {} folders in {:.1} s: {} allocated, {} logical\n",
        all.files,
        all.folders,
        s.elapsed.as_secs_f64(),
        human(all.allocated),
        human(all.logical)
    )?;

    writeln!(out, "Folders")?;
    for (root, r) in t.roots() {
        writeln!(out, "{:>12}         {}", human(t.size(root, mode)), r.path)?;
        folder(&mut out, t, root, a, mode, 1)?;
    }

    let types = stats::file_types(t, NodeId::TOP, mode);
    let size = |l, al| if mode == SizeMode::Logical { l } else { al };
    writeln!(out, "\nFile categories")?;
    let mut cats: Vec<_> = stats::categories(&types).into_iter().collect();
    cats.sort_by_key(|(_, c)| std::cmp::Reverse(size(c.logical, c.allocated)));
    for (name, c) in cats {
        let v = size(c.logical, c.allocated);
        writeln!(out, "{:>12} {:>5.1}%  {name:?} ({} files)", human(v), percent(v, all.size(mode)), c.files)?;
    }
    writeln!(out, "\nFile types")?;
    for x in types.iter().take(a.top) {
        let v = size(x.logical, x.allocated);
        let name = if x.extension.is_empty() { "(none)".into() } else { format!(".{}", x.extension) };
        writeln!(out, "{:>12} {:>5.1}%  {name} ({} files)", human(v), percent(v, all.size(mode)), x.files)?;
    }
    writeln!(out, "\nLargest files")?;
    for n in stats::largest_files(t, NodeId::TOP, mode, a.top) {
        writeln!(out, "{:>12}  {}", human(t.size(n, mode)), t.path(n))?;
    }

    // After a cancel most of the disk was simply not scanned yet, so the check would mislead.
    let balance = if s.cancelled { Vec::new() } else { stats::drive_balance(t) };
    for b in balance {
        writeln!(out, "\nCheck of {}", b.drive)?;
        writeln!(out, "{:>12}  used according to Windows", human(b.used))?;
        writeln!(out, "{:>12}  found in files", human(b.found))?;
        if let Some(m) = b.file_table {
            writeln!(out, "{:>12}  file table of the drive", human(m))?;
        }
        let sign = if b.unaccounted < 0 { "-" } else { "" };
        writeln!(
            out,
            "{:>12}  unaccounted for ({} folders could not be read)",
            format!("{sign}{}", human(b.unaccounted.unsigned_abs())),
            b.unread_folders
        )?;
    }
    if s.unconfirmed_sizes > 0 {
        writeln!(out, "\n{} file sizes could not be confirmed and may be out of date.", s.unconfirmed_sizes)?;
    }
    if !t.skipped().is_empty() {
        let shown = if a.skipped { usize::MAX } else { 10 };
        writeln!(out, "\n{} folders could not be read", t.skipped().len())?;
        for (_, e) in t.skipped().iter().take(shown) {
            writeln!(out, "  {e}")?;
        }
        if t.skipped().len() > shown {
            writeln!(out, "  ... use --skipped to see all")?;
        }
    }
    out.flush()
}

fn folder(
    out: &mut impl Write,
    t: &Tree,
    n: NodeId,
    a: &ScanArgs,
    mode: SizeMode,
    level: usize,
) -> std::io::Result<()> {
    if level > a.depth {
        return Ok(());
    }
    let mut sub: Vec<_> = t.children(n).filter(|c| t.has(*c, flag::DIR)).collect();
    sub.sort_by_key(|c| std::cmp::Reverse(t.size(*c, mode)));
    let whole = t.size(n, mode);
    for c in sub.iter().take(a.top) {
        let v = t.size(*c, mode);
        let note = [
            (flag::LINK, " (link)"),
            (flag::EXCLUDED, " (excluded)"),
            (flag::CLOUD_ONLY, " (online only)"),
            (flag::UNREAD, " (not readable)"),
        ]
        .into_iter()
        .find(|(f, _)| t.has(*c, *f))
        .map_or("", |x| x.1);
        writeln!(out, "{:>12} {:>5.1}%  {}{}{note}", human(v), percent(v, whole), "  ".repeat(level), t.name(*c))?;
        folder(out, t, *c, a, mode, level + 1)?;
    }
    Ok(())
}
