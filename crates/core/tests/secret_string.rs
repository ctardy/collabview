//! `SecretString` (ENF-OBS-004 : type non affichable ; effacement à la
//! libération par `zeroize`, décision du 2026-12-11).

use collabview_core::SecretString;

#[test]
fn enf_obs_004_secret_string_debug_is_redacted() {
    let s = SecretString::new("valeur-secrete".to_owned());
    assert_eq!(format!("{s:?}"), "[REDACTED]");
    assert_eq!(s.expose_secret(), "valeur-secrete");
}

#[test]
fn enf_obs_004_secret_string_takes_the_buffer_without_copy() {
    // Le tampon reçu est repris tel quel : aucune copie non effacée ne
    // reste derrière (le tampon unique est effacé à la libération).
    // Capacité supérieure à la longueur : une conversion en `Box<str>`
    // réallouerait et laisserait l'ancien tampon non effacé.
    let mut value = String::with_capacity(64);
    value.push_str("valeur-secrete-sans-copie");
    let ptr = value.as_ptr();
    let s = SecretString::new(value);
    assert_eq!(s.expose_secret().as_ptr(), ptr);
}

#[test]
fn enf_obs_004_secret_string_is_zeroized_on_drop() {
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    assert_zeroize_on_drop::<SecretString>();
}
