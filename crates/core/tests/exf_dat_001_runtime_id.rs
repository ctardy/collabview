//! EXF-DAT-001 : identifiants de runtime (03 §2).
//!
//! Règle de l'API : 1 à 63 caractères, minuscules, chiffres, tirets,
//! commence par une lettre, finit par une lettre ou un chiffre.
//! Identifiants générés : `cv-<installation>-<ulid en minuscules>` (38 car.).

use collabview_core::{InstallationId, RuntimeId, RuntimeName, Ulid};
use proptest::prelude::*;

/// Oracle indépendant de l'implémentation : la règle de l'API, écrite
/// directement d'après le texte de EXF-DAT-001.
fn api_rule(s: &str) -> bool {
    let bytes = s.as_bytes();
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (1..=63).contains(&bytes.len())
        && bytes.iter().all(|&b| allowed(b))
        && bytes[0].is_ascii_lowercase()
        && bytes[bytes.len() - 1] != b'-'
}

const CROCKFORD_LOWER: &str = "0123456789abcdefghjkmnpqrstvwxyz";

/// Décodeur de référence (Crockford base32, 26 caractères → 128 bits) ;
/// `None` si un caractère n'est pas dans l'alphabet.
fn decode_ulid(s: &str) -> Option<u128> {
    s.chars().try_fold(0u128, |acc, c| {
        CROCKFORD_LOWER.find(c).map(|v| (acc << 5) | v as u128)
    })
}

fn installation_strategy() -> impl Strategy<Value = String> {
    "[a-z0-9]{8}"
}

proptest! {
    #[test]
    fn exf_dat_001_generated_ids_respect_api_rule(inst in installation_strategy(), raw in any::<u128>()) {
        let installation = InstallationId::parse(&inst).unwrap();
        let id = RuntimeId::for_app(&installation, Ulid::from_u128(raw));
        let s = id.as_str();
        prop_assert!(api_rule(s), "identifiant généré non conforme : {s}");
        prop_assert_eq!(s.len(), 38);
        let prefix = format!("cv-{inst}-");
        prop_assert!(s.starts_with(&prefix));
        prop_assert_eq!(decode_ulid(&s[prefix.len()..]), Some(raw));
        // Aller-retour par le constructeur validant.
        prop_assert_eq!(RuntimeId::parse(s).unwrap(), id);
    }

    #[test]
    fn exf_dat_001_constructor_accepts_exactly_conforming_ids(s in "[a-zA-Z0-9_-]{0,70}") {
        prop_assert_eq!(RuntimeId::parse(&s).is_ok(), api_rule(&s), "chaîne : {:?}", s);
    }

    #[test]
    fn exf_dat_001_constructor_accepts_any_conforming_id(s in "[a-z]([a-z0-9-]{0,61}[a-z0-9])?") {
        prop_assert!(RuntimeId::parse(&s).is_ok(), "chaîne conforme refusée : {:?}", s);
    }

    #[test]
    fn exf_dat_001_constructor_rejects_arbitrary_unicode(s in "\\PC{0,80}") {
        prop_assert_eq!(RuntimeId::parse(&s).is_ok(), api_rule(&s));
    }

    #[test]
    fn exf_dat_001_ulid_is_26_lowercase_crockford_chars(raw in any::<u128>()) {
        let text = Ulid::from_u128(raw).to_lowercase_string();
        prop_assert_eq!(text.len(), 26);
        prop_assert!(text.chars().all(|c| CROCKFORD_LOWER.contains(c)));
        prop_assert_eq!(decode_ulid(&text), Some(raw));
    }

    #[test]
    fn exf_dat_001_installation_id_rejects_non_conforming(s in "[a-zA-Z0-9_-]{0,12}") {
        let conforming = s.len() == 8 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        prop_assert_eq!(InstallationId::parse(&s).is_ok(), conforming);
    }
}

#[test]
fn exf_dat_001_boundary_examples() {
    let ok = ["a", "a1", "a-1", "cv-abcd1234-01arz3ndektsv4rrffq69g5fav"];
    for s in ok {
        assert!(RuntimeId::parse(s).is_ok(), "{s} devrait être accepté");
    }
    let max = format!("a{}", "b".repeat(62));
    assert_eq!(max.len(), 63);
    assert!(RuntimeId::parse(&max).is_ok());
    let too_long = format!("a{}", "b".repeat(63));
    let ko = [
        "",
        "1abc",
        "-abc",
        "abc-",
        "Abc",
        "a_b",
        "a b",
        "é",
        too_long.as_str(),
    ];
    for s in ko {
        assert!(RuntimeId::parse(s).is_err(), "{s:?} devrait être refusé");
    }
}

#[test]
fn exf_dat_001_ulid_known_vectors() {
    assert_eq!(Ulid::from_u128(0).to_lowercase_string(), "0".repeat(26));
    assert_eq!(
        Ulid::from_u128(u128::MAX).to_lowercase_string(),
        format!("7{}", "z".repeat(25))
    );
}

#[test]
fn exf_dat_001_error_names_the_rule() {
    let cases = [
        ("Abc", "caractères autorisés : a-z, 0-9 et -"),
        ("", "au moins 1 caractère"),
        ("1abc", "doit commencer par une lettre"),
        ("abc-", "doit finir par une lettre ou un chiffre"),
    ];
    for (value, rule) in cases {
        let text = RuntimeId::parse(value).unwrap_err().to_string();
        assert!(text.contains(rule), "{value:?} → {text}");
        assert!(text.contains(&format!("{value:?}")), "{text}");
    }
    let long = format!("a{}", "b".repeat(63));
    let text = RuntimeId::parse(&long).unwrap_err().to_string();
    assert!(text.contains("au plus 63 caractères"), "{text}");
    let text = InstallationId::parse("ABCDEFGH").unwrap_err().to_string();
    assert!(text.contains("caractères autorisés : a-z et 0-9"), "{text}");
    let err = RuntimeId::parse("Abc").unwrap_err();
    assert_eq!(err.kind(), collabview_core::ErrorKind::Fatal);
}

#[test]
fn exf_dat_001_runtime_name_is_api_resource_name() {
    let id = RuntimeId::parse("cv-abcd1234-0000000000000000000000000a").unwrap();
    let name = RuntimeName::from_id(id.clone());
    assert_eq!(
        name.resource_name(),
        "runtimes/cv-abcd1234-0000000000000000000000000a"
    );
    assert_eq!(name.id(), &id);
}
