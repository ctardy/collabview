//! Chaîne d'approvisionnement npm de l'interface (ENF-SUP-004) : liste des
//! dépendances directes de `ui/package.json` comparée à la liste admise,
//! versions exactes, verrou présent et cohérent.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;

/// Dépendances directes admises (texte d'ENF-SUP-004), hors développement.
const RUNTIME: &[&str] = &["typescript", "vite", "@tauri-apps/api", "@tauri-apps/cli"];
/// En développement seulement.
const DEV: &[&str] = &["vitest", "happy-dom", "axe-core"];

fn ui_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ui")
}

fn json(name: &str) -> Value {
    let path = ui_dir().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn names(manifest: &Value, section: &str) -> BTreeSet<String> {
    manifest
        .get(section)
        .and_then(Value::as_object)
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

/// Écarts d'un `package.json` à la liste admise (vide si conforme).
fn violations(manifest: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let all: BTreeSet<&str> = RUNTIME.iter().chain(DEV).copied().collect();
    for name in names(manifest, "dependencies") {
        if !RUNTIME.contains(&name.as_str()) {
            out.push(format!("dependencies : {name} hors liste"));
        }
    }
    for name in names(manifest, "devDependencies") {
        if !all.contains(name.as_str()) {
            out.push(format!("devDependencies : {name} hors liste"));
        }
    }
    for section in [
        "optionalDependencies",
        "peerDependencies",
        "bundleDependencies",
        "bundledDependencies",
    ] {
        if manifest.get(section).is_some() {
            out.push(format!("{section} interdit"));
        }
    }
    for section in ["dependencies", "devDependencies"] {
        for (name, version) in manifest
            .get(section)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let v = version.as_str().unwrap_or_default();
            let exact = !v.is_empty()
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
            if !exact {
                out.push(format!("{name} : version non exacte « {v} »"));
            }
        }
    }
    out
}

#[test]
fn enf_sup_004_direct_npm_dependencies_are_within_the_allowed_list() {
    let v = violations(&json("package.json"));
    assert!(v.is_empty(), "{v:#?}");
}

#[test]
fn enf_sup_004_an_extra_or_unpinned_dependency_fails() {
    let bad = serde_json::json!({
        "dependencies": { "@tauri-apps/api": "2.13.0", "left-pad": "1.3.0" },
        "devDependencies": { "vitest": "^5.1.2", "jsdom": "26.0.0" },
        "optionalDependencies": { "fsevents": "2.3.3" },
    });
    let v = violations(&bad);
    assert_eq!(
        v,
        [
            "dependencies : left-pad hors liste",
            "devDependencies : jsdom hors liste",
            "optionalDependencies interdit",
            "vitest : version non exacte « ^5.1.2 »",
        ]
    );
}

#[test]
fn enf_sup_004_lock_file_pins_exactly_the_declared_versions() {
    let manifest = json("package.json");
    let lock = json("package-lock.json");
    assert_eq!(lock["lockfileVersion"], 3, "verrou npm v3 attendu");
    let root = &lock["packages"][""];
    for section in ["dependencies", "devDependencies"] {
        assert_eq!(
            root[section], manifest[section],
            "{section} du verrou différent de package.json"
        );
        for (name, version) in manifest[section].as_object().into_iter().flatten() {
            let locked = &lock["packages"][format!("node_modules/{name}")]["version"];
            assert_eq!(locked, version, "{name} verrouillé à une autre version");
        }
    }
}
