//! `import` and `verify`: the same calls the cutover makes, for trying an
//! import against a copy before it.
//!
//! Connection strings go through the environment so no password lands on a
//! command line or in a shell history:
//!
//! - `WFP_LEGACY_URL` — the legacy database (a Postgres URL, or a path to a
//!   legacy SQLite file). Required.
//! - `WFP_TARGET_URL` — where to carry it; default this instance's own store.
//! - `WFP_BLOB_DIR` — where content goes; default this instance's own blobs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wf_content::blob::BlobStore;
use wf_core::{Error, Result};
use wf_engine::Registry;
use wf_import::{ImportReport, LegacyDb, Options, Verification};

use crate::config::Config;

/// What `import` was asked for.
#[derive(Debug, Clone, Default)]
pub struct Args {
    /// Count what would be carried; write nothing.
    pub dry_run: bool,
    /// Check that this store still matches the legacy database.
    pub verify_only: bool,
    /// Write the full report to a file.
    pub json: Option<PathBuf>,
    /// The legacy data root, for comic page files.
    pub legacy_blobs: Option<PathBuf>,
}

/// A connection string that is not a URL is a file path.
fn location(value: &str) -> LegacyDb {
    if value.contains("://") {
        LegacyDb::Postgres(value.to_owned())
    } else {
        LegacyDb::Sqlite(PathBuf::from(value))
    }
}

async fn open_target(value: &str) -> Result<wf_store::Store> {
    if value.contains("://") {
        wf_store::Store::open_postgres(value).await
    } else {
        wf_store::Store::open_sqlite(value).await
    }
}

/// Which store and blob directory to carry into: this instance's own, or
/// the ones the environment names.
fn targets(config: &Config) -> (String, String) {
    let store = match std::env::var("WFP_TARGET_URL") {
        Ok(value) => value,
        Err(_) => match config.database() {
            crate::config::Database::Sqlite(path) => path.display().to_string(),
            crate::config::Database::Postgres(url) => url,
        },
    };
    let blobs =
        std::env::var("WFP_BLOB_DIR").unwrap_or_else(|_| config.paths.blobs.display().to_string());
    (store, blobs)
}

fn count_warnings(report: &ImportReport) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for warning in &report.warnings {
        *counts.entry(warning.kind.as_str()).or_insert(0) += 1;
    }
    counts
}

/// Prints the report. `elapsed` is the wall time of the whole import: the
/// phases are not added up, since one of them contains the others.
fn print_report(report: &ImportReport, elapsed: Duration) {
    println!(
        "import {} ({}, {:.1} s)",
        if report.dry_run { "dry run" } else { "done" },
        report.legacy_backend,
        elapsed.as_secs_f64()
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
            .find(|warning| warning.kind.as_str() == kind)
            .map(|warning| {
                format!(
                    "{}#{}: {}",
                    warning.entity, warning.legacy_id, warning.detail
                )
            })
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

/// Whether two locations name the same database: the same connection
/// string, or the same file. Another spelling of one server (an alias of
/// its host) is not seen here, and is caught by the migration instead.
fn same_database(first: &str, second: &str) -> bool {
    let (first, second) = (first.trim(), second.trim());
    if first.contains("://") || second.contains("://") {
        return first.eq_ignore_ascii_case(second);
    }
    match (std::fs::canonicalize(first), std::fs::canonicalize(second)) {
        (Ok(first), Ok(second)) => first == second,
        _ => std::path::Path::new(first) == std::path::Path::new(second),
    }
}

/// Carries (or checks) the legacy database into the target.
///
/// # Errors
/// When the legacy database cannot be named or read, the target cannot be
/// opened, rows could not be carried, or the verification that follows an
/// import is not clean.
pub async fn run(config: &Config, args: Args) -> Result<()> {
    let legacy_url = std::env::var("WFP_LEGACY_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| Error::invalid("WFP_LEGACY_URL is not set: name the legacy database"))?;
    let legacy = location(&legacy_url);
    let options = Options {
        dry_run: args.dry_run,
        legacy_blob_root: args.legacy_blobs.clone(),
        providers_dir: Some(config.providers_dir()),
        now: None,
    };
    let registry: Registry = wf_engines::build_registry(options.providers_dir.as_deref())?.registry;
    let (target_url, blob_dir) = targets(config);
    if same_database(&legacy_url, &target_url) {
        return Err(Error::invalid(
            "the target is the legacy database itself: carry it into a new, empty store \
             (WFP_TARGET_URL)",
        ));
    }

    if args.verify_only {
        let store = open_target(&target_url)
            .await
            .map_err(|err| Error::invalid(format!("opening the target: {err}")))?;
        let blobs = match std::env::var("WFP_BLOB_DIR") {
            Ok(dir) => Some(
                BlobStore::open(dir)
                    .map_err(|err| Error::invalid(format!("opening the blob store: {err}")))?,
            ),
            Err(_) => None,
        };
        let started = Instant::now();
        let verification = wf_import::verify(&store, blobs.as_ref(), &legacy, &options, &registry)
            .await
            .map_err(|err| Error::invalid(format!("verification: {err}")))?;
        println!("verification took {} ms", started.elapsed().as_millis());
        print_verification(&verification);
        store.close().await;
        return if verification.is_clean() {
            Ok(())
        } else {
            Err(Error::invalid(
                "the target does not match the legacy database",
            ))
        };
    }

    let store = open_target(&target_url)
        .await
        .map_err(|err| Error::invalid(format!("opening the target: {err}")))?;
    store.migrate().await.map_err(|err| {
        let text = err.to_string();
        // The legacy schema has tables of the same names: pointed at it,
        // the migration stops on the first, and nothing was written.
        let hint = if text.contains("already exists") {
            ". If this is the legacy app's database, it cannot be the target: carry it into a \
             new, empty store (WFP_TARGET_URL)"
        } else {
            ""
        };
        Error::invalid(format!("migrating the target: {text}{hint}"))
    })?;
    let blobs = BlobStore::open(&blob_dir)
        .map_err(|err| Error::invalid(format!("opening the blob store: {err}")))?;
    let wall = Instant::now();
    let report = wf_import::import(&store, &blobs, &legacy, &options, &registry)
        .await
        .map_err(|err| Error::invalid(format!("import: {err}")))?;
    print_report(&report, wall.elapsed());
    if let Some(path) = &args.json {
        let json =
            serde_json::to_string_pretty(&report).map_err(|err| Error::Parse(err.to_string()))?;
        std::fs::write(path, json)
            .map_err(|err| Error::Io(format!("{}: {err}", path.display())))?;
    }
    if report.total_unmapped() > 0 {
        return Err(Error::invalid("some legacy rows could not be carried"));
    }
    if args.dry_run {
        store.close().await;
        return Ok(());
    }
    let started = Instant::now();
    let verification =
        wf_import::verify(&store, Some(&blobs), &legacy, &options, &registry).await?;
    print_verification(&verification);
    println!("verification took {} ms", started.elapsed().as_millis());
    store.close().await;
    if verification.is_clean() {
        Ok(())
    } else {
        Err(Error::invalid(
            "the target does not match the legacy database",
        ))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::same_database;

    #[test]
    fn the_legacy_database_is_never_its_own_target() {
        let legacy = "postgres://wfp:pw@db/webfictionpoller";
        assert!(same_database(
            legacy,
            " POSTGRES://WFP:pw@db/webfictionpoller "
        ));
        assert!(!same_database(
            legacy,
            "postgres://wfp:pw@db/webfictionpoller_next"
        ));

        // The same file by two names is the same database; the cwd makes it exist.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("legacy.db");
        std::fs::write(&file, b"sqlite format 3").unwrap();
        let name = file.to_str().unwrap();
        assert!(same_database(
            name,
            &format!("{}/./legacy.db", dir.path().display())
        ));
        assert!(!same_database(
            name,
            dir.path().join("next.db").to_str().unwrap()
        ));
    }
}
