//! ENF-TST-002 : matrice exigence → preuve, générée depuis les tableaux des
//! specs (`colab-dashboard/specs`, hors `revues/`).
//!
//! Preuve selon le type du critère :
//! - `[test]` : une fonction Rust dont le nom contient l'identifiant en
//!   minuscules (`exf_rtm_003_*`), dans `crates/`, `xtask/` ou `tests/`.
//!   Un test qui ne prouve qu'une partie du critère (ex. le calcul pur sans
//!   l'écran) est nommé `partial_<domaine>_<n°>_*` (sans le préfixe
//!   `exf_`/`enf_`) : il ne compte pas comme preuve, pour qu'aucun jalon ne
//!   soit déclaré livré sur une preuve partielle (décision du 2026-12-11) ;
//! - `[ci]` : un commentaire `# req: <ID>` dans `.github/workflows/*.yml` ;
//! - `[revue]`, `[consigné]`, `[mesure]` : `docs/evidence/<ID>.md`. Une
//!   mesure ou une revue qui ne couvre qu'une partie du critère est rangée
//!   dans `docs/evidence/<ID>.partial.md` : elle ne compte pas comme preuve.
//!
//! La matrice affiche « partielle : … » pour une exigence sans preuve qui a
//! un test `partial_<domaine>_<n°>_*` ou un `<ID>.partial.md` (jalon 5,
//! lot D). Le préfixe `exf_`/`enf_` étant retiré des tests partiels, un
//! même domaine et numéro en `EXF` et en `ENF` partagent ce test partiel.
//!
//! Échec si une exigence DOIT d'un jalon listé dans `docs/milestones.toml`
//! n'a pas de preuve de son type, ou si un critère n'a pas de type.

use std::collections::BTreeSet;
use std::path::Path;

use crate::{ToolError, Violation};

/// Niveau RFC 2119.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Obligatoire.
    Doit,
    /// Attendu.
    Devrait,
    /// Optionnel.
    Peut,
}

/// Type du critère d'acceptation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofType {
    /// `[test]`.
    Test,
    /// `[ci]`.
    Ci,
    /// `[revue]`.
    Revue,
    /// `[consigné]`.
    Consigne,
    /// `[mesure]`.
    Mesure,
}

/// Une exigence lue dans une spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    /// Identifiant (`ENF-ARC-001`).
    pub id: String,
    /// Niveau.
    pub level: Level,
    /// Type du critère ; `None` si le critère n'en a pas.
    pub proof_type: Option<ProofType>,
    /// Jalon.
    pub milestone: u8,
    /// Exigence retirée (« Retirée en passe N »).
    pub retired: bool,
    /// Fichier source.
    pub file: String,
}

/// Preuves trouvées dans le dépôt.
#[derive(Debug, Clone, Default)]
pub struct Proofs {
    /// Noms de fonctions Rust.
    pub fn_names: BTreeSet<String>,
    /// Identifiants cités par `# req:` dans les workflows.
    pub ci_requirements: BTreeSet<String>,
    /// Identifiants ayant un fichier `docs/evidence/<ID>.md`.
    pub evidence: BTreeSet<String>,
    /// Identifiants ayant un fichier `docs/evidence/<ID>.partial.md` :
    /// mesure ou revue partielle, affichée sans compter comme preuve.
    pub partial_evidence: BTreeSet<String>,
}

/// Ligne de la matrice.
#[derive(Debug, Clone)]
pub struct Row {
    /// Exigence.
    pub requirement: Requirement,
    /// Preuve trouvée (description), s'il y en a une.
    pub proof: Option<String>,
    /// Preuve partielle (`partial_*`, `<ID>.partial.md`) : affichée dans la
    /// matrice, jamais comptée comme preuve.
    pub partial: Option<String>,
}

/// Résultat complet.
#[derive(Debug, Clone, Default)]
pub struct TraceResult {
    /// Matrice.
    pub rows: Vec<Row>,
    /// Jalons livrés.
    pub delivered: BTreeSet<u8>,
    /// Violations (échec de la CI si non vide).
    pub violations: Vec<Violation>,
}

/// `EXF-XXX-000` / `ENF-XXX-000` : préfixe, domaine en majuscules et
/// chiffres, numéro sur 3 chiffres.
fn is_requirement_id(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    matches!(parts.as_slice(), [prefix, domain, num]
        if (*prefix == "EXF" || *prefix == "ENF")
            && !domain.is_empty()
            && domain.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && num.len() == 3
            && num.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_level(s: &str) -> Option<Level> {
    match s {
        "DOIT" => Some(Level::Doit),
        "DEVRAIT" => Some(Level::Devrait),
        "PEUT" => Some(Level::Peut),
        _ => None,
    }
}

fn parse_type(criterion: &str) -> Option<ProofType> {
    let c = criterion.trim_start();
    [
        ("[test]", ProofType::Test),
        ("[ci]", ProofType::Ci),
        ("[revue]", ProofType::Revue),
        ("[consigné]", ProofType::Consigne),
        ("[mesure]", ProofType::Mesure),
    ]
    .into_iter()
    .find_map(|(tag, t)| c.starts_with(tag).then_some(t))
}

/// Lit les lignes d'exigences d'un fichier Markdown : première cellule =
/// un identifiant seul, deuxième = niveau, avant-dernière = critère,
/// dernière = jalon. Les autres tableaux (répartitions, options) sont ignorés.
pub fn parse_requirements(file: &str, text: &str) -> Vec<Requirement> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() < 4 || !is_requirement_id(cells[0]) {
            continue;
        }
        let (Some(level), Ok(milestone)) =
            (parse_level(cells[1]), cells[cells.len() - 1].parse::<u8>())
        else {
            continue;
        };
        let criterion = cells[cells.len() - 2];
        out.push(Requirement {
            id: cells[0].to_owned(),
            level,
            proof_type: parse_type(criterion),
            milestone,
            retired: cells[2..cells.len() - 2]
                .iter()
                .any(|c| c.contains("Retirée")),
            file: file.to_owned(),
        });
    }
    out
}

/// Lit `docs/milestones.toml` (`delivered = [..]`).
pub fn parse_milestones(text: &str) -> Result<BTreeSet<u8>, ToolError> {
    let table: toml::Table = text
        .parse()
        .map_err(|e| ToolError(format!("docs/milestones.toml illisible : {e}")))?;
    let list = table
        .get("delivered")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| ToolError("docs/milestones.toml : liste `delivered` absente".to_owned()))?;
    list.iter()
        .map(|v| {
            v.as_integer()
                .and_then(|i| u8::try_from(i).ok())
                .ok_or_else(|| ToolError(format!("docs/milestones.toml : jalon invalide {v}")))
        })
        .collect()
}

/// Identifiants cités par `# req:` dans un workflow.
pub fn ci_requirements(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|l| l.split_once("# req:").map(|(_, ids)| ids))
        .flat_map(|ids| ids.split(',').map(|s| s.trim().to_owned()))
        .filter(|id| is_requirement_id(id))
        .collect()
}

/// Noms des fonctions (`fn nom`) d'un source Rust.
pub fn fn_names(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or("");
        let mut words = code.split(|c: char| !(c.is_alphanumeric() || c == '_'));
        while let Some(w) = words.next() {
            if w == "fn"
                && let Some(name) = words.find(|w| !w.is_empty())
            {
                out.insert(name.to_owned());
            }
        }
    }
    out
}

/// Noms des tests Vitest (`test("nom"` ou `it("nom"`) d'un source
/// TypeScript de l'interface. Un nom en gabarit garde sa partie fixe
/// (avant le premier `${`).
pub fn vitest_names(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in source.lines() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        for call in ["test(", "it("] {
            let mut rest = code;
            while let Some(i) = rest.find(call) {
                let before = rest[..i].chars().next_back();
                rest = &rest[i + call.len()..];
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                    continue;
                }
                let Some(quote) = rest
                    .chars()
                    .next()
                    .filter(|c| matches!(c, '"' | '\'' | '`'))
                else {
                    continue;
                };
                let body = &rest[1..];
                let end = body.find(quote).unwrap_or(body.len());
                let name = body[..end].split("${").next().unwrap_or("");
                if !name.is_empty() {
                    out.insert(name.to_owned());
                }
            }
        }
    }
    out
}

fn find_proof(r: &Requirement, t: ProofType, proofs: &Proofs) -> Option<String> {
    match t {
        ProofType::Test => {
            let needle = r.id.to_lowercase().replace('-', "_");
            let found: Vec<&String> = proofs
                .fn_names
                .iter()
                .filter(|n| n.contains(&needle))
                .collect();
            (!found.is_empty()).then(|| format!("{} test(s) : {}", found.len(), found[0]))
        }
        ProofType::Ci => proofs
            .ci_requirements
            .contains(&r.id)
            .then(|| "job CI (`# req:`)".to_owned()),
        ProofType::Revue | ProofType::Consigne | ProofType::Mesure => proofs
            .evidence
            .contains(&r.id)
            .then(|| format!("docs/evidence/{}.md", r.id)),
    }
}

/// Preuve partielle (affichage seulement, ne compte jamais comme preuve).
fn find_partial(r: &Requirement, proofs: &Proofs) -> Option<String> {
    let short = r.id.get(4..).unwrap_or_default();
    let needle = format!("partial_{}", short.to_lowercase().replace('-', "_"));
    let tests: Vec<&String> = proofs
        .fn_names
        .iter()
        .filter(|n| n.contains(&needle))
        .collect();
    let mut found = Vec::new();
    if let Some(first) = tests.first() {
        found.push(format!("{} test(s) : {first}", tests.len()));
    }
    if proofs.partial_evidence.contains(&r.id) {
        found.push(format!("docs/evidence/{}.partial.md", r.id));
    }
    (!found.is_empty()).then(|| format!("partielle : {}", found.join(" ; ")))
}

/// Relie chaque exigence à sa preuve et calcule les violations.
pub fn evaluate(reqs: &[Requirement], proofs: &Proofs, delivered: &BTreeSet<u8>) -> TraceResult {
    let mut result = TraceResult {
        rows: Vec::new(),
        delivered: delivered.clone(),
        violations: Vec::new(),
    };
    for r in reqs {
        let proof = r.proof_type.and_then(|t| find_proof(r, t, proofs));
        if !r.retired {
            if r.proof_type.is_none() {
                result.violations.push(Violation::new(
                    "ENF-TST-002",
                    format!("{} ({}) : critère d'acceptation sans type", r.id, r.file),
                ));
            } else if r.level == Level::Doit && delivered.contains(&r.milestone) && proof.is_none()
            {
                result.violations.push(Violation::new(
                    "ENF-TST-002",
                    format!(
                        "{} (DOIT, jalon {} livré) : aucune preuve de type {:?}",
                        r.id, r.milestone, r.proof_type
                    ),
                ));
            }
        }
        result.rows.push(Row {
            requirement: r.clone(),
            partial: proof.is_none().then(|| find_partial(r, proofs)).flatten(),
            proof,
        });
    }
    result
}

/// Fichiers d'extension `ext` sous `dir`, récursivement, sans descendre
/// dans les dossiers nommés dans `skip` ; dossier absent → rien.
pub fn walk(
    dir: &Path,
    ext: &str,
    out: &mut Vec<std::path::PathBuf>,
    skip: &[&str],
) -> Result<(), ToolError> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", dir.display())))?;
    for entry in entries {
        let path = entry
            .map_err(|e| ToolError(format!("lecture de {} : {e}", dir.display())))?
            .path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !skip.contains(&name) {
                walk(&path, ext, out, skip)?;
            }
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<String, ToolError> {
    std::fs::read_to_string(path)
        .map_err(|e| ToolError(format!("lecture de {} : {e}", path.display())))
}

/// Parcourt le dépôt et évalue la matrice.
pub fn run(root: &Path) -> Result<TraceResult, ToolError> {
    let mut specs = Vec::new();
    walk(
        &root.join("colab-dashboard").join("specs"),
        "md",
        &mut specs,
        &["revues"],
    )?;
    specs.sort();
    let mut reqs = Vec::new();
    for f in &specs {
        let name = f
            .strip_prefix(root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        reqs.extend(parse_requirements(&name, &read(f)?));
    }
    if reqs.is_empty() {
        return Err(ToolError(
            "aucune exigence lue dans colab-dashboard/specs".to_owned(),
        ));
    }

    let mut proofs = Proofs::default();
    let mut sources = Vec::new();
    for dir in ["crates", "xtask", "tests"] {
        walk(&root.join(dir), "rs", &mut sources, &["target"])?;
    }
    for f in &sources {
        proofs.fn_names.extend(fn_names(&read(f)?));
    }
    // Tests de l'interface (Vitest, jalon 2).
    let mut ui_sources = Vec::new();
    for dir in ["src", "scripts"] {
        walk(
            &root.join("ui").join(dir),
            "ts",
            &mut ui_sources,
            &["node_modules", "dist", "generated"],
        )?;
    }
    for f in ui_sources
        .iter()
        .filter(|f| f.to_string_lossy().ends_with(".test.ts"))
    {
        proofs.fn_names.extend(vitest_names(&read(f)?));
    }
    let mut workflows = Vec::new();
    walk(
        &root.join(".github").join("workflows"),
        "yml",
        &mut workflows,
        &[],
    )?;
    for f in &workflows {
        proofs.ci_requirements.extend(ci_requirements(&read(f)?));
    }
    let mut evidence = Vec::new();
    walk(
        &root.join("docs").join("evidence"),
        "md",
        &mut evidence,
        &[],
    )?;
    let stems: Vec<String> = evidence
        .iter()
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
        .collect();
    for stem in stems {
        match stem.strip_suffix(".partial") {
            Some(id) => proofs.partial_evidence.insert(id.to_owned()),
            None => proofs.evidence.insert(stem),
        };
    }

    let delivered = parse_milestones(&read(&root.join("docs").join("milestones.toml"))?)?;
    Ok(evaluate(&reqs, &proofs, &delivered))
}

/// Matrice au format Markdown (`traceability.md`).
pub fn render(result: &TraceResult) -> String {
    let delivered: Vec<String> = result.delivered.iter().map(u8::to_string).collect();
    let mut md = format!(
        "# Matrice de traçabilité (ENF-TST-002)\n\nJalons livrés : {}.\n\n| ID | Niv. | J | Type | Preuve | Source |\n|---|---|---|---|---|---|\n",
        if delivered.is_empty() {
            "aucun".to_owned()
        } else {
            delivered.join(", ")
        }
    );
    let mut sorted: Vec<&Row> = result.rows.iter().collect();
    sorted.sort_by(|a, b| {
        (a.requirement.milestone, &a.requirement.id)
            .cmp(&(b.requirement.milestone, &b.requirement.id))
    });
    for row in sorted {
        let r = &row.requirement;
        let proof = if r.retired {
            "retirée".to_owned()
        } else {
            row.proof
                .clone()
                .or_else(|| row.partial.clone())
                .unwrap_or_else(|| "**aucune**".to_owned())
        };
        md.push_str(&format!(
            "| {} | {:?} | {} | {} | {} | {} |\n",
            r.id,
            r.level,
            r.milestone,
            r.proof_type
                .map_or_else(|| "**sans type**".to_owned(), |t| format!("{t:?}")),
            proof,
            r.file
        ));
    }
    if !result.violations.is_empty() {
        md.push_str("\n## Violations\n\n");
        for v in &result.violations {
            md.push_str(&format!("- {}\n", v.detail));
        }
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: &str, level: Level, t: Option<ProofType>, j: u8) -> Requirement {
        Requirement {
            id: id.to_owned(),
            level,
            proof_type: t,
            milestone: j,
            retired: false,
            file: "x.md".to_owned(),
        }
    }

    #[test]
    fn enf_tst_002_parses_requirement_rows_only() {
        let md = "\
| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-ARC-001 | DOIT | Texte. | [ci] Un test. | 1 |
| EXF-CFG-003 | DEVRAIT | Texte avec `a | b` échappé ? non. | [test] Test. | 1 |
| ENF-RES-002 | DOIT | Panne | Détection | Comportement | [test] Test faux OAuth. | 1 |
| ENF-SEC-004 | DOIT | **Retirée en passe 2** : remplacée. | — | 3 |
| ENF-XXX-009 | PEUT | Sans type. | Un test. | 7 |
| EXF-DIAG-001 à 003 (`doctor`) | DOIT J1 | DOIT J2 | Raison. |
| ENF-ARC, ENF-CNC | 02 | J1 : 14 |
";
        let reqs = parse_requirements("02.md", md);
        let ids: Vec<&str> = reqs.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "ENF-ARC-001",
                "EXF-CFG-003",
                "ENF-RES-002",
                "ENF-SEC-004",
                "ENF-XXX-009"
            ]
        );
        assert_eq!(reqs[0].proof_type, Some(ProofType::Ci));
        assert_eq!(reqs[0].level, Level::Doit);
        assert_eq!(reqs[0].milestone, 1);
        assert_eq!(reqs[1].level, Level::Devrait);
        assert_eq!(reqs[2].proof_type, Some(ProofType::Test));
        assert!(reqs[3].retired);
        assert_eq!(reqs[4].proof_type, None);
        assert_eq!(reqs[4].level, Level::Peut);
    }

    #[test]
    fn enf_tst_002_each_proof_type_is_recognized() {
        let proofs = Proofs {
            fn_names: ["exf_rtm_003_stops_idle".to_owned()].into(),
            ci_requirements: ["ENF-SUP-002".to_owned()].into(),
            evidence: ["ENF-ARC-004".to_owned()].into(),
            partial_evidence: BTreeSet::new(),
        };
        let reqs = [
            req("EXF-RTM-003", Level::Doit, Some(ProofType::Test), 3),
            req("ENF-SUP-002", Level::Doit, Some(ProofType::Ci), 3),
            req("ENF-ARC-004", Level::Doit, Some(ProofType::Revue), 3),
        ];
        let r = evaluate(&reqs, &proofs, &[3].into());
        assert!(r.violations.is_empty(), "{:#?}", r.violations);
        assert!(
            r.rows.iter().all(|row| row.proof.is_some()),
            "{:#?}",
            r.rows
        );

        // Une preuve d'un autre type ne compte pas.
        let wrong = [req("ENF-SUP-002", Level::Doit, Some(ProofType::Test), 3)];
        let r = evaluate(&wrong, &proofs, &[3].into());
        assert_eq!(r.violations.len(), 1);
    }

    #[test]
    fn enf_tst_002_missing_proof_fails_only_for_doit_of_delivered_milestone() {
        let proofs = Proofs::default();
        let reqs = [
            req("ENF-AAA-001", Level::Doit, Some(ProofType::Test), 1),
            req("ENF-AAA-002", Level::Devrait, Some(ProofType::Test), 1),
            req("ENF-AAA-003", Level::Doit, Some(ProofType::Test), 2),
        ];
        let r = evaluate(&reqs, &proofs, &[1].into());
        assert_eq!(r.violations.len(), 1, "{:#?}", r.violations);
        assert!(r.violations[0].detail.contains("ENF-AAA-001"));
        assert_eq!(r.violations[0].requirement, "ENF-TST-002");
        assert!(
            evaluate(&reqs, &proofs, &BTreeSet::new())
                .violations
                .is_empty()
        );
    }

    #[test]
    fn enf_tst_002_criterion_without_type_fails_in_any_milestone() {
        let mut retired = req("ENF-AAA-004", Level::Doit, None, 3);
        retired.retired = true;
        let reqs = [req("ENF-AAA-005", Level::Peut, None, 7), retired];
        let r = evaluate(&reqs, &Proofs::default(), &BTreeSet::new());
        assert_eq!(r.violations.len(), 1, "{:#?}", r.violations);
        assert!(r.violations[0].detail.contains("ENF-AAA-005"));
    }

    #[test]
    fn enf_tst_002_partial_proof_does_not_count() {
        let r = req("EXF-ZZZ-001", Level::Doit, Some(ProofType::Test), 2);
        let mut proofs = Proofs {
            fn_names: ["partial_zzz_001_calcul_pur".to_owned()].into(),
            ci_requirements: BTreeSet::new(),
            evidence: BTreeSet::new(),
            partial_evidence: BTreeSet::new(),
        };
        assert!(find_proof(&r, ProofType::Test, &proofs).is_none());
        proofs
            .fn_names
            .insert("exf_zzz_001_critere_complet".to_owned());
        assert!(find_proof(&r, ProofType::Test, &proofs).is_some());
    }

    #[test]
    fn enf_tst_002_partial_proof_is_shown_as_partial_never_as_proof() {
        let test_req = req("EXF-ZZZ-001", Level::Doit, Some(ProofType::Test), 1);
        let measure = req("ENF-ZZZ-002", Level::Doit, Some(ProofType::Mesure), 1);
        let proofs = Proofs {
            fn_names: ["partial_zzz_001_calcul_pur".to_owned()].into(),
            ci_requirements: BTreeSet::new(),
            evidence: BTreeSet::new(),
            partial_evidence: ["ENF-ZZZ-002".to_owned()].into(),
        };
        let r = evaluate(&[test_req, measure], &proofs, &[1].into());
        assert_eq!(r.violations.len(), 2, "{:#?}", r.violations);
        assert!(r.rows.iter().all(|row| row.proof.is_none()));
        let md = render(&r);
        assert!(
            md.contains("| EXF-ZZZ-001 | Doit | 1 | Test | partielle : 1 test(s) : partial_zzz_001_calcul_pur |"),
            "{md}"
        );
        assert!(
            md.contains("| ENF-ZZZ-002 | Doit | 1 | Mesure | partielle : docs/evidence/ENF-ZZZ-002.partial.md |"),
            "{md}"
        );
    }

    #[test]
    fn enf_tst_002_proof_sources_are_read() {
        let yml = "jobs:\n  audit:\n    # req: ENF-SUP-002\n    steps: []\n  lint:\n    # req: ENF-QUA-001, ENF-ERR-001\n";
        let ci = ci_requirements(yml);
        assert_eq!(
            ci,
            [
                "ENF-ERR-001".to_owned(),
                "ENF-QUA-001".to_owned(),
                "ENF-SUP-002".to_owned()
            ]
            .into()
        );

        let src = "#[test]\nfn enf_zzz_001_x() {}\n    pub(crate) fn helper(a: u8) {}\nasync fn exf_zzz_002_y() {}\nlet f = 1; // fn commentaire\n";
        let names = fn_names(src);
        assert!(names.contains("enf_zzz_001_x"));
        assert!(names.contains("helper"));
        assert!(names.contains("exf_zzz_002_y"));

        assert_eq!(
            parse_milestones("delivered = [1, 2]\n").unwrap(),
            [1, 2].into()
        );
        assert!(parse_milestones("delivered = [\"1\"]\n").is_err());
        assert!(parse_milestones("livres = []\n").is_err());
    }

    #[test]
    fn enf_tst_002_real_repository_matrix() {
        let r = run(&crate::test_support::root()).unwrap();
        assert!(r.rows.len() >= 300, "{} exigences lues", r.rows.len());
        let tst = r
            .rows
            .iter()
            .find(|row| row.requirement.id == "ENF-TST-002")
            .unwrap();
        assert_eq!(tst.requirement.proof_type, Some(ProofType::Ci));
        assert_eq!(tst.requirement.milestone, 1);
        assert!(tst.proof.is_some(), "ENF-TST-002 doit être relié au job CI");
        let dat = r
            .rows
            .iter()
            .find(|row| row.requirement.id == "EXF-DAT-001")
            .unwrap();
        assert!(
            dat.proof.is_some(),
            "EXF-DAT-001 doit être relié à ses tests"
        );
        let thm = r
            .rows
            .iter()
            .find(|row| row.requirement.id == "ENF-THM-001")
            .unwrap();
        assert!(
            thm.proof.is_some(),
            "ENF-THM-001 doit être relié à ses tests Vitest"
        );
        // Jalon 5, lot D : sortie en direct prouvée sans le faux Colab ni la
        // webview, pagination sans les artefacts ni le service
        // `runtime_list` → preuves partielles, jamais complètes.
        for id in ["ENF-PERF-005", "EXF-IPC-004"] {
            let row = r.rows.iter().find(|row| row.requirement.id == id).unwrap();
            assert!(row.proof.is_none(), "{id} : {:?}", row.proof);
            assert!(
                row.partial.is_some(),
                "{id} doit apparaître en preuve partielle"
            );
        }
        assert!(r.violations.is_empty(), "{:#?}", r.violations);
        let md = render(&r);
        assert!(md.contains("| EXF-DAT-001 |"), "{md}");
    }
}
