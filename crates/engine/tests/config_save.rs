//! EXF-CFG-005 (02 §5) : écriture atomique des modifications de l'écran
//! Paramètres (`settings_save`), commentaires du fichier documenté
//! conservés (`toml_edit`, décision du 2026-12-11). Tous les fichiers vivent
//! dans un dossier temporaire (ENF-TST-004).

// ENF-ERR-001 : exception listée et justifiée (fichier de test, comme
// `tests/config.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use collabview_engine::config::{self, ConfigEdit, ConfigError, DEFAULT_CONFIG_TOML};

const CLIENT: &str = "123-abc.apps.googleusercontent.com";

fn no_env() -> Vec<(String, String)> {
    Vec::new()
}

fn default_file(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("config.toml");
    fs::write(&path, DEFAULT_CONFIG_TOML).unwrap();
    path
}

fn tmp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "config.toml")
        .collect()
}

#[test]
fn exf_cfg_005_interruption_between_write_and_rename_leaves_the_old_file_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = default_file(&dir);
    let before = fs::read(&path).unwrap();
    // Interruption simulée : le fichier temporaire est écrit, le renommage
    // n'a jamais lieu.
    let interrupted = |_from: &Path, _to: &Path| -> io::Result<()> {
        Err(io::Error::other("interruption simulée"))
    };
    let err = config::save_edits_with(
        &path,
        &[ConfigEdit::ClientId(CLIENT.to_owned())],
        no_env(),
        interrupted,
    )
    .unwrap_err();
    assert!(matches!(err, ConfigError::Io { .. }), "{err:?}");
    assert_eq!(fs::read(&path).unwrap(), before, "ancien fichier modifié");
    assert!(
        tmp_files(dir.path()).is_empty(),
        "fichier temporaire laissé : {:?}",
        tmp_files(dir.path())
    );
    // Le fichier intact se charge toujours, avec l'ancienne valeur.
    let loaded = config::load(&path, no_env()).unwrap();
    assert_eq!(loaded.config.oauth.client_id, "");
}

#[test]
fn exf_cfg_005_save_writes_the_values_and_keeps_every_comment() {
    let dir = tempfile::tempdir().unwrap();
    let path = default_file(&dir);
    let loaded = config::save_edits(
        &path,
        &[
            ConfigEdit::ClientId(CLIENT.to_owned()),
            ConfigEdit::TestingProject(true),
        ],
        no_env(),
    )
    .unwrap();
    assert_eq!(loaded.config.oauth.client_id, CLIENT);
    assert!(loaded.config.oauth.testing_project);
    let text = fs::read_to_string(&path).unwrap();
    // Chaque commentaire du fichier documenté est conservé, y compris ceux
    // en fin de ligne des clés modifiées.
    for comment in DEFAULT_CONFIG_TOML
        .lines()
        .filter_map(|l| l.find('#').map(|i| l[i..].trim_end()))
    {
        assert!(text.contains(comment), "commentaire perdu : {comment}");
    }
    assert!(
        text.contains(&format!("client_id = \"{CLIENT}\"")),
        "{text}"
    );
    assert!(text.contains("testing_project = true"), "{text}");
    // Relu tel quel par le chargement normal.
    let reloaded = config::load(&path, no_env()).unwrap();
    assert_eq!(reloaded, loaded);
    assert!(tmp_files(dir.path()).is_empty());
}

#[test]
fn exf_auth_008_client_id_must_be_non_empty_and_end_with_the_google_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let path = default_file(&dir);
    let before = fs::read(&path).unwrap();
    for bad in [
        "",
        "   ",
        "123-abc",
        "123-abc.apps.googleusercontent.com.evil",
        ".apps.googleusercontent.com",
        "123 abc.apps.googleusercontent.com",
        "123\nabc.apps.googleusercontent.com",
    ] {
        let err = config::save_edits(&path, &[ConfigEdit::ClientId(bad.to_owned())], no_env())
            .unwrap_err();
        match err {
            ConfigError::InvalidValue { key, .. } => assert_eq!(key, "oauth.client_id"),
            other => panic!("{bad:?} : {other:?}"),
        }
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "{bad:?} : fichier modifié"
        );
    }
}

#[test]
fn exf_cfg_004_005_an_unreadable_file_is_never_overwritten_by_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, "[oauth\nclient_id = ").unwrap();
    let before = fs::read(&path).unwrap();
    let err = config::save_edits(&path, &[ConfigEdit::TestingProject(true)], no_env()).unwrap_err();
    assert_eq!(err.code(), "CONFIG_INVALID", "{err:?}");
    assert_eq!(fs::read(&path).unwrap(), before);
    // Un fichier lisible mais invalide (valeur hors bornes) non plus.
    fs::write(
        &path,
        DEFAULT_CONFIG_TOML.replace("idle_timeout_min = 30", "idle_timeout_min = -1"),
    )
    .unwrap();
    let before = fs::read(&path).unwrap();
    let err = config::save_edits(&path, &[ConfigEdit::TestingProject(true)], no_env()).unwrap_err();
    assert_eq!(err.code(), "CONFIG_INVALID", "{err:?}");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(tmp_files(dir.path()).is_empty());
}

/// Import du client (lot 2b-2a, passe 2) : phase 1 = validation et fichier
/// temporaire vidé sur disque, sans toucher au fichier ; phase 2 = renommage.
#[test]
fn exf_cfg_005_prepared_save_touches_nothing_until_commit_and_cleans_up_when_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = default_file(&dir);
    let before = fs::read(&path).unwrap();
    let prepared =
        config::prepare_edits(&path, &[ConfigEdit::ClientId(CLIENT.to_owned())], no_env()).unwrap();
    assert_eq!(prepared.loaded().config.oauth.client_id, CLIENT);
    assert_eq!(
        fs::read(&path).unwrap(),
        before,
        "fichier modifié en phase 1"
    );
    assert_eq!(
        tmp_files(dir.path()).len(),
        1,
        "temporaire absent en phase 1"
    );
    // Abandon (ex. coffre en échec entre les deux phases) : rien ne reste.
    drop(prepared);
    assert!(tmp_files(dir.path()).is_empty());
    assert_eq!(fs::read(&path).unwrap(), before);
    // Phase 2 en échec : ancien fichier intact, temporaire retiré.
    let prepared =
        config::prepare_edits(&path, &[ConfigEdit::ClientId(CLIENT.to_owned())], no_env()).unwrap();
    let err = prepared
        .commit_with(|_: &Path, _: &Path| Err(io::Error::other("interruption simulée")))
        .unwrap_err();
    assert_eq!(err.code(), "CONFIG_IO");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(tmp_files(dir.path()).is_empty());
    // Phase 2 réussie.
    let prepared =
        config::prepare_edits(&path, &[ConfigEdit::ClientId(CLIENT.to_owned())], no_env()).unwrap();
    let loaded = prepared.commit().unwrap();
    assert_eq!(loaded.config.oauth.client_id, CLIENT);
    assert_eq!(config::load(&path, no_env()).unwrap(), loaded);
    assert!(tmp_files(dir.path()).is_empty());
}

/// Le détail public d'une erreur de configuration (bandeau, `AppError`) ne
/// cite que le nom du fichier, jamais le dossier de l'utilisateur.
#[test]
fn config_error_public_detail_names_the_file_without_its_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, "[oauth\n").unwrap();
    let unreadable = config::load(&path, no_env()).unwrap_err();
    let io_err = ConfigError::Io {
        path: path.clone(),
        source: io::Error::other("refusé"),
    };
    let dir_text = dir.path().to_string_lossy().into_owned();
    for e in [unreadable, io_err] {
        assert!(e.to_string().contains(&dir_text), "texte complet inchangé");
        let public = e.public_detail();
        assert!(public.contains("config.toml"), "{public}");
        assert!(!public.contains(&dir_text), "{public}");
    }
}
