//! Tests du réfuteur (jalon 5, lot D) : défauts de `collabview_core::output`.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use collabview_core::output::{line_matches, search_excerpt};

/// Recherche insensible à la casse : `line_matches` trouve la ligne, mais
/// `search_excerpt` calcule la position dans le texte passé en minuscules
/// et l'applique au texte d'origine. « İ » (U+0130) devient deux
/// caractères en minuscules : la position dérive et l'extrait rendu ne
/// contient plus l'occurrence (EXF-UI-009 : occurrence « affichée »).
#[test]
fn partial_ui_009_refuter_excerpt_contains_the_match_when_lowercase_changes_length() {
    let line = format!("{}XYZ{}", "İ".repeat(1000), "a".repeat(1000));
    assert!(line_matches(&line, "xyz", false));
    let e = search_excerpt(&line, "xyz", false);
    assert!(e.contains("XYZ"), "occurrence absente de l'extrait : {e}");
}
