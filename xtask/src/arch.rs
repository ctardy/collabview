//! ENF-ARC-001, 002, 003, 005 : règles du graphe de dépendances (02 §2).

use std::collections::BTreeSet;

use crate::Violation;
use crate::metadata::{DepKind, Graph};

/// Tableau 02 §2 : dépendances internes autorisées (normales et build).
/// `collabview-app` : « toutes » (jalon 2), sauf `collabview-testkit`, de
/// test uniquement. `xtask` est un outil de développement, jamais livré :
/// aucune dépendance interne.
pub const ALLOWED_INTERNAL: &[(&str, &[&str])] = &[
    ("collabview-core", &[]),
    ("collabview-engine", &["collabview-core"]),
    ("collabview-colab", &["collabview-core"]),
    ("collabview-auth", &["collabview-core"]),
    ("collabview-store", &["collabview-core"]),
    ("collabview-updater", &[]),
    (
        "collabview-cli",
        &[
            "collabview-core",
            "collabview-engine",
            "collabview-colab",
            "collabview-auth",
            "collabview-store",
            "collabview-updater",
        ],
    ),
    (
        "collabview-app",
        &[
            "collabview-core",
            "collabview-engine",
            "collabview-colab",
            "collabview-auth",
            "collabview-store",
            "collabview-updater",
        ],
    ),
    ("collabview-testkit", &["collabview-core"]),
    ("xtask", &[]),
];

/// EXF-AUTH-005 (jalon 2) : seule crate admise à dépendre d'une crate de
/// webview. Son unique fenêtre affiche l'interface embarquée ; la connexion
/// s'ouvre dans le navigateur du système.
pub const WEBVIEW_HOST: &str = "collabview-app";

/// `collabview-testkit` : « dépendance de test uniquement » (02 §2). Il est
/// admis en dev-dependency de toute crate, interdit ailleurs.
pub const TESTKIT: &str = "collabview-testkit";

/// ENF-ARC-002 : crates d'I/O interdites dans la fermeture de `collabview-core`.
pub const CORE_FORBIDDEN: &[&str] = &["tokio", "reqwest", "rusqlite", "keyring", "tauri"];

/// 02 §2 : seules dépendances externes directes admises dans `collabview-core`
/// (`zeroize` ajouté par décision du 2026-12-11).
pub const CORE_ALLOWED_DIRECT: &[&str] = &[
    "async-trait",
    "serde",
    "thiserror",
    "time",
    "uuid",
    "zeroize",
];

/// ENF-ARC-003 : adaptateurs que `collabview-engine` ne doit pas connaître.
pub const ADAPTERS: &[&str] = &["collabview-colab", "collabview-auth", "collabview-store"];

/// ENF-ARC-005 : clients HTTP et piles TLS interdits.
pub const FORBIDDEN_HTTP_TLS: &[&str] = &["ureq", "native-tls", "openssl", "openssl-sys"];

/// EXF-AUTH-005 : crates de webview, interdites dans le graphe de
/// `collabview-cli` (jalon 1) et de toute crate du dépôt autre que
/// [`WEBVIEW_HOST`] (jalon 2). La connexion s'ouvre dans le navigateur du
/// système, jamais dans une webview.
pub const WEBVIEW_CRATES: &[&str] = &[
    "tauri",
    "tauri-runtime",
    "tauri-runtime-wry",
    "wry",
    "tao",
    "webview2-com",
    "webview2-com-sys",
    "webkit2gtk",
    "webkit2gtk-sys",
    "javascriptcore-rs",
    "objc2-web-kit",
];

/// Toutes les vérifications du graphe.
pub fn check(graph: &Graph) -> Vec<Violation> {
    let mut v = check_internal_edges(graph);
    v.extend(check_core_isolation(graph));
    v.extend(check_engine_through_ports(graph));
    v.extend(check_http_stack(graph));
    v.extend(check_cli_without_webview(graph));
    v.extend(check_webview_only_in_app(graph));
    v
}

/// EXF-AUTH-005 (jalon 2) : aucune crate du dépôt autre que
/// [`WEBVIEW_HOST`] ne dépend (transitivement, dépendances normales et de
/// build) d'une crate de webview. `collabview-cli` a son propre contrôle.
pub fn check_webview_only_in_app(graph: &Graph) -> Vec<Violation> {
    let mut out = Vec::new();
    for p in graph.members() {
        if p.name == WEBVIEW_HOST || p.name == "collabview-cli" {
            continue;
        }
        for name in graph.runtime_closure(&p.name) {
            if WEBVIEW_CRATES.contains(&name.as_str()) {
                out.push(Violation::new(
                    "EXF-AUTH-005",
                    format!(
                        "{} dépend (transitivement) de la crate de webview {name} (réservée à {WEBVIEW_HOST})",
                        p.name
                    ),
                ));
            }
        }
    }
    out
}

/// EXF-AUTH-005 : aucune crate de webview dans la fermeture des dépendances
/// normales et de build de `collabview-cli`.
pub fn check_cli_without_webview(graph: &Graph) -> Vec<Violation> {
    const CLI: &str = "collabview-cli";
    if !graph.packages.contains_key(CLI) {
        return vec![Violation::new(
            "EXF-AUTH-005",
            "collabview-cli absent du graphe",
        )];
    }
    graph
        .runtime_closure(CLI)
        .into_iter()
        .filter(|name| WEBVIEW_CRATES.contains(&name.as_str()))
        .map(|name| {
            Violation::new(
                "EXF-AUTH-005",
                format!("collabview-cli dépend (transitivement) de la crate de webview {name}"),
            )
        })
        .collect()
}

fn allowed_for(name: &str) -> Option<&'static [&'static str]> {
    ALLOWED_INTERNAL
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, allowed)| *allowed)
}

/// ENF-ARC-001.
pub fn check_internal_edges(graph: &Graph) -> Vec<Violation> {
    let members: BTreeSet<&str> = graph.members().map(|p| p.name.as_str()).collect();
    let mut out = Vec::new();
    for p in graph.members() {
        let Some(allowed) = allowed_for(&p.name) else {
            out.push(Violation::new(
                "ENF-ARC-001",
                format!("{} : crate absente du tableau 02 §2", p.name),
            ));
            continue;
        };
        for d in p.deps.iter().filter(|d| members.contains(d.name.as_str())) {
            let ok = match d.kind {
                // Dev-dependency sur elle-même : active une fonctionnalité de
                // test de la crate pour ses propres tests (ex. `test-fakes`
                // de collabview-colab, ENF-COL-011) ; aucune arête nouvelle.
                DepKind::Dev => {
                    allowed.contains(&d.name.as_str()) || d.name == TESTKIT || d.name == p.name
                }
                DepKind::Normal | DepKind::Build => {
                    d.name != TESTKIT && allowed.contains(&d.name.as_str())
                }
            };
            if !ok {
                out.push(Violation::new(
                    "ENF-ARC-001",
                    format!(
                        "{} → {} ({:?}) : arête non autorisée par 02 §2",
                        p.name, d.name, d.kind
                    ),
                ));
            }
        }
    }
    out
}

/// ENF-ARC-002.
pub fn check_core_isolation(graph: &Graph) -> Vec<Violation> {
    const CORE: &str = "collabview-core";
    let mut out = Vec::new();
    let Some(core) = graph.packages.get(CORE) else {
        return vec![Violation::new(
            "ENF-ARC-002",
            "collabview-core absent du graphe",
        )];
    };
    for d in core.deps.iter().filter(|d| d.kind != DepKind::Dev) {
        if !CORE_ALLOWED_DIRECT.contains(&d.name.as_str()) {
            out.push(Violation::new(
                "ENF-ARC-002",
                format!(
                    "collabview-core → {} : dépendance hors de la liste admise (02 §2)",
                    d.name
                ),
            ));
        }
    }
    for name in graph.runtime_closure(CORE) {
        if CORE_FORBIDDEN.contains(&name.as_str()) {
            out.push(Violation::new(
                "ENF-ARC-002",
                format!("collabview-core dépend (transitivement) de la crate d'I/O {name}"),
            ));
        }
    }
    out
}

/// ENF-ARC-003.
pub fn check_engine_through_ports(graph: &Graph) -> Vec<Violation> {
    let Some(engine) = graph.packages.get("collabview-engine") else {
        return vec![Violation::new(
            "ENF-ARC-003",
            "collabview-engine absent du graphe",
        )];
    };
    engine
        .deps
        .iter()
        .filter(|d| ADAPTERS.contains(&d.name.as_str()))
        .map(|d| {
            Violation::new(
                "ENF-ARC-003",
                format!(
                    "collabview-engine → {} ({:?}) : adaptateur hors des ports",
                    d.name, d.kind
                ),
            )
        })
        .collect()
}

/// ENF-ARC-005.
pub fn check_http_stack(graph: &Graph) -> Vec<Violation> {
    graph
        .packages
        .keys()
        .filter(|name| FORBIDDEN_HTTP_TLS.contains(&name.as_str()))
        .map(|name| {
            Violation::new(
                "ENF-ARC-005",
                format!(
                    "{name} présent dans le graphe : client HTTP unique reqwest + rustls exigé"
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::metadata::{self, Dep, Package};

    fn pkg(name: &str, member: bool, deps: &[(&str, DepKind)]) -> Package {
        Package {
            name: name.to_owned(),
            manifest_path: PathBuf::from(format!("{name}/Cargo.toml")),
            workspace_member: member,
            deps: deps
                .iter()
                .map(|(n, k)| Dep {
                    name: (*n).to_owned(),
                    kind: *k,
                })
                .collect(),
        }
    }

    /// Graphe conforme minimal, à dégrader dans chaque test.
    fn good_graph() -> Graph {
        let mut g = Graph::default();
        for p in [
            pkg("collabview-core", true, &[("thiserror", DepKind::Normal)]),
            pkg(
                "collabview-engine",
                true,
                &[
                    ("collabview-core", DepKind::Normal),
                    ("collabview-testkit", DepKind::Dev),
                ],
            ),
            pkg(
                "collabview-testkit",
                true,
                &[("collabview-core", DepKind::Normal)],
            ),
            pkg(
                "collabview-cli",
                true,
                &[("collabview-core", DepKind::Normal)],
            ),
            pkg("thiserror", false, &[]),
        ] {
            g.packages.insert(p.name.clone(), p);
        }
        g.resolved_runtime_edges
            .entry("collabview-core".to_owned())
            .or_default()
            .insert("thiserror".to_owned());
        g.resolved_runtime_edges
            .entry("collabview-cli".to_owned())
            .or_default()
            .insert("collabview-core".to_owned());
        g
    }

    fn real_graph() -> Graph {
        metadata::load(&crate::test_support::root()).unwrap()
    }

    fn only(v: &[Violation], req: &str) -> usize {
        v.iter().filter(|x| x.requirement == req).count()
    }

    #[test]
    fn enf_arc_001_real_workspace_respects_allowed_internal_edges() {
        let v = check_internal_edges(&real_graph());
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_arc_001_forbidden_edge_is_detected() {
        assert!(
            check(&good_graph()).is_empty(),
            "{:#?}",
            check(&good_graph())
        );

        let mut g = good_graph();
        g.packages
            .get_mut("collabview-core")
            .unwrap()
            .deps
            .push(Dep {
                name: "collabview-engine".to_owned(),
                kind: DepKind::Normal,
            });
        assert_eq!(only(&check_internal_edges(&g), "ENF-ARC-001"), 1);

        // Dev-dependency d'une crate sur elle-même (fonctionnalité de test) : admise.
        let mut g = good_graph();
        g.packages
            .get_mut("collabview-engine")
            .unwrap()
            .deps
            .push(Dep {
                name: "collabview-engine".to_owned(),
                kind: DepKind::Dev,
            });
        assert_eq!(only(&check_internal_edges(&g), "ENF-ARC-001"), 0);
        // … mais pas en dépendance normale.
        let mut g = good_graph();
        g.packages
            .get_mut("collabview-engine")
            .unwrap()
            .deps
            .push(Dep {
                name: "collabview-engine".to_owned(),
                kind: DepKind::Normal,
            });
        assert_eq!(only(&check_internal_edges(&g), "ENF-ARC-001"), 1);

        // testkit en dépendance normale : interdit (test uniquement).
        let mut g = good_graph();
        g.packages
            .get_mut("collabview-engine")
            .unwrap()
            .deps
            .push(Dep {
                name: "collabview-testkit".to_owned(),
                kind: DepKind::Normal,
            });
        assert_eq!(only(&check_internal_edges(&g), "ENF-ARC-001"), 1);

        // Crate absente du tableau 02 §2.
        let mut g = good_graph();
        let p = pkg("collabview-extra", true, &[]);
        g.packages.insert(p.name.clone(), p);
        assert_eq!(only(&check_internal_edges(&g), "ENF-ARC-001"), 1);
    }

    #[test]
    fn enf_arc_002_real_core_has_no_io_dependency() {
        let v = check_core_isolation(&real_graph());
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_arc_002_io_crate_in_core_closure_is_detected() {
        let mut g = good_graph();
        // tokio arrive transitivement par thiserror (cas construit).
        g.resolved_runtime_edges
            .entry("thiserror".to_owned())
            .or_default()
            .insert("tokio".to_owned());
        assert_eq!(only(&check_core_isolation(&g), "ENF-ARC-002"), 1);

        // Dépendance directe hors de la liste admise.
        let mut g = good_graph();
        g.packages
            .get_mut("collabview-core")
            .unwrap()
            .deps
            .push(Dep {
                name: "regex".to_owned(),
                kind: DepKind::Normal,
            });
        assert_eq!(only(&check_core_isolation(&g), "ENF-ARC-002"), 1);

        // Une dev-dependency (proptest) reste admise.
        let mut g = good_graph();
        g.packages
            .get_mut("collabview-core")
            .unwrap()
            .deps
            .push(Dep {
                name: "proptest".to_owned(),
                kind: DepKind::Dev,
            });
        assert!(check_core_isolation(&g).is_empty());
    }

    #[test]
    fn enf_arc_003_real_engine_does_not_depend_on_adapters() {
        let v = check_engine_through_ports(&real_graph());
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_arc_003_engine_to_adapter_edge_is_detected_even_in_dev() {
        for kind in [DepKind::Normal, DepKind::Dev, DepKind::Build] {
            let mut g = good_graph();
            g.packages
                .get_mut("collabview-engine")
                .unwrap()
                .deps
                .push(Dep {
                    name: "collabview-store".to_owned(),
                    kind,
                });
            assert_eq!(
                only(&check_engine_through_ports(&g), "ENF-ARC-003"),
                1,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn exf_auth_005_real_cli_depends_on_no_webview_crate() {
        let v = check_cli_without_webview(&real_graph());
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn exf_auth_005_webview_crate_in_cli_closure_is_detected() {
        let g = good_graph();
        assert!(check_cli_without_webview(&g).is_empty());
        for name in WEBVIEW_CRATES {
            let mut g2 = g.clone();
            // Arrivée transitive, par une crate interne.
            g2.resolved_runtime_edges
                .entry("collabview-core".to_owned())
                .or_default()
                .insert((*name).to_owned());
            assert_eq!(
                only(&check_cli_without_webview(&g2), "EXF-AUTH-005"),
                1,
                "{name}"
            );
        }
        // CLI absente du graphe : erreur explicite, pas de succès silencieux.
        let mut g3 = good_graph();
        g3.packages.remove("collabview-cli");
        assert_eq!(only(&check_cli_without_webview(&g3), "EXF-AUTH-005"), 1);
    }

    #[test]
    fn exf_auth_005_real_webview_crates_are_reached_only_through_the_app() {
        let g = real_graph();
        assert!(
            g.runtime_closure(WEBVIEW_HOST).contains("tauri"),
            "l'application doit embarquer tauri (contrôle sans objet sinon)"
        );
        let v = check_webview_only_in_app(&g);
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn exf_auth_005_webview_crate_outside_the_app_is_detected() {
        let mut g = good_graph();
        for p in [
            pkg("collabview-app", true, &[("tauri", DepKind::Normal)]),
            pkg("tauri", false, &[]),
        ] {
            g.packages.insert(p.name.clone(), p);
        }
        g.resolved_runtime_edges
            .entry("collabview-app".to_owned())
            .or_default()
            .insert("tauri".to_owned());
        assert!(check(&g).is_empty(), "{:#?}", check(&g));
        // Le moteur (ou toute autre crate) qui tire wry : refusé.
        let mut g2 = g.clone();
        g2.resolved_runtime_edges
            .entry("collabview-engine".to_owned())
            .or_default()
            .insert("wry".to_owned());
        assert_eq!(only(&check_webview_only_in_app(&g2), "EXF-AUTH-005"), 1);
        // L'application qui dépend de testkit en dépendance normale : refusé.
        let mut g3 = g.clone();
        g3.packages
            .get_mut("collabview-app")
            .unwrap()
            .deps
            .push(Dep {
                name: TESTKIT.to_owned(),
                kind: DepKind::Normal,
            });
        assert_eq!(only(&check_internal_edges(&g3), "ENF-ARC-001"), 1);
    }

    #[test]
    fn enf_arc_005_real_graph_has_no_ureq_nor_native_tls() {
        let v = check_http_stack(&real_graph());
        assert!(v.is_empty(), "{v:#?}");
    }

    #[test]
    fn enf_arc_005_forbidden_http_or_tls_crate_is_detected() {
        for name in FORBIDDEN_HTTP_TLS {
            let mut g = good_graph();
            let p = pkg(name, false, &[]);
            g.packages.insert(p.name.clone(), p);
            assert_eq!(only(&check_http_stack(&g), "ENF-ARC-005"), 1, "{name}");
        }
    }
}
