//! Faux serveur OAuth de Google (04 §8, 12 §1) sur `127.0.0.1`, port
//! éphémère : autorisation, point de jeton et révocation.
//!
//! Comportements reproduits (doc Google « OAuth 2.0 for iOS & Desktop
//! Apps » et constats de `colab-dashboard/CONNAISSANCES.md`) :
//! - autorisation : contrôle des paramètres de 05 §4, puis redirection 302
//!   vers `redirect_uri` avec `code` et `state` (ou `error=access_denied`) ;
//!   un compte non testeur reçoit **403 sans redirection** (CONNAISSANCES) ;
//! - jeton : `client_secret` **exigé** (`400 invalid_request:
//!   client_secret is missing.`, CONNAISSANCES, contraire à la doc) ;
//!   PKCE `S256` vérifié ; code à usage unique ; `refresh_token_expires_in`
//!   présent (604799 s, CONNAISSANCES) ; au rafraîchissement, **pas** de
//!   nouveau `refresh_token` (CONNAISSANCES) ;
//! - révocation : `token` dans le corps (RFC 7009), 200 ou 400 `invalid_token` ;
//!   révoquer un jeton (de rafraîchissement ou d'accès) révoque **toute
//!   l'autorisation** du couple client et compte : tous les jetons émis,
//!   y compris ceux émis **après** le jeton visé, deviennent invalides
//!   (constaté le 2026-12-11, CONNAISSANCES ; le faux n'a qu'un client et
//!   qu'un compte, donc tous ses jetons).
//!
//! Pannes programmables : `invalid_grant`, 5xx, lenteur, scopes partiels,
//! échec de la révocation (5xx ou connexion coupée).
//!
//! Jetons factices **reconnaissables** (`ya29.fake-access-…`,
//! `1//fake-refresh-…`, `4/fake-code-…`) : les tests ENF-SEC-001 et
//! ENF-AUTH-001 les cherchent dans les journaux et sur le disque.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue, LOCATION};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// `client_id` du faux client « Desktop ».
pub const FAKE_CLIENT_ID: &str = "fake-desktop-client.apps.googleusercontent.com";
/// Secret du faux client (forme `GOCSPX-…` des vrais secrets).
pub const FAKE_CLIENT_SECRET: &str = "GOCSPX-fake-client-secret-0001";
/// Durée de vie annoncée des jetons d'accès (Google : 3599 s).
pub const ACCESS_TOKEN_LIFETIME_S: u64 = 3599;
/// `refresh_token_expires_in` observé en « Testing » (CONNAISSANCES).
pub const REFRESH_TOKEN_EXPIRES_IN_S: u64 = 604_799;

/// Adresse du faux compte (ENF-PRIV-007) : reconnaissable, domaine réservé
/// `.test` (RFC 2606), aucune donnée réelle (ENF-PRIV-006).
pub const FAKE_ACCOUNT_EMAIL: &str = "compte.reconnaissable.collabview@exemple.test";

/// `id_token` (OpenID Connect) du faux compte : JWT non signé dont la charge
/// utile porte [`FAKE_ACCOUNT_EMAIL`]. Rendu à l'échange du code quand le
/// scope demandé contient `openid` (05 §4 : `id_token` dans la réponse).
#[must_use]
pub fn fake_id_token() -> String {
    let b64 = |v: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.as_bytes());
    let header = b64(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = b64(&format!(
        r#"{{"iss":"https://accounts.google.com","aud":"{FAKE_CLIENT_ID}","sub":"100000000000000000001","email":"{FAKE_ACCOUNT_EMAIL}","email_verified":true}}"#
    ));
    format!("{header}.{payload}.")
}

/// Réponse de la page d'autorisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizeMode {
    /// Consentement donné : 302 vers `redirect_uri?code=…&state=…`.
    Grant,
    /// Consentement refusé : 302 vers `redirect_uri?error=<code>&state=…`.
    RedirectError(String),
    /// Compte absent des utilisateurs test : 403 `access_denied`, **sans
    /// redirection** (CONNAISSANCES).
    DenyWithoutRedirect,
}

/// Panne programmée du point de jeton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenFault {
    /// 400 `invalid_grant`.
    InvalidGrant,
    /// Réponse 5xx.
    Server(u16),
    /// Réponse normale après ce délai (lenteur).
    Delay(Duration),
}

/// Panne programmée du point de révocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeFault {
    /// Réponse 5xx.
    Server(u16),
    /// Connexion fermée sans réponse (erreur réseau).
    CloseConnection,
    /// Révocation **traitée** aussitôt par le serveur, mais réponse
    /// envoyée après ce délai (le client peut abandonner avant).
    SlowResponse(Duration),
}

/// Point d'accès appelé, dans l'ordre de réception (voir
/// [`FakeOAuth::calls`]) : permet de vérifier l'ordre révocation,
/// autorisation, échange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthCall {
    /// `GET /auth`.
    Authorize,
    /// `POST /token`, avec son `grant_type`.
    Token(String),
    /// `POST /revoke` (pannes programmées comprises).
    Revoke,
}

/// Une requête reçue sur le point de jeton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenRequest {
    /// `grant_type`.
    pub grant_type: String,
    /// Champs du formulaire (valeurs secrètes comprises : données de test).
    pub form: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct IssuedCode {
    challenge: String,
    redirect_uri: String,
    scope: String,
    used: bool,
}

#[derive(Debug, Default)]
struct State {
    mode: Option<AuthorizeMode>,
    granted_scope: Option<String>,
    codes: BTreeMap<String, IssuedCode>,
    /// Jeton de rafraîchissement → scope accordé.
    refresh_tokens: BTreeMap<String, String>,
    access_tokens: BTreeSet<String>,
    revoked: Vec<String>,
    /// Jetons invalidés par une révocation (le jeton visé et tous les
    /// autres de l'autorisation) : gardés pour [`FakeOAuth::secrets_seen`].
    invalidated: BTreeSet<String>,
    calls: Vec<OAuthCall>,
    token_faults: VecDeque<TokenFault>,
    revoke_faults: VecDeque<RevokeFault>,
    token_requests: Vec<TokenRequest>,
    authorize_requests: Vec<BTreeMap<String, String>>,
    revoke_requests: usize,
    violations: Vec<String>,
    next: u64,
    /// `refresh_token_expires_in` rendu au rafraîchissement : `None` =
    /// valeur observée ([`REFRESH_TOKEN_EXPIRES_IN_S`]) ; `Some(None)` =
    /// champ absent.
    refresh_expires_in: Option<Option<u64>>,
}

type Shared = Arc<Mutex<State>>;
type Resp = Response<Full<Bytes>>;

fn lock(s: &Shared) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fermeture volontaire de la connexion (panne scriptée).
#[derive(Debug)]
struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connexion fermée par le faux OAuth")
    }
}

impl std::error::Error for Closed {}

/// Faux serveur OAuth démarré ; arrêté à la libération.
#[derive(Debug)]
pub struct FakeOAuth {
    addr: SocketAddr,
    state: Shared,
    task: JoinHandle<()>,
}

impl Drop for FakeOAuth {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeOAuth {
    /// Démarre le faux serveur (consentement accordé par défaut).
    ///
    /// # Panics
    /// Si le port local ne peut pas être ouvert (environnement de test cassé).
    pub async fn start() -> Self {
        let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(l) => l,
            Err(e) => panic!("faux OAuth : écoute impossible sur 127.0.0.1 : {e}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => panic!("faux OAuth : adresse locale illisible : {e}"),
        };
        let state: Shared = Arc::new(Mutex::new(State {
            next: 1,
            ..State::default()
        }));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let stream = match listener.accept().await {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        tracing::error!(error = %e, "faux OAuth : accept a échoué");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let st = shared.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req| handle(st.clone(), req));
                    // Une connexion fermée par une panne scriptée est voulue.
                    if let Err(e) = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await
                    {
                        drop(e);
                    }
                });
            }
        });
        Self { addr, state, task }
    }

    /// `http://127.0.0.1:<port>` : base des trois points d'accès
    /// (`/auth`, `/token`, `/revoke`).
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Réponse de la page d'autorisation.
    pub fn set_authorize_mode(&self, mode: AuthorizeMode) {
        lock(&self.state).mode = Some(mode);
    }

    /// Scope rendu par le point de jeton à l'échange du code (consentement
    /// granulaire : l'utilisateur a pu décocher un scope). `None` : le
    /// scope demandé.
    pub fn set_granted_scope(&self, scope: Option<&str>) {
        lock(&self.state).granted_scope = scope.map(str::to_owned);
    }

    /// Programme `times` pannes du point de jeton.
    pub fn fail_token(&self, fault: TokenFault, times: usize) {
        let mut s = lock(&self.state);
        for _ in 0..times {
            s.token_faults.push_back(fault.clone());
        }
    }

    /// Programme `times` pannes du point de révocation.
    pub fn fail_revoke(&self, fault: RevokeFault, times: usize) {
        let mut s = lock(&self.state);
        for _ in 0..times {
            s.revoke_faults.push_back(fault);
        }
    }

    /// `refresh_token_expires_in` des réponses de rafraîchissement
    /// suivantes ; `None` : champ absent (échéance « inconnue »,
    /// EXF-AUTH-017).
    pub fn set_refresh_token_expires_in(&self, seconds: Option<u64>) {
        lock(&self.state).refresh_expires_in = Some(seconds);
    }

    /// Déclare un jeton de rafraîchissement valide (ex. reçu lors d'une
    /// session précédente, déjà dans le coffre).
    pub fn register_refresh_token(&self, token: &str, scope: &str) {
        lock(&self.state)
            .refresh_tokens
            .insert(token.to_owned(), scope.to_owned());
    }

    /// Invalide un jeton de rafraîchissement côté serveur : le prochain
    /// rafraîchissement reçoit `invalid_grant`.
    pub fn invalidate_refresh_token(&self, token: &str) {
        lock(&self.state).refresh_tokens.remove(token);
    }

    /// Requêtes reçues sur le point de jeton, dans l'ordre.
    #[must_use]
    pub fn token_requests(&self) -> Vec<TokenRequest> {
        lock(&self.state).token_requests.clone()
    }

    /// Nombre de rafraîchissements (`grant_type=refresh_token`) reçus.
    #[must_use]
    pub fn refresh_calls(&self) -> usize {
        lock(&self.state)
            .token_requests
            .iter()
            .filter(|r| r.grant_type == "refresh_token")
            .count()
    }

    /// Paramètres des requêtes d'autorisation reçues.
    #[must_use]
    pub fn authorize_requests(&self) -> Vec<BTreeMap<String, String>> {
        lock(&self.state).authorize_requests.clone()
    }

    /// Points d'accès appelés, dans l'ordre de réception.
    #[must_use]
    pub fn calls(&self) -> Vec<OAuthCall> {
        lock(&self.state).calls.clone()
    }

    /// Jetons visés par une révocation réussie, dans l'ordre (les autres
    /// jetons invalidés par la même révocation n'y figurent pas).
    #[must_use]
    pub fn revoked(&self) -> Vec<String> {
        lock(&self.state).revoked.clone()
    }

    /// Nombre d'appels au point de révocation (échecs compris).
    #[must_use]
    pub fn revoke_calls(&self) -> usize {
        lock(&self.state).revoke_requests
    }

    /// Jetons de rafraîchissement encore valides.
    #[must_use]
    pub fn live_refresh_tokens(&self) -> Vec<String> {
        lock(&self.state).refresh_tokens.keys().cloned().collect()
    }

    /// Toutes les valeurs secrètes émises ou reçues (jetons, codes,
    /// vérificateurs, secret client) : les tests ENF-SEC-001 et
    /// ENF-AUTH-001 vérifient qu'aucune n'apparaît dans les journaux ni
    /// sur le disque.
    #[must_use]
    pub fn secrets_seen(&self) -> Vec<String> {
        let s = lock(&self.state);
        let mut out: BTreeSet<String> = BTreeSet::new();
        out.insert(FAKE_CLIENT_SECRET.to_owned());
        out.extend(s.codes.keys().cloned());
        out.extend(s.refresh_tokens.keys().cloned());
        out.extend(s.access_tokens.iter().cloned());
        out.extend(s.revoked.iter().cloned());
        out.extend(s.invalidated.iter().cloned());
        for r in &s.token_requests {
            for key in ["code", "code_verifier", "refresh_token", "client_secret"] {
                if let Some(v) = r.form.get(key) {
                    out.insert(v.clone());
                }
            }
        }
        out.into_iter().filter(|v| !v.is_empty()).collect()
    }

    /// Écarts relevés (requête non conforme à 05 §4 ou au protocole).
    #[must_use]
    pub fn take_violations(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.state).violations)
    }
}

fn response(status: u16, content_type: Option<&'static str>, body: Vec<u8>) -> Resp {
    let mut r = Response::new(Full::new(Bytes::from(body)));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if let Some(ct) = content_type {
        r.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    r
}

fn json_response(status: u16, v: &Value) -> Resp {
    response(
        status,
        Some("application/json; charset=utf-8"),
        v.to_string().into_bytes(),
    )
}

/// Corps d'erreur du point de jeton (RFC 6749 §5.2).
fn oauth_error(status: u16, error: &str, description: &str) -> Resp {
    json_response(
        status,
        &json!({"error": error, "error_description": description}),
    )
}

fn parse_form(raw: &[u8]) -> BTreeMap<String, String> {
    form_urlencoded::parse(raw).into_owned().collect()
}

fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn next_id(s: &mut State) -> u64 {
    let n = s.next;
    s.next += 1;
    n
}

async fn handle(state: Shared, req: Request<Incoming>) -> Result<Resp, Closed> {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let content_type = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = match req.into_body().collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return Err(Closed),
    };
    match (method, path.as_str()) {
        (Method::GET, "/auth") => Ok(authorize(&state, &query)),
        (Method::POST, "/token") => {
            if !content_type.starts_with("application/x-www-form-urlencoded") {
                lock(&state)
                    .violations
                    .push(format!("/token : Content-Type {content_type:?}"));
            }
            token(&state, &body).await
        }
        (Method::POST, "/revoke") => {
            let (resp, delay) = revoke(&state, &body)?;
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            Ok(resp)
        }
        (m, p) => {
            lock(&state)
                .violations
                .push(format!("requête inattendue {m} {p}"));
            Ok(response(404, None, Vec::new()))
        }
    }
}

/// Paramètres exigés par 05 §4 et leur valeur fixe éventuelle.
const AUTHORIZE_FIXED: &[(&str, Option<&str>)] = &[
    ("response_type", Some("code")),
    ("client_id", Some(FAKE_CLIENT_ID)),
    ("redirect_uri", None),
    ("scope", None),
    ("state", None),
    ("code_challenge", None),
    ("code_challenge_method", Some("S256")),
    ("access_type", Some("offline")),
    ("prompt", Some("consent")),
];

fn authorize(state: &Shared, query: &str) -> Resp {
    let params: BTreeMap<String, String> = parse_form(query.as_bytes());
    let mut s = lock(state);
    s.calls.push(OAuthCall::Authorize);
    s.authorize_requests.push(params.clone());
    for (name, fixed) in AUTHORIZE_FIXED {
        match (params.get(*name), fixed) {
            (None, _) => s
                .violations
                .push(format!("/auth : paramètre {name} absent")),
            (Some(v), Some(f)) if v != f => s
                .violations
                .push(format!("/auth : {name}={v:?}, attendu {f:?}")),
            _ => {}
        }
    }
    let redirect = params.get("redirect_uri").cloned().unwrap_or_default();
    let loopback_callback =
        redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback");
    if !loopback_callback {
        s.violations
            .push(format!("/auth : redirect_uri non conforme {redirect:?}"));
        return oauth_error(400, "invalid_request", "redirect_uri");
    }
    let challenge = params.get("code_challenge").cloned().unwrap_or_default();
    if challenge.len() != 43 {
        s.violations.push(format!(
            "/auth : code_challenge de {} caractères",
            challenge.len()
        ));
    }
    let state_param = params.get("state").cloned().unwrap_or_default();
    let mode = s.mode.clone().unwrap_or(AuthorizeMode::Grant);
    let location = match mode {
        AuthorizeMode::DenyWithoutRedirect => {
            return response(
                403,
                Some("text/html; charset=utf-8"),
                b"<html><body>Erreur 403 : access_denied</body></html>".to_vec(),
            );
        }
        AuthorizeMode::RedirectError(code) => {
            let q = form_urlencoded::Serializer::new(String::new())
                .append_pair("error", &code)
                .append_pair("state", &state_param)
                .finish();
            format!("{redirect}?{q}")
        }
        AuthorizeMode::Grant => {
            let n = next_id(&mut s);
            let code = format!("4/fake-code-{n:04}-0AQSTgQ");
            s.codes.insert(
                code.clone(),
                IssuedCode {
                    challenge,
                    redirect_uri: redirect.clone(),
                    scope: params.get("scope").cloned().unwrap_or_default(),
                    used: false,
                },
            );
            let q = form_urlencoded::Serializer::new(String::new())
                .append_pair("state", &state_param)
                .append_pair("code", &code)
                .append_pair("scope", params.get("scope").map_or("", String::as_str))
                .finish();
            format!("{redirect}?{q}")
        }
    };
    let mut r = response(302, None, Vec::new());
    match HeaderValue::from_str(&location) {
        Ok(v) => {
            r.headers_mut().insert(LOCATION, v);
            r
        }
        Err(_) => response(500, None, Vec::new()),
    }
}

async fn token(state: &Shared, body: &[u8]) -> Result<Resp, Closed> {
    let form = parse_form(body);
    let grant_type = form.get("grant_type").cloned().unwrap_or_default();
    let fault = {
        let mut s = lock(state);
        s.calls.push(OAuthCall::Token(grant_type.clone()));
        s.token_requests.push(TokenRequest {
            grant_type: grant_type.clone(),
            form: form.clone(),
        });
        s.token_faults.pop_front()
    };
    match fault {
        Some(TokenFault::InvalidGrant) => {
            return Ok(oauth_error(400, "invalid_grant", "Bad Request"));
        }
        Some(TokenFault::Server(status)) => {
            return Ok(response(
                status,
                Some("text/html"),
                b"<html>erreur</html>".to_vec(),
            ));
        }
        Some(TokenFault::Delay(d)) => tokio::time::sleep(d).await,
        None => {}
    }
    // Constat réel : le secret client est exigé, même avec PKCE.
    let Some(secret) = form.get("client_secret") else {
        return Ok(oauth_error(
            400,
            "invalid_request",
            "client_secret is missing.",
        ));
    };
    if form.get("client_id").map(String::as_str) != Some(FAKE_CLIENT_ID)
        || secret != FAKE_CLIENT_SECRET
    {
        return Ok(oauth_error(401, "invalid_client", "Unauthorized"));
    }
    let mut s = lock(state);
    match grant_type.as_str() {
        "authorization_code" => Ok(exchange(&mut s, &form)),
        "refresh_token" => Ok(refresh(&mut s, &form)),
        other => {
            s.violations.push(format!("/token : grant_type {other:?}"));
            Ok(oauth_error(
                400,
                "unsupported_grant_type",
                "Invalid grant_type",
            ))
        }
    }
}

fn exchange(s: &mut State, form: &BTreeMap<String, String>) -> Resp {
    let code = form.get("code").cloned().unwrap_or_default();
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    if !(43..=128).contains(&verifier.len()) {
        s.violations.push(format!(
            "/token : code_verifier de {} caractères",
            verifier.len()
        ));
    }
    let Some(issued) = s.codes.get(&code).cloned() else {
        return oauth_error(400, "invalid_grant", "Malformed auth code.");
    };
    if issued.used {
        return oauth_error(400, "invalid_grant", "Bad Request");
    }
    if form.get("redirect_uri") != Some(&issued.redirect_uri) {
        s.violations
            .push("/token : redirect_uri différent de celui de /auth".to_owned());
        return oauth_error(400, "invalid_grant", "Bad Request");
    }
    if s256(&verifier) != issued.challenge {
        return oauth_error(400, "invalid_grant", "Invalid code verifier.");
    }
    if let Some(c) = s.codes.get_mut(&code) {
        c.used = true;
    }
    let n = next_id(s);
    let access = format!("{}{n:04}-a0ARrdaM", crate::fake::FAKE_OAUTH_ACCESS_PREFIX);
    let refresh = format!("1//fake-refresh-{n:04}-0gYbXk7Q");
    // Constaté le 2026-12-11 (vrai login) : Google rend `email` sous sa forme
    // longue `https://www.googleapis.com/auth/userinfo.email`.
    let scope = s.granted_scope.clone().unwrap_or_else(|| {
        issued
            .scope
            .split(' ')
            .map(|x| match x {
                "email" => "https://www.googleapis.com/auth/userinfo.email",
                other => other,
            })
            .collect::<Vec<_>>()
            .join(" ")
    });
    s.access_tokens.insert(access.clone());
    s.refresh_tokens.insert(refresh.clone(), scope.clone());
    let mut body = json!({
        "access_token": access,
        "expires_in": ACCESS_TOKEN_LIFETIME_S,
        "refresh_token": refresh,
        "scope": scope,
        "token_type": "Bearer",
        "refresh_token_expires_in": REFRESH_TOKEN_EXPIRES_IN_S,
    });
    if scope.split(' ').any(|x| x == "openid") {
        body["id_token"] = Value::String(fake_id_token());
    }
    json_response(200, &body)
}

fn refresh(s: &mut State, form: &BTreeMap<String, String>) -> Resp {
    let token = form.get("refresh_token").cloned().unwrap_or_default();
    let Some(scope) = s.refresh_tokens.get(&token).cloned() else {
        return oauth_error(400, "invalid_grant", "Token has been expired or revoked.");
    };
    let n = next_id(s);
    let access = format!("{}{n:04}-a0ARrdaM", crate::fake::FAKE_OAUTH_ACCESS_PREFIX);
    s.access_tokens.insert(access.clone());
    // Constat réel : pas de nouveau refresh_token au rafraîchissement.
    let mut body = json!({
        "access_token": access,
        "expires_in": ACCESS_TOKEN_LIFETIME_S,
        "scope": scope,
        "token_type": "Bearer",
    });
    if let Some(seconds) = s
        .refresh_expires_in
        .unwrap_or(Some(REFRESH_TOKEN_EXPIRES_IN_S))
    {
        body["refresh_token_expires_in"] = json!(seconds);
    }
    json_response(200, &body)
}

/// Rend la réponse et, pour [`RevokeFault::SlowResponse`], le délai à
/// attendre avant de l'envoyer (verrou relâché).
fn revoke(state: &Shared, body: &[u8]) -> Result<(Resp, Option<Duration>), Closed> {
    let form = parse_form(body);
    let mut s = lock(state);
    s.calls.push(OAuthCall::Revoke);
    s.revoke_requests += 1;
    let delay = match s.revoke_faults.pop_front() {
        Some(RevokeFault::Server(status)) => {
            return Ok((
                response(status, Some("text/html"), b"<html>erreur</html>".to_vec()),
                None,
            ));
        }
        Some(RevokeFault::CloseConnection) => return Err(Closed),
        Some(RevokeFault::SlowResponse(d)) => Some(d),
        None => None,
    };
    let token = form.get("token").cloned().unwrap_or_default();
    let known = s.refresh_tokens.contains_key(&token) || s.access_tokens.contains(&token);
    if known {
        // Constaté le 2026-12-11 (CONNAISSANCES) : la révocation porte sur
        // toute l'autorisation du couple client et compte, pas sur le seul
        // jeton visé.
        let refresh = std::mem::take(&mut s.refresh_tokens);
        let access = std::mem::take(&mut s.access_tokens);
        s.invalidated.extend(refresh.into_keys());
        s.invalidated.extend(access);
        s.revoked.push(token);
        Ok((json_response(200, &json!({})), delay))
    } else {
        Ok((oauth_error(400, "invalid_token", "Bad Request"), delay))
    }
}
