//! Sécurité de la webview, vérifiée sur les fichiers réels de l'application :
//! - ENF-UIS-001 : CSP exacte de la spécification ;
//! - ENF-UIS-002 : capabilities comparées à une liste exhaustive ; une
//!   permission de plus fait échouer la comparaison ;
//! - EXF-AUTH-005 (part du jalon 2) : aucune URL distante ni Google dans
//!   les capabilities, aucune fenêtre déclarée hors du code (la seule
//!   fenêtre est créée sur l'interface embarquée, `cargo xtask check-arch`).

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use collabview_app::commands::COMMANDS;
use serde_json::Value;

fn app_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{} : {e}", path.display()))
}

fn json(path: &Path) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

/// CSP citée par ENF-UIS-001 dans la spécification (08 §5).
fn spec_csp() -> String {
    let spec = read(&app_dir().join("../../colab-dashboard/specs/08-interface-ux.md"));
    let row = spec
        .lines()
        .find(|l| l.starts_with("| ENF-UIS-001 "))
        .expect("ligne ENF-UIS-001");
    let start = row.find("CSP : `").expect("CSP dans ENF-UIS-001") + "CSP : `".len();
    let end = start + row[start..].find('`').unwrap();
    row[start..end].to_owned()
}

#[test]
fn enf_uis_001_tauri_config_holds_exactly_the_specified_csp() {
    let conf = json(&app_dir().join("tauri.conf.json"));
    let security = &conf["app"]["security"];
    assert_eq!(security["csp"].as_str(), Some(spec_csp().as_str()));
    // Rien qui affaiblisse la CSP : ni CSP de développement, ni
    // désactivation de la modification des ressources, ni autre clé.
    let keys: BTreeSet<&str> = security
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["capabilities", "csp"]));
    // Pas d'API Tauri globale (`window.__TAURI__`) pour un script injecté.
    assert_eq!(conf["app"]["withGlobalTauri"], Value::Bool(false));
    // Pas d'adresse de développement : l'interface est toujours embarquée.
    assert!(conf["build"].get("devUrl").is_none());
}

#[test]
fn enf_uis_001_spec_csp_forbids_inline_and_remote_sources() {
    let csp = spec_csp();
    assert!(csp.contains("script-src 'self';"));
    assert!(!csp.contains("unsafe-inline"));
    assert!(!csp.contains("unsafe-eval"));
    assert!(!csp.contains("https:"));
}

/// Permissions attendues, exhaustives (ENF-UIS-002), écrites **en dur**
/// d'après la spécification (08 §4 : commandes du lot ; écoute des
/// événements), indépendamment de `COMMANDS` : une commande ajoutée au code
/// sans passer par la spécification fait échouer ce test.
const EXPECTED_PERMISSIONS: &[&str] = &[
    "core:event:allow-listen",
    "core:event:allow-unlisten",
    "allow-open-external",
    "allow-pick-directory",
    "allow-reveal-artifact-dir",
    "allow-notice-list",
    "allow-auth-status",
    "allow-auth-start-login",
    "allow-auth-cancel-login",
    "allow-auth-logout",
    "allow-auth-import-client-file",
    "allow-catalog-get",
    "allow-runtime-list",
    "allow-usage-summary",
    "allow-usage-record-balance",
    "allow-settings-get",
    "allow-settings-save",
    "allow-doctor-run",
    "allow-runtime-create",
    "allow-runtime-stop",
    "allow-runtime-stop-all",
    "allow-guard-cancel-countdown",
    "allow-guard-raise-cap",
    "allow-ui-set-lang",
    "allow-project-list",
    "allow-project-get",
    "allow-project-save",
    "allow-project-archive",
    "allow-project-delete",
    "allow-project-add-file",
    "allow-project-pick-output-dir",
    "allow-project-remove-file",
    "allow-prompt-list",
    "allow-prompt-get",
    "allow-prompt-save",
    "allow-prompt-duplicate",
    "allow-prompt-archive",
    "allow-prompt-diff",
    "allow-data-status",
    "allow-data-recover",
    "allow-data-export",
    "allow-data-delete-all",
    // Jalon 5, lot D (08 §4) : runs, sortie, `GuardEvent`.
    "allow-run-list",
    "allow-run-get",
    "allow-run-start",
    "allow-run-output-page",
    "allow-run-output-search",
    "allow-run-output-subscribe",
    "allow-run-output-unsubscribe",
    "allow-guard-event-list",
];

fn expected_permissions() -> BTreeSet<String> {
    EXPECTED_PERMISSIONS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

#[test]
fn enf_uis_002_code_commands_match_the_specified_permissions() {
    let from_code: BTreeSet<String> = COMMANDS
        .iter()
        .map(|c| format!("allow-{}", c.replace('_', "-")))
        .collect();
    let specified: BTreeSet<String> = expected_permissions()
        .into_iter()
        .filter(|p| !p.starts_with("core:"))
        .collect();
    assert_eq!(from_code, specified);
}

/// Écarts d'une capability à la liste attendue (vide si conforme).
fn capability_violations(cap: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(obj) = cap.as_object() else {
        return vec!["capability : objet attendu".to_owned()];
    };
    for key in obj.keys() {
        if !["identifier", "description", "windows", "permissions"].contains(&key.as_str()) {
            out.push(format!("clé inattendue : {key}"));
        }
    }
    if cap["identifier"] != "main" {
        out.push("identifiant ≠ main".to_owned());
    }
    if cap["windows"] != serde_json::json!(["main"]) {
        out.push(format!("fenêtres : {}", cap["windows"]));
    }
    let found: BTreeSet<String> = cap["permissions"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let expected = expected_permissions();
    for extra in found.difference(&expected) {
        out.push(format!("permission en trop : {extra}"));
    }
    for missing in expected.difference(&found) {
        out.push(format!("permission manquante : {missing}"));
    }
    out
}

#[test]
fn enf_uis_002_capabilities_match_the_exhaustive_expected_list() {
    let dir = app_dir().join("capabilities");
    let files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files, [dir.join("main.json")], "une seule capability");
    let v = capability_violations(&json(&dir.join("main.json")));
    assert!(v.is_empty(), "{v:#?}");
    let conf = json(&app_dir().join("tauri.conf.json"));
    assert_eq!(
        conf["app"]["security"]["capabilities"],
        serde_json::json!(["main"])
    );
}

#[test]
fn enf_uis_002_one_more_permission_fails_the_comparison() {
    let cap = json(&app_dir().join("capabilities/main.json"));
    for extra in [
        "opener:default",
        "opener:allow-open-url",
        "dialog:allow-open",
        "fs:default",
        "shell:allow-open",
        "http:default",
        "core:event:allow-emit",
        "core:window:default",
    ] {
        let mut bad = cap.clone();
        bad["permissions"]
            .as_array_mut()
            .unwrap()
            .push(extra.into());
        let v = capability_violations(&bad);
        assert_eq!(v, [format!("permission en trop : {extra}")]);
    }
    let mut bad = cap.clone();
    bad["remote"] = serde_json::json!({"urls": ["https://accounts.google.com/*"]});
    assert_eq!(capability_violations(&bad), ["clé inattendue : remote"]);
    let mut bad = cap;
    bad["windows"] = serde_json::json!(["*"]);
    assert_eq!(capability_violations(&bad).len(), 1);
}

/// Liste de commandes d'une macro ou d'un tableau dans un source Rust.
fn listed_commands(source: &str, opening: &str) -> Vec<String> {
    let start = source.find(opening).expect(opening) + opening.len();
    let end = start + source[start..].find(']').unwrap();
    source[start..end]
        .split(',')
        .map(|s| {
            s.trim()
                .trim_matches('"')
                .trim_start_matches("commands::")
                .to_owned()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

#[test]
fn enf_uis_002_build_manifest_and_handler_register_the_same_commands() {
    let build = read(&app_dir().join("build.rs"));
    assert_eq!(listed_commands(&build, ".commands(&["), COMMANDS);
    let lib = read(&app_dir().join("src/lib.rs"));
    assert_eq!(listed_commands(&lib, "generate_handler!["), COMMANDS);
}

#[test]
fn exf_auth_005_webview_capabilities_have_no_google_or_remote_url() {
    // Tout sauf la description (texte libre).
    let mut cap = json(&app_dir().join("capabilities/main.json"));
    cap.as_object_mut().unwrap().remove("description");
    let text = cap.to_string().to_lowercase();
    for needle in ["google", "http", "remote", "url"] {
        assert!(!text.contains(needle), "« {needle} » dans la capability");
    }
    // Aucune fenêtre déclarée dans la configuration : la seule fenêtre est
    // créée par le code, sur l'interface embarquée.
    let conf = json(&app_dir().join("tauri.conf.json"));
    assert_eq!(conf["app"]["windows"], serde_json::json!([]));
}
