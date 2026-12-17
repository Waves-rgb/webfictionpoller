//! Runs one import from the command line — the same calls the binary's
//! `import` subcommand makes, for trying an import against a copy before a
//! cutover.
//!
//! ```text
//! WFP_LEGACY_URL=postgres://…  (or a path to a legacy SQLite file)
//! WFP_TARGET_URL=postgres://…  (or a path to a new SQLite file)
//! WFP_BLOB_DIR=/srv/wfp/data
//! cargo run -p wf-import --example import -- [options]
//! ```
//!
//! Connection strings go through the environment so no password ever lands
//! on a command line or in a shell history. Nothing secret is printed.
//!
//! Options: `--dry-run` (count, write nothing) · `--verify-only` (reconcile
//! an earlier import) · `--json FILE` (write the full report there) ·
//! `--providers DIR` (declarative engines) · `--legacy-blobs DIR` (the
//! legacy data root, for comic page files).

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use wf_content::blob::BlobStore;
use wf_engine::Registry;
use wf_import::{ImportReport, LegacyDb, Options, Verification};

struct Args {
    dry_run: bool,
    verify_only: bool,
    json: Option<PathBuf>,
    providers: Option<PathBuf>,
    legacy_blobs: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        dry_run: false,
        verify_only: false,
        json: None,
        providers: None,
        legacy_blobs: None,
    };
    let mut values = std::env::args().skip(1).peekable();
    while let Some(arg) = values.next() {
        // The flags that take a value read it from the next argument.
        let mut value = |flag: &str| -> Result<String, String> {
            values
                .next()
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--dry-run" => args.dry_run = true,
            "--verify-only" => args.verify_only = true,
            "--json" => args.json = Some(PathBuf::from(value(&arg)?)),
            "--providers" => args.providers = Some(PathBuf::from(value(&arg)?)),
            "--legacy-blobs" => args.legacy_blobs = Some(PathBuf::from(value(&arg)?)),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

/// A connection string that is not a URL is a file path.
fn location(value: &str) -> LegacyDb {
    if value.contains("://") {
        LegacyDb::Postgres(value.to_owned())
    } else {
        LegacyDb::Sqlite(PathBuf::from(value))
    }
}

async fn open_target(value: &str) -> wf_core::Result<wf_store::Store> {
    if value.contains("://") {
        wf_store::Store::open_postgres(value).await
    } else {
        wf_store::Store::open_sqlite(value).await
    }
}

fn count_warnings(report: &ImportReport) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for warning in &report.warnings {
        *counts.entry(warning.kind.as_str()).or_insert(0) += 1;
    }
    counts
}

fn print_report(report: &ImportReport) {
    println!(
        "import {} ({}, {} ms)",
        if report.dry_run { "dry run" } else { "done" },
        report.legacy_backend,
        report.timings.values().sum::<u64>() / 1_000
    );
    println!(
        "{:<22} {:>8} {:>8} {:>8} {:>8} {:>9} {:>8}",
        "entity", "read", "written", "present", "merged", "partial", "unmapped"
    );
    for (name, entity) in &report.entities {
        println!(
            "{name:<22} {:>8} {:>8} {:>8} {:>8} {:>9} {:>8}",
            entity.rows_read,
            entity.written,
            entity.already_present,
            entity.merged_duplicates,
            entity.carried_partially,
            entity.unmapped()
        );
    }
    println!(
        "total: {} read, {} written, {} present, {} merged, {} unmapped, {} warnings",
        report.total_rows_read(),
        report.total_written(),
        report.total_already_present(),
        report.total_merged_duplicates(),
        report.total_unmapped(),
        report.warnings.len()
    );
    for (kind, count) in count_warnings(report) {
        let sample = report
            .warnings
            .iter()
            .find(|w| w.kind.as_str() == kind)
            .map(|w| format!("{}#{}: {}", w.entity, w.legacy_id, w.detail))
            .unwrap_or_default();
        println!("  {count:>6} {kind}  e.g. {sample}");
    }
    for (phase, micros) in &report.timings {
        println!("  {phase:<24} {} ms", micros / 1_000);
    }
    for (name, entity) in &report.entities {
        for unmapped in entity.unmapped_rows.iter().take(20) {
            println!(
                "  unmapped {name}#{}: {}",
                unmapped.legacy_id, unmapped.reason
            );
        }
    }
}

fn print_verification(verification: &Verification) {
    println!(
        "verification: {}",
        if verification.is_clean() {
            "clean"
        } else {
            "MISMATCHES"
        }
    );
    for (check, compared) in &verification.compared {
        println!("  compared {check:<24} {compared}");
    }
    for mismatch in verification.mismatches.iter().take(60) {
        println!(
            "  MISMATCH {}#{}: {}",
            mismatch.entity, mismatch.legacy_id, mismatch.detail
        );
    }
    let shown = verification.mismatches.len().min(60);
    if verification.mismatches.len() > shown {
        println!("  … {} more", verification.mismatches.len() - shown);
    }
}

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("import failed: {message}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let legacy_url = std::env::var("WFP_LEGACY_URL").map_err(|_| "WFP_LEGACY_URL is not set")?;
    let legacy = location(&legacy_url);
    let options = Options {
        dry_run: args.dry_run,
        legacy_blob_root: args.legacy_blobs.clone(),
        providers_dir: args.providers.clone(),
        now: None,
    };
    let registry: Registry = wf_engines::build_registry(args.providers.as_deref())
        .map_err(|e| format!("building the engine registry: {e}"))?
        .registry;

    let report = if args.verify_only {
        let Some(target_url) = std::env::var("WFP_TARGET_URL").ok() else {
            return Err("WFP_TARGET_URL is not set".to_owned());
        };
        let store = open_target(&target_url)
            .await
            .map_err(|e| format!("opening the target: {e}"))?;
        let blobs = match std::env::var("WFP_BLOB_DIR") {
            Ok(dir) => {
                Some(BlobStore::open(dir).map_err(|e| format!("opening the blob store: {e}"))?)
            }
            Err(_) => None,
        };
        let started = Instant::now();
        let verification = wf_import::verify(&store, blobs.as_ref(), &legacy, &options, &registry)
            .await
            .map_err(|e| format!("verification: {e}"))?;
        println!("verification took {} ms", started.elapsed().as_millis());
        print_verification(&verification);
        return if verification.is_clean() {
            Ok(())
        } else {
            Err("the target does not match the legacy database".to_owned())
        };
    } else {
        let target_url =
            std::env::var("WFP_TARGET_URL").map_err(|_| "WFP_TARGET_URL is not set")?;
        let blob_dir = std::env::var("WFP_BLOB_DIR").map_err(|_| "WFP_BLOB_DIR is not set")?;
        let store = open_target(&target_url)
            .await
            .map_err(|e| format!("opening the target: {e}"))?;
        store
            .migrate()
            .await
            .map_err(|e| format!("migrating the target: {e}"))?;
        let blobs =
            BlobStore::open(&blob_dir).map_err(|e| format!("opening the blob store: {e}"))?;
        wf_import::import(&store, &blobs, &legacy, &options, &registry)
            .await
            .map_err(|e| format!("import: {e}"))?
    };
    print_report(&report);
    if let Some(path) = &args.json {
        let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        std::fs::write(Path::new(path), json).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    if report.total_unmapped() > 0 {
        return Err("some legacy rows could not be carried".to_owned());
    }
    if !args.dry_run {
        let target_url = std::env::var("WFP_TARGET_URL").unwrap_or_default();
        let store = open_target(&target_url)
            .await
            .map_err(|e| format!("reopening the target: {e}"))?;
        let blobs = std::env::var("WFP_BLOB_DIR")
            .ok()
            .map(BlobStore::open)
            .transpose()
            .map_err(|e| format!("reopening the blob store: {e}"))?;
        let verification = wf_import::verify(&store, blobs.as_ref(), &legacy, &options, &registry)
            .await
            .map_err(|e| format!("verification: {e}"))?;
        print_verification(&verification);
        if !verification.is_clean() {
            return Err("the target does not match the legacy database".to_owned());
        }
    }
    Ok(())
}
