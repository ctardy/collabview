//! Service d'authentification : état de connexion, connexion, jeton
//! d'accès, déconnexion (05 §4 et §5). Implémente le port `TokenProvider`.
//!
//! - État publié par un canal `watch` ([`AuthService::subscribe`]) et
//!   journalisé (`INFO`, `ERROR` pour `reauth_required`).
//! - Jeton d'accès gardé en mémoire seulement ; rafraîchi s'il lui reste
//!   moins de 5 min, ou aussitôt après un 401 ; un seul rafraîchissement à
//!   la fois (verrou asynchrone : les appelants concurrents attendent le
//!   même résultat) (EXF-AUTH-010).
//! - Le jeton de rafraîchissement est relu dans le coffre à chaque
//!   rafraîchissement : un autre processus (CLI `login`) a pu le remplacer
//!   (EXF-AUTH-011).
//! - Seuls le jeton de rafraîchissement et le secret client sont écrits
//!   dans le coffre (ENF-AUTH-001).
//!
//! Hors lot 1c (signalé) : le bandeau « Reconnexion nécessaire » (interface,
//! jalon 2) et le `GuardEvent` `guards_blind` (dépôt `GuardEventRepo`,
//! jalon 4). L'état `reauth_required` est publié pour eux.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use collabview_core::auth::{AccessToken, AuthError, AuthState, VaultError, VaultUnavailableCause};
use collabview_core::clock::{Countdown, UtcDateTime};
use collabview_core::ports::{Clock, SecretVault, TokenProvider};
use collabview_core::{DomainError, SecretString};
use subtle::ConstantTimeEq as _;
use tokio::sync::{mpsc, watch};

use crate::callback::{self, Callback, ExpectedState, Listener};
use crate::client::ScopeChoice;
use crate::endpoints::OAuthEndpoints;
use crate::error::{LoginError, sanitize_oauth_error};
use crate::http::{OAuthHttp, TokenFailure, TokenGrant};
use crate::pkce::{Pasted, Pkce, generate_state, parse_pasted};
use crate::vault::{CLIENT_SECRET_KEY, REFRESH_TOKEN_KEY, VAULT_TIMEOUT, VaultService};

/// Durée de vie de l'écoute de connexion (EXF-AUTH-003).
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Marge de rafraîchissement anticipé du jeton d'accès (EXF-AUTH-010).
pub const REFRESH_MARGIN: Duration = Duration::from_secs(300);
/// Page des autorisations du compte Google, proposée si la révocation
/// échoue (EXF-AUTH-013).
pub const PERMISSIONS_URL: &str = "https://myaccount.google.com/permissions";
/// Délai par défaut d'un appel OAuth (choix du lot 1c, comme la sonde du
/// jalon 0 ; la spécification ne le fixe pas).
pub const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// Intervalle maximal entre deux lectures de l'horloge pendant l'attente
/// du callback (délai de 5 min mesuré sur l'horloge injectée).
const LOGIN_CLOCK_POLL: Duration = Duration::from_millis(250);

/// Paramètres du service.
#[derive(Debug, Clone)]
pub struct AuthSettings {
    /// Points d'accès OAuth.
    pub endpoints: OAuthEndpoints,
    /// `client_id` (configuration `oauth.client_id` ; vide : non configuré).
    pub client_id: String,
    /// Scopes demandés (`oauth.scopes`).
    pub scopes: ScopeChoice,
    /// Délai d'un appel OAuth.
    pub http_timeout: Duration,
    /// Durée de vie de l'écoute de connexion.
    pub login_timeout: Duration,
    /// Délai d'un appel au coffre.
    pub vault_timeout: Duration,
}

impl AuthSettings {
    /// Paramètres avec les délais de la spécification.
    #[must_use]
    pub fn new(endpoints: OAuthEndpoints, client_id: &str, scopes: ScopeChoice) -> Self {
        Self {
            endpoints,
            client_id: client_id.to_owned(),
            scopes,
            http_timeout: OAUTH_HTTP_TIMEOUT,
            login_timeout: LOGIN_TIMEOUT,
            vault_timeout: VAULT_TIMEOUT,
        }
    }
}

/// Avertissement d'une connexion réussie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginWarning {
    /// Code collé seul : `state` non vérifié, protection par PKCE seulement
    /// (EXF-AUTH-006).
    StateNotVerified,
    /// L'ancien jeton de rafraîchissement n'a pas pu être révoqué
    /// (EXF-AUTH-014) ; cause sans secret.
    PreviousTokenNotRevoked(String),
}

impl LoginWarning {
    /// Code stable (**proposés** : la spécification ne les nomme pas).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::StateNotVerified => "STATE_NOT_VERIFIED",
            Self::PreviousTokenNotRevoked(_) => "REVOKE_FAILED",
        }
    }
}

/// Résultat d'une connexion réussie.
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    /// Avertissements à afficher.
    pub warnings: Vec<LoginWarning>,
    /// Scopes accordés (champ `scope` de la réponse).
    pub granted_scopes: Vec<String>,
    /// Expiration du jeton de rafraîchissement, si la réponse la donne
    /// (`refresh_token_expires_in`, CONNAISSANCES).
    pub refresh_token_expires_at: Option<UtcDateTime>,
}

/// Résultat d'une déconnexion (EXF-AUTH-013).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoutReport {
    /// Révocation faite avec succès.
    pub revoked: bool,
    /// Cause de l'échec de la révocation (sans secret) ; l'entrée locale a
    /// été supprimée quand même.
    pub failure: Option<String>,
}

impl LogoutReport {
    /// `REVOKE_FAILED` si la révocation a échoué (EXF-AUTH-013).
    #[must_use]
    pub fn code(&self) -> Option<&'static str> {
        self.failure.as_ref().map(|_| "REVOKE_FAILED")
    }
}

/// Jeton d'accès en mémoire. Son échéance est un compte à rebours sur
/// l'horloge monotone (EXF-DAT-007) : un saut de l'heure murale ne la
/// déplace pas.
struct Cached {
    token: AccessToken,
    expiry: Countdown,
}

/// Sonde le coffre et calcule l'état (03 §3.1, `[*] -->` et nouvelle
/// sonde de `vault_unavailable`).
async fn probe_state(vault: &VaultService, settings: &AuthSettings) -> AuthState {
    if let Err(e) = vault.probe().await {
        tracing::error!(op = "vault_probe", error = %e, "coffre du système indisponible");
        return AuthState::VaultUnavailable(VaultUnavailableCause::of(&e));
    }
    if settings.client_id.is_empty() {
        return AuthState::NotConfigured;
    }
    match vault.get(REFRESH_TOKEN_KEY).await {
        Ok(Some(_)) => AuthState::Connected,
        Ok(None) => AuthState::Disconnected,
        Err(e) => AuthState::VaultUnavailable(VaultUnavailableCause::of(&e)),
    }
}

/// Service d'authentification.
pub struct AuthService {
    settings: AuthSettings,
    http: OAuthHttp,
    vault: VaultService,
    clock: Arc<dyn Clock>,
    state: watch::Sender<AuthState>,
    cache: tokio::sync::Mutex<Option<Cached>>,
    refresh_expires_at: Mutex<Option<UtcDateTime>>,
    /// Compte connecté et heure de connexion (en mémoire seulement).
    session: Mutex<Option<Session>>,
}

/// Compte de la dernière connexion de ce processus. L'e-mail n'est jamais
/// journalisé (ENF-PRIV-007) ; la réponse de rafraîchissement n'a pas
/// d'`id_token` (CONNAISSANCES) : après un redémarrage, il est inconnu.
#[derive(Clone)]
struct Session {
    email: Option<String>,
    login_at: UtcDateTime,
    /// Scopes accordés à cette connexion (champ `scope` de la réponse).
    scopes: Vec<String>,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService")
            .field("client_id", &self.settings.client_id)
            .field("state", &*self.state.borrow())
            .finish_non_exhaustive()
    }
}

fn same_secret(a: &SecretString, b: &SecretString) -> bool {
    bool::from(
        a.expose_secret()
            .as_bytes()
            .ct_eq(b.expose_secret().as_bytes()),
    )
}

impl AuthService {
    /// Démarre le service : sonde du coffre (ENF-AUTH-002), puis état
    /// initial (`vault_unavailable`, `not_configured`, `connected` ou
    /// `disconnected`). Un coffre indisponible n'est pas une erreur de
    /// démarrage : l'état le dit, et toute connexion est refusée.
    ///
    /// # Errors
    /// [`LoginError::Setup`] : point d'accès refusé par la garde réseau,
    /// client HTTP impossible à construire.
    pub async fn start(
        settings: AuthSettings,
        vault: Arc<dyn SecretVault>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, LoginError> {
        let http = OAuthHttp::new(settings.endpoints.clone(), settings.http_timeout)?;
        let vault = VaultService::new(vault, settings.vault_timeout);
        // État initial (`[*] -->` de 03 §3.1) : résultat de la sonde, sans
        // transition.
        let initial = probe_state(&vault, &settings).await;
        tracing::info!(
            op = "auth_state",
            state = initial.as_str(),
            "état de connexion initial"
        );
        let (state, _) = watch::channel(initial);
        Ok(Arc::new(Self {
            settings,
            http,
            vault,
            clock,
            state,
            cache: tokio::sync::Mutex::new(None),
            refresh_expires_at: Mutex::new(None),
            session: Mutex::new(None),
        }))
    }

    /// Changement d'état, toujours par la machine de 03 §3.1
    /// ([`crate::transition`]), atomique avec la lecture de l'état courant.
    /// Même état : rien à faire.
    ///
    /// # Errors
    /// [`DomainError::IllegalTransition`] (déjà journalisée en `ERROR`) ;
    /// l'état courant est conservé.
    fn set_state(&self, new: AuthState) -> Result<(), DomainError> {
        let mut result = Ok(());
        self.state.send_if_modified(|current| {
            if *current == new {
                return false;
            }
            match crate::transition::transition(*current, new) {
                Ok(next) => {
                    *current = next;
                    true
                }
                Err(e) => {
                    result = Err(e);
                    false
                }
            }
        });
        result
    }

    /// Erreur du coffre : état `vault_unavailable` si le coffre est absent
    /// ou verrouillé. L'appelant renvoie déjà l'erreur du coffre ; un refus
    /// de la machine (impossible : tout état mène à `vault_unavailable`,
    /// 03 §3.1) serait journalisé en `ERROR` par [`crate::transition`] et
    /// n'effacerait pas cette erreur.
    fn vault_failed(&self, e: &VaultError) {
        if matches!(e, VaultError::Unavailable | VaultError::Locked) {
            let target = AuthState::VaultUnavailable(VaultUnavailableCause::of(e));
            if let Err(refused) = self.set_state(target) {
                tracing::error!(
                    op = "auth_state",
                    vault_error = %e,
                    error = %refused,
                    "panne du coffre : état vault_unavailable refusé par la machine"
                );
            }
        }
    }

    async fn vault_get(&self, key: &str) -> Result<Option<SecretString>, VaultError> {
        let r = self.vault.get(key).await;
        if let Err(e) = &r {
            self.vault_failed(e);
        }
        r
    }

    /// État courant.
    #[must_use]
    pub fn state(&self) -> AuthState {
        *self.state.borrow()
    }

    /// Abonnement aux changements d'état (bandeau, garde-fous).
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<AuthState> {
        self.state.subscribe()
    }

    /// E-mail du compte connecté par ce processus, lu dans l'`id_token`
    /// (05 §3). `None` : pas de connexion dans ce processus, ou claim absent.
    /// Donnée personnelle : à afficher, jamais à journaliser (ENF-PRIV-007).
    #[must_use]
    pub fn account_email(&self) -> Option<String> {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|s| s.email.clone())
    }

    /// Heure de la connexion faite par ce processus (base de l'échéance
    /// « Testing » + 7 jours, EXF-AUTH-012). `None` après un redémarrage.
    #[must_use]
    pub fn login_at(&self) -> Option<UtcDateTime> {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|s| s.login_at)
    }

    /// Scopes accordés à la connexion faite par ce processus (champ `scopes`
    /// d'`AuthStatus`, 08 §4). En mémoire seulement, comme l'e-mail :
    /// `None` après un redémarrage (la réponse de rafraîchissement n'est
    /// pas relue pour cela) ou une déconnexion (décision du 2026-12-11).
    #[must_use]
    pub fn granted_scopes(&self) -> Option<Vec<String>> {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|s| s.scopes.clone())
    }

    /// Expiration connue du jeton de rafraîchissement (EXF-AUTH-017,
    /// jalon 2) : dernière valeur de `refresh_token_expires_in`.
    #[must_use]
    pub fn refresh_token_expires_at(&self) -> Option<UtcDateTime> {
        *self
            .refresh_expires_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Enregistre le secret du client dans le coffre (05 §2).
    ///
    /// # Errors
    /// [`LoginError::Vault`].
    pub async fn save_client_secret(&self, secret: SecretString) -> Result<(), LoginError> {
        self.vault
            .put(CLIENT_SECRET_KEY, secret)
            .await
            .map_err(|e| {
                self.vault_failed(&e);
                LoginError::Vault(e)
            })
    }

    /// Remplace le secret du client dans le coffre et rend le précédent
    /// (`None` : aucun), pour [`Self::restore_client_secret`] si la suite de
    /// l'import échoue (application, `auth_import_client_file`).
    ///
    /// # Errors
    /// [`LoginError::Vault`] ; en cas d'échec de lecture, rien n'est écrit.
    pub async fn swap_client_secret(
        &self,
        secret: SecretString,
    ) -> Result<Option<SecretString>, LoginError> {
        let previous = self
            .vault_get(CLIENT_SECRET_KEY)
            .await
            .map_err(LoginError::Vault)?;
        self.save_client_secret(secret).await?;
        Ok(previous)
    }

    /// Remet le secret rendu par [`Self::swap_client_secret`] ; `None` :
    /// retire l'entrée.
    ///
    /// # Errors
    /// [`LoginError::Vault`].
    pub async fn restore_client_secret(
        &self,
        previous: Option<SecretString>,
    ) -> Result<(), LoginError> {
        match previous {
            Some(secret) => self.save_client_secret(secret).await,
            None => self.vault.delete(CLIENT_SECRET_KEY).await.map_err(|e| {
                self.vault_failed(&e);
                LoginError::Vault(e)
            }),
        }
    }

    /// Commence une connexion : PKCE, `state`, écoute de bouclage ; s'il y
    /// a un jeton au coffre (reconnexion), révocation de ce jeton et
    /// suppression de l'entrée, état `disconnected` (EXF-AUTH-014) ; enfin
    /// l'URL d'autorisation à ouvrir dans le navigateur du système.
    ///
    /// # Errors
    /// Coffre indisponible (`VAULT_UNAVAILABLE`, `VAULT_LOCKED`), client
    /// non configuré (`NOT_CONFIGURED`), écoute impossible.
    pub async fn begin_login(self: &Arc<Self>) -> Result<PendingLogin, LoginError> {
        if let AuthState::VaultUnavailable(_) = self.state() {
            // Nouvelle sonde : le composant a pu être installé ou déverrouillé.
            self.vault.probe().await.map_err(|e| {
                self.vault_failed(&e);
                LoginError::Vault(e)
            })?;
            let fresh = probe_state(&self.vault, &self.settings).await;
            self.set_state(fresh)
                .map_err(LoginError::IllegalTransition)?;
        }
        if self.settings.client_id.is_empty() {
            return Err(LoginError::NotConfigured);
        }
        let client_secret = self
            .vault_get(CLIENT_SECRET_KEY)
            .await?
            .ok_or(LoginError::NotConfigured)?;
        let pkce = Pkce::generate()?;
        let state = generate_state()?;
        let expected: ExpectedState = Arc::new(Mutex::new(Some(state.clone())));
        let listener = callback::bind(expected.clone()).await?;
        // Après les préparatifs locaux (qui peuvent échouer sans rien
        // détruire), avant que l'URL d'autorisation ne soit rendue.
        let warnings: Vec<LoginWarning> = self.revoke_previous().await?.into_iter().collect();
        let redirect_uri = format!(
            "http://127.0.0.1:{}{}",
            listener.port,
            callback::CALLBACK_PATH
        );
        let scope = self.settings.scopes.requested().join(" ");
        let url = self.http.authorization_url(
            &self.settings.client_id,
            &redirect_uri,
            &scope,
            &state,
            &pkce.challenge,
        );
        let (paste_tx, paste_rx) = mpsc::channel(4);
        tracing::info!(
            op = "login_start",
            port = listener.port,
            "connexion commencée"
        );
        Ok(PendingLogin {
            svc: self.clone(),
            url,
            redirect_uri,
            listener,
            expected,
            verifier: pkce.verifier,
            client_secret,
            paste_tx,
            paste_rx,
            warnings,
        })
    }

    /// Reconnexion (EXF-AUTH-014) : révoque l'ancien jeton de
    /// rafraîchissement **avant** la nouvelle autorisation et retire
    /// l'entrée du coffre ; l'état devient `disconnected` (03 §3.1).
    ///
    /// Constaté le 2026-12-11 (CONNAISSANCES) : chez Google, révoquer un
    /// jeton révoque toute l'autorisation du couple client et compte, y
    /// compris les jetons émis après lui. Révoquer l'ancien jeton après en
    /// avoir obtenu un nouveau tuerait donc le nouveau.
    ///
    /// Révocation en échec : avertissement `REVOKE_FAILED`, la connexion
    /// continue (aucune révocation après coup).
    ///
    /// # Errors
    /// [`LoginError::Vault`] (coffre illisible ou impossible à modifier),
    /// [`LoginError::IllegalTransition`].
    async fn revoke_previous(&self) -> Result<Option<LoginWarning>, LoginError> {
        // Verrou du cache : aucun rafraîchissement concurrent avec l'ancien
        // jeton pendant sa révocation.
        let mut cache = self.cache.lock().await;
        let Some(old) = self.vault_get(REFRESH_TOKEN_KEY).await? else {
            return Ok(None);
        };
        *cache = None;
        let warning = match self.http.revoke(&old).await {
            Ok(()) => {
                tracing::info!(
                    op = "login_revoke_previous",
                    "ancien jeton révoqué avant la nouvelle autorisation"
                );
                None
            }
            Err(cause) => {
                tracing::warn!(
                    op = "login_revoke_previous",
                    cause = cause.as_str(),
                    "ancien jeton non révoqué (REVOKE_FAILED) : connexion poursuivie"
                );
                Some(LoginWarning::PreviousTokenNotRevoked(cause))
            }
        };
        self.vault.delete(REFRESH_TOKEN_KEY).await.map_err(|e| {
            self.vault_failed(&e);
            LoginError::Vault(e)
        })?;
        *self
            .refresh_expires_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.set_state(AuthState::Disconnected)
            .map_err(LoginError::IllegalTransition)?;
        Ok(warning)
    }

    /// Termine une connexion : échange du code, vérification des scopes,
    /// coffre. L'ancien jeton a déjà été révoqué par
    /// [`Self::revoke_previous`] ; les seules révocations faites ici visent
    /// le jeton qui vient d'être obtenu, en cas d'échec (chez Google, elles
    /// détruisent toute l'autorisation, dont aucun autre jeton n'est alors
    /// au coffre).
    async fn complete_login(
        &self,
        code: SecretString,
        verifier: &SecretString,
        client_secret: &SecretString,
        redirect_uri: &str,
        warnings: Vec<LoginWarning>,
    ) -> Result<LoginOutcome, LoginError> {
        let grant = self
            .http
            .exchange(
                &self.settings.client_id,
                client_secret,
                &code,
                verifier,
                redirect_uri,
            )
            .await?;
        let Some(refresh) = grant.refresh.clone() else {
            self.revoke_quietly(
                &grant.access.0,
                "jeton d'accès sans jeton de rafraîchissement",
            )
            .await;
            return Err(LoginError::Protocol(
                "refresh_token absent de la réponse à l'échange du code".to_owned(),
            ));
        };
        let wanted = self.settings.scopes.colab_scope();
        let granted: Vec<String> = grant
            .scope
            .as_deref()
            .unwrap_or_default()
            .split(' ')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if !granted.iter().any(|s| s == wanted) {
            tracing::error!(
                op = "login_scopes",
                missing = wanted,
                "scope Colab non accordé : jeton révoqué"
            );
            self.revoke_quietly(&refresh, "scope Colab non accordé")
                .await;
            return Err(LoginError::ScopeDenied {
                missing: wanted.to_owned(),
            });
        }
        if let Err(e) = self.vault.put(REFRESH_TOKEN_KEY, refresh.clone()).await {
            // Jeton impossible à conserver : révoqué pour ne pas laisser un
            // jeton vivant sans propriétaire (limite de 100 jetons).
            self.vault_failed(&e);
            self.revoke_quietly(&refresh, "coffre impossible à écrire")
                .await;
            return Err(LoginError::Vault(e));
        }
        let expires_at = self.store_grant(&grant).await;
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = Some(Session {
            email: grant.account_email.clone(),
            login_at: self.clock.now(),
            scopes: granted.clone(),
        });
        self.set_state(AuthState::Connected)
            .map_err(LoginError::IllegalTransition)?;
        tracing::info!(
            op = "login_done",
            warnings = warnings.len(),
            "connexion réussie"
        );
        Ok(LoginOutcome {
            warnings,
            granted_scopes: granted,
            refresh_token_expires_at: expires_at,
        })
    }

    /// Révocation dont l'échec est journalisé (`WARN`) mais n'interrompt
    /// pas l'erreur principale déjà décidée.
    async fn revoke_quietly(&self, token: &SecretString, reason: &'static str) {
        if let Err(cause) = self.http.revoke(token).await {
            tracing::warn!(
                op = "oauth_revoke",
                reason,
                cause = cause.as_str(),
                "révocation impossible (REVOKE_FAILED)"
            );
        }
    }

    /// Met le jeton d'accès en mémoire et l'expiration du jeton de
    /// rafraîchissement à jour (CONNAISSANCES).
    async fn store_grant(&self, grant: &TokenGrant) -> Option<UtcDateTime> {
        let now = self.clock.now();
        *self.cache.lock().await = Some(Cached {
            token: grant.access.clone(),
            expiry: Countdown::new(self.clock.monotonic(), grant.expires_in),
        });
        self.update_refresh_expiry(now, grant)
    }

    fn update_refresh_expiry(&self, now: UtcDateTime, grant: &TokenGrant) -> Option<UtcDateTime> {
        let at = grant.refresh_expires_in.map(|d| now + d);
        let mut slot = self
            .refresh_expires_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if at.is_some() {
            *slot = at;
        }
        *slot
    }

    /// Rafraîchit le jeton d'accès ; appelé avec le verrou du cache tenu
    /// (un seul rafraîchissement à la fois).
    async fn refresh_locked(&self, cache: &mut Option<Cached>) -> Result<AccessToken, AuthError> {
        let secret = self
            .vault_get(CLIENT_SECRET_KEY)
            .await?
            .ok_or(AuthError::NotConfigured)?;
        let Some(mut token) = self.vault_get(REFRESH_TOKEN_KEY).await? else {
            *cache = None;
            return Err(if self.state() == AuthState::ReauthRequired {
                AuthError::ReauthRequired
            } else {
                AuthError::NotConnected
            });
        };
        let mut retried = false;
        loop {
            match self
                .http
                .refresh(&self.settings.client_id, &secret, &token)
                .await
            {
                Ok(grant) => {
                    let now = self.clock.now();
                    *cache = Some(Cached {
                        token: grant.access.clone(),
                        expiry: Countdown::new(self.clock.monotonic(), grant.expires_in),
                    });
                    self.update_refresh_expiry(now, &grant);
                    self.set_state(AuthState::Connected)
                        .map_err(AuthError::IllegalTransition)?;
                    return Ok(grant.access);
                }
                Err(TokenFailure::InvalidGrant) => {
                    *cache = None;
                    // A-04 : ne supprimer que le jeton qui a échoué.
                    let deleted = self
                        .vault
                        .delete_if_equals(REFRESH_TOKEN_KEY, token.clone())
                        .await
                        .inspect_err(|e| self.vault_failed(e))?;
                    if !deleted
                        && !retried
                        && let Some(newer) = self.vault_get(REFRESH_TOKEN_KEY).await?
                        && !same_secret(&newer, &token)
                    {
                        tracing::warn!(
                            op = "oauth_token_refresh",
                            "invalid_grant, mais un jeton plus récent est au coffre : nouvel essai"
                        );
                        token = newer;
                        retried = true;
                        continue;
                    }
                    self.set_state(AuthState::ReauthRequired)
                        .map_err(AuthError::IllegalTransition)?;
                    return Err(AuthError::ReauthRequired);
                }
                Err(TokenFailure::Unavailable { .. }) => return Err(AuthError::Unavailable),
                Err(TokenFailure::Rejected { error, .. }) => {
                    return Err(AuthError::Rejected(error));
                }
                Err(TokenFailure::Protocol(d)) => return Err(AuthError::Protocol(d)),
            }
        }
    }

    fn still_valid(&self, c: &Cached) -> bool {
        c.expiry.remaining(self.clock.monotonic()) >= REFRESH_MARGIN
    }

    /// Déconnexion : révocation du jeton de rafraîchissement, puis
    /// suppression de l'entrée du coffre, même si la révocation échoue
    /// (EXF-AUTH-013).
    ///
    /// # Errors
    /// [`LoginError::Vault`] si le coffre ne peut pas être lu ou modifié.
    pub async fn logout(&self) -> Result<LogoutReport, LoginError> {
        let mut cache = self.cache.lock().await;
        *cache = None;
        let token = self.vault_get(REFRESH_TOKEN_KEY).await?;
        let report = match token {
            None => LogoutReport {
                revoked: false,
                failure: None,
            },
            Some(t) => match self.http.revoke(&t).await {
                Ok(()) => LogoutReport {
                    revoked: true,
                    failure: None,
                },
                Err(cause) => {
                    tracing::warn!(
                        op = "logout",
                        cause = cause.as_str(),
                        "révocation en échec (REVOKE_FAILED) : suppression locale faite quand même"
                    );
                    LogoutReport {
                        revoked: false,
                        failure: Some(cause),
                    }
                }
            },
        };
        self.vault.delete(REFRESH_TOKEN_KEY).await.map_err(|e| {
            self.vault_failed(&e);
            LoginError::Vault(e)
        })?;
        *self
            .refresh_expires_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = None;
        // Sans client OAuth configuré, l'état reste `not_configured`
        // (`disconnected` suppose un client configuré, 03 §3.1).
        let target = if self.settings.client_id.is_empty() {
            AuthState::NotConfigured
        } else {
            AuthState::Disconnected
        };
        self.set_state(target)
            .map_err(LoginError::IllegalTransition)?;
        Ok(report)
    }
}

#[async_trait]
impl TokenProvider for AuthService {
    async fn access_token(&self) -> Result<AccessToken, AuthError> {
        let mut cache = self.cache.lock().await;
        if let Some(c) = cache.as_ref().filter(|c| self.still_valid(c)) {
            return Ok(c.token.clone());
        }
        self.refresh_locked(&mut cache).await
    }

    async fn refresh_after_rejection(
        &self,
        rejected: &AccessToken,
    ) -> Result<AccessToken, AuthError> {
        let mut cache = self.cache.lock().await;
        if let Some(c) = cache
            .as_ref()
            .filter(|c| !same_secret(&c.token.0, &rejected.0) && self.still_valid(c))
        {
            // Jeton déjà remplacé par un rafraîchissement concurrent.
            return Ok(c.token.clone());
        }
        self.refresh_locked(&mut cache).await
    }
}

/// Connexion en cours ; l'écoute est fermée à la libération (annulation).
pub struct PendingLogin {
    svc: Arc<AuthService>,
    url: String,
    redirect_uri: String,
    listener: Listener,
    expected: ExpectedState,
    verifier: SecretString,
    client_secret: SecretString,
    paste_tx: mpsc::Sender<String>,
    paste_rx: mpsc::Receiver<String>,
    /// Avertissements de [`AuthService::revoke_previous`].
    warnings: Vec<LoginWarning>,
}

impl std::fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLogin")
            .field("port", &self.listener.port)
            .finish_non_exhaustive()
    }
}

/// Envoi du texte collé par l'utilisateur (repli manuel, EXF-AUTH-006).
#[derive(Clone)]
pub struct PasteHandle(mpsc::Sender<String>);

impl std::fmt::Debug for PasteHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PasteHandle")
    }
}

impl PasteHandle {
    /// Transmet le texte collé à la connexion en cours. Un texte qui n'est
    /// ni une URL de retour ni un code est refusé tout de suite, sans effet.
    ///
    /// # Errors
    /// [`LoginError::PasteInvalid`], ou [`LoginError::Finished`] si la
    /// connexion est terminée.
    pub async fn submit(&self, text: String) -> Result<(), LoginError> {
        if parse_pasted(&text) == Pasted::Invalid {
            return Err(LoginError::PasteInvalid);
        }
        self.0.send(text).await.map_err(|_| LoginError::Finished)
    }
}

/// Ce qu'a donné l'attente.
enum Received {
    Code {
        code: SecretString,
        state_verified: bool,
    },
}

impl PendingLogin {
    /// URL d'autorisation à ouvrir dans le navigateur du système
    /// (EXF-AUTH-005) ; contient le `state` : jamais journalisée.
    #[must_use]
    pub fn authorization_url(&self) -> &str {
        &self.url
    }

    /// `http://127.0.0.1:<port>/callback`.
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Port de l'écoute de bouclage.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.listener.port
    }

    /// Poignée du repli manuel (champ de collage).
    #[must_use]
    pub fn paste_handle(&self) -> PasteHandle {
        PasteHandle(self.paste_tx.clone())
    }

    async fn wait(&mut self) -> Result<Received, LoginError> {
        let clock = self.svc.clock.clone();
        let start = clock.monotonic().since_origin();
        let limit = self.svc.settings.login_timeout;
        loop {
            let elapsed = clock.monotonic().since_origin().saturating_sub(start);
            let Some(remaining) = limit.checked_sub(elapsed).filter(|r| !r.is_zero()) else {
                tracing::warn!(
                    op = "login_wait",
                    "aucune réponse de Google en 5 min (LOGIN_TIMEOUT)"
                );
                return Err(LoginError::Timeout);
            };
            tokio::select! {
                cb = self.listener.results.recv() => match cb {
                    Some(Callback::Code(code)) => return Ok(Received::Code { code, state_verified: true }),
                    Some(Callback::Error(e)) => {
                        tracing::warn!(op = "login_wait", oauth_error = e.as_str(), "Google a refusé la connexion");
                        return Err(LoginError::Denied(e));
                    }
                    None => return Err(LoginError::Listener("écoute arrêtée".to_owned())),
                },
                pasted = self.paste_rx.recv() => {
                    if let Some(text) = pasted {
                        return self.pasted(&text);
                    }
                }
                () = tokio::time::sleep(remaining.min(LOGIN_CLOCK_POLL)) => {}
            }
        }
    }

    fn pasted(&self, text: &str) -> Result<Received, LoginError> {
        match parse_pasted(text) {
            Pasted::Callback { code, error, state } => {
                if !callback::consume_state(&self.expected, state.as_deref()) {
                    tracing::warn!(op = "login_paste", "URL collée au state invalide : refusée");
                    return Err(LoginError::StateMismatch);
                }
                match (code, error) {
                    (Some(c), _) => Ok(Received::Code {
                        code: SecretString::new(c),
                        state_verified: true,
                    }),
                    (None, Some(e)) => Err(LoginError::Denied(sanitize_oauth_error(&e))),
                    (None, None) => Err(LoginError::PasteInvalid),
                }
            }
            Pasted::CodeOnly(c) => {
                tracing::warn!(
                    op = "login_paste",
                    "code collé seul : state non vérifié (protection par PKCE)"
                );
                Ok(Received::Code {
                    code: SecretString::new(c),
                    state_verified: false,
                })
            }
            Pasted::Invalid => Err(LoginError::PasteInvalid),
        }
    }

    /// Attend le callback (ou le texte collé) au plus 5 min, ferme
    /// l'écoute, puis termine la connexion.
    ///
    /// # Errors
    /// Voir [`LoginError`] ; l'état reste celui laissé par
    /// [`AuthService::begin_login`] (`disconnected` après la révocation
    /// préalable d'une reconnexion, sinon l'état d'avant la connexion).
    pub async fn finish(mut self) -> Result<LoginOutcome, LoginError> {
        let received = self.wait().await;
        self.complete(received).await
    }

    /// Comme [`Self::finish`], mais `cancel` interrompt l'**attente** du
    /// callback (écoute fermée, rien d'écrit : `None`). Une fois le code
    /// reçu, l'échange et l'écriture au coffre vont jusqu'au bout : jamais
    /// de jeton à moitié écrit ; à l'appelant de défaire une connexion
    /// annulée trop tard (application, `auth_cancel_login`).
    ///
    /// # Errors
    /// Voir [`Self::finish`].
    pub async fn finish_unless<C>(mut self, cancel: C) -> Option<Result<LoginOutcome, LoginError>>
    where
        C: std::future::Future<Output = ()>,
    {
        let received = tokio::select! {
            r = self.wait() => r,
            () = cancel => {
                tracing::info!(op = "login_wait", "connexion annulée pendant l'attente");
                return None;
            }
        };
        Some(self.complete(received).await)
    }

    async fn complete(
        self,
        received: Result<Received, LoginError>,
    ) -> Result<LoginOutcome, LoginError> {
        let Self {
            svc,
            redirect_uri,
            listener,
            verifier,
            client_secret,
            mut warnings,
            ..
        } = self;
        // Fermeture de l'écoute avant tout appel réseau (EXF-AUTH-003).
        drop(listener);
        let Received::Code {
            code,
            state_verified,
        } = received?;
        if !state_verified {
            warnings.push(LoginWarning::StateNotVerified);
        }
        svc.complete_login(code, &verifier, &client_secret, &redirect_uri, warnings)
            .await
    }
}
