//! Échéances des jetons, calculs purs :
//! - date d'expiration du jeton de rafraîchissement OAuth (EXF-AUTH-017)
//!   et bandeau 24 h avant (EXF-AUTH-012) ;
//! - rafraîchissement du jeton court d'un runtime (EXF-COL-002), avec
//!   l'écart d'horloge mesuré (ENF-RES-009).

use std::time::Duration;

use time::UtcDateTime;

/// Durée de validité d'un jeton de rafraîchissement quand le projet Google
/// Cloud est en « Testing » (fait sourcé, 05 §1 ; constaté, CONNAISSANCES).
pub const TESTING_REFRESH_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);

/// Avance du bandeau d'expiration (EXF-AUTH-012).
pub const EXPIRY_BANNER_LEAD: Duration = Duration::from_secs(24 * 3600);

/// Provenance de la date d'expiration du jeton de rafraîchissement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpirySource {
    /// Champ `refresh_token_expires_in` de la réponse du point de jeton
    /// (CONNAISSANCES, EXF-VAL-013).
    TokenResponse,
    /// Projet déclaré « Testing » : connexion + 7 jours (EXF-AUTH-012).
    TestingDeclared,
}

/// Date d'expiration du jeton de rafraîchissement (EXF-AUTH-017).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshExpiry {
    /// Date connue et sa provenance.
    Known {
        /// Échéance.
        at: UtcDateTime,
        /// Provenance.
        source: ExpirySource,
    },
    /// Ni la réponse ni la déclaration « Testing » ne la donnent : aucun
    /// arrêt préventif ne sera programmé (EXF-CST-018).
    Unknown,
}

/// Échéance du jeton de rafraîchissement : la réponse du point de jeton
/// prime ; à défaut, la déclaration « Testing » avec l'heure de connexion
/// connue ; sinon « inconnue » (EXF-AUTH-017).
#[must_use]
pub fn refresh_expiry(
    from_response: Option<UtcDateTime>,
    testing_project: bool,
    login_at: Option<UtcDateTime>,
) -> RefreshExpiry {
    match (from_response, testing_project, login_at) {
        (Some(at), _, _) => RefreshExpiry::Known {
            at,
            source: ExpirySource::TokenResponse,
        },
        (None, true, Some(login)) => RefreshExpiry::Known {
            at: login + TESTING_REFRESH_LIFETIME,
            source: ExpirySource::TestingDeclared,
        },
        _ => RefreshExpiry::Unknown,
    }
}

/// Vrai si le bandeau « reconnexion bientôt nécessaire » doit être affiché
/// à `now` : à partir de 24 h avant l'échéance connue (EXF-AUTH-012).
#[must_use]
pub fn expiry_banner_due(expiry: RefreshExpiry, now: UtcDateTime) -> bool {
    match expiry {
        RefreshExpiry::Known { at, .. } => now >= at - EXPIRY_BANNER_LEAD,
        RefreshExpiry::Unknown => false,
    }
}

/// Marge fixe du rafraîchissement anticipé du jeton court (EXF-COL-002).
pub const SHORT_TOKEN_MARGIN: Duration = Duration::from_secs(10 * 60);

/// Seuil de rafraîchissement d'un jeton court de durée `lifetime` : 10 min,
/// ou 20 % de sa durée si c'est plus court (EXF-COL-002).
#[must_use]
pub fn short_token_threshold(lifetime: Duration) -> Duration {
    SHORT_TOKEN_MARGIN.min(lifetime / 5)
}

/// Écart entre l'horloge de Google (en-tête `Date`) et l'horloge locale :
/// positif si l'horloge locale retarde (ENF-RES-009).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockSkew(pub time::Duration);

/// Écart au-delà duquel l'horloge locale est signalée (ENF-RES-009).
pub const SKEW_WARN_THRESHOLD: Duration = Duration::from_secs(2 * 60);

/// Écart au-delà duquel l'en-tête `Date` est tenu pour illisible : l'écart
/// n'est pas mesuré (ENF-RES-009, décision du 2026-12-11).
pub const SKEW_MAX: Duration = Duration::from_secs(24 * 3600);

/// Écart d'horloge inutilisable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SkewError {
    /// Écart de plus de 24 h : en-tête `Date` tenu pour illisible.
    #[error("écart d'horloge hors bornes : {seconds} s (24 h au plus)")]
    OutOfBounds {
        /// Écart mesuré, en secondes.
        seconds: i64,
    },
    /// Heure corrigée hors de la plage des dates représentables.
    #[error("heure corrigée de l'écart d'horloge hors de la plage des dates")]
    Overflow,
}

impl ClockSkew {
    /// Écart mesuré entre la date `server` d'une réponse et l'heure locale
    /// `local` de sa réception.
    ///
    /// # Errors
    /// [`SkewError::OutOfBounds`] au-delà de [`SKEW_MAX`] dans un sens ou
    /// dans l'autre.
    pub fn measure(server: UtcDateTime, local: UtcDateTime) -> Result<Self, SkewError> {
        let d = server - local;
        if d.unsigned_abs() > SKEW_MAX {
            return Err(SkewError::OutOfBounds {
                seconds: d.whole_seconds(),
            });
        }
        Ok(Self(d))
    }

    /// Heure de Google estimée à partir de l'heure locale (arithmétique
    /// vérifiée : aucune panique, défense en profondeur).
    ///
    /// # Errors
    /// [`SkewError::Overflow`] si le résultat sort de la plage des dates.
    pub fn server_now(self, local: UtcDateTime) -> Result<UtcDateTime, SkewError> {
        let r = if self.0.is_negative() {
            local.checked_sub(self.0.checked_neg().ok_or(SkewError::Overflow)?)
        } else {
            local.checked_add(self.0)
        };
        r.ok_or(SkewError::Overflow)
    }

    /// Vrai si l'écart dépasse 2 min dans un sens ou dans l'autre.
    #[must_use]
    pub fn exceeds_threshold(self) -> bool {
        self.0.unsigned_abs() > SKEW_WARN_THRESHOLD
    }
}

/// Vrai si le jeton court doit être rafraîchi avant la prochaine requête :
/// il reste au plus le seuil de [`short_token_threshold`] avant
/// `expire_time`, ou il est déjà expiré. Les heures sont celles de Google :
/// `now_local` est corrigé de l'écart mesuré `skew` (ENF-RES-009) ;
/// `obtained_at` est l'heure (de Google) à laquelle le jeton a été reçu.
///
/// # Errors
/// [`SkewError::Overflow`] (voir [`ClockSkew::server_now`]).
pub fn short_token_refresh_due(
    obtained_at: UtcDateTime,
    expire_time: UtcDateTime,
    now_local: UtcDateTime,
    skew: ClockSkew,
) -> Result<bool, SkewError> {
    let now = skew.server_now(now_local)?;
    if now >= expire_time {
        return Ok(true);
    }
    let lifetime = if expire_time > obtained_at {
        (expire_time - obtained_at).unsigned_abs()
    } else {
        Duration::ZERO
    };
    let remaining = (expire_time - now).unsigned_abs();
    Ok(remaining <= short_token_threshold(lifetime))
}

/// Dernier écart d'horloge mesuré, partagé entre l'adaptateur REST qui le
/// mesure sur l'en-tête `Date` des réponses de Google et les calculs
/// d'échéance du jeton court (ENF-RES-009). `None` : aucune réponse lue.
#[derive(Debug, Default)]
pub struct ClockSkewCell(std::sync::Mutex<Option<ClockSkew>>);

impl ClockSkewCell {
    /// Cellule vide.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enregistre une mesure ; rend la précédente.
    pub fn record(&self, skew: ClockSkew) -> Option<ClockSkew> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(skew)
    }

    /// Dernière mesure, `None` si aucune.
    #[must_use]
    pub fn get(&self) -> Option<ClockSkew> {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
