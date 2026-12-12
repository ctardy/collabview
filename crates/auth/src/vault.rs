//! Coffre du système (ADR-007) : magasin réel par OS, et appels
//! asynchrones bornés (ENF-AUTH-002, ENF-AUTH-006).
//!
//! - [`KeyringVault`] : implémentation de production du port
//!   `SecretVault` sur `keyring-core` et le magasin natif de l'OS. Cible
//!   actuelle : **Windows seul** (Gestionnaire d'identification ; décision
//!   du 2026-12-11, 00-index §9). Sur un autre OS, le code compile mais
//!   aucun magasin n'est lié : [`KeyringVault::open`] échoue explicitement
//!   avec [`VaultError::Unavailable`] (état `vault_unavailable`). Aucun
//!   repli en clair, aucune variable de contournement (ENF-AUTH-002).
//! - [`VaultService`] : chaque appel passe par `spawn_blocking` avec un
//!   délai (30 s) ; délai dépassé → [`VaultError::Locked`] (`VAULT_LOCKED`).
//!   Le fil bloqué n'est pas interrompu (impossible) : il se termine seul
//!   quand le magasin répond, son résultat est alors abandonné.
//!
//! Entrées (05 §6) : service [`SERVICE`], clés [`REFRESH_TOKEN_KEY`] et
//! [`CLIENT_SECRET_KEY`] ; la sonde de démarrage utilise [`PROBE_KEY`]
//! (nom choisi au lot 1c, la spécification ne le fixe pas).

use std::sync::Arc;
use std::time::Duration;

use collabview_core::SecretString;
use collabview_core::auth::{VaultError, VaultKey};
use collabview_core::ports::SecretVault;
use keyring_core::{CredentialStore, Entry, Error as KeyringError};
use subtle::ConstantTimeEq as _;

/// Nom de service du coffre (Q4, 05 §6).
pub const SERVICE: &str = "collabview";
/// Jeton de rafraîchissement (05 §6).
pub const REFRESH_TOKEN_KEY: &str = "oauth.refresh_token";
/// Secret du client OAuth (05 §6).
pub const CLIENT_SECRET_KEY: &str = "oauth.client_secret";
/// Entrée de la sonde de démarrage (écrite, relue, supprimée).
pub const PROBE_KEY: &str = "vault.probe";
/// Toutes les entrées que l'application écrit au coffre : retirées par la
/// suppression complète des données (EXF-DAT-024, 03 §7), sonde comprise
/// (elle reste si le processus est tué pendant la sonde).
pub const APP_VAULT_KEYS: [&str; 3] = [REFRESH_TOKEN_KEY, CLIENT_SECRET_KEY, PROBE_KEY];
/// Délai de chaque appel au coffre (ENF-AUTH-006).
pub const VAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Clé d'entrée du coffre.
#[must_use]
pub fn vault_key(name: &str) -> VaultKey {
    VaultKey(name.to_owned())
}

/// Composant du système qui fournit le coffre, pour le message
/// `vault_unavailable` (ENF-AUTH-002).
#[must_use]
pub fn store_component() -> &'static str {
    if cfg!(target_os = "windows") {
        "Gestionnaire d'identification Windows"
    } else {
        "aucun magasin pris en charge sur cet OS (Windows seul pour le moment)"
    }
}

/// Coffre réel de l'OS.
pub struct KeyringVault {
    store: Arc<CredentialStore>,
    service: String,
}

impl std::fmt::Debug for KeyringVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyringVault")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

/// Erreur du magasin → erreur du port, sans jamais reprendre de donnée du
/// magasin (certaines variantes de `keyring-core` contiennent les octets lus).
fn map_err(e: &KeyringError) -> VaultError {
    match e {
        KeyringError::NoStorageAccess(_) => VaultError::Locked,
        KeyringError::NoDefaultStore => VaultError::Unavailable,
        KeyringError::PlatformFailure(p) => VaultError::Backend(format!("échec du magasin : {p}")),
        KeyringError::BadEncoding(_) | KeyringError::BadDataFormat(..) => {
            VaultError::Backend("entrée du coffre illisible".to_owned())
        }
        KeyringError::Ambiguous(items) => VaultError::Backend(format!(
            "{} entrées correspondent à la même clé",
            items.len()
        )),
        other => VaultError::Backend(format!("erreur du magasin : {other}")),
    }
}

/// Magasin natif : Gestionnaire d'identification Windows.
#[cfg(target_os = "windows")]
fn native_store() -> keyring_core::Result<Arc<CredentialStore>> {
    let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new()?;
    Ok(store)
}

/// Aucun magasin lié hors de Windows (cible actuelle) : échec explicite,
/// jamais de repli.
#[cfg(not(target_os = "windows"))]
fn native_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Err(KeyringError::NoDefaultStore)
}

impl KeyringVault {
    /// Ouvre le coffre de l'OS sous le service [`SERVICE`].
    ///
    /// # Errors
    /// [`VaultError::Unavailable`] si le magasin de l'OS est absent ou
    /// injoignable, et sur tout OS autre que Windows.
    pub fn open() -> Result<Self, VaultError> {
        Self::open_service(SERVICE)
    }

    /// Ouvre le coffre de l'OS sous un autre nom de service (tests réels
    /// en CI : jamais les entrées de l'utilisateur).
    ///
    /// # Errors
    /// Voir [`KeyringVault::open`].
    pub fn open_service(service: &str) -> Result<Self, VaultError> {
        let store = native_store().map_err(|e| match e {
            // Magasin impossible à créer : composant absent ou injoignable.
            KeyringError::PlatformFailure(_) | KeyringError::NoDefaultStore => {
                VaultError::Unavailable
            }
            other => map_err(&other),
        })?;
        Ok(Self {
            store,
            service: service.to_owned(),
        })
    }

    fn entry(&self, k: &VaultKey) -> Result<Entry, VaultError> {
        Entry::new_in_store(&self.store, &self.service, &k.0).map_err(|e| map_err(&e))
    }
}

impl SecretVault for KeyringVault {
    fn put(&self, k: &VaultKey, v: &SecretString) -> Result<(), VaultError> {
        self.entry(k)?
            .set_password(v.expose_secret())
            .map_err(|e| map_err(&e))
    }

    fn get(&self, k: &VaultKey) -> Result<Option<SecretString>, VaultError> {
        match self.entry(k)?.get_password() {
            Ok(v) => Ok(Some(SecretString::new(v))),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(e) => Err(map_err(&e)),
        }
    }

    fn delete_if_equals(&self, k: &VaultKey, expected: &SecretString) -> Result<bool, VaultError> {
        // Lecture puis suppression : non atomique entre processus ; les
        // écritures concurrentes sont limitées par le verrou d'instance
        // (ENF-CNC-006).
        let Some(current) = self.get(k)? else {
            return Ok(false);
        };
        let same: bool = current
            .expose_secret()
            .as_bytes()
            .ct_eq(expected.expose_secret().as_bytes())
            .into();
        if same {
            self.delete(k)?;
        }
        Ok(same)
    }

    fn delete(&self, k: &VaultKey) -> Result<(), VaultError> {
        // Suppression idempotente : une entrée déjà absente n'est pas une erreur.
        match self.entry(k)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(e) => Err(map_err(&e)),
        }
    }
}

/// Accès asynchrone au coffre : `spawn_blocking` + délai (ENF-AUTH-006).
#[derive(Clone)]
pub struct VaultService {
    vault: Arc<dyn SecretVault>,
    timeout: Duration,
}

impl std::fmt::Debug for VaultService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultService")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl VaultService {
    /// Enveloppe un coffre avec le délai donné ([`VAULT_TIMEOUT`] en production).
    #[must_use]
    pub fn new(vault: Arc<dyn SecretVault>, timeout: Duration) -> Self {
        Self { vault, timeout }
    }

    async fn run<T: Send + 'static>(
        &self,
        op: &'static str,
        f: impl FnOnce(&dyn SecretVault) -> Result<T, VaultError> + Send + 'static,
    ) -> Result<T, VaultError> {
        let vault = self.vault.clone();
        let task = tokio::task::spawn_blocking(move || f(&*vault));
        match tokio::time::timeout(self.timeout, task).await {
            Ok(Ok(result)) => {
                if let Err(e) = &result {
                    tracing::warn!(op, error = %e, "appel au coffre en échec");
                }
                result
            }
            Ok(Err(join)) => {
                tracing::error!(op, error = %join, "tâche du coffre interrompue");
                Err(VaultError::Backend(format!(
                    "tâche du coffre interrompue : {join}"
                )))
            }
            Err(_elapsed) => {
                tracing::warn!(
                    op,
                    timeout_s = self.timeout.as_secs(),
                    "coffre sans réponse : verrouillé ou en attente de déverrouillage (VAULT_LOCKED)"
                );
                Err(VaultError::Locked)
            }
        }
    }

    /// Sonde de démarrage : écriture, lecture, suppression d'une entrée
    /// (ENF-AUTH-002).
    ///
    /// # Errors
    /// [`VaultError`] ; une valeur relue différente est une erreur du magasin.
    pub async fn probe(&self) -> Result<(), VaultError> {
        let value = crate::pkce::generate_state()
            .map_err(|e| VaultError::Backend(format!("valeur de sonde : {e}")))?;
        self.run("vault_probe", move |v| {
            let key = vault_key(PROBE_KEY);
            v.put(&key, &value)?;
            let read = v.get(&key)?;
            v.delete(&key)?;
            match read {
                Some(r) if r.expose_secret() == value.expose_secret() => Ok(()),
                Some(_) => Err(VaultError::Backend(
                    "sonde : valeur relue différente".to_owned(),
                )),
                None => Err(VaultError::Backend(
                    "sonde : entrée écrite introuvable".to_owned(),
                )),
            }
        })
        .await
    }

    /// Lit une entrée.
    ///
    /// # Errors
    /// [`VaultError`].
    pub async fn get(&self, key: &str) -> Result<Option<SecretString>, VaultError> {
        let key = vault_key(key);
        self.run("vault_get", move |v| v.get(&key)).await
    }

    /// Écrit une entrée.
    ///
    /// # Errors
    /// [`VaultError`].
    pub async fn put(&self, key: &str, value: SecretString) -> Result<(), VaultError> {
        let key = vault_key(key);
        self.run("vault_put", move |v| v.put(&key, &value)).await
    }

    /// Supprime une entrée.
    ///
    /// # Errors
    /// [`VaultError`].
    pub async fn delete(&self, key: &str) -> Result<(), VaultError> {
        let key = vault_key(key);
        self.run("vault_delete", move |v| v.delete(&key)).await
    }

    /// Supprime l'entrée seulement si elle vaut `expected` (objection A-04).
    ///
    /// # Errors
    /// [`VaultError`].
    pub async fn delete_if_equals(
        &self,
        key: &str,
        expected: SecretString,
    ) -> Result<bool, VaultError> {
        let key = vault_key(key);
        self.run("vault_delete_if_equals", move |v| {
            v.delete_if_equals(&key, &expected)
        })
        .await
    }
}
