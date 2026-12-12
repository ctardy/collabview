//! Faux coffre en mémoire (port `SecretVault`, ENF-TST-004) : absent,
//! verrouillé ou bloquant sur demande (ENF-AUTH-002, ENF-AUTH-006,
//! ENF-RES-008). Ne touche jamais au coffre réel du système.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use collabview_core::SecretString;
use collabview_core::auth::{VaultError, VaultKey};
use collabview_core::ports::SecretVault;

/// Comportement du faux coffre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultMode {
    /// Coffre disponible.
    Available,
    /// Aucun magasin (composant absent) : [`VaultError::Unavailable`].
    Absent,
    /// Magasin verrouillé : [`VaultError::Locked`].
    Locked,
    /// Chaque appel bloque jusqu'à [`FakeVault::release`], puis se comporte
    /// comme [`VaultMode::Available`].
    BlockUntilReleased,
}

#[derive(Debug)]
struct Inner {
    mode: VaultMode,
    entries: BTreeMap<String, String>,
    released: bool,
    /// Écriture concurrente simulée : après la prochaine lecture de la clé,
    /// l'entrée prend cette valeur (autre processus, EXF-AUTH-011).
    swap_after_get: Option<(String, String)>,
    /// Panne de la prochaine suppression (`delete`) seulement.
    delete_fault: Option<VaultError>,
}

/// Faux coffre (clés = noms d'entrée du service `collabview`).
#[derive(Debug)]
pub struct FakeVault {
    inner: Mutex<Inner>,
    wake: Condvar,
    calls: AtomicUsize,
}

impl Default for FakeVault {
    fn default() -> Self {
        Self::new(VaultMode::Available)
    }
}

impl FakeVault {
    /// Coffre vide dans le mode donné.
    #[must_use]
    pub fn new(mode: VaultMode) -> Self {
        Self {
            inner: Mutex::new(Inner {
                mode,
                entries: BTreeMap::new(),
                released: false,
                swap_after_get: None,
                delete_fault: None,
            }),
            wake: Condvar::new(),
            calls: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Change le mode.
    pub fn set_mode(&self, mode: VaultMode) {
        self.lock().mode = mode;
    }

    /// Débloque les appels en attente (mode [`VaultMode::BlockUntilReleased`]).
    pub fn release(&self) {
        self.lock().released = true;
        self.wake.notify_all();
    }

    /// Écrit une entrée directement (état initial d'un test).
    pub fn insert(&self, key: &str, value: &str) {
        self.lock().entries.insert(key.to_owned(), value.to_owned());
    }

    /// Supprime une entrée directement (état d'un test).
    pub fn remove(&self, key: &str) {
        self.lock().entries.remove(key);
    }

    /// Simule l'écriture d'un autre processus : juste après la prochaine
    /// lecture de `key`, l'entrée vaut `value` (EXF-AUTH-011, cas b).
    pub fn swap_after_next_get(&self, key: &str, value: &str) {
        self.lock().swap_after_get = Some((key.to_owned(), value.to_owned()));
    }

    /// La prochaine suppression (`delete`) échoue avec `error` ; les
    /// lectures et écritures ne sont pas touchées.
    pub fn fail_next_delete(&self, error: VaultError) {
        self.lock().delete_fault = Some(error);
    }

    /// Valeur d'une entrée (inspection par le test).
    #[must_use]
    pub fn value(&self, key: &str) -> Option<String> {
        self.lock().entries.get(key).cloned()
    }

    /// Noms des entrées présentes.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.lock().entries.keys().cloned().collect()
    }

    /// Nombre d'appels reçus par le port.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Applique le mode ; rend le verrou pour l'opération.
    fn enter(&self) -> Result<MutexGuard<'_, Inner>, VaultError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.lock();
        loop {
            match guard.mode {
                VaultMode::Available => return Ok(guard),
                VaultMode::Absent => return Err(VaultError::Unavailable),
                VaultMode::Locked => return Err(VaultError::Locked),
                VaultMode::BlockUntilReleased if guard.released => return Ok(guard),
                VaultMode::BlockUntilReleased => {
                    guard = self
                        .wake
                        .wait(guard)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }
}

impl SecretVault for FakeVault {
    fn put(&self, k: &VaultKey, v: &SecretString) -> Result<(), VaultError> {
        let mut g = self.enter()?;
        g.entries.insert(k.0.clone(), v.expose_secret().to_owned());
        Ok(())
    }

    fn get(&self, k: &VaultKey) -> Result<Option<SecretString>, VaultError> {
        let mut g = self.enter()?;
        let value = g.entries.get(&k.0).cloned().map(SecretString::new);
        if g.swap_after_get
            .as_ref()
            .is_some_and(|(key, _)| *key == k.0)
            && let Some((key, new)) = g.swap_after_get.take()
        {
            g.entries.insert(key, new);
        }
        Ok(value)
    }

    fn delete_if_equals(&self, k: &VaultKey, expected: &SecretString) -> Result<bool, VaultError> {
        let mut g = self.enter()?;
        if g.entries.get(&k.0).map(String::as_str) == Some(expected.expose_secret()) {
            g.entries.remove(&k.0);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn delete(&self, k: &VaultKey) -> Result<(), VaultError> {
        let mut g = self.enter()?;
        if let Some(e) = g.delete_fault.take() {
            return Err(e);
        }
        g.entries.remove(&k.0);
        Ok(())
    }
}
