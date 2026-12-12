//! Identifiant d'installation (EXF-DAT-008) : 8 caractères `[a-z0-9]` tirés
//! au hasard au premier lancement, stockés dans le fichier
//! [`INSTALLATION_FILE`] du dossier de **configuration**, hors des bases et
//! des sauvegardes : une restauration ne le change pas, et `data_delete_all`
//! le conserve.
//!
//! - Fichier présent : lu et validé ; un contenu non conforme est une
//!   erreur explicite, jamais remplacé en silence (un nouvel identifiant
//!   ferait traiter les runtimes `cv-` existants comme `discovered`).
//! - Fichier absent : un nouvel identifiant est tiré et écrit de façon
//!   atomique (fichier temporaire puis renommage). Si des données existaient
//!   déjà (`data_exists`), c'est signalé à l'appelant ([`Installation::reset`])
//!   pour le `WARN` et le bandeau d'EXF-DAT-008.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use collabview_core::InstallationId;

/// Nom du fichier de l'identifiant, dans le dossier de configuration.
pub const INSTALLATION_FILE: &str = "installation-id";

/// Alphabet de l'identifiant (EXF-DAT-008).
const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Identifiant lu ou créé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    /// Identifiant de cette installation.
    pub id: InstallationId,
    /// Vrai si l'identifiant vient d'être tiré alors que des données
    /// existaient déjà : les anciens runtimes `cv-` seront `discovered`
    /// (EXF-DAT-008, bandeau).
    pub reset: bool,
}

/// Échec de la lecture ou de l'écriture de l'identifiant.
#[derive(Debug, thiserror::Error)]
pub enum InstallationError {
    /// Fichier illisible ou inscriptible.
    #[error("fichier {file} : {detail}")]
    Io {
        /// Nom du fichier (jamais le chemin : dossier personnel).
        file: &'static str,
        /// Message du système.
        detail: String,
    },
    /// Contenu non conforme (EXF-DAT-008) : jamais remplacé en silence.
    #[error("fichier {file} invalide : {detail}")]
    Invalid {
        /// Nom du fichier.
        file: &'static str,
        /// Règle enfreinte.
        detail: String,
    },
}

impl InstallationError {
    /// Code stable (`INSTALLATION_ID_IO`, `INSTALLATION_ID_INVALID`).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "INSTALLATION_ID_IO",
            Self::Invalid { .. } => "INSTALLATION_ID_INVALID",
        }
    }
}

fn io(e: &std::io::Error) -> InstallationError {
    InstallationError::Io {
        file: INSTALLATION_FILE,
        detail: format!("{:?}", e.kind()),
    }
}

/// Tire un identifiant de 8 caractères `[a-z0-9]`, uniforme (rejet des
/// octets au-delà du plus grand multiple de 36).
///
/// # Errors
/// [`InstallationError::Invalid`] : défaut du programme (valeur tirée hors
/// de la règle d'EXF-DAT-008), jamais masqué.
pub fn generate() -> Result<InstallationId, InstallationError> {
    let mut out = String::with_capacity(8);
    while out.len() < 8 {
        for b in uuid::Uuid::new_v4().into_bytes() {
            if out.len() == 8 {
                break;
            }
            if b < 252 {
                out.push(char::from(ALPHABET[usize::from(b % 36)]));
            }
        }
    }
    InstallationId::parse(&out).map_err(|e| InstallationError::Invalid {
        file: INSTALLATION_FILE,
        detail: e.to_string(),
    })
}

/// Lit l'identifiant de `config_dir`, ou le crée s'il est absent.
///
/// # Errors
/// [`InstallationError`] : fichier illisible, inscriptible ou non conforme.
pub fn load_or_create(
    config_dir: &Path,
    data_exists: bool,
) -> Result<Installation, InstallationError> {
    let path = config_dir.join(INSTALLATION_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let text = std::str::from_utf8(&bytes).map_err(|_| InstallationError::Invalid {
                file: INSTALLATION_FILE,
                detail: "texte UTF-8 attendu".to_owned(),
            })?;
            // Une fin de ligne ajoutée par un éditeur est admise ; rien d'autre.
            let value = text.strip_suffix('\n').unwrap_or(text);
            let value = value.strip_suffix('\r').unwrap_or(value);
            let id = InstallationId::parse(value).map_err(|e| InstallationError::Invalid {
                file: INSTALLATION_FILE,
                detail: e.to_string(),
            })?;
            Ok(Installation { id, reset: false })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let id = generate()?;
            write_atomic(&path, id.as_str())?;
            if data_exists {
                tracing::warn!(
                    op = "installation_id",
                    "identifiant d'installation absent alors que des données existent : \
                     nouvel identifiant, les anciens runtimes cv- seront traités comme discovered"
                );
            } else {
                tracing::info!(op = "installation_id", "identifiant d'installation créé");
            }
            Ok(Installation {
                id,
                reset: data_exists,
            })
        }
        Err(e) => Err(io(&e)),
    }
}

fn write_atomic(path: &Path, value: &str) -> Result<(), InstallationError> {
    let tmp: PathBuf = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp).map_err(|e| io(&e))?;
    f.write_all(value.as_bytes()).map_err(|e| io(&e))?;
    f.sync_all().map_err(|e| io(&e))?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| io(&e))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn exf_dat_008_first_launch_creates_an_id_then_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create(dir.path(), false).unwrap();
        assert!(!a.reset);
        let b = load_or_create(dir.path(), true).unwrap();
        assert_eq!(
            a.id, b.id,
            "l'identifiant ne change pas d'un lancement à l'autre"
        );
        assert!(!b.reset);
    }

    #[test]
    fn exf_dat_008_two_installations_have_different_ids() {
        let ids: std::collections::BTreeSet<String> = (0..64)
            .map(|_| {
                let dir = tempfile::tempdir().unwrap();
                load_or_create(dir.path(), false)
                    .unwrap()
                    .id
                    .as_str()
                    .to_owned()
            })
            .collect();
        assert_eq!(ids.len(), 64);
    }

    #[test]
    fn exf_dat_008_deleted_file_with_existing_data_gives_a_new_id_and_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create(dir.path(), true).unwrap();
        std::fs::remove_file(dir.path().join(INSTALLATION_FILE)).unwrap();
        let b = load_or_create(dir.path(), true).unwrap();
        assert_ne!(a.id, b.id);
        assert!(b.reset, "bandeau EXF-DAT-008 attendu");
    }

    #[test]
    fn exf_dat_008_invalid_content_is_an_error_and_the_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(INSTALLATION_FILE);
        std::fs::write(&path, "ABC").unwrap();
        let e = load_or_create(dir.path(), true).unwrap_err();
        assert_eq!(e.code(), "INSTALLATION_ID_INVALID");
        assert_eq!(std::fs::read(&path).unwrap(), b"ABC");
    }

    #[test]
    fn generated_ids_use_only_the_alphabet() {
        for _ in 0..200 {
            let id = generate().unwrap();
            assert_eq!(id.as_str().len(), 8);
            assert!(id.as_str().bytes().all(|b| ALPHABET.contains(&b)));
        }
    }
}
