//! Sortie conservée des runs dans `outputs.sqlite3` (jalon 5, lot D) :
//! écriture plafonnée, état, lecture par tranches et recherche.
//!
//! - **Plafond par run** (EXF-DAT-020) : au-delà de `cap_bytes`, seuls le
//!   premier Mio (`head_bytes`) et la fin sont gardés ; la coupe se fait aux
//!   limites de morceaux, jamais au milieu (07 §4.2, décision n° 5).
//!   **Un seul** trou (`gap`) par run, dont les bornes avancent au fil de la
//!   troncature (EXF-RUN-014). Le trou se déduit des morceaux : fin du
//!   dernier morceau de tête, début du premier morceau gardé après elle.
//! - **Idempotence par position** (décision n° 4) : un morceau déjà écrit
//!   (même position, ou recouvert) n'est jamais dupliqué ; seul ce qui
//!   dépasse la fin connue est ajouté. Un trou (position au-delà de la fin)
//!   est refusé : la sortie conservée reste continue jusqu'au `gap`.
//! - Lecture par tranches d'au plus [`OUTPUT_PAGE_MAX`] (ENF-PERF-009),
//!   jamais à travers le `gap` ; recherche sur **toute** la sortie
//!   conservée (EXF-UI-009), décodée par `collabview_core::output`.
//! - Tout s'exécute sur les fils dédiés de `outputs.sqlite3` (ENF-CNC-005).

use collabview_core::output::{decode_output, line_matches, search_excerpt};
use collabview_core::repo::{RunId, StoreError};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::OUTPUTS_FILE;
use crate::convert::{map_sqlite, u64_from_sql, u64_to_sql};
use crate::db::Storage;

/// Taille maximale d'un morceau écrit (les données reçues sont découpées).
pub const OUTPUT_CHUNK_MAX: usize = 64 * 1024;
/// Taille maximale d'une tranche lue (ENF-PERF-009 : 1 Mio).
pub const OUTPUT_PAGE_MAX: u64 = 1024 * 1024;
/// Tête toujours gardée : le premier Mio (EXF-DAT-020).
pub const OUTPUT_HEAD_BYTES: u64 = 1024 * 1024;
/// Occurrences par page de recherche, au plus.
pub const SEARCH_PAGE_MAX: usize = 100;

const MIB: u64 = 1024 * 1024;

type R<T> = Result<T, StoreError>;

fn sql(e: &rusqlite::Error) -> StoreError {
    map_sqlite(OUTPUTS_FILE, e)
}

fn invalid(field: &'static str, reason: impl Into<String>) -> StoreError {
    StoreError::InvalidInput {
        field,
        reason: reason.into(),
    }
}

/// Plafond de conservation d'un run (EXF-DAT-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputCap {
    cap_bytes: u64,
    head_bytes: u64,
}

impl OutputCap {
    /// Plafond de `cap_bytes`, tête de `head_bytes`.
    ///
    /// # Errors
    /// `InvalidInput` si la tête n'est pas strictement plus petite que le
    /// plafond, ou si le plafond ne laisse pas deux morceaux après la tête.
    pub fn new(cap_bytes: u64, head_bytes: u64) -> R<Self> {
        if head_bytes == 0
            || !head_bytes.is_multiple_of(OUTPUT_CHUNK_MAX as u64)
            || cap_bytes < head_bytes + 2 * OUTPUT_CHUNK_MAX as u64
        {
            return Err(invalid(
                "run_output_max_mib",
                format!("plafond {cap_bytes} octets trop petit pour une tête de {head_bytes}"),
            ));
        }
        Ok(Self {
            cap_bytes,
            head_bytes,
        })
    }

    /// Plafond de la configuration (`retention.run_output_max_mib`, défaut
    /// 10), tête d'un Mio.
    ///
    /// # Errors
    /// Voir [`OutputCap::new`].
    pub fn from_mib(mib: u32) -> R<Self> {
        Self::new(u64::from(mib) * MIB, OUTPUT_HEAD_BYTES)
    }

    /// Plafond en octets.
    #[must_use]
    pub fn cap_bytes(&self) -> u64 {
        self.cap_bytes
    }
}

/// Octets non conservés `[from, to)` (EXF-RUN-014).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputGap {
    /// Premier octet non conservé.
    pub from: u64,
    /// Premier octet conservé après le trou.
    pub to: u64,
}

/// État de la sortie conservée d'un run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputState {
    /// Fin de la sortie reçue (position du prochain octet attendu).
    pub end: u64,
    /// Octets conservés.
    pub retained_bytes: u64,
    /// Trou unique, s'il y en a un.
    pub gap: Option<OutputGap>,
}

/// Résultat d'une écriture plafonnée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppendOutcome {
    /// Octets nouveaux ajoutés (0 : déjà présents).
    pub appended: u64,
    /// État après l'écriture.
    pub state: OutputState,
}

/// Tranche lue : octets contigus à partir de `offset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputSlice {
    /// Position du premier octet rendu (après le trou si la lecture y
    /// commençait).
    pub offset: u64,
    /// Octets, au plus la taille demandée ; jamais à travers le trou.
    pub data: Vec<u8>,
    /// État de la sortie au moment de la lecture.
    pub state: OutputState,
}

/// Occurrence trouvée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Position en octets du début de la ligne.
    pub offset: u64,
    /// Extrait de la ligne autour de l'occurrence.
    pub line: String,
}

/// Page d'occurrences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage {
    /// Occurrences, dans l'ordre de la sortie.
    pub hits: Vec<SearchHit>,
    /// Position où reprendre ; absente sur la dernière page.
    pub next: Option<u64>,
}

/// Métadonnées d'un morceau : `(seq, offset, len)`.
type ChunkMeta = (i64, u64, u64);

fn chunk_metas(c: &Connection, run: &str) -> R<Vec<ChunkMeta>> {
    let mut stmt = c
        .prepare(
            "SELECT seq, byte_offset, length(data) FROM run_output_chunk
             WHERE run_id = ?1 ORDER BY seq",
        )
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map([run], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| sql(&e))?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, off, len) = row.map_err(|e| sql(&e))?;
        out.push((
            seq,
            u64_from_sql("byte_offset", off)?,
            u64_from_sql("length(data)", len)?,
        ));
    }
    Ok(out)
}

/// État déduit des morceaux (ordonnés par `seq`, donc par position).
fn state_of(metas: &[ChunkMeta]) -> R<OutputState> {
    let mut end = 0u64;
    let mut retained = 0u64;
    let mut gap = None;
    for &(_, off, len) in metas {
        if off != end {
            if gap.is_some() || off < end {
                return Err(StoreError::InvalidStoredValue {
                    field: "run_output_chunk.byte_offset",
                    value: format!("{off} après la fin {end} (plus d'un trou)"),
                });
            }
            gap = Some(OutputGap { from: end, to: off });
        }
        end = off + len;
        retained += len;
    }
    Ok(OutputState {
        end,
        retained_bytes: retained,
        gap,
    })
}

fn append_capped(
    c: &mut Connection,
    run: &str,
    offset: u64,
    data: &[u8],
    cap: OutputCap,
) -> R<AppendOutcome> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| sql(&e))?;
    let metas = chunk_metas(&tx, run)?;
    let before = state_of(&metas)?;
    let len = data.len() as u64;
    if offset > before.end {
        return Err(invalid(
            "byte_offset",
            format!("trou : écriture à {offset}, fin conservée {}", before.end),
        ));
    }
    if offset + len <= before.end {
        return Ok(AppendOutcome {
            appended: 0,
            state: before,
        });
    }
    let skip = usize::try_from(before.end - offset)
        .map_err(|_| invalid("byte_offset", "décalage hors bornes"))?;
    let fresh = &data[skip..];
    let mut seq = metas.last().map_or(0, |m| m.0 + 1);
    let mut at = before.end;
    // Morceaux alignés sur les multiples de `OUTPUT_CHUNK_MAX` : la tête
    // finit exactement à `head_bytes` (un multiple), la coupe est nette.
    let mut rest = fresh;
    while !rest.is_empty() {
        let room = OUTPUT_CHUNK_MAX - (at % OUTPUT_CHUNK_MAX as u64) as usize;
        let (piece, tail) = rest.split_at(room.min(rest.len()));
        rest = tail;
        tx.execute(
            "INSERT INTO run_output_chunk (run_id, seq, byte_offset, data) VALUES (?1, ?2, ?3, ?4)",
            params![run, seq, u64_to_sql("byte_offset", at)?, piece],
        )
        .map_err(|e| sql(&e))?;
        seq += 1;
        at += piece.len() as u64;
    }
    // Plafond : les plus anciens morceaux hors de la tête partent d'abord.
    let metas = chunk_metas(&tx, run)?;
    let mut retained: u64 = metas.iter().map(|m| m.2).sum();
    let mut dropped = 0u64;
    for &(seq, off, len) in &metas {
        if retained <= cap.cap_bytes {
            break;
        }
        if off + len <= cap.head_bytes {
            continue;
        }
        tx.execute(
            "DELETE FROM run_output_chunk WHERE run_id = ?1 AND seq = ?2",
            params![run, seq],
        )
        .map_err(|e| sql(&e))?;
        retained -= len;
        dropped += len;
    }
    let state = state_of(&chunk_metas(&tx, run)?)?;
    tx.commit().map_err(|e| sql(&e))?;
    if dropped > 0 {
        tracing::debug!(target: "collabview_store", run_id = run, dropped, gap = ?state.gap, "sortie tronquée au plafond (EXF-DAT-020)");
    }
    Ok(AppendOutcome {
        appended: len - skip as u64,
        state,
    })
}

fn read_slice(c: &Connection, run: &str, from: u64, max: u64) -> R<OutputSlice> {
    let metas = chunk_metas(c, run)?;
    let state = state_of(&metas)?;
    let mut start = from;
    if let Some(g) = state.gap
        && (g.from..g.to).contains(&from)
    {
        start = g.to;
    }
    if let Some(first) = metas.first()
        && start < first.1
    {
        start = first.1;
    }
    let mut data = Vec::new();
    if start >= state.end || max == 0 {
        return Ok(OutputSlice {
            offset: start,
            data,
            state,
        });
    }
    let mut stmt = c
        .prepare("SELECT data FROM run_output_chunk WHERE run_id = ?1 AND seq = ?2")
        .map_err(|e| sql(&e))?;
    let mut expected = None;
    for &(seq, off, len) in &metas {
        if off + len <= start {
            continue;
        }
        if expected.is_some_and(|e| e != off) {
            break; // le trou : jamais franchi
        }
        let chunk: Vec<u8> = stmt
            .query_row(params![run, seq], |r| r.get(0))
            .optional()
            .map_err(|e| sql(&e))?
            .ok_or_else(|| StoreError::InvalidStoredValue {
                field: "run_output_chunk",
                value: format!("morceau {seq} disparu pendant la lecture"),
            })?;
        let from_in = usize::try_from(start.saturating_sub(off))
            .map_err(|_| invalid("from_offset", "hors bornes"))?;
        let room = usize::try_from(max - data.len() as u64)
            .map_err(|_| invalid("max_bytes", "hors bornes"))?;
        let piece = &chunk[from_in.min(chunk.len())..];
        data.extend_from_slice(&piece[..piece.len().min(room)]);
        expected = Some(off + len);
        if data.len() as u64 >= max {
            break;
        }
    }
    Ok(OutputSlice {
        offset: start,
        data,
        state,
    })
}

/// Segments contigus de la sortie conservée : `(début, octets)`.
fn segments(c: &Connection, run: &str) -> R<Vec<(u64, Vec<u8>)>> {
    let mut stmt = c
        .prepare("SELECT byte_offset, data FROM run_output_chunk WHERE run_id = ?1 ORDER BY seq")
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map([run], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .map_err(|e| sql(&e))?;
    let mut out: Vec<(u64, Vec<u8>)> = Vec::new();
    for row in rows {
        let (off, data) = row.map_err(|e| sql(&e))?;
        let off = u64_from_sql("byte_offset", off)?;
        match out.last_mut() {
            Some((start, bytes)) if *start + bytes.len() as u64 == off => {
                bytes.extend_from_slice(&data);
            }
            _ => out.push((off, data)),
        }
    }
    Ok(out)
}

fn search(
    c: &Connection,
    run: &str,
    query: &str,
    case_sensitive: bool,
    from: u64,
    limit: usize,
    finished: bool,
) -> R<SearchPage> {
    let segs = segments(c, run)?;
    let count = segs.len();
    let mut hits = Vec::new();
    for (i, (start, bytes)) in segs.into_iter().enumerate() {
        if start + bytes.len() as u64 <= from {
            continue;
        }
        // Segment fermé : suivi du trou, ou fin d'un run terminé.
        let closed = i + 1 < count || finished;
        let decoded = decode_output(start, &bytes, closed);
        // Lignes logiques : morceaux réunis jusqu'à la fin de ligne.
        let mut line = String::new();
        let mut line_at = None;
        for piece in decoded.lines {
            let at = *line_at.get_or_insert(piece.offset);
            line.push_str(&piece.text);
            if !piece.complete {
                continue;
            }
            if at >= from && line_matches(&line, query, case_sensitive) {
                if hits.len() == limit {
                    return Ok(SearchPage {
                        hits,
                        next: Some(at),
                    });
                }
                hits.push(SearchHit {
                    offset: at,
                    line: search_excerpt(&line, query, case_sensitive),
                });
            }
            line.clear();
            line_at = None;
        }
        if let Some(at) = line_at
            && at >= from
            && line_matches(&line, query, case_sensitive)
        {
            if hits.len() == limit {
                return Ok(SearchPage {
                    hits,
                    next: Some(at),
                });
            }
            hits.push(SearchHit {
                offset: at,
                line: search_excerpt(&line, query, case_sensitive),
            });
        }
    }
    Ok(SearchPage { hits, next: None })
}

impl Storage {
    /// Ajoute `data`, lu à la position `byte_offset` de `output.log`, puis
    /// applique le plafond `cap` (EXF-DAT-020, EXF-RUN-014). Idempotent par
    /// position (décision n° 4) : la partie déjà reçue est ignorée.
    ///
    /// # Errors
    /// `InvalidInput` (`byte_offset` au-delà de la fin : trou), `ReadOnly`,
    /// `DiskFull`, erreur SQLite.
    pub async fn append_output_capped(
        &self,
        run: &RunId,
        byte_offset: u64,
        data: Vec<u8>,
        cap: OutputCap,
    ) -> R<AppendOutcome> {
        let run = run.as_str().to_owned();
        self.out_writer()?
            .call(move |c| append_capped(c, &run, byte_offset, &data, cap))
            .await
    }

    /// État de la sortie conservée d'un run (fin, octets gardés, trou).
    ///
    /// # Errors
    /// `InvalidStoredValue` (plus d'un trou), erreur SQLite.
    pub async fn output_state(&self, run: &RunId) -> R<OutputState> {
        let run = run.as_str().to_owned();
        self.out_reader()?
            .call(move |c| state_of(&chunk_metas(c, &run)?))
            .await
    }

    /// Tranche d'au plus `max_bytes` (≤ [`OUTPUT_PAGE_MAX`], ENF-PERF-009)
    /// à partir de `from_offset` ; une lecture qui commence dans le trou
    /// repart après lui.
    ///
    /// # Errors
    /// `InvalidInput` (`max_bytes` au-delà d'un Mio), erreur SQLite.
    pub async fn output_slice(
        &self,
        run: &RunId,
        from_offset: u64,
        max_bytes: u64,
    ) -> R<OutputSlice> {
        if max_bytes > OUTPUT_PAGE_MAX {
            return Err(invalid(
                "max_bytes",
                format!("au plus {OUTPUT_PAGE_MAX} octets, reçu {max_bytes}"),
            ));
        }
        let run = run.as_str().to_owned();
        self.out_reader()?
            .call(move |c| read_slice(c, &run, from_offset, max_bytes))
            .await
    }

    /// Recherche de `query` (texte simple) dans toute la sortie conservée,
    /// à partir de la ligne qui commence à `from_offset` ou après ; au plus
    /// `limit` occurrences (≤ [`SEARCH_PAGE_MAX`]). `finished` : le run est
    /// terminé (la fin de la sortie est fermée).
    ///
    /// # Errors
    /// `InvalidInput` (`limit`, requête vide), erreur SQLite.
    pub async fn output_search(
        &self,
        run: &RunId,
        query: &str,
        case_sensitive: bool,
        from_offset: u64,
        limit: usize,
        finished: bool,
    ) -> R<SearchPage> {
        if !(1..=SEARCH_PAGE_MAX).contains(&limit) {
            return Err(invalid("limit", format!("entre 1 et {SEARCH_PAGE_MAX}")));
        }
        if query.is_empty() {
            return Err(invalid("query", "requête vide"));
        }
        let run = run.as_str().to_owned();
        let query = query.to_owned();
        self.out_reader()?
            .call(move |c| {
                search(
                    c,
                    &run,
                    &query,
                    case_sensitive,
                    from_offset,
                    limit,
                    finished,
                )
            })
            .await
    }
}
