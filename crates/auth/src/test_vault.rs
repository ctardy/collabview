//! Coffre de test sur fichier (fonctionnalité `test-fakes` seulement) :
//! permet aux tests de bout en bout d'enchaîner `login` puis `logout` dans
//! deux processus sans toucher au coffre réel de l'utilisateur. Secrets
//! **en clair** dans le fichier : jamais compilé dans le binaire release
//! (job CI `release-features`), jamais utilisé hors des tests.
//!
//! Format : une entrée par ligne, `clé<TAB>valeur`.
//!
//! Modes (option `--test-vault`) : chemin du fichier, ou `absent`
//! (magasin absent : `VaultError::Unavailable`), ou `locked` (magasin
//! verrouillé : `VaultError::Locked`).
//!
//! Panne pilotée pendant l'exécution (e2e, EXF-UI-004) : tant qu'un
//! fichier `<chemin>.absent` existe à côté du fichier du coffre, le coffre
//! se comporte comme un magasin absent ; le retirer lève la panne, comme
//! l'installation du composant en production.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use collabview_core::SecretString;
use collabview_core::auth::{VaultError, VaultKey};
use collabview_core::ports::SecretVault;

/// Coffre de test.
#[derive(Debug)]
pub enum TestVault {
    /// Entrées dans un fichier.
    File {
        /// Chemin du fichier.
        path: PathBuf,
        /// Sérialise les accès du processus.
        guard: Mutex<()>,
    },
    /// Magasin absent.
    Absent,
    /// Magasin verrouillé.
    Locked,
}

impl TestVault {
    /// Coffre décrit par la valeur de `--test-vault`.
    #[must_use]
    pub fn from_arg(arg: &str) -> Self {
        match arg {
            "absent" => Self::Absent,
            "locked" => Self::Locked,
            path => Self::File {
                path: PathBuf::from(path),
                guard: Mutex::new(()),
            },
        }
    }

    /// Suffixe du fichier témoin d'une panne pilotée (voir l'en-tête).
    pub const ABSENT_MARKER_SUFFIX: &'static str = ".absent";

    /// Magasin utilisable, comme l'ouverture du coffre de l'OS
    /// (`KeyringVault::open`) : `Unavailable` (absent ou témoin présent),
    /// `Locked`.
    ///
    /// # Errors
    /// [`VaultError::Unavailable`] ou [`VaultError::Locked`].
    pub fn availability(&self) -> Result<(), VaultError> {
        match self {
            Self::Absent => Err(VaultError::Unavailable),
            Self::Locked => Err(VaultError::Locked),
            Self::File { path, .. } => {
                if Self::absent_marker(path).exists() {
                    Err(VaultError::Unavailable)
                } else {
                    Ok(())
                }
            }
        }
    }

    fn absent_marker(path: &std::path::Path) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(Self::ABSENT_MARKER_SUFFIX);
        PathBuf::from(name)
    }

    fn with_entries<T>(
        &self,
        f: impl FnOnce(&mut BTreeMap<String, String>) -> Result<(T, bool), VaultError>,
    ) -> Result<T, VaultError> {
        let (path, guard) = match self {
            Self::Absent => return Err(VaultError::Unavailable),
            Self::Locked => return Err(VaultError::Locked),
            Self::File { path, guard } => (path, guard),
        };
        self.availability()?;
        let _g = guard
            .lock()
            .map_err(|_| VaultError::Backend("verrou empoisonné".to_owned()))?;
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(VaultError::Backend(format!("coffre de test : {e}"))),
        };
        let mut entries: BTreeMap<String, String> = text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let (out, changed) = f(&mut entries)?;
        if changed {
            let body: String = entries.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect();
            std::fs::write(path, body)
                .map_err(|e| VaultError::Backend(format!("coffre de test : {e}")))?;
        }
        Ok(out)
    }
}

impl SecretVault for TestVault {
    fn put(&self, k: &VaultKey, v: &SecretString) -> Result<(), VaultError> {
        let value = v.expose_secret();
        if value.contains(['\t', '\n', '\r']) {
            return Err(VaultError::Backend("valeur non stockable".to_owned()));
        }
        self.with_entries(|e| {
            e.insert(k.0.clone(), value.to_owned());
            Ok(((), true))
        })
    }

    fn get(&self, k: &VaultKey) -> Result<Option<SecretString>, VaultError> {
        self.with_entries(|e| Ok((e.get(&k.0).cloned().map(SecretString::new), false)))
    }

    fn delete_if_equals(&self, k: &VaultKey, expected: &SecretString) -> Result<bool, VaultError> {
        self.with_entries(|e| {
            let hit = e.get(&k.0).map(String::as_str) == Some(expected.expose_secret());
            if hit {
                e.remove(&k.0);
            }
            Ok((hit, hit))
        })
    }

    fn delete(&self, k: &VaultKey) -> Result<(), VaultError> {
        self.with_entries(|e| Ok(((), e.remove(&k.0).is_some())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enf_res_008_absent_marker_makes_the_file_vault_unavailable_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coffre.txt");
        let vault = TestVault::from_arg(path.to_str().unwrap());
        let key = VaultKey("oauth.refresh_token".to_owned());
        vault.put(&key, &SecretString::new("r".to_owned())).unwrap();
        assert_eq!(vault.availability(), Ok(()));
        let marker = dir.path().join("coffre.txt.absent");
        std::fs::write(&marker, "").unwrap();
        assert_eq!(vault.availability(), Err(VaultError::Unavailable));
        assert_eq!(vault.get(&key).unwrap_err(), VaultError::Unavailable);
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(vault.availability(), Ok(()));
        assert_eq!(vault.get(&key).unwrap().unwrap().expose_secret(), "r");
        assert_eq!(
            TestVault::from_arg("locked").availability(),
            Err(VaultError::Locked)
        );
        assert_eq!(
            TestVault::from_arg("absent").availability(),
            Err(VaultError::Unavailable)
        );
    }
}
