//! Outils de vérification du dépôt collabview (`cargo xtask <commande>`).
//!
//! Choix (lot 1a) : un binaire `xtask` plutôt qu'un test d'intégration
//! dans une crate du produit. Les vérifications portent sur tout l'espace
//! de travail (graphe `cargo metadata`, manifestes, workflows, specs) ;
//! les placer dans une crate du produit lui donnerait une dépendance de
//! test qui n'a rien à voir avec son rôle. Le binaire sert aux jobs CI
//! (`# req:`), et ses tests unitaires, nommés par exigence, exécutent les
//! mêmes vérifications sur le vrai dépôt et sur des cas fautifs construits
//! (preuve que chaque vérification sait échouer).
//!
//! Commandes :
//! - `check-arch` : ENF-ARC-001 à 005, ENF-ERR-001, ENF-QUA-005,
//!   ENF-TST-004 (chemins injectés), EXF-AUTH-005 (part du jalon 1 : ni
//!   crate de webview dans la CLI, ni lancement de programme non listé) ;
//! - `check-workflows` : ENF-SUP-003, ENF-SUP-005 ;
//! - `traceability [--out <fichier>]` : ENF-TST-002 ;
//! - `check-failure-tests` : ENF-TST-008 (un test d'intégration ou e2e par
//!   ligne de 10 §1, au jalon de la ligne) ;
//! - `contract-drift --fetched <dossier>` : EXF-COL-005 (tâche CI
//!   hebdomadaire, documents de découverte téléchargés dans `<dossier>`).

#![forbid(unsafe_code)]

mod arch;
mod contract_drift;
mod failure_tests;
mod lints;
mod manifest;
mod metadata;
mod traceability;
mod workflows;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Une règle enfreinte, avec l'exigence concernée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Identifiant de l'exigence (ex. `ENF-ARC-001`).
    pub requirement: &'static str,
    /// Description lisible de l'écart.
    pub detail: String,
}

impl Violation {
    fn new(requirement: &'static str, detail: impl Into<String>) -> Self {
        Self {
            requirement,
            detail: detail.into(),
        }
    }
}

/// Erreur d'exécution d'un outil (distincte d'une violation de règle).
#[derive(Debug)]
pub struct ToolError(pub String);

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Racine du dépôt : parent du dossier de `xtask`.
fn repo_root() -> Result<PathBuf, ToolError> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| ToolError("racine du dépôt introuvable".to_owned()))
}

fn report(violations: &[Violation]) -> ExitCode {
    if violations.is_empty() {
        println!("OK : aucune violation.");
        return ExitCode::SUCCESS;
    }
    for v in violations {
        eprintln!("[{}] {}", v.requirement, v.detail);
    }
    eprintln!("{} violation(s).", violations.len());
    ExitCode::FAILURE
}

fn run(args: &[String]) -> Result<ExitCode, ToolError> {
    let root = repo_root()?;
    match args.first().map(String::as_str) {
        Some("check-arch") => {
            let graph = metadata::load(&root)?;
            let mut violations = arch::check(&graph);
            violations.extend(manifest::check_workspace(&root, &graph)?);
            violations.extend(lints::check_workspace(&root, &graph)?);
            Ok(report(&violations))
        }
        Some("check-workflows") => Ok(report(&workflows::check_dir(
            &root.join(".github").join("workflows"),
        )?)),
        Some("traceability") => {
            let out = match (args.get(1).map(String::as_str), args.get(2)) {
                (Some("--out"), Some(path)) => Some(PathBuf::from(path)),
                (None, None) => None,
                _ => {
                    return Err(ToolError(
                        "usage : traceability [--out <fichier>]".to_owned(),
                    ));
                }
            };
            let result = traceability::run(&root)?;
            let markdown = traceability::render(&result);
            match out {
                Some(path) => std::fs::write(&path, markdown)
                    .map_err(|e| ToolError(format!("écriture de {} : {e}", path.display())))?,
                None => println!("{markdown}"),
            }
            Ok(report(&result.violations))
        }
        Some("check-failure-tests") => {
            let outcome = failure_tests::run(&root)?;
            println!("{}", failure_tests::render(&outcome));
            Ok(report(&outcome.violations))
        }
        Some("contract-drift") => match (args.get(1).map(String::as_str), args.get(2)) {
            (Some("--fetched"), Some(dir)) => Ok(report(&contract_drift::run(
                &root,
                &PathBuf::from(dir),
            )?)),
            _ => Err(ToolError(
                "usage : contract-drift --fetched <dossier>".to_owned(),
            )),
        },
        _ => Err(ToolError(
            "usage : cargo xtask <check-arch | check-workflows | check-failure-tests | traceability [--out <fichier>] | contract-drift --fetched <dossier>>"
                .to_owned(),
        )),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("xtask : {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;

    /// Racine du vrai dépôt, pour les tests qui vérifient l'état réel.
    pub fn root() -> PathBuf {
        super::repo_root().unwrap()
    }
}
