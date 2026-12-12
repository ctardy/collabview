//! ENF-SEC-002 : TLS obligatoire, certificat invalide refusé.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use collabview_auth::{
    AuthService, AuthSettings, CLIENT_SECRET_KEY, OAuthEndpoints, REFRESH_TOKEN_KEY, ScopeChoice,
};
use collabview_core::auth::AuthError;
use collabview_core::ports::TokenProvider;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::vault::FakeVault;
use tokio::net::TcpListener;

#[tokio::test]
async fn enf_sec_002_self_signed_certificate_is_refused() {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let der = rustls::pki_types::CertificateDer::from(cert.cert.der().to_vec());
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![der], key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handshakes_failed = Arc::new(AtomicUsize::new(0));
    let failed = handshakes_failed.clone();
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            if acceptor.accept(stream).await.is_err() {
                failed.fetch_add(1, Ordering::SeqCst);
            }
        }
    });

    let vault = Arc::new(FakeVault::default());
    vault.insert(REFRESH_TOKEN_KEY, "1//fake-refresh-tls-0gYbXk7Q");
    vault.insert(CLIENT_SECRET_KEY, "GOCSPX-fake");
    let endpoints = OAuthEndpoints::loopback(&format!("https://127.0.0.1:{port}")).unwrap();
    let settings = AuthSettings::new(endpoints, "x.apps.googleusercontent.com", ScopeChoice::Full);
    let svc = AuthService::start(settings, vault, Arc::new(SimClock::new(test_epoch())))
        .await
        .unwrap();
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::Unavailable
    );
    // Le serveur constate l'échec après l'alerte TLS du client.
    for _ in 0..100 {
        if handshakes_failed.load(Ordering::SeqCst) >= 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        handshakes_failed.load(Ordering::SeqCst) >= 1,
        "aucune poignée de main refusée"
    );
    server.abort();
}
