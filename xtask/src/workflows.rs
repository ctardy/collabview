//! Lint des workflows GitHub Actions :
//! - ENF-SUP-005 : actions épinglées par empreinte de commit (40 caractères
//!   hexadécimaux), permissions par défaut `contents: read`, aucune
//!   permission `write`, jamais `pull_request_target` ;
//! - ENF-SUP-003 : commandes `cargo` qui résolvent des dépendances lancées
//!   en `--locked`, `Cargo.lock` versionné ; dépendances npm installées
//!   seulement par `npm ci --ignore-scripts`, `ui/package-lock.json`
//!   versionné.

use std::path::Path;

use crate::{ToolError, Violation};

/// Sous-commandes `cargo` qui doivent porter `--locked`.
pub const LOCKED_SUBCOMMANDS: &[&str] = &[
    "build", "check", "clippy", "test", "run", "tree", "install", "metadata", "doc",
];

/// Vérifie un workflow ; `file` sert aux messages.
pub fn check_text(file: &str, text: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut top_permissions_read = false;
    let lines: Vec<&str> = text.lines().collect();
    for (n, raw) in lines.iter().enumerate() {
        let at = |detail: String| format!("{file}:{} : {detail}", n + 1);
        let code = strip_comment(raw);
        let line = code.trim();
        if line.contains("pull_request_target") {
            out.push(Violation::new(
                "ENF-SUP-005",
                at("`pull_request_target` interdit".to_owned()),
            ));
        }
        if let Some(target) = line
            .strip_prefix("- uses:")
            .or_else(|| line.strip_prefix("uses:"))
        {
            let target = target.trim();
            if !target.starts_with("./") && !is_pinned(target) {
                out.push(Violation::new(
                    "ENF-SUP-005",
                    at(format!(
                        "action non épinglée par empreinte de commit : {target}"
                    )),
                ));
            }
        }
        if line.ends_with(": write") || line.contains("write-all") {
            out.push(Violation::new(
                "ENF-SUP-005",
                at(format!("permission en écriture : {line}")),
            ));
        }
        // Bloc `permissions:` de premier niveau : exactement `contents: read`.
        if *raw == "permissions:" {
            let block: Vec<&str> = lines[n + 1..]
                .iter()
                .take_while(|l| l.starts_with(' ') || l.is_empty())
                .map(|l| strip_comment(l).trim())
                .filter(|l| !l.is_empty())
                .collect();
            top_permissions_read = block == ["contents: read"];
        }
        out.extend(check_locked(line).map(|d| Violation::new("ENF-SUP-003", at(d))));
        out.extend(check_npm(line).map(|d| Violation::new("ENF-SUP-003", at(d))));
    }
    if !top_permissions_read {
        out.push(Violation::new(
            "ENF-SUP-005",
            format!(
                "{file} : bloc `permissions:` de premier niveau limité à `contents: read` absent"
            ),
        ));
    }
    out
}

/// Retire un commentaire YAML de fin de ligne (`# …`), hors guillemets.
fn strip_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (i, c) in line.char_indices() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double && (i == 0 || line[..i].ends_with(' ')) => {
                return &line[..i];
            }
            _ => {}
        }
    }
    line
}

/// `owner/repo[/chemin]@<40 caractères hexadécimaux>`.
fn is_pinned(target: &str) -> bool {
    target.rsplit_once('@').is_some_and(|(_, rev)| {
        rev.len() == 40
            && rev
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Une commande `cargo <sous-commande>` qui résout des dépendances sans `--locked`.
fn check_locked(line: &str) -> Option<String> {
    let mut words = line.split_whitespace().peekable();
    while let Some(w) = words.next() {
        if w != "cargo" {
            continue;
        }
        // `cargo +nightly test` : la chaîne d'outils précède la sous-commande.
        let mut sub = words.next()?;
        if sub.starts_with('+') {
            sub = words.next()?;
        }
        if LOCKED_SUBCOMMANDS.contains(&sub) && !line.contains("--locked") {
            return Some(format!("`cargo {sub}` sans `--locked`"));
        }
    }
    None
}

/// Sous-commandes npm qui installent ou modifient des dépendances.
const NPM_INSTALLING: &[&str] = &[
    "install",
    "i",
    "add",
    "isntall",
    "update",
    "up",
    "upgrade",
    "ci",
    "clean-install",
    "exec",
    "x",
];

/// Une commande `npm` (ou `npx`) qui installe hors de
/// `npm ci --ignore-scripts`.
fn check_npm(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    while let Some(w) = words.next() {
        if w == "npx" {
            return Some("`npx` interdit (installe à la volée) : passer par `npm run`".to_owned());
        }
        if w != "npm" {
            continue;
        }
        let sub = words.next()?;
        if !NPM_INSTALLING.contains(&sub) {
            continue;
        }
        if sub != "ci" {
            return Some(format!(
                "`npm {sub}` interdit : `npm ci --ignore-scripts` seulement"
            ));
        }
        if !line.contains("--ignore-scripts") {
            return Some("`npm ci` sans `--ignore-scripts`".to_owned());
        }
    }
    None
}

/// Vérifie tous les workflows du dossier et la présence de `Cargo.lock`.
pub fn check_dir(dir: &Path) -> Result<Vec<Violation>, ToolError> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", dir.display())))?;
    let mut count = 0;
    for entry in entries {
        let path = entry
            .map_err(|e| ToolError(format!("lecture de {} : {e}", dir.display())))?
            .path();
        if path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
            count += 1;
            let text = std::fs::read_to_string(&path)
                .map_err(|e| ToolError(format!("lecture de {} : {e}", path.display())))?;
            out.extend(check_text(&path.display().to_string(), &text));
        }
    }
    if count == 0 {
        out.push(Violation::new(
            "ENF-SUP-005",
            format!("aucun workflow dans {}", dir.display()),
        ));
    }
    let lock = dir
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("Cargo.lock"))
        .ok_or_else(|| ToolError("racine du dépôt introuvable".to_owned()))?;
    if !lock.is_file() {
        out.push(Violation::new(
            "ENF-SUP-003",
            format!("{} absent", lock.display()),
        ));
    }
    let npm_lock = lock.with_file_name("ui").join("package-lock.json");
    if !npm_lock.is_file() {
        out.push(Violation::new(
            "ENF-SUP-003",
            format!("{} absent", npm_lock.display()),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "3d3c42e5aac5ba805825da76410c181273ba90b1";

    fn good() -> String {
        format!(
            "name: CI\non:\n  push:\n  pull_request:\n\npermissions:\n  contents: read\n\njobs:\n  test:\n    runs-on: ubuntu-22.04\n    steps:\n      - uses: actions/checkout@{SHA} # v7.0.1\n      - run: cargo test --workspace --locked\n      - run: cargo fmt --all -- --check\n      - run: |\n          cargo clippy --workspace --all-targets --locked -- -D warnings\n"
        )
    }

    #[test]
    fn enf_sup_005_real_workflows_are_pinned_and_read_only() {
        let dir = crate::test_support::root()
            .join(".github")
            .join("workflows");
        let v: Vec<_> = check_dir(&dir)
            .unwrap()
            .into_iter()
            .filter(|v| v.requirement == "ENF-SUP-005")
            .collect();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_sup_005_unpinned_action_or_write_permission_is_detected() {
        assert!(
            check_text("good", &good()).is_empty(),
            "{:#?}",
            check_text("good", &good())
        );
        let cases = [
            good().replace(&format!("@{SHA}"), "@v7"),
            good().replace(&format!("@{SHA}"), "@3d3c42e"),
            good().replace("  contents: read\n", "  contents: write\n"),
            good().replace("permissions:\n  contents: read\n", ""),
            good().replace("  pull_request:\n", "  pull_request_target:\n"),
            good().replace(
                "    runs-on: ubuntu-22.04\n",
                "    runs-on: ubuntu-22.04\n    permissions: write-all\n",
            ),
        ];
        for text in cases {
            let v = check_text("bad", &text);
            assert!(!v.is_empty(), "défaut non détecté :\n{text}");
            assert!(v.iter().all(|x| x.requirement == "ENF-SUP-005"), "{v:#?}");
        }
    }

    #[test]
    fn enf_sup_003_real_ci_runs_locked_and_lockfile_is_present() {
        let dir = crate::test_support::root()
            .join(".github")
            .join("workflows");
        let v: Vec<_> = check_dir(&dir)
            .unwrap()
            .into_iter()
            .filter(|v| v.requirement == "ENF-SUP-003")
            .collect();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_sup_003_npm_ci_with_ignore_scripts_and_npm_run_are_accepted() {
        for cmd in [
            "npm ci --ignore-scripts",
            "npm run build",
            "npm test",
            "npm audit --audit-level=low",
        ] {
            let text = good().replace("cargo fmt --all -- --check", cmd);
            assert!(check_text("ok", &text).is_empty(), "{cmd}");
        }
    }

    #[test]
    fn enf_sup_003_unlocked_cargo_command_is_detected() {
        let cases = [
            good().replace("cargo test --workspace --locked", "cargo test --workspace"),
            good().replace(
                "cargo clippy --workspace --all-targets --locked",
                "cargo clippy --workspace --all-targets",
            ),
            good().replace(
                "cargo test --workspace --locked",
                "cargo install cargo-audit",
            ),
            good().replace("cargo fmt --all -- --check", "npm ci"),
            good().replace("cargo fmt --all -- --check", "npm install --ignore-scripts"),
            good().replace("cargo fmt --all -- --check", "npm i vite"),
            good().replace("cargo fmt --all -- --check", "npx vitest run"),
            good().replace("cargo fmt --all -- --check", "npm exec tsc"),
        ];
        for text in cases {
            let v = check_text("bad", &text);
            assert_eq!(v.len(), 1, "{text}\n→ {v:#?}");
            assert_eq!(v[0].requirement, "ENF-SUP-003");
        }
    }
}
