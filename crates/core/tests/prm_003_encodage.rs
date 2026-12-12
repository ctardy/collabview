//! EXF-PRM-003, encodage (décision du 2026-12-12, 07 §2). Attaques du
//! réfuteur : un modèle qui déclare un encodage PEP 263 (`# coding: …`,
//! lignes 1-2 de `main.py`, exécuté par `python -u main.py`) change la
//! lecture des octets du rendu. Un littéral produit en UTF-8 était alors
//! relu autrement et la valeur fermait la chaîne :
//! - `utf-7` : `+ACc-` se lit `'` ;
//! - `shift_jis`, `cp932`, `gbk`, `big5`, `johab` : un caractère dont le
//!   dernier octet UTF-8 est un octet de tête du codec avale le `\` de `\'`.
//!
//! Correctif : (a) toute déclaration autre qu'UTF-8 est refusée à
//! l'enregistrement et au rendu ; (b) les littéraux rendus sont en pur
//! ASCII.
//!
//! Juge : `python -I` + `ast.parse` / `ast.literal_eval` sur les **octets**
//! (jamais exécutés). Interpréteur absent : échec explicite.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::process::{Command, Stdio};

use collabview_core::prompt::{
    EncodingError, ParamRule, ParamSchema, ParamSpec, ParamValue, RenderError,
    check_python_encoding, check_python_placements, python_literal, python_str, render,
};
use collabview_core::repo::PromptKind;
use proptest::prelude::*;
use proptest::strategy::ValueTree as _;

/// Sortie de `python -I -`, le script lu sur l'entrée standard (aucune
/// limite de longueur de la ligne de commande) ; les octets à juger y sont
/// écrits en littéral d'octets ([`bytes_literal`]).
fn python(script: &str) -> String {
    let mut child = Command::new("python")
        .args(["-I", "-"])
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
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    )
}

/// Nombre d'appels (`ast.Call`) du programme `src`, lu comme `main.py`.
fn python_call_count(src: &[u8]) -> String {
    python(&format!(
        "import ast\nt = ast.parse({})\nprint(sum(isinstance(n, ast.Call) for n in ast.walk(t)))",
        bytes_literal(src)
    ))
}

/// Littéral d'octets Python (`b'\x..'`), indépendant de `python_str`.
fn bytes_literal(v: &[u8]) -> String {
    let hex: String = v.iter().map(|b| format!("\\x{b:02x}")).collect();
    format!("b'{hex}'")
}

fn files_schema() -> ParamSchema {
    let mut m = BTreeMap::new();
    m.insert(
        "f".to_owned(),
        ParamSpec {
            rule: ParamRule::Files {
                extensions: vec![".jpg".to_owned()],
                min: 1,
                max: None,
            },
            description: "aide".to_owned(),
        },
    );
    ParamSchema::new(m).unwrap()
}

fn files(name: &str) -> BTreeMap<String, ParamValue> {
    BTreeMap::from([("f".to_owned(), ParamValue::Files(vec![name.to_owned()]))])
}

/// Attaque du réfuteur, juge inchangé : refus à l'enregistrement ou au
/// rendu, sinon rendu sans aucun appel.
fn attack(cookie: &str, file_name: &str) {
    let body = format!("# -*- coding: {cookie} -*-\np = {{{{f}}}}\n");
    if check_python_placements(PromptKind::Code, &body).is_err()
        || check_python_encoding(PromptKind::Code, &body).is_err()
    {
        return; // refusé à l'enregistrement : attaque fermée
    }
    let Ok(out) = render(PromptKind::Code, &body, &files_schema(), &files(file_name)) else {
        return; // refusé au rendu : attaque fermée
    };
    assert_eq!(
        python_call_count(out.as_bytes()),
        "0",
        "modèle accepté {body:?}, rendu {out:?} : le nom de fichier ajoute un appel"
    );
}

const UTF7_NAME: &str = "x+ACc-+AF0-+ADs-__import__(+ACc-os+ACc-).system(+ACc-id+ACc-)+ACM-.jpg";

/// Codec multi-octets et caractère imprimable dont le dernier octet UTF-8
/// est un octet de tête du codec (trouvés par recherche exhaustive sur le
/// plan de base, `python -I`, 2026-12-12).
const MULTIBYTE: &[(&str, char)] = &[
    ("shift_jis", '\u{c1}'),
    ("cp932", '\u{c1}'),
    ("gbk", '\u{801}'),
    ("big5", '\u{861}'),
    ("johab", '\u{804}'),
];

fn multibyte_name(c: char) -> String {
    format!("{c}']; __import__(chr(111)+chr(115)).system(chr(105)+chr(100))#.jpg")
}

#[test]
fn exf_prm_003_utf7_cookie_cannot_let_a_file_name_close_the_string() {
    attack("utf-7", UTF7_NAME);
}

#[test]
fn exf_prm_003_multibyte_cookie_cannot_swallow_the_escaping_backslash() {
    for (cookie, c) in MULTIBYTE {
        attack(cookie, &multibyte_name(*c));
    }
}

// ------------------------------------------------- (a) déclaration refusée

/// `body` refusé (enregistrement et rendu, `code` et `setup`) pour la
/// déclaration `encoding` en ligne `line` ; accepté en prompt `text`.
fn assert_refused(body: &str, line: usize, encoding: &str) {
    for kind in [PromptKind::Code, PromptKind::Setup] {
        let e = check_python_encoding(kind, body);
        assert_eq!(
            e,
            Err(EncodingError {
                line,
                encoding: encoding.to_owned()
            }),
            "{body:?}"
        );
        let shown = e.unwrap_err().to_string();
        assert!(
            shown.contains(&format!("ligne {line}")) && shown.contains(&format!("{encoding:?}")),
            "{shown}"
        );
        let with_param = format!("{body}\np = {{{{f}}}}\n");
        assert!(
            matches!(
                render(kind, &with_param, &files_schema(), &files("a.jpg")),
                Err(RenderError::Encoding(EncodingError { line: l, .. })) if l == line
            ),
            "{with_param:?}"
        );
    }
    assert_eq!(check_python_encoding(PromptKind::Text, body), Ok(()));
}

/// Python lit chaque modèle en UTF-8 : une chaîne `é` ajoutée au modèle se
/// relit `é` (octets, `ast.parse` + `ast.literal_eval`).
fn assert_python_reads_utf8(bodies: &[&str]) {
    let items: Vec<String> = bodies
        .iter()
        .map(|b| bytes_literal(format!("{b}\ns = '\u{e9}'\n").as_bytes()))
        .collect();
    let script = format!(
        "import ast\nfor i, b in enumerate([{}]):\n    t = ast.parse(b)\n    v = ast.literal_eval(t.body[-1].value)\n    print(i, v == '\\xe9')\n",
        items.join(", ")
    );
    let out = python(&script);
    let expected: Vec<String> = (0..bodies.len()).map(|i| format!("{i} True")).collect();
    assert_eq!(out.replace("\r\n", "\n"), expected.join("\n"), "{bodies:?}");
}

#[test]
fn exf_prm_003_utf7_declaration_is_refused() {
    assert_refused("# -*- coding: utf-7 -*-", 1, "utf-7");
    assert_refused("# coding=UTF-7", 1, "UTF-7");
}

#[test]
fn exf_prm_003_shift_jis_declaration_is_refused() {
    assert_refused("# -*- coding: shift_jis -*-", 1, "shift_jis");
}

#[test]
fn exf_prm_003_cp932_declaration_is_refused() {
    assert_refused("# vim:fileencoding=cp932", 1, "cp932");
}

#[test]
fn exf_prm_003_gbk_declaration_is_refused() {
    assert_refused("#coding:gbk", 1, "gbk");
}

#[test]
fn exf_prm_003_big5_declaration_is_refused() {
    assert_refused("\t\u{c} # -*- coding:\tbig5 -*-", 1, "big5");
}

#[test]
fn exf_prm_003_johab_declaration_is_refused() {
    assert_refused("# -*- coding: johab -*-", 1, "johab");
}

#[test]
fn exf_prm_003_latin1_declaration_is_refused() {
    assert_refused("# -*- coding: latin-1 -*-", 1, "latin-1");
    assert_refused("# coding: iso-8859-1", 1, "iso-8859-1");
}

#[test]
fn exf_prm_003_declaration_on_line_2_is_refused() {
    assert_refused("#!/usr/bin/env python\n# -*- coding: utf-7 -*-", 2, "utf-7");
    assert_refused("\n# coding: gbk", 2, "gbk");
    assert_refused("   \n# coding: latin-1", 2, "latin-1");
    // Fins de ligne `\r\n` et `\r` seul (lecture d'un fichier).
    assert_refused("# a\r\n# coding: big5", 2, "big5");
    assert_refused("# a\r# coding: big5", 2, "big5");
}

#[test]
fn exf_prm_003_declaration_without_effect_is_accepted() {
    let bodies = [
        // Ligne 3 : sans effet pour Python.
        "#\n#\n# -*- coding: utf-7 -*-",
        "x = 1\n#\n# coding: latin-1",
        // Ligne 2 après une ligne de code : sans effet.
        "x = 1\n# coding: latin-1",
        // Pas en tête de ligne : sans effet.
        "x = 1  # coding: utf-7",
        "s = '# coding: latin-1'",
        // `coding` sans `:` ni `=`, ou en majuscules : sans effet.
        "# coding utf-7",
        "# CODING: utf-7",
    ];
    for body in bodies {
        assert_eq!(
            check_python_encoding(PromptKind::Code, body),
            Ok(()),
            "{body:?}"
        );
    }
    assert_python_reads_utf8(&bodies);
}

#[test]
fn exf_prm_003_utf8_declarations_and_aliases_are_accepted() {
    let bodies = [
        "# -*- coding: utf-8 -*-",
        "# coding=UTF-8",
        "# coding: utf_8",
        "# coding: utf8",
        "# coding: UTF8",
        "# coding: u8",
        "# coding: utf",
        "# coding: utf8_ucs2",
        "# coding: utf8-ucs4",
        "#!/usr/bin/env python\n# -*- coding: utf-8 -*-",
        "# coding: utf-8 -*- vim: fileencoding=utf8",
    ];
    for body in bodies {
        assert_eq!(
            check_python_encoding(PromptKind::Code, body),
            Ok(()),
            "{body:?}"
        );
    }
    assert_python_reads_utf8(&bodies);
}

#[test]
fn exf_prm_003_doubtful_declarations_are_refused() {
    // Lus comme UTF-8 par CPython 3.12, mais hors de la liste prudente :
    // `cp65001` n'est un alias que depuis Python 3.8, `utf-8-…` dépend de
    // la normalisation propre au tokenizer.
    assert_refused("# coding: cp65001", 1, "cp65001");
    assert_refused("# coding: utf-8-sig", 1, "utf-8-sig");
    assert_refused("# coding: utf-8.", 1, "utf-8.");
    // Python ne retient que la première ; toutes sont vérifiées.
    assert_refused("# coding: utf-8 coding: utf-7", 1, "utf-7");
    // Nom vide puis nom lu plus loin (comme Python).
    assert_refused("# coding: -*- coding=latin-1", 1, "-");
    // `\r` seul : la ligne 3 d'un fichier est la ligne 1 d'une chaîne
    // découpée par `\n` ; les deux lectures comptent.
    assert_refused("# a\r# b\r# coding: latin-1\n", 1, "latin-1");
    // Lettre non ASCII dans le nom (CPython s'arrête à `utf`, alias
    // d'UTF-8) : refusé par prudence.
    assert_refused("# coding: utf\u{e9}8", 1, "utf\u{e9}8");
}

#[test]
fn exf_prm_003_bom_then_declaration() {
    // BOM UTF-8 ignoré par Python ; suivi d'une autre déclaration : refusé
    // (Python lève alors une `SyntaxError`, vérifié ci-dessous).
    assert_refused("\u{feff}# coding: latin-1", 1, "latin-1");
    assert_refused("\u{feff}#!/x\n# coding: utf-7", 2, "utf-7");
    let ok = ["\u{feff}# coding: utf-8", "\u{feff}x = 1"];
    for body in ok {
        assert_eq!(
            check_python_encoding(PromptKind::Code, body),
            Ok(()),
            "{body:?}"
        );
    }
    assert_python_reads_utf8(&ok);
    assert!(
        python(&format!(
            "import ast\ntry:\n    ast.parse({})\nexcept SyntaxError as e:\n    print('SyntaxError', e.msg)",
            bytes_literal("\u{feff}# coding: latin-1\ns = 1\n".as_bytes())
        ))
        .starts_with("SyntaxError encoding problem"),
    );
}

// --------------------------------------------------- (b) littéraux ASCII

#[test]
fn exf_prm_003_ascii_literals_resist_a_multibyte_declaration_on_their_own() {
    // Sans la règle (a) (substitution faite à la main) : le littéral ASCII
    // reste une seule chaîne dans tout codec compatible ASCII.
    for (cookie, c) in MULTIBYTE {
        let lit = python_literal(&ParamValue::Files(vec![multibyte_name(*c)]));
        assert!(lit.is_ascii(), "{lit}");
        let out = format!("# -*- coding: {cookie} -*-\np = {lit}\n");
        assert_eq!(python_call_count(out.as_bytes()), "0", "{out:?}");
    }
}

#[test]
fn exf_prm_003_non_ascii_is_escaped_without_surrogate_pairs() {
    assert_eq!(python_str("\u{e9}"), r"'\xe9'");
    assert_eq!(python_str("\u{a0}\u{ff}"), r"'\xa0\xff'");
    assert_eq!(python_str("\u{801}\u{ffff}"), r"'\u0801\uffff'");
    assert_eq!(python_str("\u{1f600}"), r"'\U0001f600'");
    assert_eq!(python_str("\u{10ffff}"), r"'\U0010ffff'");
    assert_eq!(python_str("a~ \u{7f}"), r"'a~ \x7f'");
}

fn hostile_value() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        "\\PC{0,8}",
        "[\u{80}-\u{7ff}\u{800}-\u{d7ff}\u{e000}-\u{ffff}\u{10000}-\u{10ffff}'\"\\\\+-]{0,8}",
        Just(UTF7_NAME.to_owned()),
        Just(multibyte_name('\u{c1}')),
        Just("\u{d7ff}\u{e000}\u{fffd}\u{feff}\u{10000}\u{10ffff}".to_owned()),
    ]
}

#[test]
fn exf_prm_003_literals_are_ascii_and_read_back_exactly_by_literal_eval() {
    // Tirage reproductible, puis un seul appel à `python -I` :
    // `ast.literal_eval` du littéral (octets ASCII) rend la valeur d'origine
    // (octets UTF-8 décodés, juge indépendant de `python_str`).
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let mut pairs = Vec::new();
    for _ in 0..512 {
        let v = hostile_value().new_tree(&mut runner).unwrap().current();
        let lit = python_str(&v);
        assert!(lit.is_ascii(), "{lit}");
        let files = python_literal(&ParamValue::Files(vec![v.clone(), v.clone()]));
        assert!(files.is_ascii(), "{files}");
        pairs.push(format!(
            "({}, {})",
            bytes_literal(lit.as_bytes()),
            bytes_literal(v.as_bytes())
        ));
    }
    let script = format!(
        "import ast\nP = [{}]\nbad = [i for i, (l, v) in enumerate(P) if ast.literal_eval(l.decode('ascii')) != v.decode('utf-8')]\nprint(len(P), bad)",
        pairs.join(",\n")
    );
    assert_eq!(python(&script), "512 []");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn exf_prm_003_rendering_an_ascii_template_gives_ascii(
        v in hostile_value(),
        n in any::<i64>(),
        x in any::<f64>().prop_filter("fini", |x| x.is_finite()),
    ) {
        let schema = ParamSchema::new(BTreeMap::from([
            ("s".to_owned(), ParamSpec { rule: ParamRule::String { default: None }, description: "a".into() }),
            ("n".to_owned(), ParamSpec { rule: ParamRule::Integer { min: None, max: None, default: None }, description: "a".into() }),
            ("x".to_owned(), ParamSpec { rule: ParamRule::Number { min: None, max: None, default: None }, description: "a".into() }),
            ("f".to_owned(), ParamSpec { rule: ParamRule::Files { extensions: vec![], min: 1, max: None }, description: "a".into() }),
        ])).unwrap();
        let name: String = v.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':')).collect();
        let name = if name.is_empty() || name == "." || name == ".." { "a".to_owned() } else { name };
        let values = BTreeMap::from([
            ("s".to_owned(), ParamValue::Text(v.clone())),
            ("n".to_owned(), ParamValue::Integer(n)),
            ("x".to_owned(), ParamValue::Number(x)),
            ("f".to_owned(), ParamValue::Files(vec![name.clone()])),
        ]);
        let ascii = "# -*- coding: utf-8 -*-\na = ({{s}}, {{n}}, {{x}}, {{f}})\n";
        let out = render(PromptKind::Code, ascii, &schema, &values).unwrap();
        prop_assert!(out.is_ascii(), "{out:?}");
        // Modèle non ASCII : exactement le modèle plus des littéraux ASCII.
        let wide = "# \u{e9}t\u{e9}\nb = [{{s}}, '\u{1f600}', {{f}}]\n";
        let out = render(PromptKind::Setup, wide, &schema, &values).unwrap();
        let s_lit = python_literal(&ParamValue::Text(v));
        let f_lit = python_literal(&ParamValue::Files(vec![name]));
        prop_assert!(s_lit.is_ascii() && f_lit.is_ascii());
        prop_assert_eq!(
            out,
            format!("# \u{e9}t\u{e9}\nb = [{s_lit}, '\u{1f600}', {f_lit}]\n")
        );
    }
}
