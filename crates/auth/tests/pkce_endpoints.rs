//! PKCE et `state` (EXF-AUTH-001, 002), analyse de l'URL collée
//! (EXF-AUTH-006, ENF-TST-006), points d'accès et garde réseau
//! (ENF-PRIV-001), fichier client OAuth.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use collabview_auth::{
    BuildKind, ClientCredentials, GOOGLE_AUTHORIZE, GOOGLE_REVOKE, GOOGLE_TOKEN, OAuthEndpoints,
    Pasted, Pkce, SCOPE_COLAB, ScopeChoice, challenge_s256, check_endpoints, generate_state,
    parse_pasted, state_matches,
};
use collabview_core::SecretString;
use proptest::prelude::*;
use support::{Env, browse, param};

fn unreserved(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-._~".contains(c))
}

#[test]
fn exf_auth_001_verifier_is_43_to_128_unreserved_random_chars() {
    let a = Pkce::generate().unwrap();
    let b = Pkce::generate().unwrap();
    let v = a.verifier.expose_secret();
    assert!((43..=128).contains(&v.len()), "{}", v.len());
    assert!(unreserved(v));
    assert_ne!(v, b.verifier.expose_secret(), "deux tirages identiques");
    assert_eq!(a.challenge, challenge_s256(v));
}

#[test]
fn exf_auth_001_challenge_is_base64url_sha256_of_verifier() {
    // Valeur de référence calculée indépendamment (Python :
    // base64.urlsafe_b64encode(hashlib.sha256(v).digest()).rstrip(b"=")).
    assert_eq!(
        challenge_s256("dBjftJeZ4CVP-mJ92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "ngF5GsXcbwljx6u133FFr3Xht9xooA_DuaX_3QwODtc"
    );
    assert_eq!(challenge_s256("x").len(), 43);
}

#[tokio::test]
async fn exf_auth_001_authorization_url_uses_s256_and_pkce_is_verified() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let url = pending.authorization_url().to_owned();
    assert!(url.starts_with(&format!("{}/auth?", env.oauth.base_url())));
    assert_eq!(
        param(&url, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(param(&url, "response_type").as_deref(), Some("code"));
    assert_eq!(param(&url, "access_type").as_deref(), Some("offline"));
    assert_eq!(param(&url, "prompt").as_deref(), Some("consent"));
    assert_eq!(
        param(&url, "redirect_uri").unwrap(),
        format!("http://127.0.0.1:{}/callback", pending.port())
    );
    assert_eq!(pending.redirect_uri(), param(&url, "redirect_uri").unwrap());
    let scope = param(&url, "scope").unwrap();
    assert!(scope.split(' ').any(|s| s == SCOPE_COLAB), "{scope}");
    let challenge = param(&url, "code_challenge").unwrap();
    assert_eq!(challenge.len(), 43);
    let (status, _) = browse(&url).await.unwrap();
    assert_eq!(status, 200);
    pending.finish().await.unwrap();
    // Le faux serveur a vérifié S256 ; le verifier envoyé correspond.
    let req = &env.oauth.token_requests()[0];
    assert_eq!(challenge_s256(&req.form["code_verifier"]), challenge);
    assert!(
        req.form.contains_key("client_secret"),
        "secret client exigé"
    );
    assert!(env.oauth.take_violations().is_empty());
}

#[test]
fn exf_auth_002_state_is_256_bits_random_and_compared_exactly() {
    let a = generate_state().unwrap();
    let b = generate_state().unwrap();
    // 32 octets en base64url sans remplissage : 43 caractères.
    assert_eq!(a.expose_secret().len(), 43);
    assert!(unreserved(a.expose_secret()));
    assert_ne!(a.expose_secret(), b.expose_secret());
    assert!(state_matches(&a, a.expose_secret()));
    assert!(!state_matches(&a, b.expose_secret()));
    assert!(!state_matches(&a, &a.expose_secret()[..42]));
    assert!(!state_matches(&a, ""));
    assert!(!state_matches(&SecretString::new(String::new()), ""));
}

#[test]
fn exf_auth_006_pasted_input_is_classified() {
    let url = "http://127.0.0.1:5555/callback?state=abc&code=4%2Fxyz&scope=s";
    assert_eq!(
        parse_pasted(url),
        Pasted::Callback {
            code: Some("4/xyz".to_owned()),
            error: None,
            state: Some("abc".to_owned())
        }
    );
    assert_eq!(
        parse_pasted("  http://127.0.0.1:1/callback?error=access_denied&state=s \n"),
        Pasted::Callback {
            code: None,
            error: Some("access_denied".to_owned()),
            state: Some("s".to_owned())
        }
    );
    assert_eq!(
        parse_pasted(" 4/0AQSTgQ-code \r\n"),
        Pasted::CodeOnly("4/0AQSTgQ-code".to_owned())
    );
    for bad in [
        "",
        "   ",
        "deux mots",
        "http://127.0.0.1:1/callback",
        "https://x/?a=b",
    ] {
        assert_eq!(parse_pasted(bad), Pasted::Invalid, "{bad:?}");
    }
}

proptest! {
    #[test]
    fn enf_tst_006_parse_pasted_never_panics(text in ".{0,300}") {
        // Toute entrée donne un résultat classé, sans panique.
        drop(parse_pasted(&text));
    }

    #[test]
    fn enf_tst_006_parse_pasted_round_trips_code_and_state(
        code in "[A-Za-z0-9/_.~-]{1,80}",
        state in "[A-Za-z0-9_-]{43}",
        port in 1u16..,
    ) {
        let q = form_urlencoded::Serializer::new(String::new())
            .append_pair("state", &state)
            .append_pair("code", &code)
            .finish();
        let url = format!("http://127.0.0.1:{port}/callback?{q}");
        prop_assert_eq!(
            parse_pasted(&url),
            Pasted::Callback { code: Some(code), error: None, state: Some(state) }
        );
    }
}

#[test]
fn enf_priv_001_published_build_contacts_only_google_oauth_endpoints() {
    let prod = OAuthEndpoints::production();
    assert_eq!(prod.authorize().as_str(), GOOGLE_AUTHORIZE);
    assert_eq!(prod.token().as_str(), GOOGLE_TOKEN);
    assert_eq!(prod.revoke().as_str(), GOOGLE_REVOKE);
    for u in [prod.authorize(), prod.token(), prod.revoke()] {
        assert_eq!(u.scheme(), "https");
        let host = u.host_str().unwrap();
        assert!(
            host == "accounts.google.com" || host == "oauth2.googleapis.com",
            "{host}"
        );
    }
    assert!(check_endpoints(BuildKind::Published, &prod).is_ok());
    let local = OAuthEndpoints::loopback("http://127.0.0.1:9/").unwrap();
    assert!(check_endpoints(BuildKind::Published, &local).is_err());
}

#[test]
fn test_build_refuses_real_google_endpoints() {
    assert_eq!(BuildKind::current(), BuildKind::TestFakes);
    assert!(check_endpoints(BuildKind::TestFakes, &OAuthEndpoints::production()).is_err());
    for bad in [
        "http://localhost:1/",
        "http://[::1]:1/",
        "https://accounts.google.com/",
    ] {
        assert!(OAuthEndpoints::loopback(bad).is_err(), "{bad}");
    }
}

#[test]
fn client_file_is_parsed_and_secret_is_never_displayed() {
    let json = br#"{"installed":{"client_id":"abc.apps.googleusercontent.com","project_id":"p","client_secret":"GOCSPX-secret-de-test","redirect_uris":["http://localhost"]}}"#;
    let c = ClientCredentials::from_google_json(json).unwrap();
    assert_eq!(c.client_id, "abc.apps.googleusercontent.com");
    assert_eq!(c.client_secret.expose_secret(), "GOCSPX-secret-de-test");
    assert!(!format!("{c:?}").contains("GOCSPX"));
    let web = br#"{"web":{"client_id":"x","client_secret":"y"}}"#;
    let e = ClientCredentials::from_google_json(web).unwrap_err();
    assert!(e.to_string().contains("Desktop"), "{e}");
    let no_secret = br#"{"installed":{"client_id":"x"}}"#;
    let e = ClientCredentials::from_google_json(no_secret).unwrap_err();
    assert!(e.to_string().contains("client_secret"), "{e}");
    let e = ClientCredentials::from_google_json(b"pas du json GOCSPX-zz").unwrap_err();
    assert!(!e.to_string().contains("GOCSPX"), "{e}");
}

#[test]
fn scopes_follow_the_specification() {
    assert_eq!(ScopeChoice::Full.colab_scope(), SCOPE_COLAB);
    assert_eq!(
        ScopeChoice::Readonly.colab_scope(),
        "https://www.googleapis.com/auth/colaboratory.readonly"
    );
    assert_eq!(
        ScopeChoice::Full.requested(),
        vec![SCOPE_COLAB, "openid", "email"]
    );
}
