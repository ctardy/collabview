//! Placement des paramètres dans un prompt Python (`code`, `setup`),
//! EXF-PRM-003, décision du 2026-12-12 (07 §2).
//!
//! Un `{{nom}}` est rendu comme un littéral Python (chaîne, nombre entre
//! parenthèses, booléen, liste). Il n'est sûr qu'en **position
//! d'expression** : à l'intérieur d'un littéral du modèle, la valeur
//! pourrait fermer la chaîne (`'…{{f}}…'`) ou ouvrir une expression de
//! f-string (`f"{{x}}"`) et s'exécuter. Ce module est un analyseur lexical
//! minimal de Python (sans dépendance), suffisant pour refuser à
//! l'enregistrement tout paramètre :
//! - **dans une chaîne** : simple, double, triple, avec ou sans préfixe
//!   (`r`, `b`, `u`, `f`, `t` et leurs combinaisons, toutes casses), y
//!   compris les f-strings et leurs champs `{…}` imbriqués ;
//! - **dans un commentaire** `#` : refusé plutôt qu'ignoré. Le rendu y
//!   serait inerte (aucune fin de ligne n'est jamais rendue), mais une
//!   valeur dans un commentaire n'a aucun effet utile, et les lignes 1 et 2
//!   peuvent porter une déclaration d'encodage (`# coding: …`, PEP 263).
//!   Ce refus ne suffit **pas** contre une déclaration écrite par le modèle
//!   lui-même : elle est traitée par `encoding` (voir plus bas) ;
//! - **collé** à un nom, un préfixe de chaîne ou un chiffre (`f{{x}}`,
//!   `{{x}}abc`, `return{{x}}`) : les jetons fusionneraient ;
//! - **juste après une valeur** (nom, nombre, chaîne, `...`, `True`,
//!   `False`, `None`, `)`, `]`, `}` ou autre paramètre), même séparé par
//!   des espaces : `f {{n}}` rendu `f (5)` serait un **appel** absent du
//!   modèle ; de même, **juste avant une valeur** (`{{x}} 'a'`, `{{x}} y`) ;
//! - **juste avant `(`** (`{{x}}(1)`, `{{x}} (1)`) : la valeur serait
//!   appelée. Aucun littéral rendu (chaîne, nombre, booléen, liste) n'est
//!   appelable : le refus n'écarte aucun usage légitime. L'indice
//!   (`{{f}}[0]`) et l'attribut (`{{n}}.real`) restent acceptés.
//!
//! Prudence (« zéro supposition ») : la version de Python du runtime n'est
//! pas fixée par la spécification, et la lecture d'une f-string a changé en
//! 3.12 (PEP 701). Une f-string dont la fin diffère entre les deux lectures
//! (guillemet du même type, `\` ou `#` dans un champ `{…}`) est refusée
//! comme ambiguë ; de même tout modèle que cet analyseur ne sait pas lire
//! (chaîne non terminée, parenthèse fermante orpheline, caractère de
//! contrôle, `\` hors chaîne qui n'est pas une continuation de ligne).
//! L'analyse s'arrête après le dernier paramètre : la suite du modèle ne
//! change pas le placement des paramètres déjà vérifiés.
//!
//! Hypothèse de lecture : l'analyse lit le modèle **en UTF-8**, et ne vaut
//! que si Python lit `main.py` de même. Rien ici ne le garantit ; deux
//! règles le font (07 §2, 2026-12-12) : toute déclaration d'encodage autre
//! qu'UTF-8 en ligne 1 ou 2 est refusée (`encoding`), et les littéraux
//! rendus sont en pur ASCII (`python_str`), donc lus de même dans tout
//! encodage compatible ASCII.
//!
//! L'analyse travaille sur les octets UTF-8 : tous les délimiteurs de
//! Python sont ASCII, et un octet non ASCII (partie d'un caractère UTF-8)
//! hors chaîne ne peut appartenir qu'à un identifiant ; il est donc traité
//! comme tel, ce qui est le choix prudent pour le refus des jetons collés.

use super::Placeholder;

/// Raison du refus d'un paramètre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementReason {
    /// Dans une chaîne ou une f-string du modèle.
    InString,
    /// Dans un commentaire `#`.
    InComment,
    /// Collé à un nom, un préfixe de chaîne ou un chiffre.
    Glued,
    /// Juste après une valeur : le rendu formerait un appel, un indice ou
    /// une concaténation absents du modèle.
    AfterOperand,
    /// Suivi directement d'une valeur (nom, nombre, chaîne) : jetons
    /// juxtaposés (concaténation implicite ou modèle illisible).
    BeforeOperand,
    /// Suivi d'une parenthèse ouvrante : la valeur serait appelée.
    BeforeCall,
    /// F-string lue différemment selon la version de Python (ligne).
    Ambiguous(usize),
    /// Modèle illisible avant ce paramètre (ligne, nature).
    Malformed(usize, &'static str),
}

/// Paramètre mal placé dans un prompt Python (refusé à l'enregistrement,
/// `INVALID_INPUT`, et de nouveau au rendu).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "paramètre {name:?}, ligne {line} : {} ; un paramètre s'utilise comme une valeur Python (`p = {{{{f}}}}`), jamais dans des guillemets",
    reason_text(*.reason)
)]
pub struct PlacementError {
    /// Nom du paramètre.
    pub name: String,
    /// Ligne du paramètre (à partir de 1).
    pub line: usize,
    /// Raison.
    pub reason: PlacementReason,
}

fn reason_text(r: PlacementReason) -> String {
    match r {
        PlacementReason::InString => "placé dans une chaîne ou une f-string".to_owned(),
        PlacementReason::InComment => "placé dans un commentaire".to_owned(),
        PlacementReason::Glued => "collé à un nom, un préfixe de chaîne ou un chiffre".to_owned(),
        PlacementReason::AfterOperand => {
            "placé juste après une valeur (nom, nombre, chaîne ou parenthèse fermante)".to_owned()
        }
        PlacementReason::BeforeOperand => {
            "suivi directement d'une valeur (nom, nombre ou chaîne)".to_owned()
        }
        PlacementReason::BeforeCall => {
            "suivi d'une parenthèse ouvrante (la valeur serait appelée)".to_owned()
        }
        PlacementReason::Ambiguous(l) => format!(
            "f-string ligne {l} lue différemment selon la version de Python (guillemet du même type, `\\` ou `#` dans un champ)"
        ),
        PlacementReason::Malformed(l, what) => format!("modèle illisible ligne {l} : {what}"),
    }
}

/// Problème de lecture, à une position en octets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Problem {
    Ambiguous(usize),
    Malformed(usize, &'static str),
}

const UNTERMINATED: &str = "chaîne non terminée";

/// Imbrication maximale de champs et de chaînes dans une f-string : la
/// lecture est récursive, et un modèle (importé, par exemple) ne doit pas
/// pouvoir épuiser la pile.
const MAX_NESTING: usize = 32;

/// Jeton précédent, pour le placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prev {
    /// Début d'instruction, opérateur, parenthèse ouvrante, mot-clé.
    Open,
    /// Fin de valeur.
    Operand,
}

/// Mots-clés après lesquels une expression peut commencer (tous sauf
/// `True`, `False`, `None`, qui sont des valeurs). Les mots-clés
/// contextuels (`match`, `case`, `type`, `_`) restent des noms : prudence.
const KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn is_quote(c: Option<&u8>) -> bool {
    matches!(c, Some(b'\'' | b'"'))
}

/// Préfixe de chaîne : `(raw, formatted)` ; `None` si `word` n'en est pas
/// un.
fn string_prefix(word: &[u8]) -> Option<(bool, bool)> {
    match word.to_ascii_lowercase().as_slice() {
        b"r" | b"br" | b"rb" => Some((true, false)),
        b"u" | b"b" => Some((false, false)),
        b"f" | b"t" => Some((false, true)),
        b"fr" | b"rf" | b"tr" | b"rt" => Some((true, true)),
        _ => None,
    }
}

/// Ligne (à partir de 1) de la position `pos` ; `\r\n`, `\n` et `\r` seul
/// terminent une ligne, comme pour Python.
fn line_of(b: &[u8], pos: usize) -> usize {
    let head = &b[..pos.min(b.len())];
    let mut line = 1;
    for (i, &c) in head.iter().enumerate() {
        if c == b'\n' || (c == b'\r' && head.get(i + 1) != Some(&b'\n')) {
            line += 1;
        }
    }
    line
}

/// Longueur de la fin de ligne en `i` (0 si aucune).
fn newline_len(b: &[u8], i: usize) -> usize {
    match (b.get(i), b.get(i + 1)) {
        (Some(b'\r'), Some(b'\n')) => 2,
        (Some(b'\n' | b'\r'), _) => 1,
        _ => 0,
    }
}

/// Fin (exclue) de la chaîne dont le guillemet ouvrant est en `q`, lue
/// comme une chaîne ordinaire (et comme Python < 3.12 lit une f-string) :
/// `\` protège le caractère suivant, brut ou non.
fn plain_end(b: &[u8], q: usize) -> Result<usize, Problem> {
    let quote = b[q];
    let triple = b[q..].starts_with(&[quote; 3]);
    let mut i = q + if triple { 3 } else { 1 };
    loop {
        match b.get(i) {
            None => return Err(Problem::Malformed(q, UNTERMINATED)),
            Some(b'\\') => {
                if i + 1 >= b.len() {
                    return Err(Problem::Malformed(q, UNTERMINATED));
                }
                i += 1 + newline_len(b, i + 1).max(1);
            }
            Some(&c) if c == quote => {
                if !triple {
                    return Ok(i + 1);
                }
                if b[i..].starts_with(&[quote; 3]) {
                    return Ok(i + 3);
                }
                i += 1;
            }
            Some(b'\n' | b'\r') if !triple => return Err(Problem::Malformed(q, UNTERMINATED)),
            Some(_) => i += 1,
        }
    }
}

/// Fin (exclue) d'une f-string lue selon PEP 701 (Python ≥ 3.12).
fn fstring_end(b: &[u8], q: usize, raw: bool, nest: usize) -> Result<usize, Problem> {
    let quote = b[q];
    let triple = b[q..].starts_with(&[quote; 3]);
    let mut i = q + if triple { 3 } else { 1 };
    loop {
        match b.get(i) {
            None => return Err(Problem::Malformed(q, UNTERMINATED)),
            Some(b'\\') => match b.get(i + 1) {
                None => return Err(Problem::Malformed(q, UNTERMINATED)),
                Some(b'{' | b'}') => return Err(Problem::Ambiguous(q)),
                Some(b'N') if !raw && b.get(i + 2) == Some(&b'{') => {
                    // `\N{NOM}` : échappement, pas un champ.
                    let close = b[i + 3..]
                        .iter()
                        .position(|&c| c == b'}' || c == quote || c == b'\n' || c == b'\r')
                        .map(|p| i + 3 + p);
                    match close {
                        Some(c) if b[c] == b'}' => i = c + 1,
                        _ => return Err(Problem::Malformed(q, "échappement \\N{…} non terminé")),
                    }
                }
                Some(_) => i += 1 + newline_len(b, i + 1).max(1),
            },
            Some(b'{') => {
                if b.get(i + 1) == Some(&b'{') {
                    i += 2;
                } else {
                    i = field_end(b, i + 1, q, quote, triple, nest)?;
                }
            }
            Some(b'}') => {
                if b.get(i + 1) == Some(&b'}') {
                    i += 2;
                } else {
                    return Err(Problem::Malformed(
                        i,
                        "accolade fermante isolée dans une f-string",
                    ));
                }
            }
            Some(&c) if c == quote => {
                if !triple {
                    return Ok(i + 1);
                }
                if b[i..].starts_with(&[quote; 3]) {
                    return Ok(i + 3);
                }
                i += 1;
            }
            Some(b'\n' | b'\r') if !triple => return Err(Problem::Malformed(q, UNTERMINATED)),
            Some(_) => i += 1,
        }
    }
}

/// Fin (après `}`) d'un champ de f-string qui commence en `i` (après `{`).
fn field_end(
    b: &[u8],
    mut i: usize,
    q: usize,
    quote: u8,
    triple: bool,
    nest: usize,
) -> Result<usize, Problem> {
    if nest >= MAX_NESTING {
        return Err(Problem::Malformed(
            q,
            "f-strings imbriquées trop profondément",
        ));
    }
    let mut depth = 0usize;
    loop {
        match b.get(i) {
            None => return Err(Problem::Malformed(q, UNTERMINATED)),
            Some(b'#' | b'\\') => return Err(Problem::Ambiguous(q)),
            Some(&c) if c == quote => return Err(Problem::Ambiguous(q)),
            Some(b'\n' | b'\r') if !triple => return Err(Problem::Ambiguous(q)),
            Some(b'\'' | b'"') => i = string_end(b, i, i, nest + 1)?,
            Some(&c) if is_ident_start(c) => {
                let j = i + b[i..].iter().take_while(|&&c| is_ident(c)).count();
                if is_quote(b.get(j)) && string_prefix(&b[i..j]).is_some() {
                    if b[j] == quote {
                        return Err(Problem::Ambiguous(q));
                    }
                    i = string_end(b, i, j, nest + 1)?;
                } else {
                    i = j;
                }
            }
            Some(b'(' | b'[' | b'{') => {
                depth += 1;
                i += 1;
            }
            Some(b')' | b']') => {
                if depth == 0 {
                    return Err(Problem::Malformed(i, "parenthèse fermante orpheline"));
                }
                depth -= 1;
                i += 1;
            }
            Some(b'}') => {
                if depth == 0 {
                    return Ok(i + 1);
                }
                depth -= 1;
                i += 1;
            }
            Some(b':') if depth == 0 => return spec_end(b, i + 1, q, quote, triple, nest),
            Some(_) => i += 1,
        }
    }
}

/// Fin (après `}`) de la spécification de format d'un champ, en `i`
/// (après `:`) ; elle peut contenir des champs imbriqués.
fn spec_end(
    b: &[u8],
    mut i: usize,
    q: usize,
    quote: u8,
    triple: bool,
    nest: usize,
) -> Result<usize, Problem> {
    loop {
        match b.get(i) {
            None => return Err(Problem::Malformed(q, UNTERMINATED)),
            Some(b'\\') => return Err(Problem::Ambiguous(q)),
            Some(&c) if c == quote => return Err(Problem::Ambiguous(q)),
            Some(b'\n' | b'\r') if !triple => return Err(Problem::Ambiguous(q)),
            Some(b'{') => i = field_end(b, i + 1, q, quote, triple, nest + 1)?,
            Some(b'}') => return Ok(i + 1),
            Some(_) => i += 1,
        }
    }
}

/// Fin (exclue) d'une chaîne dont le préfixe commence en `start` et le
/// guillemet ouvrant est en `q` (`start == q` : sans préfixe). Une
/// f-string est lue des deux façons (avant et depuis Python 3.12) : si les
/// deux lectures ne s'accordent pas, elle est ambiguë.
fn string_end(b: &[u8], start: usize, q: usize, nest: usize) -> Result<usize, Problem> {
    // Sans préfixe (`start == q`) : chaîne ordinaire ; l'appelant ne passe
    // un préfixe qu'après `string_prefix`.
    let (raw, formatted) = string_prefix(&b[start..q]).unwrap_or((false, false));
    let plain = plain_end(b, q);
    if !formatted {
        return plain;
    }
    let pep701 = fstring_end(b, q, raw, nest)?;
    match plain {
        Ok(end) if end == pep701 => Ok(end),
        _ => Err(Problem::Ambiguous(q)),
    }
}

/// Vérifie le placement de `phs` (paramètres de `body`, dans l'ordre) :
/// voir la règle du module.
///
/// # Errors
/// [`PlacementError`] pour le premier paramètre mal placé (ou que
/// l'analyse ne peut pas situer).
pub(super) fn check(body: &str, phs: &[Placeholder<'_>]) -> Result<(), PlacementError> {
    let b = body.as_bytes();
    let fail = |k: usize, reason: PlacementReason| {
        let ph = &phs[k];
        PlacementError {
            name: ph.name.to_owned(),
            line: line_of(b, ph.start),
            reason,
        }
    };
    let problem = |k: usize, p: Problem| match p {
        Problem::Ambiguous(at) => fail(k, PlacementReason::Ambiguous(line_of(b, at))),
        Problem::Malformed(at, what) => fail(k, PlacementReason::Malformed(line_of(b, at), what)),
    };
    // Prochain paramètre à rencontrer.
    let mut k = 0;
    // Paramètre déjà lu dont le jeton suivant reste à lire.
    let mut pending: Option<usize> = None;
    let mut i = 0;
    let mut depth = 0usize;
    let mut prev = Prev::Open;
    loop {
        if k >= phs.len() && pending.is_none() {
            return Ok(());
        }
        let Some(&c) = b.get(i) else {
            return Ok(());
        };
        // Paramètre concerné par un problème de lecture à cet endroit.
        let who = pending.unwrap_or(k);
        if let Some(ph) = phs.get(k) {
            if ph.start < i {
                // Paramètre franchi par un jeton : jamais attendu, refusé
                // plutôt que supposé sûr.
                return Err(fail(
                    k,
                    PlacementReason::Malformed(line_of(b, ph.start), "jeton illisible"),
                ));
            }
            if i == ph.start {
                let glued_before = i > 0 && is_ident(b[i - 1]);
                let glued_after = b.get(ph.end).is_some_and(|&c| is_ident(c));
                if glued_before || glued_after {
                    return Err(fail(k, PlacementReason::Glued));
                }
                if prev == Prev::Operand {
                    return Err(fail(k, PlacementReason::AfterOperand));
                }
                prev = Prev::Operand;
                pending = Some(k);
                i = ph.end;
                k += 1;
                continue;
            }
        }
        // Une valeur commence : interdite juste après un paramètre.
        let operand_starts = |pending: Option<usize>| match pending {
            Some(pk) => Err(fail(pk, PlacementReason::BeforeOperand)),
            None => Ok(()),
        };
        match c {
            b' ' | b'\t' | 0x0c => i += 1,
            b'\n' | b'\r' => {
                if depth == 0 {
                    prev = Prev::Open;
                    pending = None;
                }
                i += newline_len(b, i);
            }
            b'\\' => {
                let nl = newline_len(b, i + 1);
                if nl == 0 {
                    return Err(problem(
                        who,
                        Problem::Malformed(i, "`\\` hors d'une chaîne sans fin de ligne"),
                    ));
                }
                i += 1 + nl;
            }
            b'#' => {
                // Commentaire : texte mort pour l'analyse, qui suppose une
                // lecture en UTF-8 ; une déclaration d'encodage (lignes
                // 1-2) qui la contredirait est refusée par `encoding`.
                let end = i + b[i..]
                    .iter()
                    .take_while(|&&c| c != b'\n' && c != b'\r')
                    .count();
                if phs.get(k).is_some_and(|ph| ph.start < end) {
                    return Err(fail(k, PlacementReason::InComment));
                }
                i = end;
            }
            b'\'' | b'"' => {
                operand_starts(pending)?;
                let end = string_end(b, i, i, 0).map_err(|p| problem(who, p))?;
                if phs.get(k).is_some_and(|ph| ph.start < end) {
                    return Err(fail(k, PlacementReason::InString));
                }
                prev = Prev::Operand;
                i = end;
            }
            c if is_ident_start(c) => {
                let j = i + b[i..].iter().take_while(|&&c| is_ident(c)).count();
                let word = &b[i..j];
                if is_quote(b.get(j)) && string_prefix(word).is_some() {
                    operand_starts(pending)?;
                    let end = string_end(b, i, j, 0).map_err(|p| problem(who, p))?;
                    if phs.get(k).is_some_and(|ph| ph.start < end) {
                        return Err(fail(k, PlacementReason::InString));
                    }
                    prev = Prev::Operand;
                    i = end;
                } else if KEYWORDS.iter().any(|kw| kw.as_bytes() == word) {
                    prev = Prev::Open;
                    pending = None;
                    i = j;
                } else {
                    operand_starts(pending)?;
                    prev = Prev::Operand;
                    i = j;
                }
            }
            c if c.is_ascii_digit()
                || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                operand_starts(pending)?;
                let hex = c == b'0'
                    && b.get(i + 1)
                        .is_some_and(|x| matches!(x, b'x' | b'X' | b'o' | b'O' | b'b' | b'B'));
                let mut j = i + 1;
                while let Some(&d) = b.get(j) {
                    let exp_sign =
                        matches!(d, b'+' | b'-') && !hex && matches!(b[j - 1], b'e' | b'E');
                    if d.is_ascii_alphanumeric() || d == b'_' || d == b'.' || exp_sign {
                        j += 1;
                    } else {
                        break;
                    }
                }
                prev = Prev::Operand;
                i = j;
            }
            b'.' if b[i..].starts_with(b"...") => {
                operand_starts(pending)?;
                prev = Prev::Operand;
                i += 3;
            }
            b'(' | b'[' | b'{' => {
                if c == b'('
                    && let Some(pk) = pending
                {
                    return Err(fail(pk, PlacementReason::BeforeCall));
                }
                depth += 1;
                prev = Prev::Open;
                pending = None;
                i += 1;
            }
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return Err(problem(
                        who,
                        Problem::Malformed(i, "parenthèse fermante orpheline"),
                    ));
                }
                depth -= 1;
                prev = Prev::Operand;
                pending = None;
                i += 1;
            }
            c if c < 0x20 || c == 0x7f => {
                return Err(problem(who, Problem::Malformed(i, "caractère de contrôle")));
            }
            _ => {
                prev = Prev::Open;
                pending = None;
                i += 1;
            }
        }
    }
}
