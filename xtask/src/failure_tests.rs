//! ENF-TST-008 : chaque ligne du tableau des modes de défaillance
//! (`colab-dashboard/specs/10-resilience-observabilite.md` §1) a au moins un
//! test d'intégration ou de bout en bout.
//!
//! Convention (documentée aussi dans 12 §2, sous ENF-TST-008) :
//! - un test « référence » une ligne si le nom de sa fonction contient
//!   l'identifiant en minuscules, tirets remplacés par `_`
//!   (`enf_res_002_*`), comme pour ENF-TST-002 ;
//! - la fonction porte un attribut de test (`#[test]`, `#[tokio::test…]`,
//!   lu en entier même sur plusieurs lignes) et aucun attribut `ignore`
//!   (`#[ignore]`, `#[cfg_attr(…, ignore)]`) : un test ignoré n'est pas une preuve ;
//! - elle est dans un fichier de test d'intégration ou de bout en bout :
//!   `crates/<crate>/tests/**.rs` ou `tests/**.rs` (racine, e2e). Un test
//!   unitaire dans `src/` ne compte pas ;
//! - une ligne n'est exigée qu'une fois son jalon (dernière colonne) livré,
//!   c'est-à-dire listé dans `docs/milestones.toml` : le test arrive au jalon
//!   de la fonction (12 §2).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::traceability::{parse_milestones, walk};
use crate::{ToolError, Violation};

/// Spécification lue.
pub const SPEC: &str = "colab-dashboard/specs/10-resilience-observabilite.md";

/// Une ligne de 10 §1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureMode {
    /// Identifiant (`ENF-RES-002`).
    pub id: String,
    /// Jalon de la ligne.
    pub milestone: u8,
}

/// Résultat du contrôle.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// Lignes et tests d'intégration qui les référencent.
    pub rows: Vec<(FailureMode, Vec<String>)>,
    /// Violations.
    pub violations: Vec<Violation>,
}

/// Lit les lignes du premier tableau de la section `## 1.` (jusqu'à la
/// section suivante).
///
/// # Errors
/// Section absente, aucune ligne, ou ligne dont le jalon est illisible.
pub fn parse_section_1(text: &str) -> Result<Vec<FailureMode>, ToolError> {
    let mut in_section = false;
    let mut found_section = false;
    let mut rows = Vec::new();
    for line in text.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            in_section = title.starts_with("1.");
            found_section |= in_section;
            continue;
        }
        if !in_section || !line.trim_start().starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        let Some(id) = cells
            .first()
            .filter(|c| c.starts_with("ENF-") || c.starts_with("EXF-"))
        else {
            continue;
        };
        let last = cells.last().copied().unwrap_or_default();
        let milestone = last
            .parse::<u8>()
            .map_err(|_| ToolError(format!("{SPEC} §1 : jalon illisible pour {id} : {last:?}")))?;
        rows.push(FailureMode {
            id: (*id).to_owned(),
            milestone,
        });
    }
    if !found_section {
        return Err(ToolError(format!("{SPEC} : section « ## 1. » absente")));
    }
    if rows.is_empty() {
        return Err(ToolError(format!("{SPEC} §1 : aucune ligne lue")));
    }
    Ok(rows)
}

/// Vrai pour un chemin de test d'intégration ou de bout en bout (chemin
/// relatif à la racine, séparateurs `/`).
pub fn is_integration_test_path(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    matches!(
        parts.as_slice(),
        ["tests", .., _] | ["crates", _, "tests", .., _]
    )
}

/// Attribut complet, espaces retirés : attribut de test ?
fn is_test_attribute(attr: &str) -> bool {
    attr == "#[test]" || attr.starts_with("#[tokio::test") || attr.contains("::test]")
}

/// Attribut complet, espaces retirés : le test est-il ignoré, toujours ou
/// selon une condition (`#[ignore]`, `#[ignore = "…"]`,
/// `#[cfg_attr(…, ignore)]`) ? Un test ignoré n'est pas une preuve.
fn is_ignore_attribute(attr: &str) -> bool {
    attr.starts_with("#[ignore")
        || (attr.starts_with("#[cfg_attr(")
            && (attr.contains(",ignore)") || attr.contains(",ignore=")))
}

/// Variation de profondeur des crochets, hors chaînes.
fn bracket_delta(line: &str) -> i32 {
    let mut delta = 0;
    let mut in_string = false;
    for c in line.chars() {
        match c {
            '"' => in_string = !in_string,
            '[' if !in_string => delta += 1,
            ']' if !in_string => delta -= 1,
            _ => {}
        }
    }
    delta
}

/// Nom de la fonction déclarée sur la ligne (`fn nom`), s'il y en a une.
fn declared_fn(line: &str) -> Option<&str> {
    let code = line.split("//").next().unwrap_or("");
    code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .skip_while(|w| *w != "fn")
        .nth(1)
        .filter(|w| !w.is_empty())
}

/// Noms des fonctions de test non ignorées. Les attributs qui précèdent
/// une fonction sont lus en entier, même écrits sur plusieurs lignes ; les
/// commentaires et lignes vides entre eux sont admis.
pub fn test_fn_names(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    // Attributs complets en attente (espaces retirés), attribut en cours.
    let mut pending: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut depth = 0;
    for raw in source.lines() {
        let line = raw.trim();
        if depth > 0 {
            current.push_str(line);
            depth += bracket_delta(line);
            if depth <= 0 {
                pending.push(current.split_whitespace().collect());
                current.clear();
            }
            continue;
        }
        if line.starts_with("#[") {
            depth = bracket_delta(line);
            if depth <= 0 {
                pending.push(line.split_whitespace().collect());
            } else {
                current.push_str(line);
            }
            continue;
        }
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if let Some(name) = declared_fn(line)
            && pending.iter().any(|a| is_test_attribute(a))
            && !pending.iter().any(|a| is_ignore_attribute(a))
        {
            out.insert(name.to_owned());
        }
        pending.clear();
    }
    out
}

/// Évalue les lignes contre les tests trouvés.
pub fn evaluate(
    rows: &[FailureMode],
    tests: &BTreeSet<String>,
    delivered: &BTreeSet<u8>,
) -> Outcome {
    let mut out = Outcome::default();
    for row in rows {
        let needle = row.id.to_lowercase().replace('-', "_");
        let found: Vec<String> = tests
            .iter()
            .filter(|n| n.contains(&needle))
            .cloned()
            .collect();
        if found.is_empty() && delivered.contains(&row.milestone) {
            out.violations.push(Violation::new(
                "ENF-TST-008",
                format!(
                    "{} (jalon {} livré) : aucun test d'intégration ou e2e nommé `{needle}_*`",
                    row.id, row.milestone
                ),
            ));
        }
        out.rows.push((row.clone(), found));
    }
    out
}

/// Contrôle du dépôt avec les jalons livrés donnés.
///
/// # Errors
/// Lecture impossible, tableau introuvable.
pub fn run_with(root: &Path, delivered: &BTreeSet<u8>) -> Result<Outcome, ToolError> {
    let spec = root.join(SPEC);
    let text = std::fs::read_to_string(&spec)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", spec.display())))?;
    let rows = parse_section_1(&text)?;
    let mut files = Vec::new();
    for dir in ["crates", "tests"] {
        walk(&root.join(dir), "rs", &mut files, &["target", "src"])?;
    }
    let mut tests = BTreeSet::new();
    for f in &files {
        let rel = f
            .strip_prefix(root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        if is_integration_test_path(&rel) {
            let source = std::fs::read_to_string(f)
                .map_err(|e| ToolError(format!("lecture de {} : {e}", f.display())))?;
            tests.extend(test_fn_names(&source));
        }
    }
    Ok(evaluate(&rows, &tests, delivered))
}

/// Contrôle du dépôt avec les jalons de `docs/milestones.toml`.
///
/// # Errors
/// Voir [`run_with`] ; `docs/milestones.toml` illisible.
pub fn run(root: &Path) -> Result<Outcome, ToolError> {
    let path = root.join("docs").join("milestones.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", path.display())))?;
    run_with(root, &parse_milestones(&text)?)
}

/// Résumé lisible : une ligne par mode de défaillance.
pub fn render(outcome: &Outcome) -> String {
    let mut by_id: BTreeMap<&str, String> = BTreeMap::new();
    for (row, found) in &outcome.rows {
        let tests = if found.is_empty() {
            "aucun test".to_owned()
        } else {
            found.join(", ")
        };
        by_id.insert(
            &row.id,
            format!("{} (J{}) : {tests}", row.id, row.milestone),
        );
    }
    by_id.into_values().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "\
# 10

## 1. Modes de défaillance

| ID | Niv. | Défaillance | Détection | Comportement | Critère | J |
|---|---|---|---|---|---|---|
| ENF-RES-001 | DOIT | Réseau | a | b | [test] T. | 2 |
| ENF-RES-002 | DOIT | Jeton | a | b | [test] T. | 1 |

## 2. Journaux

| ID | Niv. | Exigence | Critère | J |
|---|---|---|---|---|
| ENF-OBS-001 | DOIT | Appels. | [test] T. | 1 |
";

    #[test]
    fn enf_tst_008_parses_section_1_rows_only() {
        let rows = parse_section_1(MD).unwrap();
        assert_eq!(
            rows,
            [
                FailureMode {
                    id: "ENF-RES-001".to_owned(),
                    milestone: 2
                },
                FailureMode {
                    id: "ENF-RES-002".to_owned(),
                    milestone: 1
                },
            ]
        );
        assert!(parse_section_1("# 10\n\n## 2. Autre\n").is_err());
        assert!(parse_section_1("## 1. Vide\n\ntexte\n").is_err());
        assert!(parse_section_1("## 1. X\n| ENF-RES-009 | DOIT | a | deux |\n").is_err());
    }

    #[test]
    fn enf_tst_008_only_test_functions_in_integration_files_count() {
        let src = "\
#[test]
fn enf_res_002_a() {}

#[tokio::test(flavor = \"multi_thread\")]
/// Doc.
async fn enf_res_008_b() {}

fn enf_res_010_helper_not_a_test() {}
";
        let names = test_fn_names(src);
        assert_eq!(
            names,
            ["enf_res_002_a".to_owned(), "enf_res_008_b".to_owned()].into()
        );
        assert!(is_integration_test_path("crates/auth/tests/tokens.rs"));
        assert!(is_integration_test_path("crates/cli/tests/support/mod.rs"));
        assert!(is_integration_test_path("tests/e2e/main.rs"));
        assert!(!is_integration_test_path("crates/auth/src/service.rs"));
        assert!(!is_integration_test_path("xtask/src/arch.rs"));
    }

    #[test]
    fn enf_tst_008_ignored_tests_do_not_count_and_multiline_attributes_do() {
        let src = "#[test]
#[ignore = \"vrai coffre, CI seulement\"]
fn enf_res_008_ignored() {}

#[ignore]
#[tokio::test]
async fn enf_res_002_ignored_before() {}

#[cfg_attr(not(windows), ignore)]
#[test]
fn enf_res_005_conditionally_ignored() {}

#[tokio::test(
    flavor = \"multi_thread\",
    worker_threads = 2
)]
/// Doc.
// Commentaire.
async fn enf_res_010_multiline() {}

#[test]
fn enf_res_003_plain() {}
";
        let names = test_fn_names(src);
        assert_eq!(
            names,
            [
                "enf_res_003_plain".to_owned(),
                "enf_res_010_multiline".to_owned()
            ]
            .into()
        );
    }

    #[test]
    fn enf_tst_008_missing_test_fails_only_once_the_row_milestone_is_delivered() {
        let rows = parse_section_1(MD).unwrap();
        let none = BTreeSet::new();
        assert!(
            evaluate(&rows, &none, &BTreeSet::new())
                .violations
                .is_empty()
        );
        let v = evaluate(&rows, &none, &[1].into()).violations;
        assert_eq!(v.len(), 1, "{v:#?}");
        assert!(v[0].detail.contains("ENF-RES-002"));
        assert_eq!(v[0].requirement, "ENF-TST-008");
        assert_eq!(evaluate(&rows, &none, &[1, 2].into()).violations.len(), 2);
        let tests = ["enf_res_002_refresh_rejected".to_owned()].into();
        let out = evaluate(&rows, &tests, &[1].into());
        assert!(out.violations.is_empty(), "{:#?}", out.violations);
        assert!(render(&out).contains("ENF-RES-002 (J1) : enf_res_002_refresh_rejected"));
    }

    #[test]
    fn enf_tst_008_real_repository_covers_every_milestone_1_row() {
        let out = run_with(&crate::test_support::root(), &[1].into()).unwrap();
        assert!(out.violations.is_empty(), "{:#?}", out.violations);
        let ids: Vec<&str> = out
            .rows
            .iter()
            .filter(|(r, _)| r.milestone == 1)
            .map(|(r, _)| r.id.as_str())
            .collect();
        assert_eq!(ids, ["ENF-RES-002", "ENF-RES-008", "ENF-RES-010"]);
        assert!(out.rows.len() >= 11, "{}", out.rows.len());
    }
}
