//! ENF-ERR-002 : tout code d'`AppError` a une traduction fr et en, et le
//! registre contient tous les codes rendus par les crates livrées.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use collabview_app::error::ErrorCode;
use collabview_app::notices::RAISED_CODES;
use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn catalog(lang: &str) -> Value {
    let path = root().join(format!("ui/src/i18n/{lang}.json"));
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{} : {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

fn has_text(cat: &Value, key: &str) -> bool {
    cat.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

#[test]
fn enf_err_002_every_error_code_has_a_fr_and_en_message() {
    for lang in ["fr", "en"] {
        let cat = catalog(lang);
        for code in ErrorCode::ALL {
            let key = format!("error.{}", code.as_str());
            assert!(
                has_text(&cat, &key),
                "{lang}.json : clé {key} absente ou vide"
            );
        }
        for code in RAISED_CODES {
            let key = format!("notice.{}", code.as_str());
            assert!(
                has_text(&cat, &key),
                "{lang}.json : clé {key} absente ou vide"
            );
        }
    }
}

/// Codes rendus par un source Rust : `code: "X"` (champ) et `=> "X"` dans
/// une fonction `fn code(` ou `fn vault_code(`.
fn codes_in(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut in_code_fn = false;
    let mut depth = 0i32;
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or("");
        if code.contains("fn code(") || code.contains("fn vault_code(") {
            in_code_fn = true;
            depth = 0;
        }
        let literals_after = |marker: &str| -> Vec<String> {
            let mut found = Vec::new();
            let mut rest = code;
            while let Some(pos) = rest.find(marker) {
                rest = &rest[pos + marker.len()..];
                let Some(end) = rest.find('"') else { break };
                let lit = &rest[..end];
                if !lit.is_empty() && lit.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
                    found.push(lit.to_owned());
                }
            }
            found
        };
        out.extend(literals_after("code: \""));
        if in_code_fn {
            out.extend(literals_after("=> \""));
            out.extend(literals_after("map(|_| \""));
            // Bras sur plusieurs lignes : `=> {` puis `"CODE"` seul.
            let alone = code.trim().trim_end_matches(',');
            if alone.len() > 2 && alone.starts_with('"') && alone.ends_with('"') {
                out.extend(literals_after("\""));
            }
            depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
            if depth <= 0 && code.contains('}') {
                in_code_fn = false;
            }
        }
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn enf_err_002_registry_holds_every_code_of_the_shipped_crates() {
    let registry: BTreeSet<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
    let mut found = BTreeSet::new();
    for krate in [
        "core",
        "engine",
        "colab-api",
        "auth",
        "store",
        "updater",
        "app",
    ] {
        let mut files = Vec::new();
        rust_files(&root().join("crates").join(krate).join("src"), &mut files);
        for f in files {
            found.extend(codes_in(&std::fs::read_to_string(f).unwrap()));
        }
    }
    // Le lecteur voit bien les codes des crates du jalon 1.
    for known in [
        "VAULT_LOCKED",
        "COLAB_RATE_LIMITED",
        "CONFIG_INVALID",
        "APP_RUNNING",
    ] {
        assert!(found.contains(known), "{known} non lu : {found:?}");
    }
    let missing: Vec<_> = found
        .iter()
        .filter(|c| !registry.contains(c.as_str()))
        .collect();
    assert!(missing.is_empty(), "codes hors registre : {missing:?}");
}

#[test]
fn enf_err_002_code_reader_finds_codes_and_ignores_other_literals() {
    let src = r#"
        fn code(&self) -> &'static str {
            match self { Self::A => "CODE_A", Self::B { .. } => "CODE_B" }
        }
        fn code(&self) -> &'static str {
            match self {
                Self::C | Self::D => {
                    "CODE_D"
                }
            }
        }
        fn wire(v: V) -> &'static str { match v { V::Cpu => "VARIANT_CPU" } }
        let v = Verdict::Fail { code: "CODE_C", error: e };
    "#;
    assert_eq!(
        codes_in(src),
        BTreeSet::from(["CODE_A", "CODE_B", "CODE_C", "CODE_D"].map(str::to_owned))
    );
}
