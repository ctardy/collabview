//! EXF-COL-005 : dérive du contrat Colab. Compare les documents de
//! découverte téléchargés par la tâche CI hebdomadaire
//! (`.github/workflows/contract-drift.yml`) à la copie épinglée
//! (`crates/colab-api/contract/`), et échoue avec le diff s'ils diffèrent.
//!
//! La comparaison porte sur le **contenu JSON** (l'ordre des clés varie
//! d'un téléchargement à l'autre, constaté le 2026-12-11). Le champ
//! `revision` (et `etag` s'il apparaît) est exclu de la comparaison : il est
//! signalé à part, sans échec, quand il change seul (choix signalé : une
//! nouvelle révision sans changement de contenu n'impose aucune mise à jour).

use std::path::Path;

use serde_json::Value;

use crate::{ToolError, Violation};

/// Documents épinglés, comparés sous le même nom dans le dossier téléchargé.
pub const PINNED_FILES: &[&str] = &["colaboratory-v1beta.json", "colaboratory-v1.json"];

/// Champs exclus de la comparaison de contenu.
const VOLATILE: &[&str] = &["revision", "etag"];

/// Résultat de la comparaison d'un document.
#[derive(Debug, Default)]
pub struct Drift {
    /// Lignes de diff (`~`, `+`, `-` puis le chemin JSON).
    pub diff: Vec<String>,
    /// Révision épinglée et révision publiée, si elles diffèrent.
    pub revision_change: Option<(String, String)>,
}

fn strip_volatile(mut v: Value) -> Value {
    if let Some(obj) = v.as_object_mut() {
        for k in VOLATILE {
            obj.remove(*k);
        }
    }
    v
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 120 {
        format!("{}…", s.chars().take(120).collect::<String>())
    } else {
        s
    }
}

fn diff_values(path: &str, pinned: &Value, fetched: &Value, out: &mut Vec<String>) {
    match (pinned, fetched) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, va) in a {
                let p = format!("{path}/{k}");
                match b.get(k) {
                    Some(vb) => diff_values(&p, va, vb, out),
                    None => out.push(format!("- {p} : {}", short(va))),
                }
            }
            for (k, vb) in b {
                if !a.contains_key(k) {
                    out.push(format!("+ {path}/{k} : {}", short(vb)));
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (va, vb)) in a.iter().zip(b).enumerate() {
                diff_values(&format!("{path}/{i}"), va, vb, out);
            }
        }
        _ if pinned != fetched => {
            out.push(format!("~ {path} : {} → {}", short(pinned), short(fetched)));
        }
        _ => {}
    }
}

/// Compare deux documents (texte JSON).
///
/// # Errors
/// JSON illisible.
pub fn compare(pinned: &str, fetched: &str) -> Result<Drift, String> {
    let a: Value = serde_json::from_str(pinned).map_err(|e| format!("copie épinglée : {e}"))?;
    let b: Value = serde_json::from_str(fetched).map_err(|e| format!("document publié : {e}"))?;
    let rev = |v: &Value| {
        v.get("revision")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let (ra, rb) = (rev(&a), rev(&b));
    let mut drift = Drift {
        revision_change: (ra != rb).then_some((ra, rb)),
        ..Drift::default()
    };
    diff_values("", &strip_volatile(a), &strip_volatile(b), &mut drift.diff);
    Ok(drift)
}

/// Compare chaque document épinglé à son homologue téléchargé dans `fetched_dir`.
///
/// # Errors
/// Fichier absent ou illisible.
pub fn run(root: &Path, fetched_dir: &Path) -> Result<Vec<Violation>, ToolError> {
    let pinned_dir = root.join("crates").join("colab-api").join("contract");
    let mut violations = Vec::new();
    for name in PINNED_FILES {
        let read = |p: &Path| {
            std::fs::read_to_string(p)
                .map_err(|e| ToolError(format!("lecture de {} : {e}", p.display())))
        };
        let pinned = read(&pinned_dir.join(name))?;
        let fetched = read(&fetched_dir.join(name))?;
        let drift = compare(&pinned, &fetched).map_err(|e| ToolError(format!("{name} : {e}")))?;
        if let Some((a, b)) = &drift.revision_change {
            println!("{name} : révision épinglée {a}, révision publiée {b}");
        }
        if drift.diff.is_empty() {
            println!("{name} : contenu identique à la copie épinglée");
        } else {
            violations.push(Violation::new(
                "EXF-COL-005",
                format!(
                    "{name} : le document publié diffère de la copie épinglée ({} écart(s)) :\n{}",
                    drift.diff.len(),
                    drift.diff.join("\n")
                ),
            ));
        }
    }
    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned(name: &str) -> String {
        std::fs::read_to_string(
            crate::test_support::root()
                .join("crates/colab-api/contract")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn exf_col_005_identical_content_in_another_key_order_is_not_a_drift() {
        for name in PINNED_FILES {
            let text = pinned(name);
            let v: Value = serde_json::from_str(&text).unwrap();
            // Réécriture compacte : même contenu, autre forme.
            let d = compare(&text, &v.to_string()).unwrap();
            assert!(d.diff.is_empty(), "{:?}", d.diff);
            assert!(d.revision_change.is_none());
        }
    }

    #[test]
    fn exf_col_005_modified_copy_fails_with_diff() {
        let text = pinned("colaboratory-v1beta.json");
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["schemas"]["Runtime"]["properties"]["state"] = serde_json::json!({"type": "string"});
        v["schemas"]["Key"]["properties"]["variant"]["enum"][1] = Value::from("VARIANT_QPU");
        v["schemas"]["ConnectionInfo"]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("expireTime");
        let d = compare(&text, &v.to_string()).unwrap();
        assert_eq!(d.diff.len(), 3, "{:#?}", d.diff);
        assert!(
            d.diff
                .iter()
                .any(|l| l.starts_with("+ /schemas/Runtime/properties/state"))
        );
        assert!(d.diff.iter().any(
            |l| l.starts_with("~ /schemas/Key/properties/variant/enum/1")
                && l.contains("VARIANT_QPU")
        ));
        assert!(
            d.diff
                .iter()
                .any(|l| l.starts_with("- /schemas/ConnectionInfo/properties/expireTime"))
        );
    }

    #[test]
    fn exf_col_005_revision_only_change_is_reported_not_failed() {
        let text = pinned("colaboratory-v1.json");
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["revision"] = Value::from("20270101");
        let d = compare(&text, &v.to_string()).unwrap();
        assert!(d.diff.is_empty());
        assert_eq!(
            d.revision_change,
            Some(("20261210".to_owned(), "20270101".to_owned()))
        );
    }

    #[test]
    fn exf_col_005_run_on_modified_directory_reports_violation() {
        let dir = std::env::temp_dir().join(format!("cv-drift-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in PINNED_FILES {
            std::fs::write(dir.join(name), pinned(name)).unwrap();
        }
        let root = crate::test_support::root();
        assert!(run(&root, &dir).unwrap().is_empty());
        std::fs::write(
            dir.join("colaboratory-v1.json"),
            "{\"revision\": \"20261210\"}",
        )
        .unwrap();
        let v = run(&root, &dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].requirement, "EXF-COL-005");
        assert!(v[0].detail.contains("- /resources"), "{}", v[0].detail);
    }
}
