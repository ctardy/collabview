//! Copie épinglée du contrat de l'API Colab (04 §1).
//!
//! Les documents de découverte `v1beta` et `v1` sont copiés dans
//! `crates/colab-api/contract/` sous forme canonique (clés triées,
//! indentation 2, UTF-8, LF), avec leurs empreintes SHA-256
//! (`contract/SHA256SUMS`). La tâche CI hebdomadaire de dérive
//! (EXF-COL-005, `cargo xtask contract-drift`) les compare aux documents
//! publiés. Le contrat Jupyter observé est dans `contract/jupyter-observed/`.

/// Révision des documents de découverte épinglés (champ `revision`).
pub const CONTRACT_REVISION: &str = "20261210";
