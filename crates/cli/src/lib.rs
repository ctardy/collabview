//! Bibliothèque de `collabview-cli` : n'existe que pour porter les
//! doublures des tests de bout en bout du binaire (fonctionnalité
//! `test-fakes`, absente du binaire release, ENF-TST-004). La logique des
//! commandes est dans `main.rs` (racine de composition, 02 §2). Le coffre
//! de test vit dans `collabview-auth` (partagé avec l'application, lot
//! 2b-1).

#![forbid(unsafe_code)]

#[cfg(feature = "test-fakes")]
pub use collabview_auth::test_vault;
