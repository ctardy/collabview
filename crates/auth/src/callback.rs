//! Écoute de bouclage du callback OAuth (EXF-AUTH-002 à 004, ENF-SEC-003).
//!
//! - `127.0.0.1` seulement, port attribué par l'OS (port 0) ;
//! - ne répond qu'à `GET /callback` ; tout autre chemin ou méthode reçoit
//!   404, sans effet ;
//! - `state` comparé en temps constant, à usage unique : un `state` faux
//!   reçoit 400 et l'écoute reste ouverte pour le bon ; le premier callback
//!   valide ferme l'écoute ;
//! - page de réponse statique : ni script, ni ressource externe (et
//!   `Content-Security-Policy: default-src 'none'`).
//!
//! L'écoute vit dans une tâche arrêtée par [`Listener`] à sa libération
//! (fin de la connexion, délai de 5 min ou annulation).

use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use collabview_core::SecretString;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;

use crate::error::{LoginError, sanitize_oauth_error};
use crate::pkce::state_matches;

/// Chemin du callback (05 §4).
pub(crate) const CALLBACK_PATH: &str = "/callback";

/// `state` attendu, partagé avec le repli manuel ; `None` une fois consommé.
pub(crate) type ExpectedState = Arc<Mutex<Option<SecretString>>>;

/// Consomme le `state` s'il correspond (usage unique, temps constant).
pub(crate) fn consume_state(expected: &ExpectedState, received: Option<&str>) -> bool {
    let mut slot = expected.lock().unwrap_or_else(PoisonError::into_inner);
    let ok = match (slot.as_ref(), received) {
        (Some(e), Some(r)) => state_matches(e, r),
        _ => false,
    };
    if ok {
        *slot = None;
    }
    ok
}

/// Résultat d'un callback valide.
pub(crate) enum Callback {
    /// Code d'autorisation.
    Code(SecretString),
    /// Erreur renvoyée par Google (ex. `access_denied`), déjà assainie.
    Error(String),
}

/// Écoute ouverte ; fermée à la libération.
pub(crate) struct Listener {
    pub port: u16,
    pub results: mpsc::Receiver<Callback>,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Resp = Response<Full<Bytes>>;

const PAGE_OK: &str = "<!DOCTYPE html><html lang=\"fr\"><head><meta charset=\"utf-8\"><title>collabview</title></head><body><p>Connexion reçue. Vous pouvez fermer cet onglet et revenir à collabview.</p></body></html>";
const PAGE_DENIED: &str = "<!DOCTYPE html><html lang=\"fr\"><head><meta charset=\"utf-8\"><title>collabview</title></head><body><p>Google a refusé la connexion. Revenez à collabview pour recommencer.</p></body></html>";
const PAGE_REFUSED: &str = "<!DOCTYPE html><html lang=\"fr\"><head><meta charset=\"utf-8\"><title>collabview</title></head><body><p>Requête refusée.</p></body></html>";

fn page(status: StatusCode, html: &'static str) -> Resp {
    let mut r = Response::new(Full::new(Bytes::from_static(html.as_bytes())));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'"),
    );
    r
}

fn not_found() -> Resp {
    let mut r = Response::new(Full::new(Bytes::new()));
    *r.status_mut() = StatusCode::NOT_FOUND;
    r
}

struct Shared {
    expected: ExpectedState,
    results: mpsc::Sender<Callback>,
    close: Notify,
}

fn handle(shared: &Shared, req: &Request<Incoming>) -> Resp {
    if req.method() != Method::GET || req.uri().path() != CALLBACK_PATH {
        return not_found();
    }
    let (mut code, mut error, mut state) = (None, None, None);
    for (k, v) in form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes()) {
        let slot = match k.as_ref() {
            "code" => &mut code,
            "error" => &mut error,
            "state" => &mut state,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(v.into_owned());
        }
    }
    if code.is_none() && error.is_none() {
        tracing::warn!(
            op = "login_callback",
            "callback sans code ni erreur : refusé"
        );
        return page(StatusCode::BAD_REQUEST, PAGE_REFUSED);
    }
    if !consume_state(&shared.expected, state.as_deref()) {
        tracing::warn!(
            op = "login_callback",
            "callback au state invalide ou déjà utilisé : refusé"
        );
        return page(StatusCode::BAD_REQUEST, PAGE_REFUSED);
    }
    let (result, html) = match (code, error) {
        (Some(c), _) => (Callback::Code(SecretString::new(c)), PAGE_OK),
        (None, Some(e)) => (Callback::Error(sanitize_oauth_error(&e)), PAGE_DENIED),
        (None, None) => return page(StatusCode::BAD_REQUEST, PAGE_REFUSED),
    };
    // Capacité 1 et state à usage unique : l'envoi ne peut pas échouer
    // tant que la connexion attend ; s'il échoue, elle est déjà terminée.
    if shared.results.try_send(result).is_err() {
        tracing::warn!(
            op = "login_callback",
            "callback reçu après la fin de la connexion"
        );
    }
    shared.close.notify_one();
    tracing::info!(
        op = "login_callback",
        "callback valide reçu : écoute fermée"
    );
    page(StatusCode::OK, html)
}

/// Ouvre l'écoute sur `127.0.0.1`, port attribué par l'OS.
pub(crate) async fn bind(expected: ExpectedState) -> Result<Listener, LoginError> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| LoginError::Listener(e.to_string()))?;
    let port = listener
        .local_addr()
        .map_err(|e| LoginError::Listener(e.to_string()))?
        .port();
    let (tx, rx) = mpsc::channel(1);
    let shared = Arc::new(Shared {
        expected,
        results: tx,
        close: Notify::new(),
    });
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shared.close.notified() => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let shared = shared.clone();
                        tokio::spawn(async move {
                            let service = service_fn(move |req: Request<Incoming>| {
                                let resp = handle(&shared, &req);
                                async move { Ok::<_, std::convert::Infallible>(resp) }
                            });
                            if let Err(e) = http1::Builder::new()
                                .serve_connection(TokioIo::new(stream), service)
                                .await
                            {
                                tracing::debug!(op = "login_callback", error = %e, "connexion de callback interrompue");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!(op = "login_callback", error = %e, "accept a échoué");
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                },
            }
        }
        // `listener` est libéré ici : le port est fermé.
    });
    tracing::info!(op = "login_listen", port, "écoute de bouclage ouverte");
    Ok(Listener {
        port,
        results: rx,
        task,
    })
}
