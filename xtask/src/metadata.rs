//! Graphe de dépendances issu de `cargo metadata --format-version 1`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::ToolError;

/// Nature d'une arête de dépendance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DepKind {
    /// `[dependencies]`.
    Normal,
    /// `[dev-dependencies]`.
    Dev,
    /// `[build-dependencies]`.
    Build,
}

/// Dépendance déclarée par un paquet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dep {
    /// Nom du paquet dépendu.
    pub name: String,
    /// Nature.
    pub kind: DepKind,
}

/// Paquet du graphe.
#[derive(Debug, Clone)]
pub struct Package {
    /// Nom du paquet.
    pub name: String,
    /// Manifeste (`Cargo.toml`).
    pub manifest_path: PathBuf,
    /// Membre de l'espace de travail ?
    pub workspace_member: bool,
    /// Dépendances déclarées.
    pub deps: Vec<Dep>,
}

/// Graphe résolu.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    /// Paquets par nom (tous les paquets résolus, toutes plateformes).
    pub packages: BTreeMap<String, Package>,
    /// Arêtes résolues non-dev (normales et build) : nom → noms.
    pub resolved_runtime_edges: BTreeMap<String, BTreeSet<String>>,
}

impl Graph {
    /// Membres de l'espace de travail.
    pub fn members(&self) -> impl Iterator<Item = &Package> {
        self.packages.values().filter(|p| p.workspace_member)
    }

    /// Fermeture transitive des dépendances normales et de build d'un paquet.
    pub fn runtime_closure(&self, root: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack = vec![root.to_owned()];
        while let Some(name) = stack.pop() {
            if let Some(next) = self.resolved_runtime_edges.get(&name) {
                for n in next {
                    if seen.insert(n.clone()) {
                        stack.push(n.clone());
                    }
                }
            }
        }
        seen
    }
}

#[derive(Deserialize)]
struct RawMetadata {
    packages: Vec<RawPackage>,
    workspace_members: Vec<String>,
    resolve: Option<RawResolve>,
}

#[derive(Deserialize)]
struct RawPackage {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<RawDep>,
}

#[derive(Deserialize)]
struct RawDep {
    name: String,
    kind: Option<String>,
}

#[derive(Deserialize)]
struct RawResolve {
    nodes: Vec<RawNode>,
}

#[derive(Deserialize)]
struct RawNode {
    id: String,
    deps: Vec<RawNodeDep>,
}

#[derive(Deserialize)]
struct RawNodeDep {
    pkg: String,
    dep_kinds: Vec<RawDepKind>,
}

#[derive(Deserialize)]
struct RawDepKind {
    kind: Option<String>,
}

fn parse_kind(kind: Option<&str>) -> Result<DepKind, ToolError> {
    match kind {
        None => Ok(DepKind::Normal),
        Some("dev") => Ok(DepKind::Dev),
        Some("build") => Ok(DepKind::Build),
        Some(other) => Err(ToolError(format!(
            "nature de dépendance inconnue : {other}"
        ))),
    }
}

/// Analyse la sortie JSON de `cargo metadata`.
pub fn parse(json: &str) -> Result<Graph, ToolError> {
    let raw: RawMetadata = serde_json::from_str(json)
        .map_err(|e| ToolError(format!("sortie de cargo metadata illisible : {e}")))?;
    let members: BTreeSet<&str> = raw.workspace_members.iter().map(String::as_str).collect();
    let mut id_to_name = BTreeMap::new();
    let mut graph = Graph::default();
    for p in &raw.packages {
        id_to_name.insert(p.id.clone(), p.name.clone());
        let deps = p
            .dependencies
            .iter()
            .map(|d| {
                Ok(Dep {
                    name: d.name.clone(),
                    kind: parse_kind(d.kind.as_deref())?,
                })
            })
            .collect::<Result<Vec<_>, ToolError>>()?;
        graph.packages.insert(
            p.name.clone(),
            Package {
                name: p.name.clone(),
                manifest_path: p.manifest_path.clone(),
                workspace_member: members.contains(p.id.as_str()),
                deps,
            },
        );
    }
    let resolve = raw
        .resolve
        .ok_or_else(|| ToolError("cargo metadata sans graphe résolu".to_owned()))?;
    for node in resolve.nodes {
        let from = id_to_name
            .get(&node.id)
            .ok_or_else(|| ToolError(format!("paquet inconnu : {}", node.id)))?
            .clone();
        let entry = graph.resolved_runtime_edges.entry(from).or_default();
        for d in node.deps {
            let mut runtime = false;
            for k in &d.dep_kinds {
                if parse_kind(k.kind.as_deref())? != DepKind::Dev {
                    runtime = true;
                }
            }
            if runtime {
                let to = id_to_name
                    .get(&d.pkg)
                    .ok_or_else(|| ToolError(format!("paquet inconnu : {}", d.pkg)))?;
                entry.insert(to.clone());
            }
        }
    }
    Ok(graph)
}

/// Exécute `cargo metadata --format-version 1 --locked` sur le dépôt.
pub fn load(root: &Path) -> Result<Graph, ToolError> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .output()
        .map_err(|e| ToolError(format!("lancement de cargo metadata : {e}")))?;
    if !output.status.success() {
        return Err(ToolError(format!(
            "cargo metadata a échoué : {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let json = String::from_utf8(output.stdout)
        .map_err(|e| ToolError(format!("sortie de cargo metadata non UTF-8 : {e}")))?;
    parse(&json)
}
