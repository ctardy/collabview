//! Prompts (07 §2, jalon 4) : rendu (EXF-PRM-002), littéraux Python
//! (EXF-PRM-003), raisons de non-lancement (EXF-PRJ-003, EXF-PRM-004) et
//! comparaison de versions (EXF-PRM-001).
//!
//! Le test de validité Python appelle l'interpréteur `python` (3.x) du
//! poste, avec `ast.parse` : c'est le seul juge fiable de « syntaxiquement
//! valide » (07 §2, EXF-PRM-003). Interpréteur absent : échec explicite,
//! jamais un test ignoré (12 §2, décision du 2026-12-12).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::process::{Command, Stdio};

use collabview_core::diff::{DIFF_MAX_EDITS, DiffLine, DiffOp, diff_lines};
use collabview_core::prompt::{
    LaunchBlocker, ParamRule, ParamSchema, ParamSpec, ParamValue, PlacementError, PlacementReason,
    RenderError, SchemaError, check_python_encoding, check_python_placements, launch_blockers,
    placeholders, python_literal, python_str, render, unknown_placeholders,
};
use collabview_core::repo::{Project, ProjectId, Prompt, PromptId, PromptKind};
use proptest::prelude::*;
use proptest::strategy::ValueTree as _;

fn spec(rule: ParamRule) -> ParamSpec {
    ParamSpec {
        rule,
        description: "aide".to_owned(),
    }
}

fn schema(items: Vec<(&str, ParamRule)>) -> ParamSchema {
    ParamSchema::new(
        items
            .into_iter()
            .map(|(n, r)| (n.to_owned(), spec(r)))
            .collect(),
    )
    .unwrap()
}

fn values(items: Vec<(&str, ParamValue)>) -> BTreeMap<String, ParamValue> {
    items.into_iter().map(|(n, v)| (n.to_owned(), v)).collect()
}

fn text_rule() -> ParamRule {
    ParamRule::String { default: None }
}

fn int_rule(min: Option<i64>, max: Option<i64>) -> ParamRule {
    ParamRule::Integer {
        min,
        max,
        default: None,
    }
}

// ------------------------------------------------------------ EXF-PRM-002

#[test]
fn exf_prm_002_missing_wrong_type_out_of_bounds_and_unknown_name_fail() {
    let s = schema(vec![
        ("seed", int_rule(Some(0), Some(10))),
        ("nom", text_rule()),
    ]);
    let body = "x = {{seed}}\ny = {{nom}}\n";
    let ok = render(
        PromptKind::Code,
        body,
        &s,
        &values(vec![
            ("seed", ParamValue::Integer(3)),
            ("nom", ParamValue::Text("a".into())),
        ]),
    )
    .unwrap();
    assert_eq!(ok, "x = (3)\ny = 'a'\n");
    // Manquant : aucune substitution par une chaîne vide.
    assert_eq!(
        render(
            PromptKind::Code,
            body,
            &s,
            &values(vec![("seed", ParamValue::Integer(3))])
        ),
        Err(RenderError::Missing("nom".into()))
    );
    // Mauvais type.
    assert!(matches!(
        render(
            PromptKind::Code,
            body,
            &s,
            &values(vec![
                ("seed", ParamValue::Text("3".into())),
                ("nom", ParamValue::Text("a".into())),
            ])
        ),
        Err(RenderError::WrongType { ref name, expected: "integer" }) if name == "seed"
    ));
    // Hors bornes.
    assert!(matches!(
        render(
            PromptKind::Code,
            body,
            &s,
            &values(vec![
                ("seed", ParamValue::Integer(11)),
                ("nom", ParamValue::Text("a".into())),
            ])
        ),
        Err(RenderError::OutOfBounds { ref name, .. }) if name == "seed"
    ));
    // Nom absent du schéma dans le modèle.
    assert_eq!(
        render(
            PromptKind::Code,
            "{{absent}}",
            &s,
            &values(vec![
                ("seed", ParamValue::Integer(1)),
                ("nom", ParamValue::Text("a".into())),
            ])
        ),
        Err(RenderError::UnknownPlaceholder("absent".into()))
    );
    // Valeur pour un nom absent du schéma.
    assert_eq!(
        render(
            PromptKind::Code,
            "",
            &s,
            &values(vec![
                ("seed", ParamValue::Integer(1)),
                ("nom", ParamValue::Text("a".into())),
                ("autre", ParamValue::Boolean(true)),
            ])
        ),
        Err(RenderError::UnexpectedValue("autre".into()))
    );
}

#[test]
fn exf_prm_002_enum_number_files_and_defaults() {
    let s = schema(vec![
        (
            "res",
            ParamRule::Enum {
                values: vec!["low".into(), "high".into()],
                default: Some("low".into()),
            },
        ),
        (
            "ratio",
            ParamRule::Number {
                min: Some(0.0),
                max: Some(1.0),
                default: None,
            },
        ),
        (
            "photos",
            ParamRule::Files {
                extensions: vec![".jpg".into(), ".png".into()],
                min: 1,
                max: Some(2),
            },
        ),
    ]);
    let body = "{{res}}, {{ratio}}, {{photos}}";
    let base = |ratio: f64, photos: Vec<&str>| {
        values(vec![
            ("ratio", ParamValue::Number(ratio)),
            (
                "photos",
                ParamValue::Files(photos.into_iter().map(str::to_owned).collect()),
            ),
        ])
    };
    assert_eq!(
        render(PromptKind::Text, body, &s, &base(0.5, vec!["a.JPG"])).unwrap(),
        "low, 0.5, a.JPG"
    );
    assert_eq!(
        render(
            PromptKind::Code,
            body,
            &s,
            &base(0.5, vec!["a.jpg", "b.png"])
        )
        .unwrap(),
        "'low', (0.5), ['a.jpg', 'b.png']"
    );
    for bad in [
        base(f64::NAN, vec!["a.jpg"]),
        base(1.5, vec!["a.jpg"]),
        base(0.5, vec![]),
        base(0.5, vec!["a.jpg", "b.jpg", "c.jpg"]),
        base(0.5, vec!["a.gif"]),
        base(0.5, vec!["..\\a.jpg"]),
    ] {
        assert!(
            matches!(
                render(PromptKind::Code, body, &s, &bad),
                Err(RenderError::OutOfBounds { .. })
            ),
            "{bad:?}"
        );
    }
    let mut not_in_enum = base(0.5, vec!["a.jpg"]);
    not_in_enum.insert("res".into(), ParamValue::Text("mid".into()));
    assert!(matches!(
        render(PromptKind::Code, body, &s, &not_in_enum),
        Err(RenderError::OutOfBounds { ref name, .. }) if name == "res"
    ));
}

#[test]
fn exf_prm_002_invalid_schemas_are_refused() {
    let one = |n: &str, r: ParamRule| ParamSchema::new(BTreeMap::from([(n.to_owned(), spec(r))]));
    assert!(matches!(
        one("1x", text_rule()),
        Err(SchemaError::BadName(_))
    ));
    assert!(matches!(
        one(
            "e",
            ParamRule::Enum {
                values: vec![],
                default: None
            }
        ),
        Err(SchemaError::EnumWithoutValues(_))
    ));
    assert!(matches!(
        one("n", int_rule(Some(5), Some(1))),
        Err(SchemaError::MinAboveMax(_))
    ));
    assert!(matches!(
        one(
            "n",
            ParamRule::Integer {
                min: Some(0),
                max: Some(5),
                default: Some(9)
            }
        ),
        Err(SchemaError::BadDefault { .. })
    ));
    assert!(matches!(
        one(
            "f",
            ParamRule::Files {
                extensions: vec!["jpg".into()],
                min: 1,
                max: None
            }
        ),
        Err(SchemaError::BadExtension(..))
    ));
}

fn rule_and_value() -> impl Strategy<Value = (ParamRule, ParamValue)> {
    prop_oneof![
        any::<String>().prop_map(|s| (text_rule(), ParamValue::Text(s))),
        any::<i64>().prop_map(|v| (int_rule(None, None), ParamValue::Integer(v))),
        any::<bool>().prop_map(|b| (ParamRule::Boolean { default: None }, ParamValue::Boolean(b))),
        prop::num::f64::NORMAL.prop_map(|v| (
            ParamRule::Number {
                min: None,
                max: None,
                default: None
            },
            ParamValue::Number(v)
        )),
    ]
}

proptest! {
    /// Toute valeur valide est rendue, jamais vide ; une valeur retirée
    /// fait échouer le rendu au lieu de laisser un trou.
    #[test]
    fn exf_prm_002_render_never_substitutes_an_empty_string(
        (rule, value) in rule_and_value(),
        // Paramètre en position d'expression (EXF-PRM-003, 2026-12-12).
        prefix in "(x[a-z]{0,6} = )?",
        suffix in "(; [a-z]{0,6})?",
    ) {
        let s = ParamSchema::new(BTreeMap::from([("p".to_owned(), spec(rule))])).unwrap();
        let body = format!("{prefix}{{{{p}}}}{suffix}");
        for kind in [PromptKind::Code, PromptKind::Text, PromptKind::Setup] {
            let out = render(kind, &body, &s, &values(vec![("p", value.clone())])).unwrap();
            let inserted = if kind == PromptKind::Text {
                collabview_core::prompt::text_value(&value)
            } else {
                python_literal(&value)
            };
            prop_assert_eq!(out, format!("{prefix}{inserted}{suffix}"));
            prop_assert_eq!(
                render(kind, &body, &s, &BTreeMap::new()),
                Err(RenderError::Missing("p".to_owned()))
            );
        }
    }

    /// Un nom de paramètre inconnu du schéma n'est jamais rendu.
    #[test]
    fn exf_prm_002_unknown_names_always_fail(name in "[a-z_][a-z0-9_]{0,10}") {
        prop_assume!(name != "p");
        let s = schema(vec![("p", text_rule())]);
        let body = format!("{{{{{name}}}}}");
        prop_assert_eq!(
            render(PromptKind::Code, &body, &s, &values(vec![("p", ParamValue::Text("v".into()))])),
            Err(RenderError::UnknownPlaceholder(name))
        );
    }
}

// ------------------------------------------------------------ EXF-PRM-003

const INJECTION: &str = r#""); import os; os.system("x"#;

#[test]
fn exf_prm_003_injection_value_is_rendered_as_a_harmless_string() {
    let s = schema(vec![("nom", text_rule())]);
    let out = render(
        PromptKind::Code,
        "print({{nom}})",
        &s,
        &values(vec![("nom", ParamValue::Text(INJECTION.into()))]),
    )
    .unwrap();
    assert_eq!(out, r#"print('\"); import os; os.system(\"x')"#);
    // L'interpréteur lit une seule chaîne égale à la valeur.
    let tree = python_eval(&[format!(
        "import ast; t = ast.parse({}); print(type(t.body[0].value.args[0]).__name__); print(t.body[0].value.args[0].value == {})",
        python_str(&out),
        python_str(INJECTION)
    )]);
    assert_eq!(tree, ["Constant\nTrue"]);
}

#[test]
fn exf_prm_003_control_characters_are_escaped_on_one_line() {
    let v = "a\nb\r\0\u{7f}\u{85}\u{2028}\\'\"é";
    let lit = python_str(v);
    assert!(!lit.chars().any(char::is_control), "{lit:?}");
    assert!(!lit.contains('\u{2028}'));
    assert_eq!(
        python_eval(&[format!("print({lit} == {})", python_bytes_literal(v))]),
        ["True"]
    );
    assert_eq!(python_literal(&ParamValue::Integer(-5)), "(-5)");
    assert_eq!(python_literal(&ParamValue::Boolean(false)), "False");
}

/// Littéral Python construit autrement (octets UTF-8 décodés) : juge
/// indépendant de `python_str`.
fn python_bytes_literal(v: &str) -> String {
    format!("{}.decode('utf-8')", python_bytes(v))
}

/// Octets UTF-8 de `v` en littéral d'octets Python (`b'\x..'`).
fn python_bytes(v: &str) -> String {
    let hex: String = v.bytes().map(|b| format!("\\x{b:02x}")).collect();
    format!("b'{hex}'")
}

/// Exécute chaque script et rend sa sortie standard (sans la fin de
/// ligne finale).
fn python_eval(scripts: &[String]) -> Vec<String> {
    scripts
        .iter()
        .map(|script| {
            let mut child = Command::new("python")
                .args(["-I", "-X", "utf8", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("interpréteur `python` introuvable : requis par les tests d'EXF-PRM-003");
            child
                .stdin
                .take()
                .unwrap()
                .write_all(script.as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "python : {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout)
                .unwrap()
                .trim_end()
                .replace("\r\n", "\n")
        })
        .collect()
}

/// Modèles Python valides dont les paramètres sont en position
/// d'expression (garantie d'EXF-PRM-003, 07 §2).
const TEMPLATES: &[&str] = &[
    "x = {{p}}\n",
    "print({{p}}, sep='')\n",
    "y = [{{p}}, {{p}}]\nz = {'k': {{p}}}\n",
    "def f(a={{p}}):\n    return a\n",
    "if {{p}} == {{p}}:\n    pass  # p\n",
    "w = {{p}}.__class__\n",
    "v = (lambda: {{p}})()\n",
    "u = 2 ** {{p}} if False else -{{p}}\n",
];

fn any_value() -> impl Strategy<Value = (ParamRule, ParamValue)> {
    let name = "[^/\\\\:\\x00-\\x1f\\x7f-\\u{9f}]{1,12}"
        .prop_filter("ni . ni ..", |n: &String| n != "." && n != "..");
    prop_oneof![
        rule_and_value(),
        prop::collection::vec(name, 1..4).prop_map(|names| (
            ParamRule::Files {
                extensions: vec![],
                min: 1,
                max: None
            },
            ParamValue::Files(names)
        )),
    ]
}

/// Lot de rendus vérifiés par un seul appel à l'interpréteur.
fn assert_python_valid(sources: &[String]) {
    let list: Vec<String> = sources.iter().map(|s| python_str(s)).collect();
    let script = format!(
        "import ast\nfor i, s in enumerate([{}]):\n    try:\n        ast.parse(s)\n    except SyntaxError as e:\n        print(i, e)\nprint('ok')\n",
        list.join(",\n")
    );
    let out = python_eval(&[script]);
    assert_eq!(out, ["ok"], "rendus invalides : {sources:#?}");
}

#[test]
fn exf_prm_003_templates_are_valid_python_before_rendering() {
    let sources: Vec<String> = TEMPLATES.iter().map(|t| (*t).to_owned()).collect();
    assert_python_valid(&sources);
}

#[test]
fn exf_prm_003_rendering_keeps_valid_python_valid() {
    // Tirage reproductible (graine fixe), puis un seul appel à Python.
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let mut rendered = Vec::new();
    for _ in 0..48 {
        let (rule, value) = any_value().new_tree(&mut runner).unwrap().current();
        let s = ParamSchema::new(BTreeMap::from([("p".to_owned(), spec(rule))])).unwrap();
        for t in TEMPLATES {
            for kind in [PromptKind::Code, PromptKind::Setup] {
                rendered.push(render(kind, t, &s, &values(vec![("p", value.clone())])).unwrap());
            }
        }
        rendered.push(
            render(
                PromptKind::Code,
                "x = {{p}}\n",
                &s,
                &values(vec![("p", value)]),
            )
            .unwrap(),
        );
    }
    rendered.push(
        render(
            PromptKind::Code,
            "x = {{p}}\n",
            &schema(vec![("p", text_rule())]),
            &values(vec![("p", ParamValue::Text(INJECTION.into()))]),
        )
        .unwrap(),
    );
    assert_python_valid(&rendered);
}

#[test]
fn exf_prm_003_python_reads_back_the_exact_value() {
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let mut checks = Vec::new();
    for _ in 0..64 {
        let v = any::<String>().new_tree(&mut runner).unwrap().current();
        checks.push(format!(
            "{} == {}",
            python_str(&v),
            python_bytes_literal(&v)
        ));
    }
    let script = format!("print(all([{}]))", checks.join(", "));
    assert_eq!(python_eval(&[script]), ["True"]);
}

// ------------------------------------------------- EXF-PRJ-003, EXF-PRM-004

fn project(output_dir: Option<&str>, executor: Option<&str>) -> Project {
    let at = time::UtcDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    Project {
        id: ProjectId::parse("01kc0000000000000000000000").unwrap(),
        name: "p".into(),
        description: String::new(),
        sensitive: false,
        executor_prompt_id: executor.map(|e| PromptId::parse(e).unwrap()),
        output_dir: output_dir.map(str::to_owned),
        max_run_minutes: 360,
        setup_params_json: "{}".into(),
        created_at: at,
        updated_at: at,
        archived_at: None,
        upload_consent_at: None,
    }
}

fn prompt(kind: PromptKind) -> Prompt {
    Prompt {
        id: PromptId::parse("01kc0000000000000000000001").unwrap(),
        project_id: ProjectId::parse("01kc0000000000000000000000").unwrap(),
        title: "t".into(),
        kind,
        current_version: 1,
        created_at: time::UtcDateTime::from_unix_timestamp(1_800_000_000).unwrap(),
        archived_at: None,
    }
}

#[test]
fn exf_prj_003_project_without_output_dir_cannot_launch() {
    assert_eq!(
        launch_blockers(&project(None, None), &prompt(PromptKind::Code)),
        [LaunchBlocker::OutputDirMissing]
    );
    assert!(
        launch_blockers(
            &project(Some("D:\\sorties"), None),
            &prompt(PromptKind::Code)
        )
        .is_empty()
    );
}

#[test]
fn exf_prm_004_text_prompt_without_executor_is_not_launchable() {
    assert_eq!(
        launch_blockers(
            &project(Some("D:\\sorties"), None),
            &prompt(PromptKind::Text)
        ),
        [LaunchBlocker::NoExecutor]
    );
    assert!(
        launch_blockers(
            &project(Some("D:\\sorties"), Some("01kc0000000000000000000002")),
            &prompt(PromptKind::Text)
        )
        .is_empty()
    );
}

// ------------------------------------------------------------ EXF-PRM-001

fn ops(lines: &[DiffLine]) -> Vec<(DiffOp, &str)> {
    lines.iter().map(|l| (l.op, l.text.as_str())).collect()
}

#[test]
fn exf_prm_001_diff_lists_expected_added_and_removed_lines() {
    let v1 = "import os\nx = 1\ny = 2\nprint(x)\n";
    let v2 = "import os\nx = 10\ny = 2\nz = 3\nprint(x)\n";
    let d = diff_lines(v1, v2, DIFF_MAX_EDITS).unwrap();
    assert_eq!(
        ops(&d),
        [
            (DiffOp::Same, "import os"),
            (DiffOp::Removed, "x = 1"),
            (DiffOp::Added, "x = 10"),
            (DiffOp::Same, "y = 2"),
            (DiffOp::Added, "z = 3"),
            (DiffOp::Same, "print(x)"),
        ]
    );
    assert_eq!(
        ops(&diff_lines("", "a\nb", DIFF_MAX_EDITS).unwrap()),
        [(DiffOp::Added, "a"), (DiffOp::Added, "b")]
    );
    assert_eq!(
        ops(&diff_lines("a\nb", "", DIFF_MAX_EDITS).unwrap()),
        [(DiffOp::Removed, "a"), (DiffOp::Removed, "b")]
    );
    assert!(
        diff_lines("same", "same", DIFF_MAX_EDITS)
            .unwrap()
            .iter()
            .all(|l| l.op == DiffOp::Same)
    );
}

#[test]
fn exf_prm_001_diff_beyond_the_bound_is_refused_not_truncated() {
    let a: String = (0..50).map(|i| format!("a{i}\n")).collect();
    let b: String = (0..50).map(|i| format!("b{i}\n")).collect();
    assert!(diff_lines(&a, &b, 99).is_err());
    assert_eq!(diff_lines(&a, &b, 100).unwrap().len(), 100);
}

proptest! {
    /// Le diff reconstruit exactement les deux versions, et ne compte
    /// jamais plus de modifications que tout retirer puis tout ajouter.
    #[test]
    fn exf_prm_001_diff_rebuilds_both_versions(
        a in prop::collection::vec("[abc]", 0..30),
        b in prop::collection::vec("[abc]", 0..30),
    ) {
        let (old, new) = (a.join("\n"), b.join("\n"));
        let d = diff_lines(&old, &new, DIFF_MAX_EDITS).unwrap();
        let left: Vec<&str> = d.iter().filter(|l| l.op != DiffOp::Added).map(|l| l.text.as_str()).collect();
        let right: Vec<&str> = d.iter().filter(|l| l.op != DiffOp::Removed).map(|l| l.text.as_str()).collect();
        prop_assert_eq!(left, old.lines().collect::<Vec<_>>());
        prop_assert_eq!(right, new.lines().collect::<Vec<_>>());
        let edits = d.iter().filter(|l| l.op != DiffOp::Same).count();
        prop_assert!(edits <= a.len() + b.len());
    }
}

// ------------------------------------------- EXF-PRM-003, placement (2026-12-12)

/// Attaques de la relecture du lot A (jalon 4, `red_literal_injection.md`) :
/// `{{x}}` placé dans un littéral du modèle, ou collé à un préfixe de
/// chaîne. Valeur : (paramètre, modèle).
const ATTACKS: &[(&str, &str)] = &[
    ("f", "p = '/content/in/{{f}}'\n"),
    ("x", "s = '{{x}}'\n"),
    ("x", "s = f\"{{x}}\"\n"),
    ("x", "s = f{{x}}\n"),
];

fn attack_schema() -> ParamSchema {
    schema(vec![
        (
            "f",
            ParamRule::Files {
                extensions: vec![".jpg".into()],
                min: 1,
                max: None,
            },
        ),
        ("x", text_rule()),
    ])
}

#[test]
fn exf_prm_003_parameter_inside_a_template_literal_is_refused() {
    let v = values(vec![
        (
            "f",
            ParamValue::Files(vec![
                "+__import__(chr(111)+chr(115)).system(chr(99))#.jpg".into(),
            ]),
        ),
        (
            "x",
            ParamValue::Text("{__import__(chr(111)+chr(115)).getcwd()}".into()),
        ),
    ]);
    for (name, body) in ATTACKS {
        for kind in [PromptKind::Code, PromptKind::Setup] {
            let r = render(kind, body, &attack_schema(), &v);
            assert!(
                matches!(&r, Err(RenderError::Placement(PlacementError { name: n, line: 1, .. })) if n == name),
                "{body:?} accepté : {r:?}"
            );
            let shown = check_python_placements(kind, body).unwrap_err().to_string();
            assert!(
                shown.contains(&format!("{name:?}")) && shown.contains("ligne 1"),
                "{shown}"
            );
        }
        // Prompt `text` : rendu brut, non concerné.
        assert!(check_python_placements(PromptKind::Text, body).is_ok());
    }
}

#[test]
fn exf_prm_003_each_unsafe_placement_is_refused_with_its_reason_and_line() {
    use PlacementReason::{AfterOperand, BeforeCall, BeforeOperand, Glued, InComment, InString};
    let cases: &[(&str, PlacementReason, usize)] = &[
        ("s = '{{x}}'", InString, 1),
        ("s = \"a {{x}}\"", InString, 1),
        ("s = '''a\n{{x}}'''", InString, 2),
        ("s = \"\"\"\n\n{{x}}\"\"\"", InString, 3),
        ("s = r'{{x}}'", InString, 1),
        ("s = Rb'{{x}}'", InString, 1),
        ("s = BR\"{{x}}\"", InString, 1),
        ("s = u'{{x}}'", InString, 1),
        ("s = F'{{x}}'", InString, 1),
        ("s = fR'{{x}}'", InString, 1),
        ("s = rf'{a}{{x}}'", InString, 1),
        ("s = f'{ {{x}} }'", InString, 1),
        ("s = f'{a:{ {{x}} }}'", InString, 1),
        ("s = f\"{f'{ {{x}} }'}\"", InString, 1),
        ("s = 'a\\'{{x}}'", InString, 1),
        ("s = 'a' \\\n  '{{x}}'", InString, 2),
        ("x = 1  # {{x}}", InComment, 1),
        ("# -*- coding: {{x}} -*-", InComment, 1),
        ("s = f{{x}}", Glued, 1),
        ("s = rb{{x}}", Glued, 1),
        ("s = {{x}}abc", Glued, 1),
        ("s = {{x}}1", Glued, 1),
        ("if{{x}}: pass", Glued, 1),
        ("s = 1{{x}}", Glued, 1),
        ("s = é{{x}}", Glued, 1),
        ("f {{x}}", AfterOperand, 1),
        ("g() {{x}}", AfterOperand, 1),
        ("a[0] {{x}}", AfterOperand, 1),
        ("d = {} {{x}}", AfterOperand, 1),
        ("... {{x}}", AfterOperand, 1),
        ("None {{x}}", AfterOperand, 1),
        ("'a' {{x}}", AfterOperand, 1),
        ("1.5 {{x}}", AfterOperand, 1),
        ("x = {{x}} {{x}}", AfterOperand, 1),
        ("match {{x}}:\n    case _: pass", AfterOperand, 1),
        ("f(a,\n  b\n  {{x}})", AfterOperand, 3),
        ("s = {{x}} 'a'", BeforeOperand, 1),
        ("s = {{x}} y", BeforeOperand, 1),
        ("s = {{x}} 1", BeforeOperand, 1),
        ("s = {{x}} None", BeforeOperand, 1),
        ("s = [{{x}}\n  f'a']", BeforeOperand, 1),
        ("s = {{x}} \\\n 'a'", BeforeOperand, 1),
        ("s = {{x}} ...", BeforeOperand, 1),
        // La valeur serait appelée (cohérent avec `f {{n}}`, 2026-12-12).
        ("s = {{x}}(1)", BeforeCall, 1),
        ("s = {{x}} (1)", BeforeCall, 1),
        ("s = {{x}} \\\n (1)", BeforeCall, 1),
        ("s = [{{x}}\n  ()]", BeforeCall, 1),
    ];
    for (body, reason, line) in cases {
        let e = check_python_placements(PromptKind::Code, body).unwrap_err();
        assert_eq!(
            (e.name.as_str(), e.reason, e.line),
            ("x", *reason, *line),
            "{body:?}"
        );
    }
}

#[test]
fn exf_prm_003_unreadable_or_version_dependent_templates_are_refused() {
    for body in [
        // F-strings lues différemment avant et depuis Python 3.12.
        "s = f\"{x[\"a\"]}\" + {{x}}",
        "s = f'{a#}' ; y = {{x}}",
        "s = f'{a:\\n}' ; y = {{x}}",
        "s = f'\\{a}' ; y = {{x}}",
        "s = f'{a' + {{x}}",
    ] {
        let e = check_python_placements(PromptKind::Code, body).unwrap_err();
        assert!(
            matches!(e.reason, PlacementReason::Ambiguous(1)),
            "{body:?} : {e:?}"
        );
    }
    for body in [
        "s = 'abc\n{{x}}",
        "s = '''abc {{x}}",
        ") {{x}}",
        "a \\ b {{x}}",
        "a = 1\u{1} + {{x}}",
        "s = f'}' + {{x}}",
    ] {
        let e = check_python_placements(PromptKind::Code, body);
        assert!(
            matches!(
                e,
                Err(PlacementError {
                    reason: PlacementReason::Malformed(..) | PlacementReason::InString,
                    ..
                })
            ),
            "{body:?} : {e:?}"
        );
    }
}

/// Paramètres en position d'expression : acceptés.
const LEGITIMATE: &[&str] = &[
    "x = {{x}}",
    "f({{x}}, k={{x}})",
    "y = [{{x}}, 1]",
    "z = {'k': {{x}}, {{x}}: 1}",
    "y = -{{x}} ** 2",
    "def g():\n    return {{x}}",
    "x = \\\n    {{x}}",
    "f(a, \\\n {{x}})",
    "f(a,\n  {{x}})",
    "s = 'abc' + {{x}}",
    "s = f'{a!r:>{w}}' + {{x}}",
    "s = f\"{f'{a}'}\" + {{x}}",
    "t = '''{x}\n''' ; u = {{x}}",
    "# commentaire\nx = {{x}}",
    "n = {{x}}.real",
    "y = {{x}}[0]",
    "y = {{x}} [0] + ({{x}})",
    "if {{x}}:\n    pass\nelif not {{x}}:\n    pass",
    "x = (\n  {{x}}\n)",
    "x = [{{x}}]  # fin",
    "x = {{x}}\r\ny = {{x}}\r\n",
    "s = b'\\x00' ; y = {{x}} ; z = rb'\\'' ; w = {{x}}",
    "s = '\\N{BULLET}' + {{x}}",
    "await_ = lambda: {{x}}",
    "x = é + {{x}}",
    "x = {{x}}\ns = 'chaîne non terminée après le dernier paramètre",
];

#[test]
fn exf_prm_003_parameters_in_expression_position_are_accepted() {
    for body in LEGITIMATE {
        for kind in [PromptKind::Code, PromptKind::Setup] {
            assert_eq!(check_python_placements(kind, body), Ok(()), "{body:?}");
        }
    }
    // Sans paramètre, le modèle n'est pas analysé.
    assert_eq!(
        check_python_placements(PromptKind::Code, "s = f'{x[\"a\"]}' + 'abc"),
        Ok(())
    );
    // Rendus valides (sauf le dernier modèle, invalide après le paramètre).
    let rendered: Vec<String> = LEGITIMATE[..LEGITIMATE.len() - 1]
        .iter()
        .map(|b| {
            render(
                PromptKind::Code,
                b,
                &schema(vec![("x", text_rule())]),
                &values(vec![("x", ParamValue::Text("v".into()))]),
            )
            .unwrap()
        })
        .collect();
    assert_python_valid(&rendered);
}

#[test]
fn exf_prm_002_unknown_names_are_listed_once_in_order_of_appearance() {
    let s = schema(vec![("k", text_rule())]);
    assert_eq!(
        unknown_placeholders("{{b}} {{a}} {{k}} {{b}} {{a}} {{c}} {{b}}", &s),
        ["b", "a", "c"]
    );
}

/// Fragments assemblés au hasard : littéraux de toutes formes, préfixes,
/// commentaires, continuations, parenthèses, valeurs et paramètres.
const FRAGMENTS: &[&str] = &[
    "{{p}}",
    "{{p}}",
    "{{q}}",
    "{{q}}",
    " ",
    " ",
    "\n",
    "x",
    "y = ",
    "f",
    "rb",
    "F",
    "print",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    ", ",
    " = ",
    " + ",
    ".",
    ":",
    "'",
    "\"",
    "'''",
    "\"\"\"",
    "#",
    "\\",
    "\\\n",
    "1",
    "0x1",
    "...",
    "True",
    "None",
    "return ",
    "lambda: ",
    "if ",
    " else ",
    "f'",
    "f\"",
    "rf'",
    "b'",
    "{x}",
    "{{",
    "}}",
    "!r",
    "é",
    ";",
    "\t",
    "a.b",
    "g()",
    "'a'",
    "f'{a}'",
    "\"b\"",
    "not ",
    " and ",
    // Déclarations d'encodage (PEP 263), lues si elles tombent en ligne 1-2.
    "# -*- coding: utf-7 -*-\n",
    "# coding: shift_jis\n",
    "#coding=gbk\n",
    "# coding: big5\n",
    "# coding: johab\n",
    "# coding: latin-1\n",
    "# -*- coding: utf-8 -*-\n",
    "\u{feff}",
];

/// Déclarations d'encodage placées en tête (ligne 1, ou 2 après un
/// commentaire) d'un modèle sur quatre.
const COOKIES: &[&str] = &[
    "# -*- coding: utf-7 -*-\n",
    "#!/x\n# coding: utf-7\n",
    "# coding: shift_jis\n",
    "# coding: gbk\n",
    "# coding: big5\n",
    "# coding: johab\n",
    "\u{feff}# coding: utf-8\n",
    "# coding: utf8\n",
];

fn template() -> impl Strategy<Value = String> {
    let body = prop::collection::vec(prop::sample::select(FRAGMENTS), 1..14);
    prop_oneof![
        3 => body.clone().prop_map(|v| v.concat()),
        1 => (prop::sample::select(COOKIES), body).prop_map(|(c, v)| format!("{c}{}", v.concat())),
    ]
}

fn hostile_text() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        Just("+__import__(chr(111)+chr(115)).system(chr(99))#".to_owned()),
        Just("{__import__(chr(111)+chr(115)).getcwd()}".to_owned()),
        Just("'+g()+'".to_owned()),
        Just("\")+g()#".to_owned()),
        Just("}{g()}{".to_owned()),
        "[ -~]{0,12}",
        prop::sample::select(ENCODING_ATTACKS).prop_map(str::to_owned),
        "[\u{80}-\u{7ff}\u{800}-\u{ffff}\u{10000}-\u{10ffff}'+\\\\-]{0,8}",
    ]
}

/// Valeurs non ASCII hostiles (réfuteur, encodage, 2026-12-12) : `+ACc-`
/// se lit `'` en utf-7 ; le dernier octet UTF-8 de U+00C1, U+0801, U+0861,
/// U+0804 est un octet de tête de shift_jis, gbk, big5, johab.
const ENCODING_ATTACKS: &[&str] = &[
    "x+ACc-+AF0-+ADs-g()+ACM-",
    "+ACc-+ADs-g()+ACM-",
    "+ACc-+ACs-g()+ACs-+ACc-",
    "\u{c1}'+g()#",
    "\u{801}'+g()#",
    "\u{861}'+g()#",
    "\u{804}'+g()#",
];

/// Modèle avec chaque paramètre remplacé par un nom neutre.
fn baseline(t: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    for p in placeholders(t) {
        out.push_str(&t[last..p.start]);
        out.push_str(if p.name == "p" { "_P_" } else { "_Q_" });
        last = p.end;
    }
    out.push_str(&t[last..]);
    out
}

const AST_JUDGE: &str = r"import ast, warnings
warnings.simplefilter('ignore')
def calls(t):
    return sum(isinstance(n, ast.Call) for n in ast.walk(t))
def names(t):
    return {n.id for n in ast.walk(t) if isinstance(n, ast.Name)} - {'_P_', '_Q_'}
parsed = 0
for i, (b, r) in enumerate(PAIRS):
    try:
        rt = ast.parse(r)
    except (SyntaxError, ValueError):
        continue
    parsed += 1
    try:
        bt = ast.parse(b)
    except (SyntaxError, ValueError):
        print('modèle illisible', i, repr(b), repr(r))
        continue
    if calls(rt) != calls(bt) or not names(rt) <= names(bt):
        print('appel ou nom ajouté', i, repr(b), repr(r))
print('rendus lus', parsed >= 100)
";

#[test]
fn exf_prm_003_accepted_template_never_gains_a_call_whatever_the_values() {
    // Tirage reproductible, puis un seul appel à `python -I` (`ast.parse`) :
    // tout rendu lisible d'un modèle accepté a autant d'appels que le
    // modèle (paramètres remplacés par un nom), et aucun nom nouveau.
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let s = schema(vec![("p", text_rule()), ("q", int_rule(None, None))]);
    let mut pairs = Vec::new();
    let mut refused = 0;
    while pairs.len() < 2_000 {
        let t = template().new_tree(&mut runner).unwrap().current();
        // `{` + `{x}` + `}` forme `{{x}}`, hors schéma : refusé ailleurs.
        if !unknown_placeholders(&t, &s).is_empty() {
            continue;
        }
        if check_python_placements(PromptKind::Code, &t).is_err()
            || check_python_encoding(PromptKind::Code, &t).is_err()
        {
            refused += 1;
            continue;
        }
        // Une valeur hostile quelconque, puis une attaque d'encodage.
        for p in [
            hostile_text().new_tree(&mut runner).unwrap().current(),
            prop::sample::select(ENCODING_ATTACKS)
                .new_tree(&mut runner)
                .unwrap()
                .current()
                .to_owned(),
        ] {
            let q = any::<i64>().new_tree(&mut runner).unwrap().current();
            let v = values(vec![
                ("p", ParamValue::Text(p)),
                ("q", ParamValue::Integer(q)),
            ]);
            let out = render(PromptKind::Code, &t, &s, &v).unwrap();
            // Octets UTF-8, comme dans `main.py` : `ast.parse` d'octets
            // applique la déclaration d'encodage (ignorée pour une `str`).
            pairs.push(format!(
                "({}, {})",
                python_bytes(&baseline(&t)),
                python_bytes(&out)
            ));
        }
    }
    assert!(refused > 0);
    let script = AST_JUDGE.replace("PAIRS", &format!("[{}]", pairs.join(",\n")));
    assert_eq!(python_eval(&[script]), ["rendus lus True"]);
}

// ------------------------------------------ mutations survivantes (2026-12-12)

#[test]
fn exf_prm_004_archived_project_blocks_launch_even_if_the_prompt_is_not() {
    let mut archived = project(Some(r"D:\sorties"), None);
    archived.archived_at = Some(archived.created_at);
    assert_eq!(
        launch_blockers(&archived, &prompt(PromptKind::Code)),
        [LaunchBlocker::Archived]
    );
}

#[test]
fn exf_prm_003_unicode_line_separators_are_escaped() {
    assert_eq!(python_str("a\u{2028}b"), r"'a\u2028b'");
    assert_eq!(python_str("a\u{2029}b"), r"'a\u2029b'");
}

#[test]
fn exf_prm_002_a_colon_is_refused_in_a_file_name() {
    let s = schema(vec![(
        "f",
        ParamRule::Files {
            extensions: vec![],
            min: 1,
            max: None,
        },
    )]);
    for bad in ["C:a.jpg", "a.jpg:flux", ":"] {
        assert!(
            matches!(
                render(
                    PromptKind::Code,
                    "x = {{f}}",
                    &s,
                    &values(vec![("f", ParamValue::Files(vec![bad.into()]))])
                ),
                Err(RenderError::OutOfBounds { ref name, .. }) if name == "f"
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn exf_prm_003_deeply_nested_f_strings_are_refused_without_exhausting_the_stack() {
    let strings = format!("s = {} + {{{{x}}}}", "f\"{f'{".repeat(100_000));
    let specs = format!("s = f'{{a:{}' + {{{{x}}}}", "{b:".repeat(100_000));
    for body in [strings, specs] {
        let e = check_python_placements(PromptKind::Code, &body).unwrap_err();
        assert!(
            matches!(
                e.reason,
                PlacementReason::Malformed(..) | PlacementReason::Ambiguous(..)
            ),
            "{e:?}"
        );
    }
}
