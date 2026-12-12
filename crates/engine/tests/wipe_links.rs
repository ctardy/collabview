//! Suppression complète (EXF-DAT-024) : jamais de lien suivi. Test
//! d'intégration (et non unitaire) : il lance `cmd /c mklink /J`, et le
//! lint EXF-AUTH-005 interdit tout lancement de processus dans `src/`.

#![cfg(windows)]
// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use collabview_engine::wipe::{LOGS_DIR, WipeKind, execute, plan};

/// Jonction NTFS à la place de `logs/` (revue du lot B) : jamais
/// suivie. Les journaux de la cible ne sont ni listés ni supprimés, la
/// jonction n'est pas retirée ; le reste du plan s'exécute.
#[test]
fn exf_dat_024_logs_junction_is_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let config = tmp.path().join("config");
    let elsewhere = tmp.path().join("ailleurs");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let foreign_log = elsewhere.join("collabview.2026-12-12.log");
    std::fs::write(&foreign_log, b"journal d'autre chose").unwrap();
    std::fs::write(config.join("config.toml"), b"x").unwrap();
    let logs = data.join(LOGS_DIR);
    let out = std::process::Command::new("cmd")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(&logs)
        .arg(&elsewhere)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J : {out:?}");
    {
        use std::os::windows::fs::MetadataExt as _;
        let m = std::fs::symlink_metadata(&logs).unwrap();
        assert!(
            m.file_attributes() & 0x400 != 0,
            "pas un point de réanalyse"
        );
    }

    let plan = plan(&config, &data, &[]).unwrap();
    assert!(
        plan.items.iter().all(|i| i.kind != WipeKind::Log),
        "{plan:?}"
    );
    assert!(!plan.dirs.contains(&logs), "{plan:?}");
    let report = execute(&plan);
    assert!(report.complete(), "{report:?}");
    assert!(
        foreign_log.exists(),
        "journal hors de l'application supprimé"
    );
    assert!(std::fs::symlink_metadata(&logs).is_ok(), "jonction retirée");
    assert!(!config.join("config.toml").exists());
    // Nettoyage : la jonction seule (jamais sa cible).
    std::fs::remove_dir(&logs).unwrap();
    assert!(foreign_log.exists());
}
