//! Runs dans les services (jalon 5, lot D ; 07 §4, 08 §4) : lecture des
//! runs et de leur sortie, sortie en direct, lancement (contrôles seuls),
//! listes paginées des `GuardEvent` et des runtimes (EXF-IPC-004).
//!
//! - **Lecture** : `run_list` (filtre projet et état), `run_get`,
//!   `run_output_page` (tranches d'au plus 1 Mio, ENF-PERF-009),
//!   `run_output_search` (toute la sortie conservée, EXF-UI-009).
//! - **Direct** : `run_output_subscribe` / `run_output_unsubscribe`
//!   ([`crate::output_hub`]) ; l'écrivain de la sortie est
//!   [`AppServices::record_output`] (morceau, puis progression, puis
//!   signal), appelé par le suivi des runs du lot B.
//! - **Lancement** (`run_start` → [`AppServices::run_launch`]) : vérifie
//!   prompt, version, raisons de non-lancement, exécuteur, paramètres,
//!   fichiers, runtime admis (07 §4.2, n° 8) et accord d'envoi d'un projet
//!   `sensitive` (ENF-PRIV-004, confirmation native). Le moteur
//!   d'exécution arrive au lot B, après l'essai réel EXF-VAL-008 : tant
//!   qu'il n'est pas livré, un lancement valide rend `RUNS_NOT_AVAILABLE`,
//!   jamais un faux succès, et aucun run n'est créé.
//! - Journaux : identifiants, tailles et positions ; jamais le texte de la
//!   sortie ni un chemin au-dessus de `DEBUG` (ENF-PRIV-005).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use collabview_core::ErrorKind;
use collabview_core::RuntimeId;
use collabview_core::confirm::ConfirmRequest;
use collabview_core::output::decode_output;
use collabview_core::prompt::{self, ParamRule, ParamValue, RenderError};
use collabview_core::repo::{
    FailureReason, PageRequest, ProjectFile, ProjectId, ProjectRepo, PromptId, PromptKind,
    PromptRepo, Run, RunId, RunKind, RunRepo, RuntimeRepo, StoreError,
};
use collabview_core::runtime::Origin;
use collabview_core::state::{RunState, RuntimeState, StateMachine as _};
use collabview_store::{OUTPUT_PAGE_MAX, OutputCap, OutputSlice, RunFilter, SEARCH_PAGE_MAX};
use serde_json::Value;

use super::projects::{blocker_code, parse_schema};
use super::{AppServices, epoch_ms};
use crate::error::{AppError, ErrorCode};
use crate::output_hub::{BatchSource, OutputSink, SourceRead};
use crate::pilot_host::store_error;
use crate::run_views::{
    FailureReasonView, GuardEventPage, GuardEventView, OutputBatch, OutputGapView, OutputLineView,
    OutputSearchView, PageInput, RunDetailView, RunKindView, RunListInput, RunOutputPageInput,
    RunOutputSearchInput, RunPage, RunStartInput, RunStateView, RunView, SearchHitView,
    SubscriptionView,
};
use crate::views::RuntimeListView;

/// Requête de recherche : au plus 200 caractères (décision du lot D).
pub const SEARCH_QUERY_MAX: usize = 200;
/// Curseur : au plus 128 caractères (les curseurs émis en font moins).
const CURSOR_MAX: usize = 128;

fn invalid(cid: &str, detail: &str) -> AppError {
    AppError::invalid_input(cid, detail)
}

fn page(cursor: Option<&String>, limit: u32, cid: &str) -> Result<PageRequest, AppError> {
    if cursor.is_some_and(|c| c.chars().count() > CURSOR_MAX) {
        return Err(invalid(cid, "cursor : au plus 128 caractères"));
    }
    PageRequest::new(limit, cursor.cloned()).map_err(|e| store_error(&e, cid))
}

fn run_id(raw: &str, cid: &str) -> Result<RunId, AppError> {
    RunId::parse(raw).map_err(|e| store_error(&e, cid))
}

/// État d'un run vers le fil.
#[must_use]
pub fn state_view(s: RunState) -> RunStateView {
    match s {
        RunState::Pending => RunStateView::Pending,
        RunState::Uploading => RunStateView::Uploading,
        RunState::Running => RunStateView::Running,
        RunState::Collecting => RunStateView::Collecting,
        RunState::Succeeded => RunStateView::Succeeded,
        RunState::Failed => RunStateView::Failed,
        RunState::Cancelling => RunStateView::Cancelling,
        RunState::Cancelled => RunStateView::Cancelled,
        RunState::Interrupted => RunStateView::Interrupted,
    }
}

fn state_of(s: RunStateView) -> RunState {
    match s {
        RunStateView::Pending => RunState::Pending,
        RunStateView::Uploading => RunState::Uploading,
        RunStateView::Running => RunState::Running,
        RunStateView::Collecting => RunState::Collecting,
        RunStateView::Succeeded => RunState::Succeeded,
        RunStateView::Failed => RunState::Failed,
        RunStateView::Cancelling => RunState::Cancelling,
        RunStateView::Cancelled => RunState::Cancelled,
        RunStateView::Interrupted => RunState::Interrupted,
    }
}

fn reason_view(r: FailureReason) -> FailureReasonView {
    match r {
        FailureReason::ExitCode => FailureReasonView::ExitCode,
        FailureReason::Timeout => FailureReasonView::Timeout,
        FailureReason::UploadError => FailureReasonView::UploadError,
        FailureReason::DownloadError => FailureReasonView::DownloadError,
        FailureReason::ArtifactCorrupt => FailureReasonView::ArtifactCorrupt,
        FailureReason::LaunchError => FailureReasonView::LaunchError,
    }
}

/// Vue d'un run.
#[must_use]
pub fn run_view(r: &Run) -> RunView {
    RunView {
        id: r.id.as_str().to_owned(),
        project_id: r.project_id.as_str().to_owned(),
        prompt_id: r.prompt_id.as_str().to_owned(),
        prompt_version: r.prompt_version,
        runtime_id: r.runtime_id.as_str().to_owned(),
        kind: match r.kind {
            RunKind::Main => RunKindView::Main,
            RunKind::Setup => RunKindView::Setup,
        },
        executor_prompt_id: r.executor.as_ref().map(|e| e.prompt_id.as_str().to_owned()),
        executor_version: r.executor.as_ref().map(|e| e.version),
        params_json: r.params_json.clone(),
        state: state_view(r.state),
        failure_reason: r.failure_reason.map(reason_view),
        exit_code: r.exit_code,
        created_at: epoch_ms(r.created_at),
        started_at: r.started_at.map(epoch_ms),
        ended_at: r.ended_at.map(epoch_ms),
        output_bytes_seen: r.output_bytes_seen,
        output_truncated: r.output_truncated,
        output_purged: r.output_purged,
        output_lost: r.output_lost,
        estimated_cu: r.estimated_cu,
    }
}

/// Lot de sortie depuis une tranche lue : décodage (07 §4.2, n° 5),
/// positions, trou. `finished` : run terminé (fin de sortie fermée).
#[must_use]
pub fn batch_of(run: &RunId, slice: &OutputSlice, finished: bool) -> (OutputBatch, bool) {
    let end_of_data = slice.offset + slice.data.len() as u64;
    let closed = slice.state.gap.is_some_and(|g| g.from == end_of_data)
        || (finished && end_of_data == slice.state.end);
    let d = decode_output(slice.offset, &slice.data, closed);
    let batch = OutputBatch {
        run_id: run.as_str().to_owned(),
        offset: slice.offset,
        next_offset: slice.offset + d.consumed as u64,
        lines: d
            .lines
            .into_iter()
            .map(|l| OutputLineView {
                offset: l.offset,
                text: l.text,
                complete: l.complete,
            })
            .collect(),
        gap: slice.state.gap.map(|g| OutputGapView {
            from: g.from,
            to: g.to,
        }),
        accelerated: false,
        end: slice.state.end,
    };
    (batch, d.replaced_invalid)
}

/// Position au-delà de la fin de la sortie (décision du lot D, 08 §4) :
/// `INVALID_INPUT`, jamais une page vide qui attendrait une sortie future.
fn beyond_end(from_offset: u64, end: u64, cid: &str) -> Result<(), AppError> {
    if from_offset > end {
        return Err(invalid(
            cid,
            &format!("from_offset : au-delà de la fin de la sortie ({end})"),
        ));
    }
    Ok(())
}

/// Octets disponibles après `next` (le trou ne compte pas).
fn backlog(slice: &OutputSlice, next: u64) -> u64 {
    let st = slice.state;
    match st.gap {
        Some(g) if next < g.from => (g.from - next) + (st.end - g.to),
        Some(g) if next < g.to => st.end - g.to,
        _ => st.end.saturating_sub(next),
    }
}

/// Valeur JSON reçue pour un paramètre → valeur du domaine ; un paramètre
/// `files` reçoit des identifiants de références, convertis en noms.
fn param_value(
    name: &str,
    rule: &ParamRule,
    raw: &Value,
    files: &BTreeMap<String, ProjectFile>,
    used: &mut BTreeSet<String>,
    cid: &str,
) -> Result<ParamValue, AppError> {
    let bad = |what: &str| invalid(cid, &format!("params.{name} : {what}"));
    Ok(match rule {
        ParamRule::String { .. } | ParamRule::Enum { .. } => {
            ParamValue::Text(raw.as_str().ok_or_else(|| bad("texte attendu"))?.to_owned())
        }
        ParamRule::Integer { .. } => {
            ParamValue::Integer(raw.as_i64().ok_or_else(|| bad("entier attendu"))?)
        }
        ParamRule::Number { .. } => {
            ParamValue::Number(raw.as_f64().ok_or_else(|| bad("nombre attendu"))?)
        }
        ParamRule::Boolean { .. } => {
            ParamValue::Boolean(raw.as_bool().ok_or_else(|| bad("booléen attendu"))?)
        }
        ParamRule::Files { .. } => {
            let ids = raw
                .as_array()
                .ok_or_else(|| bad("liste d'identifiants attendue"))?;
            let mut names = Vec::with_capacity(ids.len());
            for id in ids {
                let id = id.as_str().ok_or_else(|| bad("identifiant attendu"))?;
                let f = files
                    .get(id)
                    .ok_or_else(|| bad("référence absente du projet"))?;
                if !used.insert(id.to_owned()) {
                    return Err(bad("référence donnée deux fois"));
                }
                names.push(file_name(f));
            }
            ParamValue::Files(names)
        }
    })
}

fn file_name(f: &ProjectFile) -> String {
    std::path::Path::new(&f.local_path).file_name().map_or_else(
        || f.id.as_str().to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn render_error(e: &RenderError, cid: &str) -> AppError {
    invalid(cid, &format!("params : {e}"))
}

#[async_trait::async_trait]
impl BatchSource for AppServices {
    async fn read(&self, run: &RunId, from: u64, max_bytes: u64) -> Result<SourceRead, String> {
        let cid = "run_output_pump";
        let store = self
            .store(cid)
            .await
            .map_err(|e| e.code.as_str().to_owned())?;
        let slice = store
            .output_slice(run, from, max_bytes)
            .await
            .map_err(|e| e.to_string())?;
        let end_of_data = slice.offset + slice.data.len() as u64;
        // Fin d'un run terminé : la dernière séquence incomplète est
        // remplacée plutôt que reportée indéfiniment.
        let finished = if end_of_data == slice.state.end && !slice.data.is_empty() {
            RunRepo::get(&*store, run)
                .await
                .map_err(|e| e.to_string())?
                .state
                .is_final()
        } else {
            false
        };
        drop(store);
        let (batch, replaced) = batch_of(run, &slice, finished);
        if replaced && self.outputs.first_invalid_utf8(run.as_str()) {
            tracing::warn!(
                run_id = run.as_str(),
                "sortie : séquence UTF-8 invalide remplacée (signalé une fois par run, EXF-RUN-004)"
            );
        }
        let left = backlog(&slice, batch.next_offset);
        Ok(SourceRead {
            batch,
            backlog: left,
        })
    }
}

impl AppServices {
    /// `run_list { filter, cursor, limit }` (EXF-IPC-004).
    ///
    /// # Errors
    /// `INVALID_INPUT` (limite, curseur, identifiant), erreurs de la base.
    pub async fn run_list(&self, input: &RunListInput, cid: &str) -> Result<RunPage, AppError> {
        let req = page(input.cursor.as_ref(), input.limit, cid)?;
        let filter = RunFilter {
            project: input
                .filter
                .project_id
                .as_deref()
                .map(ProjectId::parse)
                .transpose()
                .map_err(|e| store_error(&e, cid))?,
            state: input.filter.state.map(state_of),
        };
        let store = self.store(cid).await?;
        let p = store
            .runs_page(filter, req)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(RunPage {
            items: p.items.iter().map(run_view).collect(),
            next_cursor: p.next,
        })
    }

    /// `run_get { run_id }`.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn run_get(&self, raw: &str, cid: &str) -> Result<RunDetailView, AppError> {
        let id = run_id(raw, cid)?;
        let store = self.store(cid).await?;
        let run = RunRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let prompt = PromptRepo::get(&*store, &run.prompt_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let project = ProjectRepo::get(&*store, &run.project_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(RunDetailView {
            run: run_view(&run),
            prompt_title: prompt.title,
            project_name: project.name,
        })
    }

    /// `run_output_page { run_id, from_offset, max_bytes }` (ENF-PERF-009 :
    /// `max_bytes` de 1 à 1 Mio).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn run_output_page(
        &self,
        input: &RunOutputPageInput,
        cid: &str,
    ) -> Result<OutputBatch, AppError> {
        if !(1..=OUTPUT_PAGE_MAX).contains(&input.max_bytes) {
            return Err(invalid(
                cid,
                &format!("max_bytes : de 1 à {OUTPUT_PAGE_MAX} octets"),
            ));
        }
        let id = run_id(&input.run_id, cid)?;
        let store = self.store(cid).await?;
        let run = RunRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let slice = store
            .output_slice(&id, input.from_offset, input.max_bytes)
            .await
            .map_err(|e| store_error(&e, cid))?;
        beyond_end(input.from_offset, slice.state.end, cid)?;
        let (batch, _) = batch_of(&id, &slice, run.state.is_final());
        tracing::debug!(
            request_id = cid,
            run_id = id.as_str(),
            offset = batch.offset,
            next = batch.next_offset,
            "page de sortie lue"
        );
        Ok(batch)
    }

    /// `run_output_search { run_id, query, case_sensitive, cursor }`
    /// (EXF-UI-009) : texte simple, sur toute la sortie conservée.
    ///
    /// # Errors
    /// `INVALID_INPUT` (requête vide ou trop longue, curseur), `NOT_FOUND`,
    /// erreurs de la base.
    pub async fn run_output_search(
        &self,
        input: &RunOutputSearchInput,
        cid: &str,
    ) -> Result<OutputSearchView, AppError> {
        let n = input.query.chars().count();
        if n == 0 || n > SEARCH_QUERY_MAX {
            return Err(invalid(
                cid,
                &format!("query : de 1 à {SEARCH_QUERY_MAX} caractères"),
            ));
        }
        let from = match &input.cursor {
            None => 0,
            Some(c) => c
                .parse::<u64>()
                .map_err(|_| invalid(cid, "cursor : curseur illisible"))?,
        };
        let id = run_id(&input.run_id, cid)?;
        let store = self.store(cid).await?;
        let run = RunRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let page = store
            .output_search(
                &id,
                &input.query,
                input.case_sensitive,
                from,
                SEARCH_PAGE_MAX,
                run.state.is_final(),
            )
            .await
            .map_err(|e| store_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            run_id = id.as_str(),
            hits = page.hits.len(),
            more = page.next.is_some(),
            "recherche dans la sortie"
        );
        Ok(OutputSearchView {
            hits: page
                .hits
                .into_iter()
                .map(|h| SearchHitView {
                    offset: h.offset,
                    line: h.line,
                })
                .collect(),
            next_cursor: page.next.map(|n| n.to_string()),
        })
    }

    /// `run_output_subscribe { run_id, from_offset, channel }` : `sink` est
    /// le canal de la fenêtre `window`.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `APP_STATE_POISONED`, erreurs de la
    /// base.
    pub async fn run_output_subscribe(
        &self,
        raw: &str,
        from_offset: u64,
        window: &str,
        sink: Arc<dyn OutputSink>,
        cid: &str,
    ) -> Result<SubscriptionView, AppError> {
        let id = run_id(raw, cid)?;
        let store = self.store(cid).await?;
        RunRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let state = store
            .output_state(&id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        drop(store);
        beyond_end(from_offset, state.end, cid)?;
        let source: std::sync::Weak<dyn BatchSource> = self.me.clone();
        let sub = self
            .outputs
            .subscribe(id, from_offset, window, sink, source)
            .map_err(|e| poisoned(&e, cid))?;
        Ok(SubscriptionView {
            subscription_id: sub.to_string(),
        })
    }

    /// `run_output_unsubscribe { subscription_id }` (EXF-IPC-006) depuis la
    /// fenêtre `window` : plus aucun lot n'est émis après le retour.
    ///
    /// # Errors
    /// `INVALID_INPUT` (identifiant illisible), `NOT_FOUND` (abonnement
    /// inconnu, déjà fermé, ou d'une autre fenêtre : rien n'est fermé).
    pub fn run_output_unsubscribe(
        &self,
        raw: &str,
        window: &str,
        cid: &str,
    ) -> Result<(), AppError> {
        let id = raw
            .parse::<u64>()
            .map_err(|_| invalid(cid, "subscription_id : identifiant illisible"))?;
        if self
            .outputs
            .unsubscribe_from(id, window, "désabonnement")
            .map_err(|e| poisoned(&e, cid))?
        {
            Ok(())
        } else {
            Err(
                AppError::new(ErrorCode::NotFound, ErrorKind::UserAction, cid)
                    .with_param("subscription_id", raw),
            )
        }
    }

    /// Fenêtre fermée : ses abonnements sont libérés (EXF-IPC-006).
    pub fn release_window_outputs(&self, window: &str) {
        match self.outputs.release_window(window) {
            Ok(n) => tracing::info!(
                window,
                released = n,
                "fenêtre fermée : abonnements à la sortie libérés"
            ),
            Err(e) => tracing::error!(window, detail = e, "abonnements de la fenêtre non libérés"),
        }
    }

    /// Abonnements ouverts (EXF-UI-008, tests).
    #[must_use]
    pub fn output_subscriptions(&self) -> usize {
        self.outputs.count()
    }

    /// Écrivain de la sortie (suivi des runs, lot B) : morceau lu à
    /// `byte_offset` de `output.log` écrit et plafonné (EXF-DAT-020), **puis**
    /// progression du run (décision n° 4), puis signal aux abonnés.
    ///
    /// # Errors
    /// `INVALID_INPUT` (trou), `NOT_FOUND`, erreurs de la base et de la
    /// configuration.
    pub async fn record_output(
        &self,
        run: &RunId,
        byte_offset: u64,
        data: Vec<u8>,
        cid: &str,
    ) -> Result<RunView, AppError> {
        let mib = self.valid_config(cid)?.config.retention.run_output_max_mib;
        let cap = OutputCap::from_mib(mib).map_err(|e| store_error(&e, cid))?;
        let store = self.store(cid).await?;
        let out = store
            .append_output_capped(run, byte_offset, data, cap)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let r =
            RunRepo::record_output_progress(&*store, run, out.state.end, out.state.gap.is_some())
                .await
                .map_err(|e| store_error(&e, cid))?;
        drop(store);
        self.outputs.notify(run).map_err(|e| poisoned(&e, cid))?;
        Ok(run_view(&r))
    }

    /// `guard_event_list { cursor, limit }` (EXF-IPC-004).
    ///
    /// # Errors
    /// `INVALID_INPUT`, erreurs de la base.
    pub async fn guard_event_list(
        &self,
        input: &PageInput,
        cid: &str,
    ) -> Result<GuardEventPage, AppError> {
        let req = page(input.cursor.as_ref(), input.limit, cid)?;
        let store = self.store(cid).await?;
        let p = store
            .guard_events_page(req)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(GuardEventPage {
            items: p
                .items
                .into_iter()
                .map(|e| GuardEventView {
                    id: e.id,
                    at: epoch_ms(e.event.at),
                    runtime_id: e.event.runtime_id.map(|r| r.as_str().to_owned()),
                    kind: e.event.kind.as_str().to_owned(),
                    detail: e
                        .event
                        .detail
                        .into_iter()
                        .map(|(k, v)| (k.to_owned(), v))
                        .collect(),
                })
                .collect(),
            next_cursor: p.next,
        })
    }

    /// `runtime_list { cursor, limit }` : la liste de [`Self::runtime_list`]
    /// découpée en pages par identifiant (EXF-IPC-004) ; `total` compte
    /// toute la liste.
    ///
    /// # Errors
    /// `INVALID_INPUT` (limite, curseur), erreurs de `runtime_list`.
    pub async fn runtime_list_page(
        &self,
        input: &PageInput,
        cid: &str,
    ) -> Result<RuntimeListView, AppError> {
        let req = page(input.cursor.as_ref(), input.limit, cid)?;
        if let Some(c) = req.after()
            && RuntimeId::parse(c).is_err()
        {
            return Err(invalid(cid, "cursor : curseur illisible"));
        }
        let mut view = self.runtime_list(cid).await?;
        let all = std::mem::take(&mut view.items);
        let (items, next) = page_by_id(all, |r| r.id.as_str(), &req);
        view.items = items;
        view.next_cursor = next;
        Ok(view)
    }

    /// `run_start` (EXF-RUN-001, EXF-RUN-013) : toutes les conditions du
    /// lancement sont vérifiées ici ; le moteur d'exécution (lot B) n'étant
    /// pas livré, un lancement valide rend `RUNS_NOT_AVAILABLE`, sans créer
    /// de run (jamais un faux succès).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `OUTPUT_DIR_MISSING`, `NO_EXECUTOR`,
    /// `ITEM_ARCHIVED`, `EXECUTOR_PARAM_MISSING`, `RUNTIME_UNKNOWN`,
    /// `RUNTIME_DISCOVERED`, `RUNTIME_NOT_ACTIVE`, `NOT_CONFIRMED`,
    /// `CONFIRM_UNAVAILABLE`, `RUNS_NOT_AVAILABLE`, erreurs de la base.
    pub async fn run_launch(&self, input: &RunStartInput, cid: &str) -> Result<RunView, AppError> {
        let project_id = ProjectId::parse(&input.project_id).map_err(|e| store_error(&e, cid))?;
        let prompt_id = PromptId::parse(&input.prompt_id).map_err(|e| store_error(&e, cid))?;
        let runtime_id = RuntimeId::parse(&input.runtime_id)
            .map_err(|e| invalid(cid, &format!("runtime_id : {e}")))?;
        let store = self.store(cid).await?;
        let project = ProjectRepo::get(&*store, &project_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let prompt = PromptRepo::get(&*store, &prompt_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        if prompt.project_id != project.id {
            return Err(invalid(cid, "prompt_id : prompt d'un autre projet"));
        }
        let version = PromptRepo::version(&*store, &prompt_id, input.version)
            .await
            .map_err(|e| store_error(&e, cid))?;
        if let Some(b) = prompt::launch_blockers(&project, &prompt).first() {
            return Err(AppError::new(blocker_code(*b), ErrorKind::UserAction, cid));
        }
        // Exécuteur d'un prompt `text` : rendu avec ses seules valeurs par
        // défaut ; un paramètre requis sans défaut bloque (décision n° 6).
        if prompt.kind == PromptKind::Text {
            let exec_id = project
                .executor_prompt_id
                .clone()
                .ok_or_else(|| AppError::new(ErrorCode::NoExecutor, ErrorKind::UserAction, cid))?;
            let exec = PromptRepo::get(&*store, &exec_id)
                .await
                .map_err(|e| store_error(&e, cid))?;
            let ev = PromptRepo::version(&*store, &exec_id, exec.current_version)
                .await
                .map_err(|e| store_error(&e, cid))?;
            let schema = parse_schema(&ev.params_schema, cid)?;
            match prompt::render(exec.kind, &ev.body, &schema, &BTreeMap::new()) {
                Ok(_) => {}
                Err(RenderError::Missing(param)) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutorParamMissing,
                        ErrorKind::UserAction,
                        cid,
                    )
                    .with_param("param", &param));
                }
                Err(e) => return Err(invalid(cid, &format!("exécuteur : {e}"))),
            }
        }
        // Paramètres et fichiers (EXF-RUN-013, EXF-PRM-002).
        let schema = parse_schema(&version.params_schema, cid)?;
        let files: BTreeMap<String, ProjectFile> = store
            .list_files(&project.id)
            .await
            .map_err(|e| store_error(&e, cid))?
            .into_iter()
            .map(|f| (f.id.as_str().to_owned(), f))
            .collect();
        let mut used = BTreeSet::new();
        let mut values = BTreeMap::new();
        for (name, raw) in &input.params {
            let spec = schema
                .get(name)
                .ok_or_else(|| invalid(cid, &format!("params.{name} : absent du schéma")))?;
            if prompt.kind == PromptKind::Setup && matches!(spec.rule, ParamRule::Files { .. }) {
                return Err(invalid(
                    cid,
                    "paramètre files refusé dans un setup (décision n° 7)",
                ));
            }
            values.insert(
                name.clone(),
                param_value(name, &spec.rule, raw, &files, &mut used, cid)?,
            );
        }
        let declared: BTreeSet<String> = input.file_ids.iter().cloned().collect();
        if declared.len() != input.file_ids.len() || declared != used {
            return Err(invalid(
                cid,
                "file_ids : doit lister exactement les références des paramètres files",
            ));
        }
        prompt::render(prompt.kind, &version.body, &schema, &values)
            .map_err(|e| render_error(&e, cid))?;
        // Runtime admis (07 §4.2, n° 8) : créé par cette installation,
        // `ready` ou `busy`.
        let installation = self.installation_id(cid).await?;
        let rt = match RuntimeRepo::get(&*store, &runtime_id).await {
            Ok(r) => r,
            Err(StoreError::NotFound { .. }) => {
                return Err(
                    AppError::new(ErrorCode::RuntimeUnknown, ErrorKind::UserAction, cid)
                        .with_param("runtime_id", runtime_id.as_str()),
                );
            }
            Err(e) => return Err(store_error(&e, cid)),
        };
        let ours = collabview_core::runtime::installation_prefix(&installation);
        if rt.origin != Origin::App || !rt.id.as_str().starts_with(&ours) {
            return Err(
                AppError::new(ErrorCode::RuntimeDiscovered, ErrorKind::UserAction, cid)
                    .with_param("runtime_id", runtime_id.as_str()),
            );
        }
        if !matches!(rt.state, RuntimeState::Ready | RuntimeState::Busy) {
            return Err(
                AppError::new(ErrorCode::RuntimeNotActive, ErrorKind::UserAction, cid)
                    .with_param("runtime_id", runtime_id.as_str())
                    .with_param("state", rt.state.as_str()),
            );
        }
        // Premier envoi d'un projet `sensitive` : accord natif, enregistré
        // (ENF-PRIV-004, ENF-SEC-008).
        if project.sensitive && !input.file_ids.is_empty() && project.upload_consent_at.is_none() {
            let confirm = self.confirm_port(cid)?;
            let accepted = confirm
                .confirm(ConfirmRequest {
                    message_key: "confirm.run_upload_sensitive".to_owned(),
                    params: vec![
                        ("name".to_owned(), project.name.clone()),
                        ("files".to_owned(), input.file_ids.len().to_string()),
                    ],
                })
                .await
                .map_err(|e| {
                    AppError::new(ErrorCode::ConfirmUnavailable, ErrorKind::Fatal, cid)
                        .with_param("detail", &e.to_string())
                })?;
            if !accepted {
                tracing::info!(
                    request_id = cid,
                    project_id = project.id.as_str(),
                    "accord d'envoi refusé : rien n'est envoyé"
                );
                return Err(AppError::new(
                    ErrorCode::NotConfirmed,
                    ErrorKind::UserAction,
                    cid,
                ));
            }
            store
                .record_upload_consent(&project.id)
                .await
                .map_err(|e| store_error(&e, cid))?;
            tracing::info!(
                request_id = cid,
                project_id = project.id.as_str(),
                "accord d'envoi enregistré (ENF-PRIV-004)"
            );
        }
        tracing::warn!(
            request_id = cid,
            project_id = project.id.as_str(),
            prompt_id = prompt.id.as_str(),
            version = input.version,
            runtime_id = runtime_id.as_str(),
            files = input.file_ids.len(),
            "lancement vérifié mais refusé : moteur d'exécution non livré (lot B, EXF-VAL-008)"
        );
        Err(AppError::new(
            ErrorCode::RunsNotAvailable,
            ErrorKind::Fatal,
            cid,
        ))
    }
}

/// Page d'une liste complète triée par identifiant (EXF-IPC-004) : les
/// éléments d'identifiant strictement supérieur au curseur, au plus
/// `limit`, et le curseur suivant (dernier identifiant rendu) s'il en reste.
pub fn page_by_id<T>(
    mut all: Vec<T>,
    id: impl Fn(&T) -> &str,
    req: &PageRequest,
) -> (Vec<T>, Option<String>) {
    all.sort_by(|a, b| id(a).cmp(id(b)));
    let limit = req.limit() as usize;
    let mut items: Vec<T> = all
        .into_iter()
        .filter(|r| req.after().is_none_or(|c| id(r) > c))
        .take(limit + 1)
        .collect();
    if items.len() > limit {
        items.truncate(limit);
        let next = items.last().map(|r| id(r).to_owned());
        (items, next)
    } else {
        (items, None)
    }
}

fn poisoned(detail: &str, cid: &str) -> AppError {
    AppError::new(ErrorCode::AppStatePoisoned, ErrorKind::Fatal, cid).with_param("detail", detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXF-IPC-004 (partiel) : découpage en pages par identifiant de
    /// `runtime_list`, sans trou ni doublon ; limite hors de 1 à 100
    /// refusée. Le service lui-même (faux Colab) n'est pas encore exercé.
    #[test]
    fn partial_ipc_004_runtime_list_pages_by_id_without_gaps() {
        let all: Vec<String> = (0..250)
            .rev()
            .map(|i| format!("cv-abcdefgh-{i:026}"))
            .collect();
        let mut seen = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let req = PageRequest::new(100, cursor.clone()).expect("page");
            let (items, next) = page_by_id(all.clone(), String::as_str, &req);
            assert!(items.len() <= 100);
            seen.extend(items);
            pages += 1;
            match next {
                Some(n) => cursor = Some(n),
                None => break,
            }
        }
        assert_eq!(pages, 3);
        let mut sorted = all.clone();
        sorted.sort();
        assert_eq!(seen, sorted);
        assert!(PageRequest::new(101, None).is_err());
        assert!(PageRequest::new(0, None).is_err());
    }

    /// ENF-PERF-005 : le retard compté par l'émetteur ignore le trou.
    #[test]
    fn partial_perf_005_backlog_skips_the_gap() {
        use collabview_store::{OutputGap, OutputState};
        let slice = |gap| OutputSlice {
            offset: 0,
            data: Vec::new(),
            state: OutputState {
                end: 100,
                retained_bytes: 0,
                gap,
            },
        };
        let g = Some(OutputGap { from: 10, to: 60 });
        assert_eq!(backlog(&slice(g), 5), 5 + 40);
        assert_eq!(backlog(&slice(g), 30), 40);
        assert_eq!(backlog(&slice(g), 70), 30);
        assert_eq!(backlog(&slice(None), 100), 0);
    }
}
