//! ENF-ARC-004 : un commentaire au-dessus de chaque dépendance, dans
//! chaque `Cargo.toml` de l'espace de travail (pratique LockNote).
//!
//! Le script vérifie la présence du commentaire ; la désactivation des
//! fonctionnalités par défaut et la pertinence de la justification relèvent
//! de la revue (critère `[revue]` de ENF-ARC-004).

use std::path::Path;

use crate::metadata::Graph;
use crate::{ToolError, Violation};

/// Vérifie un manifeste ; `file` sert aux messages.
pub fn check_text(file: &str, text: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut in_deps = false;
    let mut previous: Option<&str> = None;
    // Profondeur de crochets/accolades ouverts : une valeur sur plusieurs
    // lignes (liste de fonctionnalités) n'est pas une nouvelle dépendance.
    let mut depth: i32 = 0;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if depth > 0 {
            depth += bracket_delta(line);
            previous = Some(line);
            continue;
        }
        if line.starts_with('[') && !line.starts_with("[[") {
            let header = line
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or("")
                .trim();
            in_deps = is_dependency_section(header);
            // `[dependencies.nom]` : la table elle-même est la dépendance.
            if let Some(dep) = dependency_table_name(header) {
                if !previous.is_some_and(|p| p.starts_with('#')) {
                    out.push(missing(file, n + 1, dep));
                }
                in_deps = false;
            }
        } else if in_deps && !line.is_empty() && !line.starts_with('#') {
            let name = line.split(['=', '.']).next().unwrap_or("").trim();
            if !previous.is_some_and(|p| p.starts_with('#')) {
                out.push(missing(file, n + 1, name));
            }
            depth += bracket_delta(line);
        }
        previous = Some(line);
    }
    out
}

fn missing(file: &str, line: usize, dep: &str) -> Violation {
    Violation::new(
        "ENF-ARC-004",
        format!("{file}:{line} : dépendance « {dep} » sans commentaire juste au-dessus"),
    )
}

/// Variation de profondeur des crochets et accolades, hors chaînes.
fn bracket_delta(line: &str) -> i32 {
    let mut delta = 0;
    let mut in_string = false;
    for c in line.chars() {
        match c {
            '"' => in_string = !in_string,
            '#' if !in_string => break,
            '[' | '{' if !in_string => delta += 1,
            ']' | '}' if !in_string => delta -= 1,
            _ => {}
        }
    }
    delta
}

/// `dependencies`, `dev-dependencies`, `build-dependencies`,
/// `workspace.dependencies`, `target.'cfg(..)'.dependencies`…
fn is_dependency_section(header: &str) -> bool {
    header.ends_with("dependencies")
}

/// Nom de la dépendance d'un en-tête `[<section dépendances>.nom]`.
fn dependency_table_name(header: &str) -> Option<&str> {
    let (section, name) = header.rsplit_once('.')?;
    (is_dependency_section(section) && !name.contains('\'')).then_some(name)
}

/// Vérifie le manifeste racine et celui de chaque membre.
pub fn check_workspace(root: &Path, graph: &Graph) -> Result<Vec<Violation>, ToolError> {
    let mut paths = vec![root.join("Cargo.toml")];
    paths.extend(graph.members().map(|p| p.manifest_path.clone()));
    let mut out = Vec::new();
    for path in paths {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| ToolError(format!("lecture de {} : {e}", path.display())))?;
        out.extend(check_text(&path.display().to_string(), &text));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata;

    #[test]
    fn enf_arc_004_real_manifests_comment_every_dependency() {
        let root = crate::test_support::root();
        let graph = metadata::load(&root).unwrap();
        let v = check_workspace(&root, &graph).unwrap();
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_arc_004_uncommented_dependency_is_detected() {
        let good = r#"
[package]
name = "x"

[dependencies]
# Pourquoi serde.
serde = { version = "1", default-features = false, features = [
    "derive",
    "std",
] }
# Pourquoi toml.
toml.workspace = true

[target.'cfg(windows)'.dependencies]
# Pourquoi windows.
windows = "0.62"

# Pourquoi la table.
[dev-dependencies.proptest]
version = "1"
"#;
        assert!(
            check_text("good", good).is_empty(),
            "{:#?}",
            check_text("good", good)
        );

        let cases = [
            "[dependencies]\nserde = \"1\"\n",
            "[dependencies]\n# Commentaire.\nserde = \"1\"\ntoml = \"1\"\n",
            "[dependencies]\n# Commentaire.\n\nserde = \"1\"\n",
            "[workspace.dependencies]\nserde = \"1\"\n",
            "[build-dependencies]\ncc = \"1\"\n",
            "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
            "[package]\nname = \"x\"\n[dependencies.serde]\nversion = \"1\"\n",
        ];
        for text in cases {
            let v = check_text("bad", text);
            assert_eq!(v.len(), 1, "{text:?} → {v:#?}");
            assert_eq!(v[0].requirement, "ENF-ARC-004");
        }
    }
}
