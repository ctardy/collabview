//! Point d'accroche de l'exécution simulée (jalon 5, lot A0, 04 §8) : le
//! faux runtime n'interprète pas lui-même les extraits de contrôle ; un
//! [`ExecHandler`] fourni par le test décide de leur effet sur les fichiers
//! du runtime (`launch.lock`, `status.json`, `output.log`…) et de l'issue
//! vue par le client.
//!
//! Branché sur [`crate::fake::FakeColab`] (serveur HTTP : la WebSocket du
//! noyau arrive au lot A, qui appellera [`crate::fake::FakeColab::run_exec`])
//! et, sous `test-fakes`, sur `pilot::MemSessions` (port `RuntimeSession`
//! en mémoire). La table de processus simulée (lancement, `SIGTERM` ignoré,
//! `SIGKILL` à 10 s) est l'affaire des lots B et C : **aucun comportement
//! d'exécution n'est fourni ici**. Sans gestionnaire, une exécution est
//! refusée explicitement, jamais simulée en silence.

use std::fmt;
use std::sync::Arc;

/// Fichiers d'un runtime simulé, vus par un [`ExecHandler`]. Chemins
/// relatifs à la racine de l'API `contents` (`content/collabview/...`).
pub trait RuntimeFiles {
    /// Contenu de `path`, s'il existe.
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// Écrit `path` (remplace son contenu ; dossiers parents créés).
    fn write(&mut self, path: &str, content: &[u8]);
    /// Supprime `path` ; `true` s'il existait.
    fn remove(&mut self, path: &str) -> bool;
}

/// Exécution de contrôle reçue par le faux runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecRequest<'a> {
    /// Runtime visé.
    pub runtime_id: &'a str,
    /// Noyau visé.
    pub kernel_id: &'a str,
    /// Code de l'extrait (`execute_request`).
    pub code: &'a str,
}

/// Issue d'une exécution simulée, telle que le client la verra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecOutcome {
    /// `execute_reply` reçu, avec la sortie texte de l'extrait.
    Replied {
        /// Sortie (`stream`) de l'extrait.
        output: String,
    },
    /// Connexion coupée **après** l'envoi d'`execute_request` (04 §3.1) :
    /// le client rend `OutcomeUnknown`. Le gestionnaire a appliqué, ou
    /// non, les effets du code sur les fichiers : les deux cas sont à
    /// couvrir tant que le diagnostic n° 6 ne tranche pas (04 §8).
    LostAfterSend,
    /// Poignée de main refusée par un 404 (noyau inconnu, décision n° 9 du
    /// 2026-12-12) : le client rend `KernelNotFound`.
    KernelNotFound,
}

/// Interprète les extraits de contrôle reçus par le faux runtime.
pub trait ExecHandler: Send + Sync {
    /// Exécute `req` sur `files` et rend l'issue vue par le client.
    fn execute(&self, req: &ExecRequest<'_>, files: &mut dyn RuntimeFiles) -> ExecOutcome;
}

/// Gestionnaire partagé, affichable dans les états `Debug` des fakes.
#[derive(Clone)]
pub struct SharedExecHandler(pub Arc<dyn ExecHandler>);

impl fmt::Debug for SharedExecHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedExecHandler(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct Files(BTreeMap<String, Vec<u8>>);

    impl RuntimeFiles for Files {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.0.get(path).cloned()
        }
        fn write(&mut self, path: &str, content: &[u8]) {
            self.0.insert(path.to_owned(), content.to_vec());
        }
        fn remove(&mut self, path: &str) -> bool {
            self.0.remove(path).is_some()
        }
    }

    /// Gestionnaire d'exemple : crée le témoin en mode exclusif.
    struct LockOnce;

    impl ExecHandler for LockOnce {
        fn execute(&self, req: &ExecRequest<'_>, files: &mut dyn RuntimeFiles) -> ExecOutcome {
            let lock = format!("content/collabview/runs/{}/launch.lock", req.code);
            if files.read(&lock).is_none() {
                files.write(&lock, b"");
            }
            ExecOutcome::Replied {
                output: String::new(),
            }
        }
    }

    #[test]
    fn handler_sees_and_changes_the_runtime_files() {
        let mut files = Files(BTreeMap::new());
        let h = SharedExecHandler(Arc::new(LockOnce));
        let req = ExecRequest {
            runtime_id: "cv-a",
            kernel_id: "k1",
            code: "r1",
        };
        assert_eq!(
            h.0.execute(&req, &mut files),
            ExecOutcome::Replied {
                output: String::new()
            }
        );
        assert!(
            files
                .read("content/collabview/runs/r1/launch.lock")
                .is_some()
        );
        assert_eq!(format!("{h:?}"), "SharedExecHandler(..)");
    }
}
