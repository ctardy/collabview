//! Liens externes (EXF-IPC-005, EXF-AUTH-005, ENF-UIS-004) : la webview ne
//! transmet jamais d'URL, seulement une valeur de l'énuméré fermé
//! [`ExternalLink`]. Rust résout l'URL et l'ouvre dans le **navigateur du
//! système** (plugin `opener`), jamais dans une fenêtre de l'application.

use serde::{Deserialize, Serialize};

use collabview_core::ErrorKind;

use crate::error::{AppError, ErrorCode};

/// Lien externe admis (énuméré fermé, EXF-IPC-005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ExternalLink {
    /// URL d'autorisation de la connexion en cours, générée par
    /// `collabview-auth` (PKCE, `state`).
    GoogleAuthorize,
    /// Page des autorisations du compte Google.
    GooglePermissions,
    /// Console Google Cloud (guide de création du client OAuth).
    CloudConsoleGuide,
    // Documentation du projet : retirée tant qu'aucune documentation
    // publique n'existe (décision du 2026-12-11, dépôt privé).
}

/// Entrée de `open_external`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OpenExternalInput {
    /// Lien à ouvrir.
    pub link: ExternalLink,
}

/// `https://console.cloud.google.com/` (EXF-IPC-005).
pub const CLOUD_CONSOLE_URL: &str = "https://console.cloud.google.com/";

/// URL d'un lien. `pending_authorize` : URL d'autorisation de la connexion
/// en cours, fournie par `collabview-auth` (aucune hors connexion).
///
/// # Errors
/// `LOGIN_NOT_STARTED` pour [`ExternalLink::GoogleAuthorize`] sans
/// connexion en cours.
pub fn resolve(
    link: ExternalLink,
    pending_authorize: Option<&str>,
    correlation_id: &str,
) -> Result<String, AppError> {
    match link {
        ExternalLink::GoogleAuthorize => pending_authorize.map(str::to_owned).ok_or_else(|| {
            AppError::new(
                ErrorCode::LoginNotStarted,
                ErrorKind::UserAction,
                correlation_id,
            )
        }),
        ExternalLink::GooglePermissions => Ok(collabview_auth::PERMISSIONS_URL.to_owned()),
        ExternalLink::CloudConsoleGuide => Ok(CLOUD_CONSOLE_URL.to_owned()),
    }
}

/// Ouverture par le système (navigateur, explorateur de fichiers). Le seul
/// adaptateur de production est celui du plugin `opener` ; les tests en
/// donnent un faux qui enregistre les appels.
pub trait SystemOpener {
    /// Ouvre `url` dans le navigateur du système.
    ///
    /// # Errors
    /// Texte de l'échec rendu par le système.
    fn open_url(&self, url: &str) -> Result<(), String>;

    /// Montre `path` dans l'explorateur de fichiers.
    ///
    /// # Errors
    /// Texte de l'échec rendu par le système.
    fn reveal_dir(&self, path: &std::path::Path) -> Result<(), String>;
}

/// `open_external` sans Tauri : résolution puis ouverture par le système.
///
/// # Errors
/// `LOGIN_NOT_STARTED` (voir [`resolve`]) ; `OPEN_EXTERNAL_FAILED` si le
/// système refuse (journalisé, `retryable`).
pub fn open_external(
    input: &OpenExternalInput,
    pending_authorize: Option<&str>,
    opener: &dyn SystemOpener,
    correlation_id: &str,
) -> Result<(), AppError> {
    let url = resolve(input.link, pending_authorize, correlation_id)?;
    // L'URL d'autorisation porte `state` et le défi PKCE : jamais journalisée.
    tracing::info!(link = ?input.link, "ouverture dans le navigateur du système");
    opener.open_url(&url).map_err(|detail| {
        tracing::warn!(link = ?input.link, detail = %detail, "ouverture refusée par le système");
        AppError::new(
            ErrorCode::OpenExternalFailed,
            ErrorKind::Retryable,
            correlation_id,
        )
        .with_param("detail", &detail)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use serde_json::json;
    use tauri::ipc::InvokeBody;

    use super::*;
    use crate::ipc::parse_input;

    /// Faux système : enregistre les URL et dossiers demandés.
    #[derive(Default)]
    pub(crate) struct RecordingOpener {
        pub urls: RefCell<Vec<String>>,
        pub dirs: RefCell<Vec<PathBuf>>,
        pub fail: bool,
    }

    impl SystemOpener for RecordingOpener {
        fn open_url(&self, url: &str) -> Result<(), String> {
            if self.fail {
                return Err("refus simulé".to_owned());
            }
            self.urls.borrow_mut().push(url.to_owned());
            Ok(())
        }
        fn reveal_dir(&self, path: &Path) -> Result<(), String> {
            if self.fail {
                return Err("refus simulé".to_owned());
            }
            self.dirs.borrow_mut().push(path.to_path_buf());
            Ok(())
        }
    }

    const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth?client_id=x&state=s";

    #[test]
    fn exf_ipc_005_each_external_link_resolves_to_its_expected_url() {
        let cases = [
            (ExternalLink::GoogleAuthorize, AUTHORIZE),
            (
                ExternalLink::GooglePermissions,
                "https://myaccount.google.com/permissions",
            ),
            (
                ExternalLink::CloudConsoleGuide,
                "https://console.cloud.google.com/",
            ),
        ];
        for (link, url) in cases {
            let opener = RecordingOpener::default();
            open_external(&OpenExternalInput { link }, Some(AUTHORIZE), &opener, "r").unwrap();
            assert_eq!(*opener.urls.borrow(), [url], "{link:?}");
        }
    }

    #[test]
    fn exf_ipc_005_a_free_url_cannot_be_transmitted() {
        for body in [
            json!({"link": "https://evil.example/"}),
            json!({"link": "google_permissions", "url": "https://evil.example/"}),
            json!({"url": "https://evil.example/"}),
            json!({"link": {"google_authorize": "https://evil.example/"}}),
            json!({"link": "googlepermissions"}),
            json!(["google_permissions"]),
            json!(null),
        ] {
            assert!(
                parse_input::<OpenExternalInput>(&InvokeBody::Json(body.clone())).is_err(),
                "{body}"
            );
        }
        let ok: OpenExternalInput =
            parse_input(&InvokeBody::Json(json!({"link": "cloud_console_guide"}))).unwrap();
        assert_eq!(ok.link, ExternalLink::CloudConsoleGuide);
    }

    #[test]
    fn exf_ipc_005_google_authorize_without_pending_login_is_refused() {
        let opener = RecordingOpener::default();
        let e = open_external(
            &OpenExternalInput {
                link: ExternalLink::GoogleAuthorize,
            },
            None,
            &opener,
            "req-9",
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::LoginNotStarted);
        assert_eq!(e.correlation_id, "req-9");
        assert!(opener.urls.borrow().is_empty());
    }

    #[test]
    fn exf_ipc_005_system_refusal_is_reported_not_swallowed() {
        let opener = RecordingOpener {
            fail: true,
            ..RecordingOpener::default()
        };
        let e = open_external(
            &OpenExternalInput {
                link: ExternalLink::CloudConsoleGuide,
            },
            None,
            &opener,
            "r",
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::OpenExternalFailed);
        assert_eq!(e.params["detail"], "refus simulé");
    }

    #[test]
    fn exf_auth_005_google_authorize_opens_in_the_system_browser_only() {
        // La connexion passe par le port `SystemOpener` (navigateur du
        // système) ; aucune fenêtre n'est créée (le seul
        // `WebviewWindowBuilder` du code livré est la fenêtre principale,
        // sur l'interface embarquée : `cargo xtask check-arch`).
        let opener = RecordingOpener::default();
        open_external(
            &OpenExternalInput {
                link: ExternalLink::GoogleAuthorize,
            },
            Some(AUTHORIZE),
            &opener,
            "r",
        )
        .unwrap();
        assert_eq!(*opener.urls.borrow(), [AUTHORIZE]);
        assert!(opener.dirs.borrow().is_empty());
    }
}
