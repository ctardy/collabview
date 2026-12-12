//! Masquage de l'identifiant de compte dans les messages Colab
//! (CONNAISSANCES, `NO_RUNTIMES` du 2026-12-11 : forme `gaiaID=<chiffres>`).

use collabview_core::colab::{ColabError, ColabMessage, mask_account_ids};

#[test]
fn exf_col_001_mask_account_ids_replaces_every_gaia_id() {
    assert_eq!(
        mask_account_ids("assign quota exhausted (gaiaID=123456789012) no backends available"),
        "assign quota exhausted (gaiaID=<masqué>) no backends available"
    );
    assert_eq!(
        mask_account_ids("gaiaID=1 puis gaiaID=22, fin gaiaID=333"),
        "gaiaID=<masqué> puis gaiaID=<masqué>, fin gaiaID=<masqué>"
    );
}

#[test]
fn exf_col_001_mask_account_ids_leaves_other_text_intact() {
    for t in [
        "",
        "aucun identifiant",
        "gaiaID=",
        "gaiaID=abc",
        "id 123456 sans préfixe",
        "accentué é gaiaID=x9",
    ] {
        assert_eq!(mask_account_ids(t), t);
    }
}

#[test]
fn exf_col_001_colab_message_never_shows_raw_text() {
    let m = ColabMessage::new("refus (gaiaID=4815162342)".to_owned());
    assert_eq!(m.masked(), "refus (gaiaID=<masqué>)");
    let err = ColabError::FailedPrecondition {
        reason: Some("NO_RUNTIMES".to_owned()),
        message: Some(m),
    };
    let shown = format!("{err:?} {err}");
    assert!(!shown.contains("4815162342"), "{shown}");
}
