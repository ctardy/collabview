//! Outils des transferts de fichiers (04 §7, jalon 5, lot A) : progression
//! limitée à un événement toutes les 250 ms (EXF-COL-013), lecture exacte
//! d'une source en flux (EXF-COL-010, taille annoncée contrôlée), corps
//! JSON d'un morceau d'envoi construit sans copie superflue (mémoire
//! bornée d'ENF-PERF-008), mesure `transfer` des octets transférés
//! (ENF-OBS-010).

use std::time::Duration;

use base64::Engine as _;
use collabview_core::gateway::{GatewayError, TransferProgress, UploadSource};

/// Intervalle minimal entre deux événements de progression (EXF-COL-013).
pub(crate) const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// Durée plancher du calcul du débit : un transfert terminé en moins
/// d'une milliseconde a son débit calculé sur 1 ms (jamais une division
/// par zéro, jamais un débit infini).
const RATE_FLOOR: Duration = Duration::from_millis(1);

/// Limiteur des événements de progression : au plus un toutes les
/// [`PROGRESS_INTERVAL`], plus l'événement final (100 %). Sur un
/// transfert de 10 s : au plus 40 événements périodiques et le final,
/// soit 41 (critère d'EXF-COL-013). Les durées sont mesurées depuis le
/// début du transfert ; la fonction est pure (testable sans attente).
#[derive(Debug, Clone)]
pub(crate) struct ProgressMeter {
    total: u64,
    last_emit: Duration,
}

impl ProgressMeter {
    pub(crate) fn new(total: u64) -> Self {
        Self {
            total,
            last_emit: Duration::ZERO,
        }
    }

    /// Événement à émettre pour `transferred` octets à `elapsed` du début,
    /// ou `None` si le précédent date de moins de 250 ms (sauf `last`).
    pub(crate) fn observe(
        &mut self,
        transferred: u64,
        elapsed: Duration,
        last: bool,
    ) -> Option<TransferProgress> {
        if !last && elapsed.saturating_sub(self.last_emit) < PROGRESS_INTERVAL {
            return None;
        }
        self.last_emit = elapsed;
        // Conversion u64 → f64 : arrondi au-delà de 2^53 octets (8 Pio),
        // sans effet sur un débit affiché.
        #[allow(clippy::cast_precision_loss)]
        let bytes = transferred as f64;
        Some(TransferProgress {
            transferred,
            total: self.total,
            bytes_per_second: bytes / elapsed.max(RATE_FLOOR).as_secs_f64(),
        })
    }
}

fn local(detail: impl Into<String>) -> GatewayError {
    GatewayError::LocalTransfer {
        detail: detail.into(),
    }
}

/// Lit exactement `want` octets de `src` (la source peut rendre des
/// morceaux plus courts que demandé). `sent` et `total` servent au
/// message : une source vide avant sa taille annoncée est une
/// [`GatewayError::LocalTransfer`] (fichier raccourci pendant l'envoi).
pub(crate) async fn read_exact(
    src: &mut dyn UploadSource,
    want: u64,
    sent: u64,
    total: u64,
) -> Result<Vec<u8>, GatewayError> {
    let cap = usize::try_from(want).map_err(|_| local("morceau trop grand pour la mémoire"))?;
    let mut buf = Vec::with_capacity(cap);
    while buf.len() < cap {
        let missing = u64::try_from(cap - buf.len()).unwrap_or(u64::MAX);
        let part = src.next_chunk(missing).await?;
        if part.is_empty() {
            let got = sent.saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
            return Err(local(format!(
                "source plus courte que sa taille annoncée ({got} octets lus sur {total})"
            )));
        }
        if part.len() > cap - buf.len() {
            return Err(local(
                "source qui rend plus d'octets que demandé (contrat d'UploadSource)",
            ));
        }
        buf.extend_from_slice(&part);
    }
    Ok(buf)
}

/// Vérifie que `src` est épuisée après `total` octets : une source plus
/// longue que sa taille annoncée (fichier agrandi pendant l'envoi) est une
/// [`GatewayError::LocalTransfer`], détectée **avant** le dernier morceau.
pub(crate) async fn ensure_exhausted(
    src: &mut dyn UploadSource,
    total: u64,
) -> Result<(), GatewayError> {
    if src.next_chunk(1).await?.is_empty() {
        Ok(())
    } else {
        Err(local(format!(
            "source plus longue que sa taille annoncée ({total} octets)"
        )))
    }
}

/// Corps JSON d'un `PUT contents` de fichier (`format: "base64"`), avec
/// `chunk` s'il est donné (1, 2, …, −1). Construit en une seule chaîne :
/// les données brutes peuvent être libérées dès le retour (au plus deux
/// morceaux en mémoire, ENF-PERF-008).
pub(crate) fn file_body(data: &[u8], chunk: Option<i64>) -> bytes::Bytes {
    let b64 = base64::engine::general_purpose::STANDARD;
    let encoded_len = data.len().div_ceil(3).saturating_mul(4);
    let mut s = String::with_capacity(encoded_len.saturating_add(80));
    s.push_str(r#"{"type":"file","format":"base64","#);
    if let Some(n) = chunk {
        s.push_str(r#""chunk":"#);
        s.push_str(&n.to_string());
        s.push(',');
    }
    s.push_str(r#""content":""#);
    b64.encode_string(data, &mut s);
    s.push_str("\"}");
    bytes::Bytes::from(s.into_bytes())
}

/// Mesure `transfer` (ENF-OBS-010, 10 §4) : octets bruts transférés par
/// une requête réussie (envoi) ou remis au destinataire (téléchargement).
pub(crate) fn record_transfer(op: &'static str, direction: &'static str, host: &str, bytes: u64) {
    tracing::debug!(
        metric = "transfer",
        op,
        direction,
        host,
        bytes,
        "octets transférés"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use collabview_core::gateway::BytesSource;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// EXF-COL-013 : transfert de 10 s avec un morceau toutes les 10 ms
    /// (1 000 observations) → au plus 41 événements, chacun avec octets,
    /// total et débit ; jamais deux événements à moins de 250 ms, sauf le
    /// final.
    #[test]
    fn exf_col_013_ten_second_transfer_emits_at_most_41_events() {
        let mut m = ProgressMeter::new(1_000_000);
        let mut events = Vec::new();
        for i in 1..=1000_u64 {
            let last = i == 1000;
            if let Some(e) = m.observe(i * 1000, ms(i * 10), last) {
                events.push((ms(i * 10), e));
            }
        }
        assert!(events.len() <= 41, "{} événements", events.len());
        assert!(events.len() >= 40, "{} événements", events.len());
        for w in events.windows(2) {
            let last = w[1].1.transferred == 1_000_000;
            assert!(last || w[1].0 - w[0].0 >= PROGRESS_INTERVAL);
        }
        let (_, fin) = events.last().unwrap();
        assert_eq!(fin.transferred, 1_000_000);
        assert_eq!(fin.total, 1_000_000);
        assert!((fin.bytes_per_second - 100_000.0).abs() < 1e-6);
        for (_, e) in &events {
            assert_eq!(e.total, 1_000_000);
            assert!(e.bytes_per_second.is_finite() && e.bytes_per_second > 0.0);
        }
    }

    /// Mutation gardée : sans limiteur, 1 000 événements.
    #[test]
    fn exf_col_013_events_closer_than_250_ms_are_dropped() {
        let mut m = ProgressMeter::new(10);
        assert!(m.observe(1, ms(249), false).is_none());
        assert!(m.observe(2, ms(250), false).is_some());
        assert!(m.observe(3, ms(499), false).is_none());
        let fin = m.observe(10, ms(0), true).unwrap();
        assert!(fin.bytes_per_second.is_finite(), "débit calculé sur 1 ms");
    }

    #[test]
    fn exf_col_010_body_is_the_observed_json_shape() {
        let b = file_body(b"AAAA", Some(-1));
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type": "file", "format": "base64", "chunk": -1, "content": "QUFBQQ=="})
        );
        let v: serde_json::Value = serde_json::from_slice(&file_body(b"", None)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type": "file", "format": "base64", "content": ""})
        );
    }

    /// Source qui rend un octet à la fois : la lecture exacte reconstitue
    /// le morceau.
    struct Dribble(Vec<u8>);

    #[async_trait::async_trait]
    impl UploadSource for Dribble {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        async fn next_chunk(&mut self, _max: u64) -> Result<Vec<u8>, GatewayError> {
            if self.0.is_empty() {
                Ok(Vec::new())
            } else {
                Ok(vec![self.0.remove(0)])
            }
        }
    }

    #[tokio::test]
    async fn exf_col_010_short_long_and_dribbling_sources() {
        let mut d = Dribble(b"abcdef".to_vec());
        assert_eq!(read_exact(&mut d, 4, 0, 6).await.unwrap(), b"abcd");
        assert_eq!(read_exact(&mut d, 2, 4, 6).await.unwrap(), b"ef");
        ensure_exhausted(&mut d, 6).await.unwrap();

        let mut short = BytesSource::new(b"abc".to_vec());
        let e = read_exact(&mut short, 4, 0, 4).await.unwrap_err();
        assert!(
            matches!(&e, GatewayError::LocalTransfer { detail } if detail.contains("3 octets lus sur 4")),
            "{e:?}"
        );

        let mut long = BytesSource::new(b"abcd".to_vec());
        read_exact(&mut long, 3, 0, 3).await.unwrap();
        assert!(matches!(
            ensure_exhausted(&mut long, 3).await,
            Err(GatewayError::LocalTransfer { .. })
        ));
    }
}
