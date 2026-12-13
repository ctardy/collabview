//! Listes d'historique paginées par curseur (jalon 5, lot D ; EXF-IPC-004) :
//! runs filtrés (projet, état) et journal des `GuardEvent`, du plus récent
//! au plus ancien.
//!
//! Méthodes propres à [`Storage`], hors des ports de `collabview_core::repo`
//! (le contrat du lot A0 n'est pas modifié) : seule la racine de
//! composition les appelle.

use collabview_core::RuntimeId;
use collabview_core::guard::{GuardEvent, GuardEventKind};
use collabview_core::repo::{Page, PageRequest, ProjectId, Run, StoreError};
use collabview_core::state::{RunState, StateMachine as _};
use rusqlite::{Connection, params};

use crate::convert::{ts_from_sql, ts_to_sql};
use crate::db::Storage;
use crate::repos::{
    RUN_COLS, detail_from_json, invalid, paginate, run_row, sql, stored, time_cursor,
};

type R<T> = Result<T, StoreError>;

/// Filtre de la liste des runs ; `None` : sans condition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFilter {
    /// Runs d'un projet.
    pub project: Option<ProjectId>,
    /// Runs dans un état.
    pub state: Option<RunState>,
}

/// `GuardEvent` relu avec son identifiant de ligne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGuardEvent {
    /// Identifiant (ULID) de la ligne `guard_event`.
    pub id: String,
    /// Événement.
    pub event: GuardEvent,
}

fn runs_page(c: &Connection, filter: &RunFilter, page: &PageRequest) -> R<Page<Run>> {
    let after = time_cursor(page.after())?;
    let (ts, id) = after.unzip();
    let project = filter.project.as_ref().map(|p| p.as_str().to_owned());
    let state = filter.state.map(|s| s.as_str());
    let mut stmt = c
        .prepare(&format!(
            "SELECT {RUN_COLS} FROM run
             WHERE (?1 IS NULL OR project_id = ?1)
               AND (?2 IS NULL OR state = ?2)
               AND (?3 IS NULL OR created_at < ?3 OR (created_at = ?3 AND id < ?4))
             ORDER BY created_at DESC, id DESC LIMIT ?5"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map(params![project, state, ts, id, page.limit() + 1], run_row)
        .map_err(|e| sql(&e))?;
    let items = rows
        .map(|r| r.map_err(|e| sql(&e))?)
        .collect::<R<Vec<_>>>()?;
    paginate(items, page.limit(), |r: &Run| {
        Ok(format!("{}|{}", ts_to_sql(r.created_at)?, r.id.as_str()))
    })
}

/// Curseur des `GuardEvent` : `rowid` de la dernière ligne rendue (ordre
/// d'écriture, l'ULID n'étant pas monotone dans une même milliseconde).
fn rowid_cursor(after: Option<&str>) -> R<Option<i64>> {
    after
        .map(|raw| {
            raw.parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("cursor", "curseur illisible"))
        })
        .transpose()
}

fn guard_events_page(c: &Connection, page: &PageRequest) -> R<Page<StoredGuardEvent>> {
    let after = rowid_cursor(page.after())?;
    let mut stmt = c
        .prepare(
            "SELECT rowid, id, at, runtime_id, kind, detail_json FROM guard_event
             WHERE (?1 IS NULL OR rowid < ?1)
             ORDER BY rowid DESC LIMIT ?2",
        )
        .map_err(|e| sql(&e))?;
    let raws = stmt
        .query_map(params![after, page.limit() + 1], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .map_err(|e| sql(&e))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| sql(&e))?;
    let items = raws
        .into_iter()
        .map(|(rowid, id, at, runtime, kind, detail)| {
            Ok((
                rowid,
                StoredGuardEvent {
                    id,
                    event: GuardEvent {
                        at: ts_from_sql("guard_event.at", &at)?,
                        runtime_id: runtime
                            .map(|v| {
                                RuntimeId::parse(&v)
                                    .map_err(|_| stored("guard_event.runtime_id", &v))
                            })
                            .transpose()?,
                        kind: GuardEventKind::parse(&kind)
                            .ok_or_else(|| stored("guard_event.kind", &kind))?,
                        detail: detail_from_json(&detail)?,
                    },
                },
            ))
        })
        .collect::<R<Vec<_>>>()?;
    let page = paginate(items, page.limit(), |(rowid, _)| Ok(rowid.to_string()))?;
    Ok(Page {
        items: page.items.into_iter().map(|(_, e)| e).collect(),
        next: page.next,
    })
}

impl Storage {
    /// Runs filtrés, du plus récent au plus ancien, paginés (EXF-IPC-004).
    ///
    /// # Errors
    /// `InvalidInput` (curseur), `InvalidStoredValue`, erreurs de la base.
    pub async fn runs_page(&self, filter: RunFilter, page: PageRequest) -> R<Page<Run>> {
        self.read(move |c| runs_page(c, &filter, &page)).await
    }

    /// Journal des `GuardEvent`, du plus récent au plus ancien, paginé
    /// (EXF-IPC-004).
    ///
    /// # Errors
    /// `InvalidInput` (curseur), `InvalidStoredValue`, erreurs de la base.
    pub async fn guard_events_page(&self, page: PageRequest) -> R<Page<StoredGuardEvent>> {
        self.read(move |c| guard_events_page(c, &page)).await
    }
}
