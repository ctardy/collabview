//! Point d'accès de l'API et garde réseau (ENF-COL-011).
//!
//! - Binaire publié (sans `test-fakes`) : la seule base d'API possible est
//!   [`PRODUCTION_API`] ([`ColabEndpoint::loopback`] n'existe pas) ; une URL
//!   de runtime (fournie par l'API) doit être en HTTPS.
//! - Build de test et « release instrumenté » (`test-fakes`) : toute URL,
//!   API ou runtime, doit viser l'hôte `127.0.0.1` ; l'API réelle est donc
//!   refusée, ce qui empêche tout test de contacter Colab.
//!
//! La garde s'applique à la construction des clients ; les redirections HTTP
//! sont désactivées (`HttpFactory`), donc aucune requête ne peut changer d'hôte.

use reqwest::Url;

/// URL de base de l'API Colab réelle.
pub const PRODUCTION_API: &str = "https://colaboratory.googleapis.com/";

/// Type de build, pour la garde réseau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildKind {
    /// Binaire publié : sans `test-fakes`.
    Published,
    /// Build de test ou « release instrumenté » : avec `test-fakes`.
    TestFakes,
}

impl BuildKind {
    /// Type du build courant.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(feature = "test-fakes") {
            Self::TestFakes
        } else {
            Self::Published
        }
    }
}

/// Erreur de construction d'un client.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientBuildError {
    /// Hôte refusé par la garde réseau.
    #[error("hôte refusé par la garde réseau ({host}) : {rule}")]
    HostRefused {
        /// Hôte refusé.
        host: String,
        /// Règle.
        rule: &'static str,
    },
    /// URL illisible.
    #[error("URL invalide : {0}")]
    InvalidUrl(String),
    /// Construction du client HTTP impossible (TLS, magasin de certificats).
    #[error("client HTTP impossible à construire : {0}")]
    Http(String),
}

/// Point d'accès de l'API REST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColabEndpoint {
    base: Url,
}

impl ColabEndpoint {
    /// API réelle.
    ///
    /// # Panics
    /// Jamais : constante valide.
    #[must_use]
    pub fn production() -> Self {
        match Url::parse(PRODUCTION_API) {
            Ok(base) => Self { base },
            Err(e) => panic!("{e}"),
        }
    }

    /// Faux Colab local (`http://127.0.0.1:<port>`), seulement sous `test-fakes`.
    ///
    /// # Errors
    /// URL illisible, ou hôte autre que `127.0.0.1`.
    #[cfg(feature = "test-fakes")]
    pub fn loopback(base: &str) -> Result<Self, ClientBuildError> {
        let mut base = Url::parse(base).map_err(|e| ClientBuildError::InvalidUrl(e.to_string()))?;
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        check_api_base(BuildKind::TestFakes, &base)?;
        Ok(Self { base })
    }

    /// URL de base.
    #[must_use]
    pub fn base(&self) -> &Url {
        &self.base
    }
}

fn refused(url: &Url, rule: &'static str) -> ClientBuildError {
    ClientBuildError::HostRefused {
        host: url.host_str().unwrap_or("<aucun>").to_owned(),
        rule,
    }
}

/// Build de test : seul l'hôte IPv4 `127.0.0.1` est admis.
fn loopback_only(url: &Url) -> Result<(), ClientBuildError> {
    // `host_str` rend la forme normalisée (WHATWG) : une IPv4 s'écrit en
    // notation pointée, `[::1]` et `localhost` ne valent pas « 127.0.0.1 ».
    if url.host_str() == Some("127.0.0.1") {
        Ok(())
    } else {
        Err(refused(
            url,
            "build de test : seul 127.0.0.1 est admis (ENF-COL-011)",
        ))
    }
}

/// Garde réseau de la base de l'API REST.
///
/// # Errors
/// [`ClientBuildError::HostRefused`] si l'URL n'est pas admise pour ce type de build.
pub fn check_api_base(kind: BuildKind, url: &Url) -> Result<(), ClientBuildError> {
    match kind {
        BuildKind::TestFakes => loopback_only(url),
        BuildKind::Published if url.as_str() == PRODUCTION_API => Ok(()),
        BuildKind::Published => Err(refused(
            url,
            "binaire publié : seule l'API https://colaboratory.googleapis.com/ est admise",
        )),
    }
}

/// Garde réseau d'une URL de runtime (`connectionInfo.url`).
///
/// # Errors
/// [`ClientBuildError::HostRefused`] si l'URL n'est pas admise pour ce type de build.
pub fn check_runtime_url(kind: BuildKind, url: &Url) -> Result<(), ClientBuildError> {
    match kind {
        BuildKind::TestFakes => loopback_only(url),
        BuildKind::Published if url.scheme() == "https" && is_runtime_host(url) => Ok(()),
        BuildKind::Published => Err(refused(
            url,
            "binaire publié : URL de runtime HTTPS en *.colab.dev exigée",
        )),
    }
}

/// Hôte d'une URL de runtime tel qu'il peut être journalisé : le
/// sous-domaine et la région d'un hôte `*.colab.dev` identifient la machine
/// (CONNAISSANCES) et sont remplacés par `[REDACTED]`, comme le fait le
/// masquage des journaux de `collabview-engine` ; tout autre hôte (faux
/// Colab `127.0.0.1`) est rendu tel quel.
#[must_use]
pub fn log_host(url: &Url) -> String {
    if is_runtime_host(url) {
        format!(
            "{}{RUNTIME_DOMAIN_SUFFIX}",
            collabview_core::secret::REDACTED
        )
    } else {
        url.host_str().unwrap_or_default().to_owned()
    }
}

/// Domaine des runtimes : hôtes observés
/// `<sous-domaine>.<région>.prod.r.colab.dev`, région variable
/// (CONNAISSANCES du 2026-12-11).
const RUNTIME_DOMAIN_SUFFIX: &str = ".colab.dev";

/// Hôte qui finit par `.colab.dev`, avec au moins une étiquette non vide
/// devant (`colab.dev` seul et `xcolab.dev` sont refusés). Une adresse IP
/// ne peut pas finir ainsi : elle est donc refusée.
fn is_runtime_host(url: &Url) -> bool {
    url.host_str()
        .and_then(|host| host.strip_suffix(RUNTIME_DOMAIN_SUFFIX))
        .is_some_and(|prefix| !prefix.is_empty() && !prefix.ends_with('.'))
}
