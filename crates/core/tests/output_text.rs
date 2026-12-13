//! Texte de la sortie d'un run (07 §4.2 n° 5, EXF-RUN-004, EXF-UI-009) :
//! décodage UTF-8 à la lecture avec report d'une séquence incomplète,
//! séquences ANSI retirées, caractères de contrôle neutralisés, lignes
//! découpées avec leur position en octets, recherche.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use collabview_core::output::{
    LINE_MAX_BYTES, OutputLine, decode_output, line_matches, search_excerpt,
};

fn texts(lines: &[OutputLine]) -> Vec<(u64, &str, bool)> {
    lines
        .iter()
        .map(|l| (l.offset, l.text.as_str(), l.complete))
        .collect()
}

#[test]
fn partial_run_004_html_is_kept_as_text_and_ansi_sequences_are_removed() {
    let d = decode_output(
        0,
        b"<script>alert(1)</script>\n\x1b[31mrouge\x1b[0m\n",
        true,
    );
    assert_eq!(
        texts(&d.lines),
        vec![(0, "<script>alert(1)</script>", true), (26, "rouge", true)]
    );
    assert_eq!(d.consumed, 41);
    assert!(!d.replaced_invalid);
}

#[test]
fn partial_run_004_osc_and_two_byte_escapes_are_removed() {
    // Titre de fenêtre (OSC terminé par BEL puis par ST), jeu de
    // caractères (ESC ( B), remise à zéro (ESC c).
    let d = decode_output(
        0,
        b"a\x1b]0;titre\x07b\x1b]8;;x\x1b\\c\x1b(Bd\x1bce\n",
        true,
    );
    assert_eq!(texts(&d.lines), vec![(0, "abcde", true)]);
}

#[test]
fn partial_run_004_dcs_strings_are_removed() {
    // Chaîne DCS (`ESC P` … ST) : image sixel, retirée en entier.
    let d = decode_output(0, b"a\x1bPq#0;2;0;0;0\x1b\\b\n", true);
    assert_eq!(texts(&d.lines), vec![(0, "ab", true)]);
}

#[test]
fn partial_run_004_incomplete_utf8_at_the_end_is_deferred_never_replaced() {
    // « é » = C3 A9 coupé entre deux morceaux.
    let d = decode_output(10, b"caf\xc3", false);
    assert_eq!(d.consumed, 3);
    assert_eq!(texts(&d.lines), vec![(10, "caf", false)]);
    assert!(!d.replaced_invalid);
    let next = decode_output(13, b"\xc3\xa9\n", false);
    assert_eq!(texts(&next.lines), vec![(13, "é", true)]);
    assert_eq!(next.consumed, 3);
}

#[test]
fn partial_run_004_incomplete_escape_at_the_end_is_deferred() {
    let d = decode_output(0, b"ok\x1b[3", false);
    assert_eq!(d.consumed, 2);
    assert_eq!(texts(&d.lines), vec![(0, "ok", false)]);
}

#[test]
fn partial_run_004_a_closed_segment_replaces_the_incomplete_tail() {
    let d = decode_output(0, b"fin\xc3", true);
    assert_eq!(d.consumed, 4);
    assert_eq!(texts(&d.lines), vec![(0, "fin\u{fffd}", false)]);
    assert!(d.replaced_invalid);
}

#[test]
fn partial_run_004_invalid_utf8_is_replaced_and_reported() {
    let d = decode_output(0, b"a\xffb\n", false);
    assert_eq!(texts(&d.lines), vec![(0, "a\u{fffd}b", true)]);
    assert!(d.replaced_invalid);
}

#[test]
fn partial_run_004_control_characters_cannot_reach_the_screen() {
    // NUL, retour arrière, sonnerie, DEL, C1 (U+009B), contrôles
    // bidirectionnels (U+202E, U+2066) ; la tabulation est gardée.
    let d = decode_output(
        0,
        "a\u{0}b\u{8}c\u{7}d\u{7f}e\u{9b}f\u{202e}g\u{2066}h\ti\n".as_bytes(),
        true,
    );
    assert_eq!(
        texts(&d.lines),
        vec![(0, "abcde\u{fffd}f\u{fffd}g\u{fffd}h\ti", true)]
    );
}

#[test]
fn partial_run_004_carriage_returns_end_lines_and_crlf_counts_once() {
    let d = decode_output(0, b"a\r\nb\rc\n", true);
    assert_eq!(
        texts(&d.lines),
        vec![(0, "a", true), (3, "b", true), (5, "c", true)]
    );
    // `\r` en fin de morceau ouvert : attendre l'octet suivant.
    let open = decode_output(0, b"a\r", false);
    assert_eq!(open.consumed, 1);
    assert_eq!(texts(&open.lines), vec![(0, "a", false)]);
}

#[test]
fn partial_run_004_very_long_lines_are_cut_into_pieces_at_char_boundaries() {
    let long = "é".repeat(LINE_MAX_BYTES); // 2 octets par caractère
    let bytes = format!("{long}\n");
    let d = decode_output(0, bytes.as_bytes(), true);
    assert!(d.lines.len() >= 2, "{}", d.lines.len());
    let mut offset = 0u64;
    for (i, l) in d.lines.iter().enumerate() {
        assert_eq!(l.offset, offset);
        assert!(l.text.len() <= LINE_MAX_BYTES);
        assert_eq!(l.complete, i == d.lines.len() - 1);
        offset += l.text.len() as u64;
    }
    let joined: String = d.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(joined, long);
}

#[test]
fn partial_ui_009_search_is_plain_text_with_or_without_case() {
    assert!(line_matches("Epoch 3 : Loss", "loss", false));
    assert!(!line_matches("Epoch 3 : Loss", "loss", true));
    assert!(line_matches("Epoch 3 : Loss", "Loss", true));
    // Texte simple : aucun métacaractère interprété.
    assert!(!line_matches("abc", "a.c", false));
    assert!(line_matches("a.c", "a.c", false));
    assert!(line_matches("ÉTÉ", "été", false));
}

#[test]
fn partial_ui_009_excerpt_keeps_the_match_in_a_bounded_window() {
    let line = format!("{}cible{}", "x".repeat(5000), "y".repeat(5000));
    let e = search_excerpt(&line, "CIBLE", false);
    assert!(e.contains("cible"), "{e}");
    assert!(e.chars().count() <= 260, "{}", e.chars().count());
    assert_eq!(search_excerpt("court", "o", false), "court");
}
