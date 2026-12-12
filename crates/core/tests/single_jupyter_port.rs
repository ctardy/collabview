//! Décision du 2026-12-12 (jalon 5, lot A0) : `RuntimeSession` est le seul
//! port du serveur Jupyter d'un runtime (02 §2) ; l'ancien `RuntimeGateway`,
//! sans implémentation, est retiré pour ne pas garder deux contrats.

#[test]
fn runtime_session_is_the_only_jupyter_port() {
    let ports = include_str!("../src/ports.rs");
    assert!(ports.contains("pub trait RuntimeSession: Send + Sync"));
    assert!(
        !ports.contains("trait RuntimeGateway"),
        "second contrat du serveur Jupyter encore présent"
    );
}
