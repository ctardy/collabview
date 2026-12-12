//! Appels HTTP au serveur OAuth : échange du code, rafraîchissement,
//! révocation (05 §4, §5).
//!
//! - Client HTTP unique reqwest + rustls, certificats vérifiés par le
//!   magasin du système, aucune option pour désactiver la vérification
//!   (ENF-ARC-005, ENF-SEC-002) ; HTTPS seul dans le binaire publié ; aucune
//!   redirection suivie ; aucune relance (la spécification n'en prévoit pas
//!   pour OAuth).
//! - Journal de chaque appel (ENF-OBS-001) : départ `DEBUG`, arrivée `INFO`
//!   ou `WARN`/`ERROR`, avec `request_id`, `op`, `http_status`,
//!   `duration_ms`. Jamais de corps ni d'URL complète : le corps du point
//!   de jeton est secret (ENF-SEC-001).
//! - Champs lus : ceux de la doc Google (`access_token`, `expires_in`,
//!   `refresh_token`, `scope`, `token_type`) et `refresh_token_expires_in`
//!   (CONNAISSANCES). Corps d'erreur : RFC 6749 §5.2.

use std::time::Duration;

use collabview_core::SecretString;
use collabview_core::auth::AccessToken;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use tokio::time::Instant;
use uuid::Uuid;
use zeroize::{Zeroize as _, Zeroizing};

use crate::endpoints::{BuildKind, OAuthEndpoints, check_endpoints};
use crate::error::LoginError;

/// Délai d'établissement de connexion (comme le client Colab).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Longueur maximale reprise de `error_description`.
const DESCRIPTION_MAX: usize = 200;

/// Jetons reçus du point de jeton.
pub(crate) struct TokenGrant {
    pub access: AccessToken,
    pub expires_in: Duration,
    pub refresh: Option<SecretString>,
    pub scope: Option<String>,
    pub refresh_expires_in: Option<Duration>,
    /// Claim `email` de l'`id_token` (OpenID Connect), présent seulement à
    /// l'échange du code (CONNAISSANCES). Donnée personnelle : jamais
    /// journalisée (ENF-PRIV-007), absente du `Debug`.
    pub account_email: Option<String>,
}

impl std::fmt::Debug for TokenGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenGrant")
            .field("access", &self.access)
            .field("expires_in", &self.expires_in)
            .field("refresh", &self.refresh)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// Échec d'un appel au point de jeton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TokenFailure {
    /// 400 `invalid_grant`.
    InvalidGrant,
    /// Autre refus OAuth (RFC 6749 §5.2).
    Rejected {
        error: String,
        description: Option<String>,
    },
    /// 5xx, erreur réseau ou délai dépassé.
    Unavailable { http_status: Option<u16> },
    /// Réponse illisible ou incomplète.
    Protocol(String),
}

impl From<TokenFailure> for LoginError {
    fn from(f: TokenFailure) -> Self {
        match f {
            TokenFailure::InvalidGrant => Self::Rejected {
                error: "invalid_grant".to_owned(),
                description: None,
            },
            TokenFailure::Rejected { error, description } => Self::Rejected { error, description },
            TokenFailure::Unavailable { http_status } => Self::Unavailable { http_status },
            TokenFailure::Protocol(d) => Self::Protocol(d),
        }
    }
}

#[derive(Deserialize)]
struct TokenWire {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
    refresh_token_expires_in: Option<u64>,
    id_token: Option<String>,
}

/// Charge utile de l'`id_token` : seul le claim `email` est lu.
#[derive(Deserialize)]
struct IdTokenClaims {
    email: Option<String>,
}

/// Claim `email` de l'`id_token`.
///
/// La signature n'est pas vérifiée : le jeton vient directement du point de
/// jeton de Google, sur TLS, en réponse à l'échange authentifié du code
/// (OpenID Connect Core 1.0 §3.1.3.7, point 6). Il ne sert qu'à afficher le
/// compte connecté, jamais à une décision d'accès.
///
/// Un `id_token` présent mais illisible est une violation du contrat :
/// erreur explicite, jamais ignorée. Le message ne reprend pas le contenu.
fn email_from_id_token(id_token: &str) -> Result<Option<String>, TokenFailure> {
    use base64::Engine as _;
    let bad = |what: &str| TokenFailure::Protocol(format!("id_token illisible : {what}"));
    let mut parts = id_token.split('.');
    let (Some(_header), Some(payload), Some(_sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("trois segments attendus"));
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| bad("charge utile non base64url"))?;
    let claims: IdTokenClaims =
        serde_json::from_slice(&bytes).map_err(|_| bad("charge utile non JSON"))?;
    Ok(claims.email.filter(|e| !e.is_empty()))
}

#[derive(Deserialize)]
struct ErrorWire {
    error: String,
    error_description: Option<String>,
}

/// Client des points d'accès OAuth.
#[derive(Clone)]
pub(crate) struct OAuthHttp {
    client: reqwest::Client,
    endpoints: OAuthEndpoints,
    timeout: Duration,
}

impl OAuthHttp {
    /// Construit le client après la garde réseau des points d'accès.
    pub fn new(endpoints: OAuthEndpoints, timeout: Duration) -> Result<Self, LoginError> {
        check_endpoints(BuildKind::current(), &endpoints)?;
        let client = reqwest::Client::builder()
            .tls_backend_rustls()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .https_only(BuildKind::current() == BuildKind::Published)
            .build()
            .map_err(|e| LoginError::Setup(format!("client HTTP impossible à construire : {e}")))?;
        Ok(Self {
            client,
            endpoints,
            timeout,
        })
    }

    /// URL d'autorisation (paramètres de 05 §4).
    pub fn authorization_url(
        &self,
        client_id: &str,
        redirect_uri: &str,
        scope: &str,
        state: &SecretString,
        challenge: &str,
    ) -> String {
        let mut url = self.endpoints.authorize().clone();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", scope)
            .append_pair("state", state.expose_secret())
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        url.into()
    }

    /// POST d'un formulaire ; rend le statut et le corps. Journalise le
    /// départ et l'échec de transport ; l'arrivée est journalisée par l'appelant.
    async fn post_form(
        &self,
        op: &'static str,
        url: reqwest::Url,
        form: Zeroizing<String>,
        request_id: Uuid,
    ) -> Result<(u16, Vec<u8>, u64), Option<u16>> {
        tracing::debug!(%request_id, op, "appel OAuth : départ");
        let started = Instant::now();
        let mut req = reqwest::Request::new(reqwest::Method::POST, url);
        req.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        // Copie remise à reqwest (limite de l'effacement : voir
        // `secret_form`) ; notre tampon `form` est effacé à sa libération.
        *req.body_mut() = Some(reqwest::Body::from(form.as_bytes().to_vec()));
        drop(form);
        let send = self.client.execute(req);
        let result = tokio::time::timeout(self.timeout, async move {
            let resp = send.await?;
            let status = resp.status().as_u16();
            let body = resp.bytes().await?.to_vec();
            Ok::<_, reqwest::Error>((status, body))
        })
        .await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match result {
            Ok(Ok((status, body))) => Ok((status, body, duration_ms)),
            Ok(Err(e)) => {
                // Le texte d'une erreur reqwest cite l'URL (sans secret :
                // jetons et codes voyagent dans le corps).
                tracing::warn!(%request_id, metric = "call", op, transport = "network", duration_ms, error = %e, "appel OAuth : erreur réseau");
                Err(None)
            }
            Err(_) => {
                tracing::warn!(%request_id, metric = "call", op, transport = "timeout", duration_ms, "appel OAuth : délai dépassé");
                Err(None)
            }
        }
    }

    async fn token_call(
        &self,
        op: &'static str,
        form: Zeroizing<String>,
    ) -> Result<TokenGrant, TokenFailure> {
        let request_id = Uuid::new_v4();
        let (status, mut body, duration_ms) = self
            .post_form(op, self.endpoints.token().clone(), form, request_id)
            .await
            .map_err(|http_status| TokenFailure::Unavailable { http_status })?;
        let outcome = classify(status, &body);
        body.zeroize();
        match &outcome {
            Ok(_) => {
                tracing::info!(%request_id, metric = "call", op, http_status = status, duration_ms, "appel OAuth : succès")
            }
            Err(TokenFailure::InvalidGrant) => tracing::warn!(
                %request_id, metric = "call", op, http_status = status, duration_ms, oauth_error = "invalid_grant",
                "appel OAuth : jeton refusé"
            ),
            Err(TokenFailure::Unavailable { .. }) => tracing::warn!(
                %request_id, metric = "call", op, http_status = status, duration_ms, "appel OAuth : serveur indisponible"
            ),
            Err(TokenFailure::Rejected { error, description }) => tracing::error!(
                %request_id, metric = "call", op, http_status = status, duration_ms, oauth_error = error.as_str(),
                oauth_error_description = description.as_deref().unwrap_or_default(),
                "appel OAuth : refus"
            ),
            Err(TokenFailure::Protocol(d)) => tracing::error!(
                %request_id, metric = "call", op, http_status = status, duration_ms, detail = d.as_str(),
                "appel OAuth : réponse non conforme"
            ),
        }
        outcome
    }

    /// Échange du code d'autorisation (05 §4). `client_secret` toujours
    /// envoyé (CONNAISSANCES).
    pub async fn exchange(
        &self,
        client_id: &str,
        client_secret: &SecretString,
        code: &SecretString,
        verifier: &SecretString,
        redirect_uri: &str,
    ) -> Result<TokenGrant, TokenFailure> {
        let form = secret_form(&[
            ("code", code.expose_secret()),
            ("client_id", client_id),
            ("client_secret", client_secret.expose_secret()),
            ("redirect_uri", redirect_uri),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier.expose_secret()),
        ]);
        self.token_call("oauth_token_exchange", form).await
    }

    /// Rafraîchissement (05 §5).
    pub async fn refresh(
        &self,
        client_id: &str,
        client_secret: &SecretString,
        refresh_token: &SecretString,
    ) -> Result<TokenGrant, TokenFailure> {
        let form = secret_form(&[
            ("client_id", client_id),
            ("client_secret", client_secret.expose_secret()),
            ("refresh_token", refresh_token.expose_secret()),
            ("grant_type", "refresh_token"),
        ]);
        let outcome = self.token_call("oauth_token_refresh", form).await;
        // Mesure d'ENF-OBS-010 (10 §4) : un rafraîchissement, avec son issue.
        match &outcome {
            Ok(_) => tracing::info!(
                metric = "token_refresh",
                token_kind = "oauth",
                outcome = "ok",
                "jeton d'accès rafraîchi"
            ),
            Err(_) => tracing::warn!(
                metric = "token_refresh",
                token_kind = "oauth",
                outcome = "failed",
                "rafraîchissement du jeton d'accès en échec"
            ),
        }
        outcome
    }

    /// Révocation d'un jeton (05 §1) : `token` dans le corps du formulaire
    /// (RFC 7009 §2.1). Rend la cause de l'échec, sans secret.
    pub async fn revoke(&self, token: &SecretString) -> Result<(), String> {
        let op = "oauth_revoke";
        let request_id = Uuid::new_v4();
        let form = secret_form(&[("token", token.expose_secret())]);
        match self
            .post_form(op, self.endpoints.revoke().clone(), form, request_id)
            .await
        {
            Ok((200, _, duration_ms)) => {
                tracing::info!(%request_id, metric = "call", op, http_status = 200_u16, duration_ms, "appel OAuth : succès");
                Ok(())
            }
            Ok((status, _, duration_ms)) => {
                tracing::warn!(%request_id, metric = "call", op, http_status = status, duration_ms, "révocation refusée");
                Err(format!("révocation refusée (HTTP {status})"))
            }
            Err(_) => Err("révocation impossible : serveur OAuth injoignable".to_owned()),
        }
    }
}

/// Corps `application/x-www-form-urlencoded` contenant des secrets
/// (ENF-AUTH-003), construit dans un tampon effacé à sa libération.
///
/// Le tampon est réservé à sa taille maximale (encodage `%XX` : 3 octets
/// par octet, plus `=` et `&`) : aucune réallocation, donc aucune copie
/// intermédiaire laissée non effacée par la sérialisation.
///
/// **Limite** (documentée en 05 §6) : reqwest exige un corps qui lui
/// appartient ; `post_form` lui remet une copie (`Vec<u8>` puis `Bytes`),
/// que reqwest, hyper et rustls gardent puis libèrent sans effacement
/// (tampons d'envoi et de chiffrement TLS). Seuls nos propres tampons sont
/// effacés.
fn secret_form(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let capacity = form_capacity(pairs);
    let mut buf = Zeroizing::new(String::with_capacity(capacity));
    {
        let mut ser = form_urlencoded::Serializer::new(&mut *buf);
        for (k, v) in pairs {
            ser.append_pair(k, v);
        }
        ser.finish();
    }
    buf
}

/// Taille maximale du corps encodé.
fn form_capacity(pairs: &[(&str, &str)]) -> usize {
    pairs.iter().map(|(k, v)| 3 * (k.len() + v.len()) + 2).sum()
}

fn truncate(s: String) -> String {
    if s.chars().count() <= DESCRIPTION_MAX {
        s
    } else {
        s.chars().take(DESCRIPTION_MAX).collect()
    }
}

/// Classe une réponse du point de jeton.
fn classify(status: u16, body: &[u8]) -> Result<TokenGrant, TokenFailure> {
    match status {
        200 => {
            let w: TokenWire = serde_json::from_slice(body).map_err(|e| {
                TokenFailure::Protocol(format!(
                    "réponse de jeton illisible (ligne {}, colonne {})",
                    e.line(),
                    e.column()
                ))
            })?;
            if w.access_token.is_empty() {
                return Err(TokenFailure::Protocol("access_token vide".to_owned()));
            }
            let account_email = match w.id_token.as_deref() {
                Some(t) => email_from_id_token(t)?,
                None => None,
            };
            Ok(TokenGrant {
                access: AccessToken(SecretString::new(w.access_token)),
                expires_in: Duration::from_secs(w.expires_in),
                refresh: w
                    .refresh_token
                    .filter(|t| !t.is_empty())
                    .map(SecretString::new),
                scope: w.scope,
                refresh_expires_in: w.refresh_token_expires_in.map(Duration::from_secs),
                account_email,
            })
        }
        500..=599 => Err(TokenFailure::Unavailable {
            http_status: Some(status),
        }),
        400..=499 => match serde_json::from_slice::<ErrorWire>(body) {
            Ok(e) if e.error == "invalid_grant" => Err(TokenFailure::InvalidGrant),
            Ok(e) => Err(TokenFailure::Rejected {
                error: truncate(e.error),
                description: e.error_description.map(truncate),
            }),
            Err(_) => Err(TokenFailure::Protocol(format!(
                "HTTP {status} sans corps d'erreur OAuth"
            ))),
        },
        other => Err(TokenFailure::Protocol(format!(
            "statut HTTP inattendu {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::{TokenFailure, classify, form_capacity, secret_form};

    /// ENF-AUTH-003 : la sérialisation ne réalloue pas (pas de copie
    /// intermédiaire non effacée), même dans le pire cas d'encodage.
    #[test]
    fn enf_auth_003_secret_form_never_reallocates() {
        let worst = "é&=+ \u{1}".repeat(200);
        for pairs in [
            vec![("token", "1//abc")],
            vec![("code", worst.as_str()), ("client_secret", worst.as_str())],
        ] {
            let form = secret_form(&pairs);
            assert_eq!(form.capacity(), form_capacity(&pairs));
            assert!(form.len() <= form_capacity(&pairs));
        }
    }

    #[test]
    fn partial_priv_007_malformed_id_token_error_never_echoes_its_content() {
        for bad in ["a.b", "a.!!!.c", "a.bm90IGpzb24.c", "a.b.c.d"] {
            let body = format!(r#"{{"access_token":"x","expires_in":3600,"id_token":"{bad}"}}"#);
            let Err(TokenFailure::Protocol(msg)) = classify(200, body.as_bytes()) else {
                panic!("{bad} accepté");
            };
            assert!(msg.starts_with("id_token illisible"), "{msg}");
            assert!(!msg.contains(bad), "contenu repris : {msg}");
        }
        // Sans `id_token` (réponse de rafraîchissement), aucun e-mail.
        let ok = classify(200, br#"{"access_token":"x","expires_in":3600}"#).unwrap();
        assert_eq!(ok.account_email, None);
    }
}
