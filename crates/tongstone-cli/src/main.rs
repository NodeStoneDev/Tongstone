// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! `tongstone` — command line front end for the Nodestone throughput matrix.
//!
//! The tool exists to answer one question with numbers instead of a hunch:
//! does letting the Mojang origin and the bmclapi mirror compete actually make
//! downloads faster, and at what parallelism? `tongstone run` measures the
//! whole grid; `tongstone list` shows what is in the manifest without
//! measuring anything.

#![warn(missing_docs)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};

use tongstone_core::corpus::{Corpus, CorpusFile};
use tongstone_core::matrix::{Engine, Matrix, RunOutcome, Settings};
use tongstone_core::nodestone::{self, NsSetup};
use tongstone_core::report::Report;
use tongstone_core::source::SourceFilter;
use tongstone_core::{plain, Error, Result};

/// Throughput matrix benchmark for Nodestone delivery.
#[derive(Debug, Parser)]
#[command(name = "tongstone", version, about, long_about = None)]
struct Cli {
    /// Directory for caches, downloads and reports.
    #[arg(
        long,
        global = true,
        env = "TONGSTONE_WORK",
        default_value = "tongstone-work"
    )]
    work_dir: PathBuf,

    /// Print machine-readable JSON instead of tables.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Report the linked SDK versions, which is the first thing to check.
    Info,
    /// List the torrents in the signed manifest.
    List(ListArgs),
    /// Show the files a torrent contains, and how they map to sources.
    Files(FilesArgs),
    /// Run the throughput matrix.
    Run(RunArgs),
}

#[derive(Debug, Args)]
struct ListArgs {
    /// Also print each torrent's delivery kind and size.
    #[arg(long)]
    long: bool,
}

#[derive(Debug, Args)]
struct FilesArgs {
    /// Torrent hash, or a name as printed by `list`.
    torrent: String,
    /// Maximum files to print.
    #[arg(long, default_value_t = 20)]
    limit: usize,
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Torrent hash or name to measure.
    #[arg(default_value = "minecraft-1.20-full")]
    torrent: String,
    /// Rounds per cell; the report keeps the best round.
    #[arg(long, default_value_t = 1)]
    rounds: usize,
    /// Restrict to these engines (plain, ns). Repeatable.
    #[arg(long, value_name = "ENGINE")]
    engine: Vec<String>,
    /// Restrict to these source filters (origin, mirror, both). Repeatable.
    #[arg(long, value_name = "FILTER")]
    sources: Vec<String>,
    /// Measure at most this many files, spread across the torrent.
    #[arg(long)]
    max_files: Option<usize>,
    /// Measure at most this many bytes.
    #[arg(long)]
    max_bytes: Option<i64>,
    /// Seconds before a cell is abandoned.
    #[arg(long, default_value_t = 600)]
    timeout: u64,
    /// Keep each cell's downloaded files instead of deleting them.
    #[arg(long)]
    keep: bool,
    /// Write the full report to this file (JSON when it ends in .json).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Only print the cell ids that would run, then exit.
    #[arg(long)]
    dry_run: bool,
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tongstone: {error}");
            match category(&error) {
                2 => std::process::ExitCode::from(2),
                _ => std::process::ExitCode::FAILURE,
            }
        }
    }
}

fn category(error: &Error) -> u8 {
    match error {
        Error::Usage(_) => 2,
        _ => 1,
    }
}

fn run(cli: &Cli) -> Result<()> {
    match &cli.command {
        Command::Info => cmd_info(cli),
        Command::List(args) => cmd_list(cli, args),
        Command::Files(args) => cmd_files(cli, args),
        Command::Run(args) => cmd_run(cli, args),
    }
}

fn cmd_info(cli: &Cli) -> Result<()> {
    let sdk_dir = std::env::var_os("NODESTONE_SDK_DIR").map(PathBuf::from);
    let rows = nodestone::describe_sdk(sdk_dir.as_deref());
    if cli.json {
        let map: std::collections::BTreeMap<_, _> = rows.into_iter().collect();
        println!("{}", serde_json::to_string_pretty(&map).unwrap_or_default());
        return Ok(());
    }
    for (key, value) in rows {
        println!("{key:<14} {value}");
    }
    println!("{:<14} {}", "work dir", cli.work_dir.display());
    Ok(())
}

fn cmd_list(cli: &Cli, args: &ListArgs) -> Result<()> {
    let mut client = open_client(cli)?;
    let revision = client.refresh_manifest().map_err(sdk_error)?;
    let listings = client.list_torrents().map_err(sdk_error)?;

    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&listings).unwrap_or_default()
        );
        return Ok(());
    }

    println!("manifest revision {revision}, {} torrents", listings.len());
    for listing in &listings {
        if args.long {
            println!(
                "{:<24} {:<12} {:>10}  {}",
                listing.name,
                listing.delivery_kind,
                if listing.total_size > 0 {
                    tongstone_core::report::human_bytes(listing.total_size)
                } else {
                    "-".to_string()
                },
                short(&listing.torrenthash)
            );
        } else {
            println!("{:<24} {}", listing.name, short(&listing.torrenthash));
        }
    }
    Ok(())
}

fn cmd_files(cli: &Cli, args: &FilesArgs) -> Result<()> {
    let mut client = open_client(cli)?;
    client.refresh_manifest().map_err(sdk_error)?;
    let listings = client.list_torrents().map_err(sdk_error)?;
    let hash = resolve_hash(&listings, &args.torrent)?;

    let delivery = client.get_torrent(&hash).map_err(sdk_error)?;
    let corpus = Corpus::from_resolved(
        delivery.meta.name.clone(),
        delivery.meta.torrenthash.clone(),
        std::path::Path::new(&delivery.meta.torrent_file),
        delivery
            .meta
            .real_files()
            .map(|f| CorpusFile {
                rel_path: f.rel_path.clone(),
                size: f.size,
                nsfid: f.nsfid.clone(),
                orig_url: f.orig_url.clone(),
            })
            .collect(),
    )?;

    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&corpus.files).unwrap_or_default()
        );
        return Ok(());
    }

    println!("{} — {}", corpus.label, corpus.summary());
    println!("schemes: {}", corpus.sources.effective_schemes().join(", "));
    for (host, prefixes) in &corpus.sources.mirrors {
        println!("mirror  {host} <- {}", prefixes.join(", "));
    }
    println!();
    for filter in SourceFilter::ALL {
        println!(
            "{:<7} reachable {}, uncovered {}",
            filter.label(),
            corpus.len() - corpus.uncovered(filter),
            corpus.uncovered(filter)
        );
    }
    println!();
    for file in corpus.files.iter().take(args.limit) {
        let mirror = corpus.sources.mirror_urls(&file.rel_path);
        println!(
            "{:>10}  {:<60} {}",
            file.size,
            truncate(&file.rel_path, 60),
            if mirror.is_empty() { "-" } else { "mirrored" }
        );
    }
    if corpus.files.len() > args.limit {
        println!("... {} more", corpus.files.len() - args.limit);
    }
    Ok(())
}

fn cmd_run(cli: &Cli, args: &RunArgs) -> Result<()> {
    let work = &cli.work_dir;
    std::fs::create_dir_all(work).map_err(|e| Error::io(work.display(), e))?;

    let mut client = open_client(cli)?;
    client.refresh_manifest().map_err(sdk_error)?;
    let listings = client.list_torrents().map_err(sdk_error)?;
    let hash = resolve_hash(&listings, &args.torrent)?;
    let delivery = client.get_torrent(&hash).map_err(sdk_error)?;

    let full = Corpus::from_resolved(
        delivery.meta.name.clone(),
        delivery.meta.torrenthash.clone(),
        std::path::Path::new(&delivery.meta.torrent_file),
        delivery
            .meta
            .real_files()
            .map(|f| CorpusFile {
                rel_path: f.rel_path.clone(),
                size: f.size,
                nsfid: f.nsfid.clone(),
                orig_url: f.orig_url.clone(),
            })
            .collect(),
    )?;
    let corpus = full.sample(args.max_files, args.max_bytes);
    if corpus.is_empty() {
        return Err(Error::Usage("the sampled corpus is empty".into()));
    }

    let settings = Settings {
        work_dir: work.clone(),
        sdk_dir: std::env::var_os("NODESTONE_SDK_DIR").map(PathBuf::from),
        timeout: Duration::from_secs(args.timeout),
        rounds: args.rounds.max(1),
        clean: !args.keep,
    };

    let engines: Vec<Engine> = args
        .engine
        .iter()
        .map(|e| e.parse())
        .collect::<Result<Vec<_>>>()?;
    let filters: Vec<SourceFilter> = args
        .sources
        .iter()
        .map(|f| SourceFilter::parse(f))
        .collect::<Result<Vec<_>>>()?;
    let matrix = Matrix::full(corpus.clone(), settings.clone()).narrowed(&engines, &filters);
    if matrix.is_empty() {
        return Err(Error::Usage(
            "no cell matches the requested engines and sources".into(),
        ));
    }

    if args.dry_run {
        println!("{} — {}", corpus.label, corpus.summary());
        for cell in &matrix.cells {
            println!("{cell}");
        }
        return Ok(());
    }

    if !cli.json {
        println!("{} — {}", corpus.label, corpus.summary());
        println!(
            "{} cells x {} round(s), work dir {}",
            matrix.len(),
            settings.rounds,
            work.display()
        );
    }

    let cancel = Arc::new(AtomicBool::new(false));
    {
        // A single Ctrl-C sets the flag; the engines poll it and stop cleanly,
        // so an interrupted run still reports what it measured.
        let cancel = Arc::clone(&cancel);
        let _ = ctrlc_hook(cancel);
    }

    let mut outcomes: Vec<RunOutcome> = Vec::new();
    for round in 0..settings.rounds {
        for cell in &matrix.cells {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let outcome = run_cell(cli, &corpus, &settings, *cell, round, Arc::clone(&cancel));
            if !cli.json {
                match outcome.mib_per_second() {
                    Some(speed) => println!(
                        "  {:<18} {:>12}  {:>6.1}s  {}/{} files",
                        cell.id(),
                        tongstone_core::report::human_rate(speed),
                        outcome.elapsed.as_secs_f64(),
                        outcome.files_ok,
                        outcome.files_total
                    ),
                    None => println!(
                        "  {:<18} failed after {:.1}s: {}",
                        cell.id(),
                        outcome.elapsed.as_secs_f64(),
                        outcome.error.as_deref().unwrap_or("unknown")
                    ),
                }
            }
            outcomes.push(outcome);
        }
    }

    let report = Report::from_outcomes(&corpus, &settings, outcomes);
    if let Some(path) = &args.out {
        let text = if path.extension().is_some_and(|e| e == "json") {
            report.to_json()
        } else {
            format!("{}\n\n{}", report.table(), report.speedups())
        };
        std::fs::write(path, text).map_err(|e| Error::io(path.display(), e))?;
        if !cli.json {
            println!("\nwrote {}", path.display());
        }
    }

    if cli.json {
        println!("{}", report.to_json());
    } else {
        println!("\n{}", report.table());
        println!("{}", report.speedups());
    }
    Ok(())
}

fn run_cell(
    _cli: &Cli,
    corpus: &Corpus,
    settings: &Settings,
    cell: tongstone_core::Cell,
    round: usize,
    cancel: Arc<AtomicBool>,
) -> RunOutcome {
    let cell_dir = settings
        .work_dir
        .join(format!("{}-round{}", cell.id(), round));
    let _ = std::fs::remove_dir_all(&cell_dir);
    let download_dir = cell_dir.join("files");

    let started = std::time::Instant::now();
    let result = match cell.engine {
        Engine::Plain => plain::run(
            corpus,
            cell.threads,
            cell.filter,
            &download_dir,
            Arc::clone(&cancel),
            |_, _| {},
        ),
        Engine::Nodestone => {
            let cache_dir = cell_dir.join("cache");
            let setup = NsSetup {
                cache_dir,
                download_dir: download_dir.clone(),
                web_seeds: cell.threads,
                filter: cell.filter,
            };
            nodestone::run(corpus, &setup, Arc::clone(&cancel), |_, _| {})
        }
    };

    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => RunOutcome {
            engine: cell.engine,
            threads: Some(cell.threads),
            filter: cell.filter,
            bytes: 0,
            files_ok: 0,
            files_failed: 0,
            files_total: corpus.reachable(cell.filter).len(),
            skipped_uncovered: corpus.len() - corpus.reachable(cell.filter).len(),
            elapsed: started.elapsed(),
            error: Some(error.to_string()),
        },
    };

    if settings.clean {
        let _ = std::fs::remove_dir_all(&cell_dir);
    }
    outcome
}

fn open_client(cli: &Cli) -> Result<nodestone_core::Client> {
    let cache = cli.work_dir.join("sdk-cache");
    let downloads = cli.work_dir.join("sdk-files");
    std::fs::create_dir_all(&cache).map_err(|e| Error::io(cache.display(), e))?;
    std::fs::create_dir_all(&downloads).map_err(|e| Error::io(downloads.display(), e))?;
    nodestone_core::Client::open(nodestone_core::Config::minecraft(cache, downloads))
        .map_err(sdk_error)
}

fn sdk_error(error: nodestone_core::Error) -> Error {
    Error::Sdk {
        code: error.code,
        message: format!("{}: {}", error.code_name, error.message),
    }
}

fn resolve_hash(listings: &[nodestone_core::TorrentListing], wanted: &str) -> Result<String> {
    let wanted = wanted.trim();
    if wanted.len() == 64 && wanted.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(wanted.to_ascii_lowercase());
    }
    if let Some(exact) = listings.iter().find(|l| l.name == wanted) {
        return Ok(exact.torrenthash.clone());
    }
    let matches: Vec<_> = listings
        .iter()
        .filter(|l| l.torrenthash.starts_with(&wanted.to_ascii_lowercase()))
        .collect();
    match matches.len() {
        1 => Ok(matches[0].torrenthash.clone()),
        0 => Err(Error::Usage(format!(
            "no torrent matches {wanted:?}; try `tongstone list`"
        ))),
        _ => Err(Error::Usage(format!(
            "{wanted:?} is ambiguous; it matches {} torrents",
            matches.len()
        ))),
    }
}

fn short(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}

fn truncate(text: &str, width: usize) -> String {
    if text.len() <= width {
        text.to_string()
    } else {
        format!("...{}", &text[text.len() - (width - 3)..])
    }
}

/// The flag a console signal sets, so an interrupted run still reports what it
/// measured instead of vanishing.
static CANCEL_FLAG: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();

fn request_cancel() {
    if let Some(flag) = CANCEL_FLAG.get() {
        flag.store(true, Ordering::Relaxed);
    }
}

fn ctrlc_hook(cancel: Arc<AtomicBool>) -> std::io::Result<()> {
    // The dependency set is deliberately small, so the signal handling is the
    // two platform primitives rather than a crate: both just raise a flag the
    // engines poll.
    let _ = CANCEL_FLAG.set(Arc::clone(&cancel));

    #[cfg(windows)]
    {
        unsafe extern "system" fn handler(_signal: u32) -> i32 {
            request_cancel();
            1
        }
        unsafe {
            SetConsoleCtrlHandler(Some(handler), 1);
        }
    }
    #[cfg(unix)]
    {
        extern "C" fn handler(_signal: i32) {
            request_cancel();
        }
        unsafe {
            signal(2, handler as extern "C" fn(i32) as usize);
        }
    }
    Ok(())
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[cfg(unix)]
extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
}
