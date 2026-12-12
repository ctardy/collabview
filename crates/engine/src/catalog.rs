//! Lecture seule de Colab pour l'affichage (08 §4 `catalog_get`,
//! `runtime_list`) : abonnement, types de runtime avec leur taux estimé et
//! sa provenance (EXF-RTM-001, EXF-CST-001), runtimes existants. Rien n'est
//! créé ni supprimé (jalon 2).
//!
//! Une valeur inconnue d'énumération est gardée brute (EXF-COL-004) ; un
//! type sans taux configuré a un coût « inconnu », jamais supposé (06 §3).

use std::collections::BTreeMap;

use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{ColabError, RemoteRuntime, RuntimeSpecKey};
use collabview_core::cost::{CuRate, InvalidRate, RateSource, rate_for};
use collabview_core::ports::{Clock, ColabControl};

/// Type de runtime prêt à afficher.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecView {
    /// Clé (valeurs de l'API, brutes si inconnues).
    pub key: RuntimeSpecKey,
    /// `eligible` absent = non éligible (CONNAISSANCES).
    pub eligible: bool,
    /// Taux estimé et sa provenance ; `None` : coût inconnu.
    pub rate: Option<(CuRate, RateSource)>,
}

/// Catalogue lu chez Colab.
#[derive(Debug, Clone, PartialEq)]
pub struct Catalog {
    /// Niveau d'abonnement.
    pub tier: collabview_core::colab::SubscriptionTier,
    /// Types de runtime, dans l'ordre de l'API.
    pub specs: Vec<SpecView>,
    /// Heure de la lecture (âge affiché hors ligne, ENF-RES-001).
    pub fetched_at: UtcDateTime,
}

/// Échec de la lecture du catalogue.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CatalogError {
    /// Appel à Colab en échec.
    #[error(transparent)]
    Colab(#[from] ColabError),
    /// Taux configuré invalide (la configuration est pourtant validée).
    #[error("taux de l'accélérateur {accelerator} : {source}")]
    Rate {
        /// Accélérateur.
        accelerator: String,
        /// Cause.
        source: InvalidRate,
    },
}

/// Lit l'abonnement et les types de runtime, et associe à chaque type le
/// taux de `rates` (table effective) et sa provenance face à `defaults`
/// (table par défaut documentée).
///
/// # Errors
/// [`CatalogError`] : appel en échec ou taux invalide.
pub async fn fetch_catalog(
    colab: &dyn ColabControl,
    rates: &BTreeMap<String, f64>,
    defaults: &BTreeMap<String, f64>,
    clock: &dyn Clock,
) -> Result<Catalog, CatalogError> {
    let subscription = colab.get_subscription().await?;
    let specs = colab.list_runtime_specs().await?;
    let fetched_at = clock.now();
    let specs = specs
        .into_iter()
        .map(|s| {
            let rate = rate_for(rates, defaults, &s.key.accelerator).map_err(|source| {
                CatalogError::Rate {
                    accelerator: s.key.accelerator.clone(),
                    source,
                }
            })?;
            Ok(SpecView {
                key: s.key,
                eligible: s.eligible,
                rate,
            })
        })
        .collect::<Result<Vec<_>, CatalogError>>()?;
    tracing::info!(
        op = "catalog_fetch",
        specs = specs.len(),
        eligible = specs.iter().filter(|s| s.eligible).count(),
        unknown_rate = specs.iter().filter(|s| s.rate.is_none()).count(),
        "catalogue lu"
    );
    Ok(Catalog {
        tier: subscription.tier,
        specs,
        fetched_at,
    })
}

/// Runtime existant prêt à afficher, sans sa `connectionInfo` (jeton
/// court, EXF-COL-003 ; URL authentifiée, EXF-IPC-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeView {
    /// Identifiant (`runtimes/{id}` sans le préfixe).
    pub id: String,
    /// Type.
    pub key: RuntimeSpecKey,
}

impl From<&RemoteRuntime> for RuntimeView {
    fn from(r: &RemoteRuntime) -> Self {
        Self {
            id: r.name.id().as_str().to_owned(),
            key: r.spec.clone(),
        }
    }
}

/// Runtimes existants du compte (lecture seule).
///
/// # Errors
/// [`ColabError`] de `runtimes.list`.
pub async fn list_runtime_views(colab: &dyn ColabControl) -> Result<Vec<RuntimeView>, ColabError> {
    let list = colab.list_runtimes().await?;
    Ok(list.iter().map(RuntimeView::from).collect())
}
