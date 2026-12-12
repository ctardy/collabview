//! Fichiers d'entrée référencés (EXF-PRJ-005) : l'application garde le
//! chemin, la taille et le SHA-256 d'un fichier local, sans le copier, et
//! recontrôle l'empreinte au lancement d'un run.
//!
//! Fonctions **bloquantes** (lecture du fichier entier) : l'appelant les
//! exécute hors de l'exécuteur `tokio` (`spawn_blocking`, ENF-CNC-005).
//! Journaux : aucun chemin ni nom de fichier ici (ENF-PRIV-005) ; seuls la
//! taille et l'empreinte tronquée sont journalisables par l'appelant.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest as _, Sha256};

/// Taille de lecture.
const CHUNK: usize = 1 << 20;

/// Bornes de `runs.max_input_file_gib`, en Gio (EXF-COL-012, décision du
/// 2026-12-12) : hors bornes, la configuration est refusée
/// (`CONFIG_INVALID`).
pub const MAX_INPUT_FILE_GIB_BOUNDS: (u32, u32) = (1, 1024);

/// Taille maximale d'un fichier d'entrée, en octets, depuis
/// `runs.max_input_file_gib` (EXF-COL-012 ; défaut 4 Gio, décision du
/// 2026-12-12, à revoir après l'essai réel EXF-VAL-008). Jamais de
/// dépassement de capacité : `u32` Gio tient dans `u64` octets.
#[must_use]
pub fn max_input_bytes(max_input_file_gib: u32) -> u64 {
    u64::from(max_input_file_gib) << 30
}

/// Empreinte d'un fichier : taille et SHA-256 en hexadécimal minuscule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    /// Taille en octets.
    pub size_bytes: u64,
    /// SHA-256 (64 caractères hexadécimaux minuscules).
    pub sha256: String,
}

/// Lit `path` en entier, en flux (blocs de 1 Mio, jamais le fichier entier
/// en mémoire), et calcule son empreinte. Seuls les fichiers ordinaires
/// sont admis (un dossier est refusé). La taille maximale
/// (`runs.max_input_file_gib`, EXF-COL-012) est contrôlée au lancement,
/// par [`verify`], avant tout envoi : pas à l'ajout de la référence.
///
/// # Errors
/// Erreur du système de fichiers ; `InvalidInput` si ce n'est pas un
/// fichier ordinaire.
pub fn fingerprint(path: &Path) -> io::Result<Fingerprint> {
    let (file, _) = open_regular(path)?;
    hash(file)
}

fn open_regular(path: &Path) -> io::Result<(File, u64)> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pas un fichier ordinaire",
        ));
    }
    Ok((file, meta.len()))
}

/// Empreinte de tout ce que rend `reader`, lu par blocs.
fn hash(mut reader: impl Read) -> io::Result<Fingerprint> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut size: u64 = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    let sha256 = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Fingerprint {
        size_bytes: size,
        sha256,
    })
}

/// Résultat négatif du recontrôle d'une entrée (EXF-PRJ-005).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputCheckError {
    /// Taille ou empreinte différente de la référence (`INPUT_CHANGED`).
    #[error("fichier d'entrée modifié depuis son ajout")]
    Modified,
    /// Fichier absent (`INPUT_CHANGED`, raison `missing`).
    #[error("fichier d'entrée introuvable")]
    Missing,
    /// Lecture impossible (droits, verrou) : jamais prise pour un succès.
    #[error("fichier d'entrée illisible : {0}")]
    Unreadable(String),
    /// Fichier plus gros que `runs.max_input_file_gib` (EXF-COL-012,
    /// `INPUT_TOO_LARGE`) : refusé avant tout envoi.
    #[error("fichier d'entrée de {size_bytes} octets, au-delà de la limite de {max_bytes} octets")]
    TooLarge {
        /// Taille constatée.
        size_bytes: u64,
        /// Limite (`runs.max_input_file_gib`, en octets).
        max_bytes: u64,
    },
}

/// Recontrôle `path` contre sa référence : la limite de taille d'abord,
/// sans lire le fichier (au-delà de `max_bytes` → `TooLarge`, EXF-COL-012,
/// avant toute requête au runtime), puis la taille de référence, sans lire
/// non plus (taille différente → `Modified`), puis le
/// SHA-256, en flux et **borné** à la taille de référence plus un octet (un
/// fichier qui grandit pendant la lecture ne fait pas lire au-delà).
///
/// # Errors
/// [`InputCheckError`] : trop gros, modifié, absent ou illisible.
pub fn verify(path: &Path, expected: &Fingerprint, max_bytes: u64) -> Result<(), InputCheckError> {
    let unreadable = |e: io::Error| {
        if e.kind() == io::ErrorKind::NotFound {
            InputCheckError::Missing
        } else {
            InputCheckError::Unreadable(e.kind().to_string())
        }
    };
    let (file, len) = open_regular(path).map_err(unreadable)?;
    verify_stream(file, len, expected, max_bytes)
}

/// Recontrôle d'un contenu de taille annoncée `len` (voir [`verify`]).
fn verify_stream(
    reader: impl Read,
    len: u64,
    expected: &Fingerprint,
    max_bytes: u64,
) -> Result<(), InputCheckError> {
    if len > max_bytes {
        return Err(InputCheckError::TooLarge {
            size_bytes: len,
            max_bytes,
        });
    }
    if len != expected.size_bytes {
        return Err(InputCheckError::Modified);
    }
    let bounded = reader.take(expected.size_bytes.saturating_add(1));
    match hash(bounded) {
        Ok(actual) if actual == *expected => Ok(()),
        Ok(_) => Err(InputCheckError::Modified),
        Err(e) => Err(InputCheckError::Unreadable(e.kind().to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exf_prj_005_modified_input_is_input_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        std::fs::write(&path, b"abc").unwrap();
        let reference = fingerprint(&path).unwrap();
        assert_eq!(reference.size_bytes, 3);
        assert_eq!(
            reference.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(verify(&path, &reference, u64::MAX), Ok(()));
        // Même taille, contenu différent : l'empreinte tranche.
        std::fs::write(&path, b"abd").unwrap();
        assert_eq!(
            verify(&path, &reference, u64::MAX),
            Err(InputCheckError::Modified)
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            verify(&path, &reference, u64::MAX),
            Err(InputCheckError::Missing)
        );
    }

    /// Lecteur qui échoue à toute lecture, ou après `limit` octets.
    struct Guarded {
        limit: u64,
        served: u64,
    }

    impl Read for Guarded {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.served >= self.limit {
                return Err(io::Error::other("lecture au-delà de la borne"));
            }
            let n = buf.len().min((self.limit - self.served) as usize);
            buf[..n].fill(b'a');
            self.served += n as u64;
            Ok(n)
        }
    }

    #[test]
    fn exf_prj_005_size_mismatch_is_input_changed_without_reading() {
        let reference = Fingerprint {
            size_bytes: 3,
            sha256: "0".repeat(64),
        };
        // Toute lecture échouerait (`Unreadable`) : la taille tranche avant.
        let never = Guarded {
            limit: 0,
            served: 0,
        };
        assert_eq!(
            verify_stream(never, 4, &reference, u64::MAX),
            Err(InputCheckError::Modified)
        );
    }

    #[test]
    fn exf_prj_005_check_never_reads_beyond_the_reference_size() {
        let reference = Fingerprint {
            size_bytes: 3,
            sha256: "0".repeat(64),
        };
        // Fichier qui a grandi après la lecture de sa taille : la lecture
        // s'arrête à taille + 1 octet (au-delà, le lecteur échouerait).
        let growing = Guarded {
            limit: 4,
            served: 0,
        };
        assert_eq!(
            verify_stream(growing, 3, &reference, u64::MAX),
            Err(InputCheckError::Modified)
        );
    }

    /// EXF-COL-012 (partie pure) : fichier de 4 Gio + 1 octet avec le
    /// défaut → refus `TooLarge` (`INPUT_TOO_LARGE`) sans lire un octet,
    /// donc avant toute requête au runtime ; 4 Gio pile reste admis par
    /// la borne (la suite du contrôle s'applique).
    #[test]
    fn partial_col_012_input_over_default_max_refused_without_reading() {
        let default = crate::config::default_config()
            .unwrap()
            .runs
            .max_input_file_gib;
        let max = max_input_bytes(default);
        assert_eq!(max, 4 * 1024 * 1024 * 1024);
        let len = max + 1;
        let reference = Fingerprint {
            size_bytes: len,
            sha256: "0".repeat(64),
        };
        let never = Guarded {
            limit: 0,
            served: 0,
        };
        assert_eq!(
            verify_stream(never, len, &reference, max),
            Err(InputCheckError::TooLarge {
                size_bytes: len,
                max_bytes: max
            })
        );
        // À la borne : pas de refus pour la taille (lecture lancée, ici en
        // échec : `Unreadable`, jamais un succès).
        let at_max = Fingerprint {
            size_bytes: max,
            sha256: "0".repeat(64),
        };
        let never = Guarded {
            limit: 0,
            served: 0,
        };
        assert!(matches!(
            verify_stream(never, max, &at_max, max),
            Err(InputCheckError::Unreadable(_))
        ));
        // Le dépassement l'emporte sur une taille différente de la
        // référence : le motif rendu est la borne.
        let never = Guarded {
            limit: 0,
            served: 0,
        };
        assert!(matches!(
            verify_stream(never, len, &at_max, max),
            Err(InputCheckError::TooLarge { .. })
        ));
    }

    #[test]
    fn max_input_bytes_never_overflows() {
        assert_eq!(max_input_bytes(1), 1 << 30);
        assert_eq!(max_input_bytes(u32::MAX), u64::from(u32::MAX) << 30);
    }

    #[test]
    fn a_directory_is_not_an_input_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(fingerprint(dir.path()).is_err());
    }
}
