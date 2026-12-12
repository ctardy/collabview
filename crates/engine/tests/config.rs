//! EXF-CFG-001 à 004 (02 §5). Tous les fichiers vivent dans un dossier
//! temporaire (ENF-TST-004).

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;

use collabview_engine::config::{
    self, ConfigError, DEFAULT_CONFIG_TOML, LogLevel, OAuthScopes, ValueSource,
};

fn no_env() -> Vec<(String, String)> {
    Vec::new()
}

fn write_config(dir: &tempfile::TempDir, content: &str) -> PathBuf {
    let path = dir.path().join("config.toml");
    fs::write(&path, content).unwrap();
    path
}

fn expect_err(content: &str) -> ConfigError {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(&dir, content);
    let before = fs::read(&path).unwrap();
    let err = config::load(&path, no_env()).expect_err("la configuration devait être refusée");
    assert_eq!(
        fs::read(&path).unwrap(),
        before,
        "le fichier ne doit jamais être réécrit"
    );
    err
}

#[test]
fn exf_cfg_001_negative_idle_timeout_is_rejected_naming_key_and_rule() {
    let err = expect_err("[guards]\nidle_timeout_min = -1\n");
    assert_eq!(err.code(), "CONFIG_INVALID");
    let msg = err.to_string();
    assert!(msg.contains("guards.idle_timeout_min"), "{msg}");
    assert!(msg.contains("positif ou nul"), "{msg}");
    assert!(matches!(err, ConfigError::InvalidValue { .. }), "{err:?}");
}

#[test]
fn exf_cfg_001_each_rule_names_its_key() {
    let cases = [
        ("schema_version = 2\n", "schema_version"),
        ("[oauth]\nscopes = \"write\"\n", "oauth.scopes"),
        (
            "[oauth]\ntesting_project = \"yes\"\n",
            "oauth.testing_project",
        ),
        (
            "[runtimes]\nmax_app_runtimes = 1.5\n",
            "runtimes.max_app_runtimes",
        ),
        (
            "[guards]\nidle_timeout_min = \"30\"\n",
            "guards.idle_timeout_min",
        ),
        ("[guards]\nsession_cap_cu = -0.5\n", "guards.session_cap_cu"),
        ("[guards]\ndaily_cap_cu = nan\n", "guards.daily_cap_cu"),
        ("[guards]\ndaily_cap_cu = inf\n", "guards.daily_cap_cu"),
        (
            "[guards]\nexpensive_accelerators = [\"A100\", 3]\n",
            "guards.expensive_accelerators",
        ),
        (
            "[guards]\nexpensive_accelerators = \"A100\"\n",
            "guards.expensive_accelerators",
        ),
        ("[rates]\nT4 = -1.0\n", "rates.T4"),
        ("[rates]\nT4 = \"cher\"\n", "rates.T4"),
        (
            "[runs]\nmax_input_file_gib = 4294967296\n",
            "runs.max_input_file_gib",
        ),
        ("[logging]\nlevel = \"verbose\"\n", "logging.level"),
        ("[updates]\nenabled = 1\n", "updates.enabled"),
        ("guards = 3\n", "guards"),
    ];
    for (content, key) in cases {
        let err = expect_err(content);
        assert_eq!(err.code(), "CONFIG_INVALID", "{content}");
        let msg = err.to_string();
        assert!(msg.contains(key), "{content:?} → {msg}");
    }
}

#[test]
fn exf_cfg_002_unknown_key_is_rejected() {
    let err = expect_err("[guards]\nidle_timout_min = 5\n");
    assert_eq!(err.code(), "CONFIG_INVALID");
    assert!(matches!(err, ConfigError::UnknownKey { .. }), "{err:?}");
    assert!(err.to_string().contains("guards.idle_timout_min"), "{err}");
}

#[test]
fn exf_cfg_002_unknown_section_and_top_level_key_are_rejected() {
    for (content, key) in [
        ("[guard]\nidle_timeout_min = 5\n", "guard"),
        ("verbose = true\n", "verbose"),
        ("[logging.extra]\nx = 1\n", "logging.extra"),
    ] {
        let err = expect_err(content);
        assert!(
            matches!(err, ConfigError::UnknownKey { .. }),
            "{content:?} → {err:?}"
        );
        assert!(err.to_string().contains(key), "{err}");
    }
}

#[test]
fn exf_cfg_003_env_variable_overrides_key_and_reports_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(&dir, "[guards]\ndaily_cap_cu = 12.5\n");
    let env = vec![
        (
            "COLLABVIEW_GUARDS__IDLE_TIMEOUT_MIN".to_owned(),
            "5".to_owned(),
        ),
        ("PATH".to_owned(), "/usr/bin".to_owned()),
    ];
    let loaded = config::load(&path, env).unwrap();
    assert_eq!(loaded.config.guards.idle_timeout_min, 5);
    assert_eq!(
        loaded.source("guards.idle_timeout_min"),
        Some(ValueSource::Env)
    );
    assert!((loaded.config.guards.daily_cap_cu - 12.5).abs() < f64::EPSILON);
    assert_eq!(
        loaded.source("guards.daily_cap_cu"),
        Some(ValueSource::File)
    );
    assert_eq!(
        loaded.source("guards.session_cap_cu"),
        Some(ValueSource::Default)
    );
    assert_eq!(loaded.source("rates.T4"), Some(ValueSource::Default));
}

#[test]
fn exf_cfg_003_env_override_of_each_type() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let env = vec![
        ("COLLABVIEW_SCHEMA_VERSION".to_owned(), "1".to_owned()),
        ("COLLABVIEW_OAUTH__SCOPES".to_owned(), "readonly".to_owned()),
        (
            "COLLABVIEW_OAUTH__TESTING_PROJECT".to_owned(),
            "true".to_owned(),
        ),
        (
            "COLLABVIEW_GUARDS__SESSION_CAP_CU".to_owned(),
            "2".to_owned(),
        ),
        (
            "COLLABVIEW_GUARDS__EXPENSIVE_ACCELERATORS".to_owned(),
            "[\"H100\"]".to_owned(),
        ),
        ("COLLABVIEW_LOGGING__LEVEL".to_owned(), "debug".to_owned()),
    ];
    let loaded = config::load(&path, env).unwrap();
    let c = &loaded.config;
    assert_eq!(c.oauth.scopes, OAuthScopes::Readonly);
    assert!(c.oauth.testing_project);
    assert!((c.guards.session_cap_cu - 2.0).abs() < f64::EPSILON);
    assert_eq!(c.guards.expensive_accelerators, vec!["H100".to_owned()]);
    assert_eq!(c.logging.level, LogLevel::Debug);
    assert_eq!(loaded.source("logging.level"), Some(ValueSource::Env));
}

#[test]
fn exf_cfg_003_invalid_or_unknown_env_variable_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let err = config::load(
        &path,
        vec![(
            "COLLABVIEW_GUARDS__IDLE_TIMEOUT_MIN".to_owned(),
            "abc".to_owned(),
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), "CONFIG_INVALID");
    assert!(err.to_string().contains("guards.idle_timeout_min"), "{err}");

    let err = config::load(
        &path,
        vec![(
            "COLLABVIEW_GUARDS__IDLE_TIMOUT_MIN".to_owned(),
            "5".to_owned(),
        )],
    )
    .unwrap_err();
    assert!(matches!(err, ConfigError::UnknownKey { .. }), "{err:?}");
    assert!(
        err.to_string()
            .contains("COLLABVIEW_GUARDS__IDLE_TIMOUT_MIN"),
        "{err}"
    );

    let err = config::load(
        &path,
        vec![(
            "COLLABVIEW_GUARDS__IDLE_TIMEOUT_MIN".to_owned(),
            "-3".to_owned(),
        )],
    )
    .unwrap_err();
    assert!(matches!(err, ConfigError::InvalidValue { .. }), "{err:?}");
}

#[test]
fn exf_cfg_004_missing_file_is_created_with_documented_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sous-dossier").join("config.toml");
    let loaded = config::load(&path, no_env()).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG_TOML);

    let c = &loaded.config;
    assert_eq!(c.schema_version, 1);
    assert_eq!(c.oauth.client_id, "");
    assert_eq!(c.oauth.scopes, OAuthScopes::Full);
    assert!(!c.oauth.testing_project);
    assert_eq!(c.runtimes.max_app_runtimes, 1);
    assert_eq!(c.runtimes.creation_timeout_min, 15);
    assert_eq!(c.runtimes.startup_timeout_min, 10);
    assert_eq!(c.guards.idle_timeout_min, 30);
    assert!((c.guards.session_cap_cu - 10.0).abs() < f64::EPSILON);
    assert!((c.guards.daily_cap_cu - 30.0).abs() < f64::EPSILON);
    assert_eq!(c.guards.expensive_accelerators, ["A100", "G4", "H100"]);
    let rates: Vec<(&str, f64)> = c.rates.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    assert_eq!(
        rates,
        [
            ("A100", 8.16),
            ("G4", 10.05),
            ("H100", 18.05),
            ("L4", 2.33),
            ("NONE", 0.08),
            ("T4", 1.24)
        ]
    );
    assert_eq!(c.runs.max_parallel_per_runtime, 1);
    assert_eq!(c.runs.max_input_file_gib, 4);
    assert_eq!(c.retention.run_output_days, 180);
    assert_eq!(c.retention.run_output_max_mib, 10);
    assert_eq!(c.retention.total_output_max_gib, 2);
    assert_eq!(c.logging.level, LogLevel::Info);
    assert!(!c.updates.enabled);
    // Le fichier créé contient les valeurs : leur source est le fichier.
    assert!(loaded.sources().values().all(|s| *s == ValueSource::File));

    // Second chargement : le fichier créé est relu tel quel.
    let again = config::load(&path, no_env()).unwrap();
    assert_eq!(again.config, loaded.config);
}

#[test]
fn exf_cfg_004_corrupt_file_is_an_error_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let corrupt: &[u8] = b"schema_version = = 1\n[[[guards\n";
    fs::write(&path, corrupt).unwrap();
    let err = config::load(&path, no_env()).unwrap_err();
    assert_eq!(err.code(), "CONFIG_INVALID");
    assert_eq!(fs::read(&path).unwrap(), corrupt);

    let not_utf8: &[u8] = &[0xff, 0xfe, 0x00, b'a'];
    fs::write(&path, not_utf8).unwrap();
    assert!(config::load(&path, no_env()).is_err());
    assert_eq!(fs::read(&path).unwrap(), not_utf8);
}

#[test]
fn exf_cfg_004_partial_file_keeps_defaults_for_missing_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(
        &dir,
        "[guards]
idle_timeout_min = 12
",
    );
    let loaded = config::load(&path, no_env()).unwrap();
    assert_eq!(loaded.config.guards.idle_timeout_min, 12);
    assert_eq!(
        loaded.source("guards.idle_timeout_min"),
        Some(ValueSource::File)
    );
    assert!((loaded.config.guards.daily_cap_cu - 30.0).abs() < f64::EPSILON);
    assert_eq!(
        loaded.source("guards.daily_cap_cu"),
        Some(ValueSource::Default)
    );
    assert_eq!(loaded.config.rates.len(), 6);
    assert_eq!(loaded.source("rates.L4"), Some(ValueSource::Default));
}

/// Choix documenté (DEFAULT_CONFIG_TOML) : une table `[rates]` présente
/// dans le fichier remplace entièrement les taux par défaut ; retirer une
/// ligne retire donc ce taux (coût « inconnu », EXF-CST-002).
#[test]
fn exf_cfg_004_rates_table_in_file_replaces_default_rates() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(
        &dir,
        "[rates]
T4 = 1.5
TPUV5 = 3.0
",
    );
    let loaded = config::load(&path, no_env()).unwrap();
    let keys: Vec<&str> = loaded.config.rates.keys().map(String::as_str).collect();
    assert_eq!(keys, ["T4", "TPUV5"]);
    assert!((loaded.config.rates["T4"] - 1.5).abs() < f64::EPSILON);
    assert_eq!(loaded.source("rates.T4"), Some(ValueSource::File));
    assert_eq!(loaded.source("rates.L4"), None);

    let path = write_config(
        &dir, "[rates]
",
    );
    let loaded = config::load(&path, no_env()).unwrap();
    assert!(loaded.config.rates.is_empty());
    assert!(loaded.sources().keys().all(|k| !k.starts_with("rates.")));
}

#[test]
fn exf_cfg_004_directory_in_place_of_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::create_dir(&path).unwrap();
    let err = config::load(&path, no_env()).unwrap_err();
    assert!(matches!(err, ConfigError::Io { .. }), "{err:?}");
    assert!(path.is_dir());
}

/// EXF-CST-015 : les garde-fous ne sont jamais désactivables ; seuls leurs
/// seuils sont réglables, dans des bornes (inactivité 5–240 min ;
/// plafonds > 0).
#[test]
fn exf_cst_015_guard_thresholds_are_bounded_and_never_disabled() {
    for (content, key) in [
        (
            "[guards]\nidle_timeout_min = 4\n",
            "guards.idle_timeout_min",
        ),
        (
            "[guards]\nidle_timeout_min = 241\n",
            "guards.idle_timeout_min",
        ),
        (
            "[guards]\nidle_timeout_min = 0\n",
            "guards.idle_timeout_min",
        ),
        ("[guards]\nsession_cap_cu = 0.0\n", "guards.session_cap_cu"),
        ("[guards]\ndaily_cap_cu = 0.0\n", "guards.daily_cap_cu"),
    ] {
        match expect_err(content) {
            ConfigError::InvalidValue { key: k, .. } => assert_eq!(k, key, "{content}"),
            other => panic!("{content} : {other:?}"),
        }
    }
    for content in [
        "[guards]\nidle_timeout_min = 5\n",
        "[guards]\nidle_timeout_min = 240\n",
        "[guards]\nsession_cap_cu = 0.01\ndaily_cap_cu = 0.01\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = write_config(&dir, content);
        config::load(&path, no_env()).unwrap_or_else(|e| panic!("{content} : {e}"));
    }
}

/// EXF-RTM-011 : seuil des créations rapprochées réglable, borné (1 à 10
/// créations, fenêtre de 1 à 60 min), défaut 3 en 10 min.
#[test]
fn exf_rtm_011_burst_threshold_has_defaults_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let loaded = config::load(&path, no_env()).unwrap();
    assert_eq!(loaded.config.runtimes.burst_max_creations, 3);
    assert_eq!(loaded.config.runtimes.burst_window_min, 10);
    for (content, key) in [
        (
            "[runtimes]\nburst_max_creations = 0\n",
            "runtimes.burst_max_creations",
        ),
        (
            "[runtimes]\nburst_max_creations = 11\n",
            "runtimes.burst_max_creations",
        ),
        (
            "[runtimes]\nburst_window_min = 0\n",
            "runtimes.burst_window_min",
        ),
        (
            "[runtimes]\nburst_window_min = 61\n",
            "runtimes.burst_window_min",
        ),
    ] {
        match expect_err(content) {
            ConfigError::InvalidValue { key: k, .. } => assert_eq!(k, key, "{content}"),
            other => panic!("{content} : {other:?}"),
        }
    }
    for content in [
        "[runtimes]\nburst_max_creations = 1\nburst_window_min = 1\n",
        "[runtimes]\nburst_max_creations = 10\nburst_window_min = 60\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = write_config(&dir, content);
        config::load(&path, no_env()).unwrap_or_else(|e| panic!("{content} : {e}"));
    }
}

/// EXF-COL-012 (décision du 2026-12-12) : `runs.max_input_file_gib` borné
/// de 1 à 1024 Gio, défaut 4 ; hors bornes → `CONFIG_INVALID` qui nomme la
/// clé (0 refuserait tout fichier non vide).
#[test]
fn partial_col_012_max_input_file_gib_has_default_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let loaded = config::load(&path, no_env()).unwrap();
    assert_eq!(loaded.config.runs.max_input_file_gib, 4);
    for content in [
        "[runs]\nmax_input_file_gib = 0\n",
        "[runs]\nmax_input_file_gib = 1025\n",
    ] {
        let err = expect_err(content);
        assert_eq!(err.code(), "CONFIG_INVALID", "{content}");
        match err {
            ConfigError::InvalidValue { key, .. } => {
                assert_eq!(key, "runs.max_input_file_gib", "{content}");
            }
            other => panic!("{content} : {other:?}"),
        }
    }
    for content in [
        "[runs]\nmax_input_file_gib = 1\n",
        "[runs]\nmax_input_file_gib = 1024\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = write_config(&dir, content);
        config::load(&path, no_env()).unwrap_or_else(|e| panic!("{content} : {e}"));
    }
}
