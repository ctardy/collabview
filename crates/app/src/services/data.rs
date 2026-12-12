//! Données locales (jalon 4, lot B) :
//! - maintenance **après le premier rendu**, en tâche de fond
//!   ([`AppServices::after_first_render`]) : `quick_check` de la base
//!   (budget 5 s, au-delà poursuivi en tâche de fond, ENF-RES-006) et de
//!   `outputs.sqlite3` (recréé s'il est corrompu, EXF-DAT-027), reprise de
//!   la file de purge et balayage des orphelins (EXF-DAT-028), rétention
//!   (EXF-DAT-021), plafond global (EXF-DAT-025), sauvegarde quotidienne
//!   (EXF-DAT-023). Chaque échec : `WARN` et bandeau `MAINTENANCE_FAILED`.
//! - état, tailles et sauvegardes (`data_status`, Paramètres et `doctor`) ;
//! - récupération d'une base corrompue (`data_recover`, ENF-RES-006) ;
//! - export complet (`data_export`) et suppression complète
//!   (`data_delete_all`, EXF-DAT-024), confirmée par une boîte native.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use collabview_core::ErrorKind;
use collabview_core::confirm::ConfirmRequest;
use collabview_core::repo::StoreError;
use collabview_engine::doctor::CheckStatus;
use collabview_engine::wipe::{self, WipeKind};
use collabview_store::{BackupKind, Storage};

use super::{AppServices, epoch_ms, lock_state};
use crate::data_views::{
    BackupKindView, BackupView, DataDeleteOutput, DataExportOutput, DataExportView,
    DataRecoverOutput, DataSizesView, DataStatusView, DeletedItemView, IntegrityView,
    RecoveryActionView,
};
use crate::error::{AppError, ErrorCode};
use crate::notices::NoticeLevel;
use crate::pilot_host::{self, DialogText, store_error};

/// Budget du `quick_check` au premier plan de la maintenance (ENF-RES-006) :
/// au-delà, le contrôle continue en tâche de fond et `doctor` l'indique.
pub const QUICK_CHECK_BUDGET: Duration = Duration::from_secs(5);

/// Un gibioctet (plafond global, EXF-DAT-025).
const GIB: u64 = 1024 * 1024 * 1024;

/// Clés du coffre retirées par la suppression complète (05 §3), sonde de
/// démarrage comprise (laissée par un arrêt brutal pendant la sonde).
const VAULT_KEYS: [&str; 3] = collabview_auth::APP_VAULT_KEYS;

/// État des données dans les services.
#[derive(Default)]
pub(crate) struct DataCell {
    /// Maintenance déjà lancée pour ce lancement.
    started: AtomicBool,
    /// Données supprimées : plus aucune commande de la base (EXF-DAT-024).
    wiped: AtomicBool,
    state: Mutex<MaintenanceSummary>,
    /// Récupérations sérialisées (ENF-RES-006) : tenu de la revérification
    /// de `recovery_needed` jusqu'à la réouverture de la base. Deux
    /// récupérations confirmées en même temps ne s'enchaînent jamais sur
    /// une base déjà récupérée.
    recovering: tokio::sync::Mutex<()>,
}

/// Suppression des données engagée (EXF-DAT-024) mais pas encore commencée
/// (rien de supprimé) : admission des créations fermée et, une fois posé,
/// `wiped`. Abandonnée sans [`Self::commit`] (erreur, annulation de la
/// commande, panique) : `wiped` levé s'il a été posé ici, admission
/// rouverte, et pilotage relancé si la base avait été libérée.
/// L'application reste utilisable.
struct DeleteEngagement<'a> {
    svc: &'a AppServices,
    cid: &'a str,
    wiped_set: bool,
    released: bool,
    committed: bool,
}

impl<'a> DeleteEngagement<'a> {
    /// Ferme l'admission ; rend la garde et les créations en cours.
    fn begin(svc: &'a AppServices, cid: &'a str) -> Result<(Self, usize), AppError> {
        let pending = svc.close_admission(cid)?;
        Ok((
            Self {
                svc,
                cid,
                wiped_set: false,
                released: false,
                committed: false,
            },
            pending,
        ))
    }

    /// Pose `wiped` : aucune commande ne rouvre la base pendant sa
    /// libération.
    fn mark_wiped(&mut self) {
        self.svc.data.wiped.store(true, Ordering::SeqCst);
        self.wiped_set = true;
    }

    /// La suppression commence : plus de retour en arrière.
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for DeleteEngagement<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if self.wiped_set {
            self.svc.data.wiped.store(false, Ordering::SeqCst);
        }
        self.svc.reopen_admission(self.cid);
        if self.released {
            self.svc.restart_pilot("data_delete_all");
        }
        tracing::warn!(
            request_id = self.cid,
            op = "data_delete_all",
            base_released = self.released,
            "suppression des données abandonnée avant toute suppression : admission rouverte"
        );
    }
}

/// Compte rendu de la maintenance (tests, `doctor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceSummary {
    /// Intégrité de `collabview.sqlite3`.
    pub integrity: IntegrityView,
    /// Détail de l'intégrité (cause d'un échec).
    pub integrity_detail: Option<String>,
    /// `outputs.sqlite3` recréé après corruption (nom du fichier mis de
    /// côté).
    pub outputs_recreated: Option<String>,
    /// Runs dont les sorties ont été purgées depuis la file.
    pub queue_purged: u64,
    /// Runs orphelins balayés.
    pub orphans_swept: u64,
    /// Runs purgés par la rétention.
    pub retention_purged: u64,
    /// Runs purgés par le plafond global.
    pub cap_purged: u64,
    /// Sauvegarde quotidienne faite (nom du fichier).
    pub backup: Option<String>,
    /// Tâches en échec et leur code.
    pub failures: Vec<(String, String)>,
    /// Maintenance terminée.
    pub done: bool,
}

impl Default for MaintenanceSummary {
    fn default() -> Self {
        Self {
            integrity: IntegrityView::NotChecked,
            integrity_detail: None,
            outputs_recreated: None,
            queue_purged: 0,
            orphans_swept: 0,
            retention_purged: 0,
            cap_purged: 0,
            backup: None,
            failures: Vec::new(),
            done: false,
        }
    }
}

/// Bandeau « sorties perdues » (EXF-DAT-026, EXF-DAT-027) : `cause` ∈
/// {`missing`, `corrupt`}.
pub(super) fn output_lost_notice(svc: &AppServices, cause: &str, runs: u64) {
    tracing::warn!(
        op = "outputs_open",
        error_code = ErrorCode::OutputLost.as_str(),
        cause,
        runs,
        "sorties des runs perdues : bandeau"
    );
    if let Err(e) = svc.notices.raise(
        NoticeLevel::Warn,
        ErrorCode::OutputLost,
        BTreeMap::from([
            ("cause".to_owned(), cause.to_owned()),
            ("runs".to_owned(), runs.to_string()),
        ]),
    ) {
        tracing::error!(detail = %e, "bandeau OUTPUT_LOST non annoncé");
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn backup_view(b: &collabview_store::BackupInfo) -> BackupView {
    BackupView {
        file_name: file_name(&b.path),
        kind: match b.kind {
            BackupKind::Daily => BackupKindView::Daily,
            BackupKind::PreMigration => BackupKindView::PreMigration,
        },
        schema_version: b.version,
        taken_at: epoch_ms(b.taken_at),
    }
}

fn not_configured(cid: &str) -> AppError {
    AppError::new(ErrorCode::PilotUnavailable, ErrorKind::Fatal, cid)
        .with_param("detail", "données locales non configurées")
}

impl AppServices {
    fn data_state(&self, cid: &str) -> Result<MaintenanceSummary, AppError> {
        Ok(lock_state(&self.data.state, cid)?.clone())
    }

    fn update_data(&self, f: impl FnOnce(&mut MaintenanceSummary)) {
        match self.data.state.lock() {
            Ok(mut s) => f(&mut s),
            Err(_) => tracing::error!(
                error_code = ErrorCode::AppStatePoisoned.as_str(),
                "état de la maintenance empoisonné"
            ),
        }
    }

    fn maintenance_failed(&self, task: &str, e: &AppError) {
        tracing::warn!(
            op = "maintenance",
            task,
            error_code = e.code.as_str(),
            "tâche de maintenance en échec"
        );
        self.update_data(|s| {
            s.failures
                .push((task.to_owned(), e.code.as_str().to_owned()));
        });
        if let Err(n) = self.notices.raise(
            NoticeLevel::Warn,
            ErrorCode::MaintenanceFailed,
            BTreeMap::from([
                ("task".to_owned(), task.to_owned()),
                ("error_code".to_owned(), e.code.as_str().to_owned()),
            ]),
        ) {
            tracing::error!(detail = %n, "bandeau MAINTENANCE_FAILED non annoncé");
        }
    }

    /// Base corrompue constatée : bandeau rouge `DB_CORRUPT` (une fois) et
    /// état de récupération (ENF-RES-006).
    fn mark_corrupt(&self, detail: &str) {
        self.update_data(|s| {
            s.integrity = IntegrityView::Corrupt;
            s.integrity_detail = Some(detail.to_owned());
        });
        let already = self
            .notices
            .snapshot()
            .iter()
            .any(|n| n.code == ErrorCode::DbCorrupt);
        if !already
            && let Err(e) =
                self.notices
                    .raise(NoticeLevel::Error, ErrorCode::DbCorrupt, BTreeMap::new())
        {
            tracing::error!(detail = %e, "bandeau DB_CORRUPT non annoncé");
        }
    }

    /// Appelé à la fin du premier chargement de l'interface : lance la
    /// maintenance une seule fois, en tâche de fond (jamais avant le
    /// premier rendu, EXF-DAT-023, ENF-RES-006).
    pub fn after_first_render(&self) {
        if self.data.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(me) = self.me.upgrade() else { return };
        tokio::spawn(async move {
            match me.run_maintenance("maintenance").await {
                Ok(summary) => tracing::info!(
                    op = "maintenance",
                    integrity = ?summary.integrity,
                    failures = summary.failures.len(),
                    "maintenance terminée"
                ),
                Err(e) => tracing::error!(
                    op = "maintenance",
                    error_code = e.code.as_str(),
                    "maintenance terminée, compte rendu illisible"
                ),
            }
        });
    }

    /// Maintenance complète (voir le module) ; rend son compte rendu.
    /// Publique pour les tests : l'application passe par
    /// [`Self::after_first_render`].
    ///
    /// # Errors
    /// `APP_STATE_POISONED` : état de la maintenance empoisonné (jamais un
    /// compte rendu vide inventé à la place).
    pub async fn run_maintenance(&self, cid: &str) -> Result<MaintenanceSummary, AppError> {
        self.data.started.store(true, Ordering::SeqCst);
        self.maintenance_steps(cid).await;
        self.update_data(|s| s.done = true);
        self.data_state(cid)
    }

    async fn maintenance_steps(&self, cid: &str) {
        if self.pilot_dirs().is_none() {
            return;
        }
        let store = match self.store(cid).await {
            Ok(s) => s,
            Err(e) => {
                if e.code == ErrorCode::DbCorrupt {
                    self.mark_corrupt(e.params.get("detail").map_or("", String::as_str));
                } else {
                    self.update_data(|s| {
                        s.integrity = IntegrityView::Failed;
                        s.integrity_detail = Some(e.code.as_str().to_owned());
                    });
                }
                return;
            }
        };
        // 1. Intégrité de la base principale, budget de 5 s.
        self.update_data(|s| s.integrity = IntegrityView::Checking);
        let check_store = std::sync::Arc::clone(&store);
        let mut check = tokio::spawn(async move { check_store.quick_check().await });
        let checked = match tokio::time::timeout(QUICK_CHECK_BUDGET, &mut check).await {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(
                    op = "maintenance",
                    budget_s = QUICK_CHECK_BUDGET.as_secs(),
                    "quick_check au-delà du budget : poursuivi en tâche de fond (ligne doctor)"
                );
                check.await
            }
        };
        match checked {
            Ok(Ok(())) => self.update_data(|s| s.integrity = IntegrityView::Ok),
            Ok(Err(StoreError::Corrupt { detail, .. })) => {
                self.mark_corrupt(&detail);
                // Base abîmée : ni sauvegarde ni écriture de maintenance.
                return;
            }
            Ok(Err(e)) => {
                let err = store_error(&e, cid);
                self.update_data(|s| {
                    s.integrity = IntegrityView::Failed;
                    s.integrity_detail = Some(err.code.as_str().to_owned());
                });
                self.maintenance_failed("quick_check", &err);
            }
            Err(e) => {
                let err = super::join_error(&e, cid);
                self.update_data(|s| s.integrity = IntegrityView::Failed);
                self.maintenance_failed("quick_check", &err);
            }
        }
        // 2. Intégrité de outputs.sqlite3 (EXF-DAT-027).
        match store.quick_check_outputs().await {
            Ok(()) => {}
            Err(StoreError::Corrupt { .. }) => match store.recreate_outputs().await {
                Ok(r) => {
                    let name = file_name(&r.set_aside);
                    self.update_data(|s| s.outputs_recreated = Some(name));
                    output_lost_notice(self, "corrupt", r.runs_marked_output_lost);
                }
                Err(e) => self.maintenance_failed("outputs_recreate", &store_error(&e, cid)),
            },
            Err(e) => self.maintenance_failed("outputs_check", &store_error(&e, cid)),
        }
        // 3 à 5 : écritures ; une base en lecture seule les refuserait toutes
        // (bandeau DB_READ_ONLY déjà affiché) : non tentées.
        if !self.base_read_only() {
            self.purge_steps(&store, cid).await;
        }
        // 6. Sauvegarde quotidienne, permise en lecture seule (03 §4).
        match store.backup_if_due().await {
            Ok(Some(path)) => {
                let name = file_name(&path);
                self.update_data(|s| s.backup = Some(name));
            }
            Ok(None) => {}
            Err(e) => self.maintenance_failed("backup", &store_error(&e, cid)),
        }
    }

    async fn purge_steps(&self, store: &Storage, cid: &str) {
        match store.startup_maintenance().await {
            Ok(r) => self.update_data(|s| {
                s.queue_purged = r.purged_from_queue;
                s.orphans_swept = r.orphans_swept;
            }),
            Err(e) => self.maintenance_failed("purge_queue", &store_error(&e, cid)),
        }
        let retention = match self.valid_config(cid) {
            Ok(c) => c.config.retention.clone(),
            Err(e) => {
                self.maintenance_failed("retention", &e);
                return;
            }
        };
        match store.purge_expired_outputs(retention.run_output_days).await {
            Ok(n) => self.update_data(|s| s.retention_purged = n),
            Err(e) => self.maintenance_failed("retention", &store_error(&e, cid)),
        }
        let cap = u64::from(retention.total_output_max_gib).saturating_mul(GIB);
        match store.enforce_output_cap(cap).await {
            Ok(n) => self.update_data(|s| s.cap_purged = n),
            Err(e) => self.maintenance_failed("output_cap", &store_error(&e, cid)),
        }
    }

    /// Base corrompue : ouverture refusée (`DB_CORRUPT`), `quick_check` en
    /// échec, ou `SQLITE_CORRUPT` rendu par une opération (ENF-RES-006).
    async fn recovery_needed(&self) -> bool {
        if matches!(
            self.data.state.lock().map(|s| s.integrity),
            Ok(IntegrityView::Corrupt)
        ) {
            return true;
        }
        match self.store("data_status").await {
            Ok(s) => s.main_corruption_seen(),
            Err(e) => e.code == ErrorCode::DbCorrupt,
        }
    }

    /// `data_status` : intégrité, tailles, sauvegardes, erreur d'ouverture.
    ///
    /// # Errors
    /// `PILOT_UNAVAILABLE` sans données configurées ; `APP_STATE_POISONED`.
    pub async fn data_status(&self, cid: &str) -> Result<DataStatusView, AppError> {
        let Some((_, data_dir)) = self.pilot_dirs() else {
            return Err(not_configured(cid));
        };
        let recovery_needed = self.recovery_needed().await;
        if recovery_needed {
            self.mark_corrupt("");
        }
        let open_error = self.store(cid).await.err();
        let sizes = match (&open_error, recovery_needed) {
            (None, false) => {
                let store = self.store(cid).await?;
                let s = store.file_sizes().await.map_err(|e| store_error(&e, cid))?;
                Some(DataSizesView {
                    main_bytes: s.main_bytes,
                    outputs_bytes: s.outputs_bytes,
                    backups_bytes: s.backups_bytes,
                })
            }
            _ => None,
        };
        let backups = tokio::task::spawn_blocking(move || crate::blocking::list_backups(&data_dir))
            .await
            .map_err(|e| super::join_error(&e, cid))?
            .map_err(|e| store_error(&e, cid))?;
        let state = self.data_state(cid)?;
        Ok(DataStatusView {
            integrity: if recovery_needed {
                IntegrityView::Corrupt
            } else {
                state.integrity
            },
            recovery_needed,
            read_only: self.base_read_only(),
            sizes,
            backups: backups.iter().map(backup_view).collect(),
            open_error,
        })
    }

    /// Ligne `database` de `doctor` (10 §3, ENF-RES-006, EXF-DAT-025) :
    /// intégrité, version de schéma et tailles.
    pub(super) async fn doctor_database_line(&self) -> Option<(CheckStatus, String)> {
        self.pilot_dirs()?;
        let status = match self.data_status("doctor").await {
            Ok(s) => s,
            Err(e) => {
                return Some((
                    CheckStatus::Error,
                    format!("état de la base illisible : {}", e.code.as_str()),
                ));
            }
        };
        let sizes = status.sizes.map_or_else(
            || "tailles inconnues (base non ouverte)".to_owned(),
            |s| {
                format!(
                    "collabview.sqlite3 {} o, outputs.sqlite3 {} o, sauvegardes {} o ({})",
                    s.main_bytes,
                    s.outputs_bytes,
                    s.backups_bytes,
                    status.backups.len()
                )
            },
        );
        let schema = format!("schéma {}", collabview_store::MAIN_SCHEMA_VERSION);
        Some(match (status.integrity, &status.open_error) {
            (IntegrityView::Corrupt, _) => (
                CheckStatus::Error,
                format!("base corrompue : récupération proposée ; {sizes}"),
            ),
            (_, Some(e)) => (
                CheckStatus::Error,
                format!("base non ouverte : {} ; {sizes}", e.code.as_str()),
            ),
            (IntegrityView::Ok, None) => (
                CheckStatus::Ok,
                format!("intégrité vérifiée ; {schema} ; {sizes}"),
            ),
            (IntegrityView::Checking, None) => (
                CheckStatus::Warn,
                format!("contrôle d'intégrité en cours en tâche de fond ; {schema} ; {sizes}"),
            ),
            (IntegrityView::NotChecked, None) => (
                CheckStatus::Info,
                format!("contrôle d'intégrité pas encore lancé ; {schema} ; {sizes}"),
            ),
            (IntegrityView::Failed, None) => (
                CheckStatus::Warn,
                format!("contrôle d'intégrité impossible ; {schema} ; {sizes}"),
            ),
        })
    }

    async fn confirm_native(
        &self,
        message_key: &str,
        params: Vec<(String, String)>,
        cid: &str,
    ) -> Result<(), AppError> {
        let confirm = self.confirm_port(cid)?;
        let accepted = confirm
            .confirm(ConfirmRequest {
                message_key: message_key.to_owned(),
                params,
            })
            .await
            .map_err(|e| {
                AppError::new(ErrorCode::ConfirmUnavailable, ErrorKind::Fatal, cid)
                    .with_param("detail", &e.to_string())
            })?;
        if accepted {
            Ok(())
        } else {
            tracing::info!(
                request_id = cid,
                message_key,
                "action refusée par l'utilisateur"
            );
            Err(AppError::new(
                ErrorCode::NotConfirmed,
                ErrorKind::UserAction,
                cid,
            ))
        }
    }

    /// `data_recover { action }` (ENF-RES-006) : seulement si la base est
    /// corrompue. Confirmation native, puis base libérée (pilotage arrêté
    /// sans arrêter les runtimes), fichier corrompu **renommé** (jamais
    /// supprimé), sauvegarde la plus récente restaurée ou base vide, puis
    /// base rouverte et pilotage relancé. Récupérations sérialisées :
    /// `recovery_needed` revérifié sous verrou après la confirmation (03 §7).
    /// Base encore tenue (`DB_LOCKED`) : base remise en place, pilotage
    /// relancé, application utilisable.
    ///
    /// # Errors
    /// `RECOVERY_NOT_NEEDED`, `NO_BACKUP`, `NOT_CONFIRMED`,
    /// `CONFIRM_UNAVAILABLE`, erreurs de la base et des fichiers.
    pub async fn data_recover(
        &self,
        action: RecoveryActionView,
        cid: &str,
    ) -> Result<DataRecoverOutput, AppError> {
        let Some((_, data_dir)) = self.pilot_dirs() else {
            return Err(not_configured(cid));
        };
        if !self.recovery_needed().await {
            return Err(AppError::new(
                ErrorCode::RecoveryNotNeeded,
                ErrorKind::UserAction,
                cid,
            ));
        }
        let dir = data_dir.clone();
        let backups = tokio::task::spawn_blocking(move || crate::blocking::list_backups(&dir))
            .await
            .map_err(|e| super::join_error(&e, cid))?
            .map_err(|e| store_error(&e, cid))?;
        let latest = backups.first().cloned();
        match (action, &latest) {
            (RecoveryActionView::RestoreLatest, None) => {
                return Err(AppError::new(
                    ErrorCode::NoBackup,
                    ErrorKind::UserAction,
                    cid,
                ));
            }
            (RecoveryActionView::RestoreLatest, Some(b)) => {
                let when = time::OffsetDateTime::from(b.taken_at);
                let when = format!(
                    "{:04}-{:02}-{:02} {:02}:{:02} UTC",
                    when.year(),
                    u8::from(when.month()),
                    when.day(),
                    when.hour(),
                    when.minute()
                );
                self.confirm_native(
                    "confirm.db_restore",
                    vec![
                        ("backup".to_owned(), file_name(&b.path)),
                        ("taken_at".to_owned(), when),
                    ],
                    cid,
                )
                .await?;
            }
            (RecoveryActionView::StartEmpty, _) => {
                self.confirm_native("confirm.db_start_empty", Vec::new(), cid)
                    .await?;
            }
        }
        // Revérifié sous le verrou des récupérations, tenu jusqu'à la
        // réouverture : une récupération confirmée pendant qu'une autre
        // aboutissait est refusée, jamais appliquée à la base récupérée
        // (une base restaurée et saine n'est jamais mise de côté). La seule
        // voie qui rend une base saine est une récupération, qui tient ce
        // verrou : vérifier avant `release_base` (qui ne rouvre rien)
        // équivaut à vérifier après, sans rouvrir la base pour la lire.
        let _recovering = self.data.recovering.lock().await;
        if !self.recovery_needed().await {
            tracing::warn!(
                request_id = cid,
                op = "data_recover",
                "récupération confirmée mais plus nécessaire (récupération concurrente) : refusée"
            );
            return Err(AppError::new(
                ErrorCode::RecoveryNotNeeded,
                ErrorKind::UserAction,
                cid,
            ));
        }
        self.release_base("data_recover").await?;
        let result = self
            .recover_released(action, latest.map(|b| b.path), &data_dir, cid)
            .await;
        // Pilotage arrêté par `release_base` : relancé quelle que soit
        // l'issue (base restaurée, neuve, ou corrompue laissée en place).
        self.restart_pilot("data_recover");
        result
    }

    /// Suite de [`Self::data_recover`], base libérée.
    async fn recover_released(
        &self,
        action: RecoveryActionView,
        latest: Option<PathBuf>,
        data_dir: &Path,
        cid: &str,
    ) -> Result<DataRecoverOutput, AppError> {
        let now = self.clock.now();
        let dir = data_dir.to_path_buf();
        let restore = match action {
            RecoveryActionView::RestoreLatest => latest,
            RecoveryActionView::StartEmpty => None,
        };
        let restore_for_task = restore.clone();
        let set_aside = tokio::task::spawn_blocking(move || {
            crate::blocking::set_aside_and_restore(&dir, now, restore_for_task.as_deref())
        })
        .await
        .map_err(|e| super::join_error(&e, cid))?
        .map_err(|e| {
            let err = store_error(&e, cid);
            // Sauvegarde inutilisable ou copie impossible : la base
            // corrompue est restée en place (ENF-RES-006).
            tracing::warn!(
                request_id = cid,
                op = "data_recover",
                error_code = err.code.as_str(),
                error = %e,
                "récupération en échec : base corrompue laissée en place"
            );
            err
        })?;
        tracing::warn!(
            request_id = cid,
            op = "data_recover",
            restored = restore.is_some(),
            "base corrompue mise de côté ; base rouverte"
        );
        self.update_data(|s| {
            s.integrity = IntegrityView::NotChecked;
            s.integrity_detail = None;
        });
        if let Err(e) = self.notices.clear(ErrorCode::DbCorrupt) {
            tracing::warn!(detail = %e, "bandeau DB_CORRUPT non retiré");
        }
        // Réouverture : la sauvegarde restaurée a déjà passé `quick_check`
        // (`verify_backup`) ; une base vide est neuve.
        let store = self.store(cid).await?;
        store
            .quick_check()
            .await
            .map_err(|e| store_error(&e, cid))?;
        self.update_data(|s| s.integrity = IntegrityView::Ok);
        Ok(DataRecoverOutput {
            set_aside: file_name(&set_aside),
            restored_from: restore.as_deref().map(file_name),
            status: self.data_status(cid).await?,
        })
    }

    /// `data_export` (EXF-DAT-024) : `pick` est le sélecteur natif de
    /// dossier ouvert par Rust (`None` : fermé sans choix, rien n'est
    /// écrit). Un nouveau dossier `collabview-export-<horodatage>` est créé
    /// dans la destination ; format en 03 §7 ; aucun secret.
    ///
    /// # Errors
    /// Base indisponible, sélecteur, écriture (`DB_IO`).
    pub async fn data_export<F, Fut>(
        &self,
        pick: F,
        cid: &str,
    ) -> Result<DataExportOutput, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Option<PathBuf>, AppError>>,
    {
        let store = self.store(cid).await?;
        let Some(parent) = pick().await? else {
            return Ok(DataExportOutput { exported: None });
        };
        let report = store
            .export_to(&parent, env!("CARGO_PKG_VERSION"))
            .await
            .map_err(|e| store_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            op = "data_export",
            prompt_files = report.prompt_files,
            bytes = report.bytes,
            "export écrit"
        );
        Ok(DataExportOutput {
            exported: Some(DataExportView {
                dir_name: file_name(&report.dir),
                rows: report.rows,
                prompt_files: report.prompt_files,
                bytes: report.bytes,
            }),
        })
    }

    /// Entrées du coffre présentes (suppression complète).
    async fn vault_entries(
        &self,
        cid: &str,
    ) -> Result<Option<collabview_auth::VaultService>, AppError> {
        let Some(built) = self.build_adapters(cid).await? else {
            return Ok(None);
        };
        let adapters = built.map_err(|e| match e {
            super::AdapterError::Vault(cause) => {
                AppError::new(super::vault_cause_code(cause), ErrorKind::UserAction, cid)
            }
            super::AdapterError::Setup(d) => {
                AppError::new(ErrorCode::AuthSetup, ErrorKind::Fatal, cid).with_param("detail", &d)
            }
        })?;
        Ok(Some(collabview_auth::VaultService::new(
            adapters.vault,
            collabview_auth::VAULT_TIMEOUT,
        )))
    }

    /// `data_delete_all` (EXF-DAT-024) : refusée si un runtime `app` est
    /// actif ou en cours de création ([`Self::refuse_if_runtimes_active`]) ;
    /// confirmation native qui donne les volumes ; puis admission des
    /// créations **fermée** et runtimes revérifiés (décision A du
    /// 2026-12-12 : une création tentée ensuite est refusée,
    /// `DATA_DELETE_IN_PROGRESS`) ; pilotage arrêté, base fermée, entrées du
    /// coffre supprimées, fichiers de l'application supprimés (périmètre
    /// fermé de `collabview_engine::wipe`). Les éléments retirés sont
    /// listés. La racine de composition ferme ensuite l'application.
    /// Abandon avant la première suppression (refus, `DB_LOCKED`, plan en
    /// échec, annulation, panique) : rien n'est supprimé, l'application
    /// reste utilisable ([`DeleteEngagement`], 03 §7).
    ///
    /// # Errors
    /// `RUNTIMES_ACTIVE`, `NOT_CONFIRMED`, `CONFIRM_UNAVAILABLE`, coffre
    /// (`VAULT_*`), `DB_LOCKED` (base encore tenue), `DATA_DELETE_FAILED`.
    pub async fn data_delete_all(&self, cid: &str) -> Result<DataDeleteOutput, AppError> {
        let Some((config_dir, data_dir)) = self.pilot_dirs() else {
            return Err(not_configured(cid));
        };
        let pending = self.creations_in_flight(cid)?;
        self.refuse_if_runtimes_active(pending, cid).await?;
        let vault = self.vault_entries(cid).await?;
        let mut vault_present = Vec::new();
        if let Some(v) = &vault {
            for key in VAULT_KEYS {
                if v.get(key)
                    .await
                    .map_err(|e| {
                        AppError::new(super::vault_error_code(&e), ErrorKind::UserAction, cid)
                    })?
                    .is_some()
                {
                    vault_present.push(key);
                }
            }
        }
        let plan = plan_for(&config_dir, &data_dir, cid).await?;
        let volume = |k| plan.volume(k);
        let (db_n, db_b) = volume(WipeKind::Database);
        let (bk_n, bk_b) = volume(WipeKind::Backup);
        let (log_n, log_b) = volume(WipeKind::Log);
        let (cfg_n, _) = volume(WipeKind::Config);
        self.confirm_native(
            "confirm.data_delete_all",
            vec![
                ("databases".to_owned(), db_n.to_string()),
                ("database_bytes".to_owned(), db_b.to_string()),
                ("backups".to_owned(), bk_n.to_string()),
                ("backup_bytes".to_owned(), bk_b.to_string()),
                ("logs".to_owned(), log_n.to_string()),
                ("log_bytes".to_owned(), log_b.to_string()),
                ("config_files".to_owned(), cfg_n.to_string()),
                ("vault_entries".to_owned(), vault_present.len().to_string()),
            ],
            cid,
        )
        .await?;
        // Admission fermée, puis revérification : un runtime a pu être créé
        // pendant que la boîte était ouverte, et une création encore en
        // cours (admise, pas encore validée) compte comme active. Aucune
        // création ne commence plus ensuite.
        // Garde : tout abandon avant la première suppression (refus,
        // erreur, annulation, panique) rouvre l'admission.
        let (mut engagement, pending) = DeleteEngagement::begin(self, cid)?;
        self.refuse_if_runtimes_active(pending, cid).await?;
        // Marquée avant la fermeture : aucune commande ne rouvre la base
        // entre-temps ; levée si la base ne peut pas être libérée.
        engagement.mark_wiped();
        // Refus (`DB_LOCKED`) : base remise en place et pilotage relancé
        // par `release_base`.
        self.release_base("data_delete_all").await?;
        engagement.released = true;
        // Plan recalculé base fermée (les `-wal`/`-shm` ont pu disparaître),
        // **avant** toute suppression : un échec ici n'a rien supprimé ;
        // l'application est rouverte (garde) et l'erreur rendue (03 §7).
        let plan = plan_for(&config_dir, &data_dir, cid).await?;
        engagement.commit();
        let mut removed = Vec::new();
        let mut failed = Vec::new();
        if let Some(v) = &vault {
            for key in &vault_present {
                let item = DeletedItemView {
                    kind: "vault".to_owned(),
                    name: (*key).to_owned(),
                    bytes: 0,
                };
                match v.delete(key).await {
                    Ok(()) => removed.push(item),
                    Err(e) => {
                        tracing::error!(request_id = cid, op = "data_delete_all", key, error = %e, "entrée du coffre non supprimée");
                        failed.push(item);
                    }
                }
            }
        }
        let view = |i: &wipe::WipeItem| DeletedItemView {
            kind: i.kind.as_str().to_owned(),
            name: file_name(&i.path),
            bytes: i.bytes,
        };
        let planned: Vec<DeletedItemView> = plan.items.iter().map(view).collect();
        match tokio::task::spawn_blocking(move || crate::blocking::wipe(&plan)).await {
            Ok(report) => {
                removed.extend(report.removed.iter().map(view));
                failed.extend(report.failed.iter().map(|(i, _)| view(i)));
            }
            Err(e) => {
                // Suppression interrompue en cours de route (03 §7) : l'état
                // des fichiers est inconnu, rien n'est rouvert. Compte rendu
                // partiel : chaque fichier prévu est listé comme non
                // confirmé supprimé, et l'application se ferme comme après
                // une suppression partielle.
                tracing::error!(
                    request_id = cid,
                    op = "data_delete_all",
                    error = %e,
                    files = planned.len(),
                    "suppression des fichiers interrompue : fichiers non confirmés supprimés"
                );
                failed.extend(planned);
            }
        }
        let complete = failed.is_empty();
        tracing::warn!(
            request_id = cid,
            op = "data_delete_all",
            removed = removed.len(),
            failed = failed.len(),
            "données locales supprimées"
        );
        self.inform_deleted(&removed, &failed).await;
        Ok(DataDeleteOutput {
            removed,
            failed,
            complete,
        })
    }

    /// Compte rendu de la suppression dans une boîte native (les journaux
    /// ont été supprimés avec le reste).
    async fn inform_deleted(&self, removed: &[DeletedItemView], failed: &[DeletedItemView]) {
        let Some((presenter, lang)) = self.presenter() else {
            return;
        };
        let list = |items: &[DeletedItemView]| {
            items
                .iter()
                .map(|i| format!("{} ({})", i.name, i.kind))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let text = (|| -> Result<DialogText, String> {
            Ok(DialogText {
                title: pilot_host::translate(lang, "data.deleted.title", &[])?,
                message: pilot_host::translate(
                    lang,
                    "data.deleted.message",
                    &[
                        ("removed".to_owned(), list(removed)),
                        ("failed".to_owned(), list(failed)),
                    ],
                )?,
                buttons: vec![pilot_host::translate(lang, "exit.ok", &[])?],
            })
        })();
        match text {
            Ok(t) => {
                if let Err(e) = presenter.inform(t).await {
                    tracing::error!(op = "data_delete_all", detail = %e, "compte rendu de suppression non affiché");
                }
            }
            Err(e) => {
                tracing::error!(op = "data_delete_all", detail = %e, "texte du compte rendu introuvable")
            }
        }
    }

    /// Refus `RUNTIMES_ACTIVE` (EXF-DAT-024) : runtimes `app` actifs selon
    /// le pilotage ; pilotage non démarré : runtimes `app` non terminés
    /// enregistrés en base (même règle que la CLI,
    /// [`collabview_engine::wipe::active_app_runtimes`]) ; plus `pending`,
    /// les créations en cours. Les runtimes `discovered` ne comptent pas.
    /// Base illisible (corrompue) : rien ne peut être su, la suppression
    /// reste possible (journalisé en `WARN`).
    async fn refuse_if_runtimes_active(&self, pending: usize, cid: &str) -> Result<(), AppError> {
        let known = match self.active_app_runtimes() {
            Some(n) => n,
            None => match self.store(cid).await {
                Ok(store) => wipe::active_app_runtimes(&*store, self.clock.now())
                    .await
                    .map_err(|e| store_error(&e, cid))?,
                Err(e) => {
                    tracing::warn!(
                        request_id = cid,
                        op = "data_delete_all",
                        error_code = e.code.as_str(),
                        "base illisible : runtimes actifs inconnus"
                    );
                    0
                }
            },
        };
        let active = known + pending;
        if active > 0 {
            tracing::info!(
                request_id = cid,
                op = "data_delete_all",
                active = known,
                creating = pending,
                "suppression des données refusée : runtimes actifs"
            );
            return Err(
                AppError::new(ErrorCode::RuntimesActive, ErrorKind::UserAction, cid)
                    .with_param("count", &active.to_string()),
            );
        }
        Ok(())
    }

    /// Vrai après la suppression complète des données.
    #[must_use]
    pub fn data_wiped(&self) -> bool {
        self.data.wiped.load(Ordering::SeqCst)
    }
}

/// Plan de suppression (fichiers de la base listés par `collabview-store`).
async fn plan_for(
    config_dir: &Path,
    data_dir: &Path,
    cid: &str,
) -> Result<wipe::WipePlan, AppError> {
    let (c, d) = (config_dir.to_path_buf(), data_dir.to_path_buf());
    let failed = |detail: String| {
        AppError::new(ErrorCode::DataDeleteFailed, ErrorKind::Fatal, cid)
            .with_param("detail", &detail)
    };
    tokio::task::spawn_blocking(move || crate::blocking::wipe_plan(&c, &d))
        .await
        .map_err(|e| super::join_error(&e, cid))?
        .map_err(failed)
}
