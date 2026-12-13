//! Point d'accroche de l'exécution simulée (jalon 5, lot A0, 04 §8) : le
//! faux runtime n'interprète pas lui-même les extraits de contrôle ; un
//! [`ExecHandler`] fourni par le test décide de leur effet sur les fichiers
//! du runtime (`launch.lock`, `status.json`, `output.log`…) et de l'issue
//! vue par le client.
//!
//! Branché sur [`crate::fake::FakeColab`] (WebSocket du faux noyau, jalon 5,
//! lot A : chaque `execute_request` passe par le gestionnaire) et, sous
//! `test-fakes`, sur `pilot::MemSessions` (port `RuntimeSession` en
//! mémoire). La table de processus simulée (lancement, `SIGTERM` ignoré,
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
    /// Comme [`Self::Replied`], mais la sortie (`stream`, canal iopub)
    /// arrive **après** `execute_reply` (canal shell), juste avant
    /// `status: idle` : l'ordre entre canaux n'est pas garanti par le
    /// protocole de messages Jupyter, seul `idle` clôt la sortie (04 §3.1).
    RepliedOutputAfterReply {
        /// Sortie (`stream`) de l'extrait.
        output: String,
    },
    /// `execute_reply` en erreur : l'extrait a levé une exception Python
    /// (le client rend `ControlStatus::Error`).
    Raised {
        /// Nom de l'exception.
        ename: String,
        /// Message de l'exception.
        evalue: String,
    },
    /// Connexion coupée **après** l'envoi d'`execute_request` (04 §3.1) :
    /// le client rend `OutcomeUnknown`. Le gestionnaire a appliqué, ou
    /// non, les effets du code sur les fichiers : les deux cas sont à
    /// couvrir tant que le diagnostic n° 6 ne tranche pas (04 §8).
    LostAfterSend,
    /// Aucune réponse après l'envoi d'`execute_request`, connexion gardée
    /// ouverte : le délai de l'appelant expire **après** l'envoi, le
    /// client rend `OutcomeUnknown` (EXF-COL-007, « délai après l'envoi »).
    Hung,
    /// Connexion coupée **avant** l'envoi d'`execute_request` (poignée de
    /// main ou `kernel_info`, 04 §3.1 ; point D5 de la relecture du
    /// 2026-12-12) : rien n'a tourné, le gestionnaire **n'applique aucun
    /// effet** ; la passerelle réessaie (attente d'ENF-COL-001, nombre
    /// borné), puis rend `Unreachable` si la borne est épuisée.
    ///
    /// Sens par doublure : `pilot::MemSessions` (port en mémoire) rejoue
    /// le gestionnaire jusqu'à [`PRE_SEND_ATTEMPTS`] fois. Sur le fil
    /// ([`crate::fake::FakeColab`]), le gestionnaire n'est consulté qu'à la
    /// réception d'`execute_request`, donc **après** l'envoi : une coupure
    /// avant l'envoi s'y programme par une panne de la route
    /// `KernelChannels` (`Fault::CloseConnection`,
    /// `Fault::WsCutBeforeKernelInfoReply`), et cette issue rendue par le
    /// gestionnaire y est une violation consignée.
    LostBeforeSend,
    /// Poignée de main refusée par un 404 (noyau inconnu, décision n° 9 du
    /// 2026-12-12) : le client rend `KernelNotFound`. Même remarque que
    /// [`Self::LostBeforeSend`] pour le faux Colab, où un noyau inconnu
    /// répond de lui-même 404 (corps HTML).
    KernelNotFound,
}

/// Tentatives de `pilot::MemSessions::exec_control` sur
/// [`ExecOutcome::LostBeforeSend`] : 6, comme la passerelle réelle
/// (`RetryPolicy::max_attempts`, ENF-COL-001).
pub const PRE_SEND_ATTEMPTS: u32 = 6;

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
