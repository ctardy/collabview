//! Déclaration d'encodage d'un prompt Python (`code`, `setup`),
//! EXF-PRM-003, décision du 2026-12-12 (07 §2).
//!
//! Le code rendu est écrit en UTF-8 dans `main.py`, puis lu par
//! `python -u main.py`. Une déclaration PEP 263 (`# -*- coding: X -*-`) en
//! ligne 1 ou 2 fait relire **tout** le fichier dans l'encodage `X` : les
//! octets d'un littéral produit en UTF-8 peuvent alors fermer la chaîne
//! (`utf-7` lit `+ACc-` comme `'` ; en `shift_jis`, `gbk`, `big5`… un
//! octet de tête avale le `\` d'échappement). L'analyse du placement
//! (`placement`) suppose une lecture en UTF-8 : toute déclaration autre
//! qu'UTF-8 est donc refusée, à l'enregistrement et au rendu.
//!
//! Règle de Python (référence du langage, 2.1.4 « Encoding declarations »,
//! et `Parser/tokenizer.c` de CPython 3.12 : `check_bom`,
//! `get_coding_spec`, `check_coding_spec`, vérifiés le 2026-12-12) :
//! - seules les lignes 1 et 2 sont lues ; la ligne 2 seulement si la
//!   ligne 1 ne contient qu'un commentaire ou des blancs ;
//! - la ligne doit commencer (après ` `, `\t`, `\f`) par `#` ;
//! - `coding` suivi de `:` ou `=`, de blancs, puis d'un nom
//!   `[-\w.]+` ;
//! - un BOM UTF-8 initial est ignoré ; suivi d'une déclaration autre que
//!   `utf-8`, il donne une `SyntaxError`.
//!
//! Choix prudents (« le doute se règle par un refus ») :
//! - les lignes sont découpées de deux façons, par `\n` seul (lecture d'une
//!   chaîne par `compile`/`ast.parse`) et par `\n`, `\r\n` ou `\r` (lecture
//!   d'un fichier) : une déclaration vue par l'une ou l'autre compte ;
//! - **toutes** les déclarations d'une ligne sont vérifiées (Python ne
//!   retient que la première) ; tout blanc ASCII précède `#` ou le nom ;
//!   un nom s'étend à tout caractère alphanumérique Unicode ;
//! - noms acceptés, après passage en minuscules et `_` → `-` : `utf-8`,
//!   `utf8` et les alias de `utf_8` dans `encodings.aliases` (`u8`, `utf`,
//!   `utf8-ucs2`, `utf8-ucs4`). `cp65001` (alias seulement depuis
//!   Python 3.8) et les formes `utf-8-…` que le tokenizer ramène à `utf-8`
//!   (`utf-8-sig`…) sont refusés.

/// Noms d'encodage acceptés, normalisés (minuscules, `_` → `-`).
const UTF8_NAMES: &[&str] = &["utf-8", "utf8", "u8", "utf", "utf8-ucs2", "utf8-ucs4"];

/// Déclaration d'encodage refusée dans un prompt Python (`INVALID_INPUT` à
/// l'enregistrement, et de nouveau au rendu).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "ligne {line} : déclaration d'encodage {encoding:?} refusée ; un prompt Python est lu en UTF-8 (`# -*- coding: utf-8 -*-` ou aucune déclaration)"
)]
pub struct EncodingError {
    /// Ligne de la déclaration (1 ou 2).
    pub line: usize,
    /// Nom déclaré, tel qu'écrit.
    pub encoding: String,
}

/// `true` si `name` désigne UTF-8 pour Python (voir la règle du module).
fn is_utf8_name(name: &str) -> bool {
    let norm = name.to_ascii_lowercase().replace('_', "-");
    UTF8_NAMES.contains(&norm.as_str())
}

/// Blanc ASCII, `\r` compris (une ligne découpée par `\n` seul peut en
/// contenir) : compter plus de blancs ne fait que lire plus de lignes.
fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0b' | '\x0c' | '\r')
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// Nature d'une des deux premières lignes.
enum Line<'a> {
    /// Commentaire seul ou blancs : la ligne suivante est encore lue.
    CommentOrBlank(Vec<&'a str>),
    /// Autre chose : la lecture des déclarations s'arrête.
    Code,
}

/// Déclarations (noms non vides) d'une ligne.
fn read_line(line: &str) -> Line<'_> {
    let rest = line.trim_start_matches(is_blank);
    if rest.is_empty() {
        return Line::CommentOrBlank(Vec::new());
    }
    if !rest.starts_with('#') {
        return Line::Code;
    }
    let mut names = Vec::new();
    let mut from = 0;
    while let Some(p) = rest[from..].find("coding") {
        let after = from + p + "coding".len();
        from = after;
        let Some(sep) = rest[after..].chars().next() else {
            break;
        };
        if sep != ':' && sep != '=' {
            continue;
        }
        let start = after + 1;
        let start =
            start + (rest[start..].len() - rest[start..].trim_start_matches(is_blank).len());
        let len: usize = rest[start..]
            .chars()
            .take_while(|&c| is_name_char(c))
            .map(char::len_utf8)
            .sum();
        if len > 0 {
            names.push(&rest[start..start + len]);
        }
    }
    Line::CommentOrBlank(names)
}

/// Deux premières lignes, découpées par `\n` seul ou par toute fin de
/// ligne.
fn first_two_lines(body: &str, universal: bool) -> [&str; 2] {
    let mut out = [""; 2];
    let mut rest = body;
    for slot in &mut out {
        let end = if universal {
            rest.find(['\n', '\r'])
        } else {
            rest.find('\n')
        };
        let Some(end) = end else {
            *slot = rest;
            break;
        };
        *slot = &rest[..end];
        let nl = if rest[end..].starts_with("\r\n") {
            2
        } else {
            1
        };
        rest = &rest[end + nl..];
    }
    out
}

/// Vérifie qu'aucune déclaration d'encodage autre qu'UTF-8 n'est lue par
/// Python dans `body` (voir la règle du module).
///
/// # Errors
/// [`EncodingError`] : première déclaration refusée.
pub(super) fn check(body: &str) -> Result<(), EncodingError> {
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    for universal in [true, false] {
        for (i, line) in first_two_lines(body, universal).into_iter().enumerate() {
            match read_line(line) {
                Line::Code => break,
                Line::CommentOrBlank(names) => {
                    if let Some(bad) = names.into_iter().find(|n| !is_utf8_name(n)) {
                        return Err(EncodingError {
                            line: i + 1,
                            encoding: bad.to_owned(),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}
