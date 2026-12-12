//! La fenêtre ne navigue jamais hors de l'application (ENF-UIS-004) :
//! seules les adresses de l'interface embarquée sont admises ; toute
//! autre navigation et toute nouvelle fenêtre (`window.open`, lien
//! `target=_blank`) sont refusées et journalisées. Un lien externe passe
//! par la commande `open_external` (liste fermée, navigateur du système).

use tauri::Url;

/// Vrai pour une adresse de l'interface embarquée : `http://tauri.localhost`
/// (Windows, schéma par défaut de Tauri 2) ou `tauri://localhost` (autres
/// systèmes). Tout le reste (sites distants, `file:`, `data:`,
/// `javascript:`, `about:`) est refusé, y compris
/// `https://tauri.localhost` : `useHttpsScheme` n'est pas activé, cette
/// adresse n'est donc pas servie par Tauri mais résolue vers la boucle
/// locale (`*.localhost`), où un autre processus pourrait répondre.
#[must_use]
pub fn is_app_url(url: &Url) -> bool {
    match url.scheme() {
        "http" => url.host_str() == Some("tauri.localhost") && url.port().is_none(),
        "tauri" => url.host_str() == Some("localhost"),
        _ => false,
    }
}

/// Garde de navigation de la fenêtre principale.
#[must_use]
pub fn allow_navigation(url: &Url) -> bool {
    let allowed = is_app_url(url);
    if !allowed {
        // Schéma et hôte seulement : le chemin et la requête peuvent porter
        // des données (ENF-SEC-001).
        tracing::warn!(
            scheme = url.scheme(),
            host = url.host_str().unwrap_or(""),
            "navigation hors de l'application refusée"
        );
    }
    allowed
}

/// Garde des nouvelles fenêtres : toujours refusées.
pub fn refuse_new_window(url: &Url) {
    tracing::warn!(
        scheme = url.scheme(),
        host = url.host_str().unwrap_or(""),
        "ouverture d'une nouvelle fenêtre refusée"
    );
}

#[cfg(test)]
mod tests {
    use collabview_testkit::logs::LogCapture;

    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn enf_uis_004_only_the_embedded_interface_is_navigable() {
        for ok in [
            "http://tauri.localhost/",
            "http://tauri.localhost/index.html#/projets",
            "tauri://localhost/index.html",
        ] {
            assert!(is_app_url(&url(ok)), "{ok}");
        }
        for ko in [
            "https://accounts.google.com/o/oauth2/v2/auth?state=x",
            "https://evil.example/",
            "http://tauri.localhost.evil.example/",
            "http://tauri.localhost:8080/",
            "https://tauri.localhost/index.html",
            "http://localhost:5173/",
            "file:///C:/Windows/win.ini",
            "data:text/html,<script>alert(1)</script>",
            "javascript:alert(1)",
            "about:blank",
            "tauri://evil/",
        ] {
            assert!(!is_app_url(&url(ko)), "{ko}");
        }
    }

    #[test]
    fn enf_uis_004_refused_navigation_is_logged_without_query() {
        let (logs, _g) = LogCapture::install();
        assert!(!allow_navigation(&url(
            "https://accounts.google.com/o/oauth2/v2/auth?state=SECRET"
        )));
        refuse_new_window(&url("https://evil.example/p?token=SECRET"));
        let entries = logs.entries();
        assert_eq!(entries.len(), 2);
        for e in entries {
            assert_eq!(e.level, tracing::Level::WARN);
            assert!(!e.as_text().contains("SECRET"), "{}", e.as_text());
        }
    }
}
