//! ENF-ERR-001 (lints `clippy` contre les erreurs avalées) et ENF-QUA-005
//! (`#![forbid(unsafe_code)]` partout, aucun `unsafe` hors liste).

use std::path::{Path, PathBuf};

use crate::metadata::Graph;
use crate::{ToolError, Violation};

/// ENF-ERR-001 : lints `clippy` exigés en `deny` (ou `forbid`).
pub const REQUIRED_CLIPPY_DENY: &[&str] =
    &["unwrap_used", "expect_used", "let_underscore_must_use"];

/// ENF-QUA-005 : fichiers autorisés à contenir `unsafe` (justification
/// écrite par ADR). Vide : aucune exception à ce jour.
pub const UNSAFE_ALLOWLIST: &[&str] = &[];

/// Vérifie la table `[workspace.lints]` du manifeste racine.
pub fn check_root_lints(root_manifest: &str) -> Vec<Violation> {
    let table: toml::Table = match root_manifest.parse() {
        Ok(t) => t,
        Err(e) => {
            return vec![Violation::new(
                "ENF-ERR-001",
                format!("Cargo.toml illisible : {e}"),
            )];
        }
    };
    let lints = table.get("workspace").and_then(|w| w.get("lints"));
    let level = |group: &str, name: &str| -> Option<String> {
        lints
            .and_then(|l| l.get(group))
            .and_then(|g| g.get(name))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.get("level").and_then(|l| l.as_str()).map(str::to_owned))
            })
    };
    let strict = |l: &Option<String>| matches!(l.as_deref(), Some("deny" | "forbid"));
    let mut out = Vec::new();
    for name in REQUIRED_CLIPPY_DENY {
        let l = level("clippy", name);
        if !strict(&l) {
            out.push(Violation::new(
                "ENF-ERR-001",
                format!("[workspace.lints.clippy] {name} doit valoir \"deny\" (trouvé : {l:?})"),
            ));
        }
    }
    let unsafe_level = level("rust", "unsafe_code");
    if unsafe_level.as_deref() != Some("forbid") {
        out.push(Violation::new(
            "ENF-QUA-005",
            format!("[workspace.lints.rust] unsafe_code doit valoir \"forbid\" (trouvé : {unsafe_level:?})"),
        ));
    }
    out
}

/// Vérifie qu'un manifeste de membre hérite des lints (`[lints] workspace = true`).
pub fn check_member_inherits(file: &str, manifest: &str) -> Vec<Violation> {
    let table = match manifest.parse::<toml::Table>() {
        Ok(t) => t,
        Err(e) => {
            return vec![Violation::new(
                "ENF-ERR-001",
                format!("{file} : manifeste illisible : {e}"),
            )];
        }
    };
    let inherits = table
        .get("lints")
        .and_then(|l| l.get("workspace"))
        .and_then(toml::Value::as_bool)
        == Some(true);
    if inherits {
        Vec::new()
    } else {
        vec![Violation::new(
            "ENF-ERR-001",
            format!(
                "{file} : `[lints] workspace = true` absent (lints de l'espace de travail non hérités)"
            ),
        )]
    }
}

/// Vérifie une racine de crate (`lib.rs`, `main.rs`, `src/bin/*.rs`).
pub fn check_crate_root(file: &str, source: &str) -> Vec<Violation> {
    let present = source
        .lines()
        .any(|l| l.trim().replace(' ', "") == "#![forbid(unsafe_code)]");
    if present {
        Vec::new()
    } else {
        vec![Violation::new(
            "ENF-QUA-005",
            format!("{file} : `#![forbid(unsafe_code)]` absent"),
        )]
    }
}

/// Mots qui, après `unsafe`, en font un usage (bloc, fonction, impl, trait, extern).
const UNSAFE_FOLLOWERS: &[&str] = &["{", "fn", "impl", "trait", "extern"];

/// Cherche un usage du mot-clé `unsafe` (bloc, fonction, impl, trait, extern).
/// Les commentaires de ligne sont ignorés ; un identifiant qui contient
/// `unsafe` (ex. `unsafe_code`) n'est pas un usage.
pub fn find_unsafe(file: &str, source: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    for (n, raw) in source.lines().enumerate() {
        let code = raw.split("//").next().unwrap_or("");
        let mut rest = code;
        while let Some(pos) = rest.find("unsafe") {
            let before = rest[..pos].chars().next_back();
            let after = &rest[pos + "unsafe".len()..];
            let word_start = !before.is_some_and(|c| c.is_alphanumeric() || c == '_');
            let next = after.trim_start();
            let separated = after.starts_with(char::is_whitespace) || next.starts_with('{');
            if word_start && separated && UNSAFE_FOLLOWERS.iter().any(|w| next.starts_with(w)) {
                out.push(Violation::new(
                    "ENF-QUA-005",
                    format!(
                        "{file}:{} : usage de `unsafe` hors liste (ADR requise)",
                        n + 1
                    ),
                ));
                break;
            }
            rest = after;
        }
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ToolError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| ToolError(format!("lecture de {} : {e}", dir.display())))?;
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            if name != "target" && name != ".git" {
                rust_files(&path, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<String, ToolError> {
    std::fs::read_to_string(path)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", path.display())))
}

/// Vérifie tout l'espace de travail.
pub fn check_workspace(root: &Path, graph: &Graph) -> Result<Vec<Violation>, ToolError> {
    let mut out = check_root_lints(&read(&root.join("Cargo.toml"))?);
    for member in graph.members() {
        let manifest = &member.manifest_path;
        out.extend(check_member_inherits(
            &manifest.display().to_string(),
            &read(manifest)?,
        ));
        let dir = manifest
            .parent()
            .ok_or_else(|| ToolError(format!("dossier de {} introuvable", manifest.display())))?;
        let src = dir.join("src");
        let mut roots = vec![src.join("lib.rs"), src.join("main.rs")];
        let bin = src.join("bin");
        if bin.is_dir() {
            let mut bins = Vec::new();
            rust_files(&bin, &mut bins)?;
            roots.extend(bins);
        }
        for r in roots.iter().filter(|p| p.is_file()) {
            out.extend(check_crate_root(&r.display().to_string(), &read(r)?));
        }
        let mut files = Vec::new();
        rust_files(dir, &mut files)?;
        for f in files {
            let rel = f
                .strip_prefix(root)
                .unwrap_or(&f)
                .to_string_lossy()
                .replace('\\', "/");
            let source = read(&f)?;
            if !UNSAFE_ALLOWLIST.contains(&rel.as_str()) {
                out.extend(find_unsafe(&rel, &source));
            }
            if !PATH_DISCOVERY_ALLOWED.contains(&member.name.as_str()) {
                out.extend(find_path_discovery(&rel, &source));
            }
            if !NOT_SHIPPED.contains(&member.name.as_str()) && f.starts_with(&src) {
                out.extend(find_process_launch(&rel, &source));
            }
        }
    }
    Ok(out)
}

/// ENF-TST-004 : seules les racines de composition découvrent les dossiers
/// de l'OS et lisent l'environnement ; partout ailleurs (tests compris), les
/// dossiers sont injectés par paramètre de construction. `xtask` est un
/// outil de développement (il lit `CARGO`).
pub const PATH_DISCOVERY_ALLOWED: &[&str] = &["collabview-cli", "collabview-app", "xtask"];

/// Appels qui découvrent un dossier réel de l'utilisateur ou lisent
/// l'environnement du processus.
const PATH_DISCOVERY_PATTERNS: &[&str] = &[
    "env::var(",
    "env::vars(",
    "env::var_os(",
    "env::vars_os(",
    "home_dir(",
    "ProjectDirs",
    "BaseDirs",
    "UserDirs",
    "dirs::",
];

/// Crates jamais livrées : outils et doublures de test.
pub const NOT_SHIPPED: &[&str] = &["collabview-testkit", "xtask"];

/// EXF-AUTH-005 (part du jalon 1) : moyens de lancer un programme, d'ouvrir
/// une URL ou une webview depuis le code livré.
const PROCESS_LAUNCH_PATTERNS: &[&str] = &[
    "Command::new(",
    "ShellExecute",
    "webbrowser::",
    "open::that",
    "tauri_plugin_opener",
    "tauri_plugin_shell",
    "WebviewWindowBuilder",
];

/// Lancements admis dans le code livré : (fichier, ligne de code exacte).
/// - Le contrôle des ACL lance Windows PowerShell (ENF-SEC-005).
/// - L'application (jalon 2) : une seule fenêtre, sur l'interface embarquée
///   (`WebviewWindowBuilder`, ENF-UIS-004) ; l'ouverture d'URL passe par le
///   plugin opener, vers le navigateur du système, seulement depuis la
///   commande `open_external` à énuméré fermé (EXF-IPC-005). Aucune webview
///   ne s'ouvre vers Google (EXF-AUTH-005 : connexion dans le navigateur).
pub const PROCESS_LAUNCH_ALLOWED: &[(&str, &str)] = &[
    (
        "crates/engine/src/fs.rs",
        "let out = std::process::Command::new(\"powershell\")",
    ),
    // Import des types de la fenêtre principale.
    (
        "crates/app/src/lib.rs",
        "use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};",
    ),
    // L'unique fenêtre : `WebviewUrl::App("index.html")`.
    (
        "crates/app/src/lib.rs",
        "WebviewWindowBuilder::new(app, MAIN_WINDOW, url)",
    ),
    // Enregistrement du plugin, sans interception des liens par le JS.
    (
        "crates/app/src/lib.rs",
        "tauri_plugin_opener::Builder::new()",
    ),
    // `TauriOpener` : implémentation de `SystemOpener` (open_external,
    // reveal_artifact_dir).
    (
        "crates/app/src/commands.rs",
        "use tauri_plugin_opener::OpenerExt;",
    ),
    // Test `cfg(test)`, jamais livré : le binaire de test se relance lui-même
    // pour être tué au milieu d'une migration (EXF-DAT-010, décidé le
    // 2026-12-11). La migration lente n'existe qu'en `cfg(test)`, d'où
    // l'emplacement sous `src/`.
    (
        "crates/store/src/db.rs",
        "let mut child = std::process::Command::new(std::env::current_exe().unwrap())",
    ),
];

/// Cherche un lancement de programme, une ouverture d'URL ou de webview
/// hors de [`PROCESS_LAUNCH_ALLOWED`] (commentaires de ligne ignorés).
pub fn find_process_launch(file: &str, source: &str) -> Vec<Violation> {
    source
        .lines()
        .enumerate()
        .filter_map(|(n, raw)| {
            let code = raw.split("//").next().unwrap_or("").trim();
            let pattern = PROCESS_LAUNCH_PATTERNS.iter().find(|p| code.contains(*p))?;
            if PROCESS_LAUNCH_ALLOWED.contains(&(file, code)) {
                return None;
            }
            Some(Violation::new(
                "EXF-AUTH-005",
                format!(
                    "{file}:{} : `{pattern}` dans le code livré (la connexion affiche l'URL pour le navigateur du système ; lancement à justifier dans PROCESS_LAUNCH_ALLOWED)",
                    n + 1
                ),
            ))
        })
        .collect()
}

/// Cherche une découverte de dossier ou une lecture d'environnement
/// (commentaires de ligne ignorés).
pub fn find_path_discovery(file: &str, source: &str) -> Vec<Violation> {
    source
        .lines()
        .enumerate()
        .filter_map(|(n, raw)| {
            let code = raw.split("//").next().unwrap_or("");
            PATH_DISCOVERY_PATTERNS
                .iter()
                .find(|p| code.contains(*p))
                .map(|p| {
                    Violation::new(
                        "ENF-TST-004",
                        format!(
                            "{file}:{} : `{p}` hors racine de composition (dossiers à injecter)",
                            n + 1
                        ),
                    )
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata;

    #[test]
    fn enf_err_001_real_workspace_denies_swallowed_errors() {
        let root = crate::test_support::root();
        let graph = metadata::load(&root).unwrap();
        let v: Vec<_> = check_workspace(&root, &graph)
            .unwrap()
            .into_iter()
            .filter(|v| v.requirement == "ENF-ERR-001")
            .collect();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_err_001_missing_or_weakened_lint_is_detected() {
        let good = "[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n[workspace.lints.clippy]\nunwrap_used = \"deny\"\nexpect_used = \"forbid\"\nlet_underscore_must_use = \"deny\"\n";
        assert!(
            check_root_lints(good).is_empty(),
            "{:#?}",
            check_root_lints(good)
        );
        let weakened = good.replace("expect_used = \"forbid\"", "expect_used = \"warn\"");
        assert_eq!(check_root_lints(&weakened).len(), 1);
        let missing = good.replace("let_underscore_must_use = \"deny\"\n", "");
        assert_eq!(check_root_lints(&missing).len(), 1);
        assert_eq!(check_root_lints("[package]\nname = \"x\"\n").len(), 4);

        let member_ok = "[package]\nname = \"x\"\n\n[lints]\nworkspace = true\n";
        assert!(check_member_inherits("m", member_ok).is_empty());
        let v = check_member_inherits("m", "[package]\nname = \"x\"\n");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].requirement, "ENF-ERR-001");
    }

    #[test]
    fn enf_qua_005_real_crates_forbid_unsafe() {
        let root = crate::test_support::root();
        let graph = metadata::load(&root).unwrap();
        let v: Vec<_> = check_workspace(&root, &graph)
            .unwrap()
            .into_iter()
            .filter(|v| v.requirement == "ENF-QUA-005")
            .collect();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn exf_auth_005_real_shipped_code_opens_no_browser_nor_webview() {
        let root = crate::test_support::root();
        let graph = metadata::load(&root).unwrap();
        let v: Vec<_> = check_workspace(&root, &graph)
            .unwrap()
            .into_iter()
            .filter(|v| v.requirement == "EXF-AUTH-005")
            .collect();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn exf_auth_005_process_launch_or_url_opening_is_detected() {
        for code in [
            "std::process::Command::new(\"cmd\").args([\"/C\", \"start\", url]);",
            "webbrowser::open(url)?;",
            "open::that(url)?;",
            "let w = tauri::WebviewWindowBuilder::new(app, \"login\", url);",
            "app.shell().open(url, None); use tauri_plugin_shell::ShellExt;",
        ] {
            let v = find_process_launch("crates/cli/src/main.rs", code);
            assert_eq!(v.len(), 1, "{code}");
            assert_eq!(v[0].requirement, "EXF-AUTH-005");
        }
        // Le lancement admis l'est seulement dans son fichier.
        let allowed = "    let out = std::process::Command::new(\"powershell\")";
        assert!(find_process_launch("crates/engine/src/fs.rs", allowed).is_empty());
        assert_eq!(
            find_process_launch("crates/cli/src/main.rs", allowed).len(),
            1
        );
        assert!(find_process_launch("f.rs", "// Command::new(\"x\") en commentaire").is_empty());
    }

    #[test]
    fn exf_auth_005_app_window_and_opener_are_allowed_only_on_their_exact_lines() {
        for (file, code) in &PROCESS_LAUNCH_ALLOWED[1..] {
            assert!(find_process_launch(file, code).is_empty(), "{file}: {code}");
            // Hors de l'application : refusé.
            assert_eq!(
                find_process_launch("crates/cli/src/main.rs", code).len(),
                1,
                "{code}"
            );
        }
        // Une seconde fenêtre, même dans l'application, est refusée.
        for code in [
            "let w = WebviewWindowBuilder::new(app, \"login\", WebviewUrl::External(url));",
            "tauri::WebviewWindowBuilder::new(app, MAIN_WINDOW, url)",
            "app.opener().open_url(url, None::<&str>); use tauri_plugin_opener::OpenerExt as _;",
        ] {
            assert_eq!(
                find_process_launch("crates/app/src/lib.rs", code).len(),
                1,
                "{code}"
            );
        }
    }

    #[test]
    fn enf_tst_004_real_crates_receive_paths_by_injection() {
        let root = crate::test_support::root();
        let graph = metadata::load(&root).unwrap();
        let v: Vec<_> = check_workspace(&root, &graph)
            .unwrap()
            .into_iter()
            .filter(|v| v.requirement == "ENF-TST-004")
            .collect();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_tst_004_real_path_discovery_is_detected() {
        for code in [
            "let home = std::env::var(\"HOME\");",
            "let d = directories::ProjectDirs::from(\"\", \"\", \"collabview\");",
            "let h = std::env::home_dir();",
            "for (k, v) in std::env::vars() {}",
        ] {
            let v = find_path_discovery("f.rs", code);
            assert_eq!(v.len(), 1, "{code}");
            assert_eq!(v[0].requirement, "ENF-TST-004");
        }
        assert!(find_path_discovery("f.rs", "/// en production : std::env::vars()").is_empty());
        assert!(
            find_path_discovery("f.rs", "let p = dir.path().join(\"config.toml\");").is_empty()
        );
    }

    #[test]
    fn enf_qua_005_unsafe_usage_and_missing_attribute_are_detected() {
        let kw = "unsafe";
        assert!(check_crate_root("lib.rs", "//! Doc.\n\n#![forbid(unsafe_code)]\n").is_empty());
        assert_eq!(
            check_crate_root("lib.rs", "//! Doc.\npub fn f() {}\n").len(),
            1
        );
        assert_eq!(
            check_crate_root("lib.rs", "// #![forbid(unsafe_code)]\n").len(),
            1
        );

        for code in [
            format!("fn f() {{ {kw} {{ g() }} }}"),
            format!("pub {kw} fn f() {{}}"),
            format!("{kw} impl Send for X {{}}"),
            format!("{kw} extern \"C\" {{}}"),
            format!("pub {kw} trait T {{}}"),
        ] {
            assert_eq!(find_unsafe("f.rs", &code).len(), 1, "{code}");
        }
        // Mentions sans usage : commentaires, attribut forbid, identifiants.
        for code in [
            "#![forbid(unsafe_code)]".to_owned(),
            format!("// pas de {kw} {{ ici }}"),
            "let unsafe_count = 0;".to_owned(),
            format!("/// doc : {kw} fn interdit"),
        ] {
            assert!(find_unsafe("f.rs", &code).is_empty(), "{code}");
        }
    }
}
