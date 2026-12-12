//! Fichiers de journal (10 §2) : un fichier par jour UTC, 14 jours gardés,
//! au plus 50 Mio par fichier ; au-delà, les lignes suivantes du jour sont
//! abandonnées après **une seule** ligne `WARN` « journal plein ». Seuil,
//! durée de conservation et date du jour injectés ; dossiers temporaires
//! seulement (ENF-TST-004).

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use collabview_engine::config::LogLevel;
use collabview_engine::telemetry::{self, CappedFileWriter, FULL_MARKER};
use time::{Date, Month};
use tracing_subscriber::fmt::MakeWriter;

fn day(d: u8) -> Date {
    Date::from_calendar_date(2026, Month::December, d).unwrap()
}

/// Horloge de date pilotable.
fn clock(start: Date) -> (Arc<Mutex<Date>>, Arc<dyn Fn() -> Date + Send + Sync>) {
    let current = Arc::new(Mutex::new(start));
    let c = Arc::clone(&current);
    (current, Arc::new(move || *c.lock().unwrap()))
}

fn write_line(w: &CappedFileWriter, line: &str) {
    let mut writer = w.make_writer();
    writer.write_all(line.as_bytes()).unwrap();
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn line_of(n: usize) -> String {
    format!("{}\n", "x".repeat(n - 1))
}

#[test]
fn journal_file_cap_drops_lines_after_threshold_with_single_warn() {
    let dir = tempfile::tempdir().unwrap();
    let (_, today) = clock(day(11));
    let w = CappedFileWriter::with_limits(dir.path(), 300, 14, today).unwrap();
    for _ in 0..10 {
        write_line(&w, &line_of(100));
    }
    let content = std::fs::read_to_string(dir.path().join("collabview.2026-12-11.log")).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(
        lines.iter().filter(|l| l.starts_with('x')).count(),
        3,
        "{content}"
    );
    let warns: Vec<&&str> = lines.iter().filter(|l| l.contains(FULL_MARKER)).collect();
    assert_eq!(warns.len(), 1, "{content}");
    let warn: serde_json::Value = serde_json::from_str(warns[0]).unwrap();
    assert_eq!(warn["level"], "WARN");
    assert_eq!(warn["max_bytes"], 300);
    assert_eq!(lines.len(), 4, "{content}");
}

#[test]
fn journal_file_new_day_starts_a_new_file_and_count() {
    let dir = tempfile::tempdir().unwrap();
    let (current, today) = clock(day(11));
    let w = CappedFileWriter::with_limits(dir.path(), 250, 14, today).unwrap();
    for _ in 0..5 {
        write_line(&w, &line_of(100));
    }
    *current.lock().unwrap() = day(12);
    write_line(&w, &line_of(100));
    write_line(&w, &line_of(100));
    assert_eq!(
        files(dir.path()),
        ["collabview.2026-12-11.log", "collabview.2026-12-12.log"]
    );
    let second = std::fs::read_to_string(dir.path().join("collabview.2026-12-12.log")).unwrap();
    assert_eq!(second.lines().count(), 2, "{second}");
    assert!(!second.contains(FULL_MARKER));
}

#[test]
fn journal_file_keeps_only_the_configured_number_of_days() {
    let dir = tempfile::tempdir().unwrap();
    let (current, today) = clock(day(1));
    let w = CappedFileWriter::with_limits(dir.path(), 1_000, 3, today).unwrap();
    // Un fichier étranger au journal n'est jamais supprimé.
    std::fs::write(dir.path().join("autre.txt"), "x").unwrap();
    for d in 1..=6 {
        *current.lock().unwrap() = day(d);
        write_line(&w, "ligne\n");
    }
    assert_eq!(
        files(dir.path()),
        [
            "autre.txt",
            "collabview.2026-12-04.log",
            "collabview.2026-12-05.log",
            "collabview.2026-12-06.log"
        ]
    );
}

#[test]
fn journal_file_restart_on_a_full_file_does_not_repeat_the_warning() {
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        let (_, today) = clock(day(11));
        let w = CappedFileWriter::with_limits(dir.path(), 300, 14, today).unwrap();
        for _ in 0..5 {
            write_line(&w, &line_of(100));
        }
    }
    let content = std::fs::read_to_string(dir.path().join("collabview.2026-12-11.log")).unwrap();
    assert_eq!(content.matches(FULL_MARKER).count(), 1, "{content}");
}

#[test]
fn journal_file_restart_counts_existing_bytes_of_the_day() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("collabview.2026-12-11.log"), line_of(250)).unwrap();
    let (_, today) = clock(day(11));
    let w = CappedFileWriter::with_limits(dir.path(), 300, 14, today).unwrap();
    write_line(&w, &line_of(100));
    let content = std::fs::read_to_string(dir.path().join("collabview.2026-12-11.log")).unwrap();
    assert_eq!(content.matches(FULL_MARKER).count(), 1, "{content}");
}

#[test]
fn journal_file_receives_redacted_json_lines_in_injected_directory() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let writer = telemetry::file_writer(&logs).unwrap();
    let (subscriber, _h) = telemetry::build_subscriber(writer, LogLevel::Info, "0.1.0-test");
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(token = "opaque-file-1", "vers fichier");
    });
    let names = files(&logs);
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].starts_with("collabview.") && names[0].ends_with(".log"));
    let content = std::fs::read_to_string(logs.join(&names[0])).unwrap();
    assert!(content.contains("vers fichier"));
    assert!(!content.contains("opaque-file-1"));
    assert_eq!(telemetry::LOG_FILE_MAX_BYTES, 50 * 1024 * 1024);
    assert_eq!(telemetry::LOG_FILES_KEPT, 14);
}
