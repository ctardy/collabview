//! Tests de contrat du client REST contre le faux Colab : une opération du
//! §2 et un cas d'erreur du §4 par test (EXF-COL-001), réponse non conforme
//! (ENF-RES-010), énumérations inconnues (EXF-COL-004), refus sans boucle
//! (ENF-COL-006). Les formes de réponse sont celles de CONNAISSANCES.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use collabview_colab::contract::CONTRACT_REVISION;
use collabview_core::ErrorKind;
use collabview_core::colab::{
    ColabError, ColabMessage, CreateRuntime, OperationStatus, RuntimeSpecKey, Shape,
    SubscriptionTier, Variant,
};
use collabview_core::ports::ColabControl;
use collabview_testkit::fake::{FAKE_ACCOUNT_ID, Fault, Refusal, Route};
use collabview_testkit::logs::LogCapture;
use collabview_testkit::tokens::FakeTokens;
use serde_json::json;
use support::{env, env_with, fast_config, name};
use uuid::Uuid;

fn cpu() -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Cpu,
        accelerator: "NONE".to_owned(),
        shape: Shape::Standard,
    }
}

fn create_req(id: &str) -> CreateRuntime {
    CreateRuntime {
        name: name(id),
        request_id: Uuid::new_v4(),
        spec: cpu(),
        version: None,
    }
}

#[tokio::test]
async fn exf_col_001_get_subscription() {
    let e = env().await;
    let s = e.client.get_subscription().await.unwrap();
    assert_eq!(s.name, "subscription");
    assert_eq!(s.tier, SubscriptionTier::Pro);
    let r = &e.fake.requests_for(Route::Subscription)[0];
    assert_eq!(
        r.header("authorization"),
        Some("Bearer jeton-oauth-factice-1")
    );
}

#[tokio::test]
async fn exf_col_001_list_runtime_specs_absent_eligible_means_not_eligible() {
    let e = env().await;
    let specs = e.client.list_runtime_specs().await.unwrap();
    assert_eq!(specs.len(), 11);
    let h100 = specs.iter().find(|s| s.key.accelerator == "H100").unwrap();
    assert!(
        !h100.eligible,
        "eligible absent = non éligible (CONNAISSANCES)"
    );
    let t4 = specs
        .iter()
        .find(|s| s.key.accelerator == "T4" && s.key.shape == Shape::Highmem)
        .unwrap();
    assert!(t4.eligible);
    assert_eq!(t4.key.variant, Variant::Gpu);
}

#[tokio::test]
async fn exf_col_001_create_then_wait_returns_runtime_with_connection() {
    let e = env().await;
    let req = create_req("cv-abcdefgh-0001");
    let request_id = req.request_id;
    let op = e.client.create_runtime(req).await.unwrap();
    assert!(op.name.starts_with("operations/"));
    let created = &e.fake.requests_for(Route::CreateRuntime)[0];
    assert_eq!(created.param("runtimeId"), Some("cv-abcdefgh-0001"));
    assert_eq!(
        created.param("requestId"),
        Some(request_id.to_string().as_str())
    );
    assert_eq!(
        created.json().unwrap(),
        json!({"runtimeSpec": {"variant": "VARIANT_CPU", "accelerator": "NONE", "shape": "SHAPE_STANDARD"}})
    );
    match e
        .client
        .wait_operation(&op, Duration::from_secs(5))
        .await
        .unwrap()
    {
        OperationStatus::Succeeded(rt) => {
            assert_eq!(rt.name, name("cv-abcdefgh-0001"));
            assert_eq!(rt.spec, cpu());
            assert!(
                rt.connection
                    .token
                    .expose_secret()
                    .starts_with("jeton-proxy-factice-")
            );
            assert_eq!(
                rt.connection.expire_time,
                collabview_testkit::fake::test_epoch() + Duration::from_secs(3600)
            );
        }
        other => panic!("attendu Succeeded, obtenu {other:?}"),
    }
    let wait = &e.fake.requests_for(Route::WaitOperation)[0];
    assert_eq!(wait.param("timeout"), Some("5s"));
}

#[tokio::test]
async fn exf_col_001_wait_operation_pending_when_not_done_within_max() {
    let e = env().await;
    e.fake.set_creation_polls(1_000);
    let op = e
        .client
        .create_runtime(create_req("cv-abcdefgh-0002"))
        .await
        .unwrap();
    let st = e
        .client
        .wait_operation(&op, Duration::from_millis(30))
        .await
        .unwrap();
    assert_eq!(st, OperationStatus::Pending);
    assert!(!e.fake.requests_for(Route::WaitOperation).is_empty());
}

#[tokio::test]
async fn exf_col_001_get_runtime_and_new_proxy_token_each_call() {
    let e = env().await;
    e.fake.add_runtime("cv-abcdefgh-0003");
    let a = e
        .client
        .get_runtime(&name("cv-abcdefgh-0003"))
        .await
        .unwrap();
    let b = e
        .client
        .get_runtime(&name("cv-abcdefgh-0003"))
        .await
        .unwrap();
    assert_ne!(
        a.connection.token.expose_secret(),
        b.connection.token.expose_secret(),
        "chaque get rend un nouveau jeton (CONNAISSANCES)"
    );
    assert_eq!(a.version, None);
}

#[tokio::test]
async fn exf_col_001_list_runtimes_empty_object_is_empty_list() {
    let e = env().await;
    assert!(e.client.list_runtimes().await.unwrap().is_empty());
    e.fake.add_runtime("cv-abcdefgh-0004");
    e.fake.add_runtime("cv-abcdefgh-0005");
    let list = e.client.list_runtimes().await.unwrap();
    assert_eq!(list.len(), 2);
}

#[tokio::test]
async fn exf_col_001_delete_runtime_allow_missing() {
    let e = env().await;
    e.fake.add_runtime("cv-abcdefgh-0006");
    e.client
        .delete_runtime(&name("cv-abcdefgh-0006"))
        .await
        .unwrap();
    assert!(!e.fake.has_runtime("cv-abcdefgh-0006"));
    // Déjà absent : pas une erreur (allowMissing=true).
    e.client
        .delete_runtime(&name("cv-abcdefgh-0006"))
        .await
        .unwrap();
    for r in e.fake.requests_for(Route::DeleteRuntime) {
        assert_eq!(r.param("allowMissing"), Some("true"));
    }
}

#[tokio::test]
async fn exf_col_001_rate_limited_after_retries() {
    let mut cfg = fast_config();
    cfg.retry.max_attempts = 3;
    let e = env_with(
        cfg,
        FakeTokens::constant(collabview_testkit::fake::DEFAULT_ACCESS_TOKEN),
    )
    .await;
    e.fake.inject(
        Route::Subscription,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: None,
        },
        10,
    );
    let err = e.client.get_subscription().await.unwrap_err();
    assert_eq!(err, ColabError::RateLimited);
    assert_eq!(err.kind(), ErrorKind::Retryable);
    assert_eq!(e.fake.requests_for(Route::Subscription).len(), 3);
}

#[tokio::test]
async fn exf_col_001_failed_precondition_http_400_on_create_is_not_retried() {
    let e = env().await;
    e.fake.inject(
        Route::CreateRuntime,
        Fault::WithReason {
            http: 400,
            status: "FAILED_PRECONDITION",
            reason: "NO_RUNTIMES",
        },
        1,
    );
    let err = e
        .client
        .create_runtime(create_req("cv-abcdefgh-0007"))
        .await
        .unwrap_err();
    let ColabError::FailedPrecondition { reason, message } = &err else {
        panic!("attendu FailedPrecondition, obtenu {err:?}");
    };
    assert_eq!(reason.as_deref(), Some("NO_RUNTIMES"));
    let message = message.as_ref().expect("message gardé");
    assert!(message.expose_raw().contains(FAKE_ACCOUNT_ID));
    assert_eq!(
        message.masked(),
        "erreur scriptée du faux Colab (gaiaID=<masqué>)"
    );
    assert!(!format!("{err:?} {err}").contains(FAKE_ACCOUNT_ID));
    assert_eq!(err.kind(), ErrorKind::UserAction);
    assert_eq!(e.fake.requests_for(Route::CreateRuntime).len(), 1);
}

#[tokio::test]
async fn exf_col_001_no_runtimes_operation_error_is_reported_without_loop() {
    // Aussi ENF-COL-006 : une création refusée n'est jamais relancée.
    let (logs, _g) = LogCapture::install();
    let e = env().await;
    e.fake.refuse_next_creation(Refusal::NoRuntimes);
    let op = e
        .client
        .create_runtime(create_req("cv-abcdefgh-0008"))
        .await
        .unwrap();
    match e
        .client
        .wait_operation(&op, Duration::from_secs(5))
        .await
        .unwrap()
    {
        OperationStatus::Failed(f) => {
            assert_eq!(f.code, 9);
            assert_eq!(f.reason.as_deref(), Some("NO_RUNTIMES"));
            let m = f.message.as_ref().expect("message gardé");
            assert!(m.expose_raw().contains(FAKE_ACCOUNT_ID));
            assert!(!m.masked().contains(FAKE_ACCOUNT_ID));
            assert!(
                !format!("{f:?}").contains(FAKE_ACCOUNT_ID),
                "message masqué dans Debug"
            );
        }
        other => panic!("attendu Failed, obtenu {other:?}"),
    }
    let err = e
        .client
        .await_runtime(&op, &name("cv-abcdefgh-0008"))
        .await
        .unwrap_err();
    let ColabError::FailedPrecondition { reason, message } = &err else {
        panic!("attendu FailedPrecondition, obtenu {err:?}");
    };
    assert_eq!(reason.as_deref(), Some("NO_RUNTIMES"));
    assert_eq!(
        message.as_ref().map(ColabMessage::masked).as_deref(),
        Some("assign quota exhausted (gaiaID=<masqué>) no backends available")
    );
    assert!(!format!("{err:?} {err}").contains(FAKE_ACCOUNT_ID));
    assert_eq!(e.fake.requests_for(Route::CreateRuntime).len(), 1);
    assert!(
        !logs.text().contains(FAKE_ACCOUNT_ID),
        "identifiant de compte jamais journalisé"
    );
}

#[tokio::test]
async fn enf_col_006_failed_precondition_single_create_call() {
    let e = env().await;
    e.fake.refuse_next_creation(Refusal::NoRuntimes);
    let req = create_req("cv-abcdefgh-0009");
    let n = req.name.clone();
    let op = e.client.create_runtime(req).await.unwrap();
    assert!(e.client.await_runtime(&op, &n).await.is_err());
    assert_eq!(e.fake.requests_for(Route::CreateRuntime).len(), 1);
}

#[tokio::test]
async fn exf_col_001_already_exists_is_idempotent_success() {
    let e = env().await;
    e.fake.add_runtime("cv-abcdefgh-0010");
    let req = create_req("cv-abcdefgh-0010");
    let n = req.name.clone();
    let op = e.client.create_runtime(req).await.unwrap();
    let rt = e.client.await_runtime(&op, &n).await.unwrap();
    assert_eq!(rt.name, n);
    assert_eq!(
        e.fake.requests_for(Route::GetRuntime).len(),
        1,
        "ALREADY_EXISTS → get_runtime"
    );
}

#[tokio::test]
async fn exf_col_001_unauthorized_refreshes_token_and_replays_once() {
    let tokens = FakeTokens::sequence(vec![
        Ok("jeton-oauth-expire".to_owned()),
        Ok(collabview_testkit::fake::DEFAULT_ACCESS_TOKEN.to_owned()),
    ]);
    let e = env_with(fast_config(), tokens).await;
    e.client.get_subscription().await.unwrap();
    let reqs = e.fake.requests_for(Route::Subscription);
    assert_eq!(reqs.len(), 2);
    // Le 401 déclenche un rafraîchissement forcé, une seule fois, pour le
    // jeton refusé ; le rejeu porte le nouveau jeton.
    assert_eq!(e.tokens.refresh_calls(), 1);
    assert_eq!(e.tokens.rejected(), vec!["jeton-oauth-expire".to_owned()]);
    assert_eq!(e.tokens.access_calls(), 1);
    assert_eq!(
        reqs[0].header("authorization"),
        Some("Bearer jeton-oauth-expire")
    );
    assert_eq!(
        reqs[1].header("authorization"),
        Some(format!("Bearer {}", collabview_testkit::fake::DEFAULT_ACCESS_TOKEN).as_str())
    );
}

#[tokio::test]
async fn exf_col_001_second_unauthorized_requires_reauth() {
    let e = env_with(fast_config(), FakeTokens::constant("jeton-oauth-revoque")).await;
    let err = e.client.get_subscription().await.unwrap_err();
    assert_eq!(err, ColabError::Unauthorized);
    assert_eq!(
        e.fake.requests_for(Route::Subscription).len(),
        2,
        "un seul rejeu"
    );
    assert_eq!(e.tokens.refresh_calls(), 1, "un seul rafraîchissement");
}

#[tokio::test]
async fn exf_col_001_token_provider_failure_is_explicit() {
    let e = env_with(
        fast_config(),
        FakeTokens::sequence(vec![Err(collabview_core::auth::AuthError::ReauthRequired)]),
    )
    .await;
    let err = e.client.get_subscription().await.unwrap_err();
    assert_eq!(
        err,
        ColabError::Auth(collabview_core::auth::AuthError::ReauthRequired)
    );
    assert!(e.fake.requests().is_empty(), "aucun appel sans jeton");
}

#[tokio::test]
async fn exf_col_001_permission_denied_with_reason() {
    let e = env().await;
    e.fake.inject(
        Route::RuntimeSpecs,
        Fault::WithReason {
            http: 403,
            status: "PERMISSION_DENIED",
            reason: "SERVICE_DISABLED",
        },
        1,
    );
    let err = e.client.list_runtime_specs().await.unwrap_err();
    assert_eq!(
        err,
        ColabError::PermissionDenied {
            reason: Some("SERVICE_DISABLED".to_owned())
        }
    );
    assert_eq!(
        e.fake.requests_for(Route::RuntimeSpecs).len(),
        1,
        "pas de relance"
    );
}

#[tokio::test]
async fn exf_col_001_get_runtime_404_is_not_found() {
    let e = env().await;
    let err = e
        .client
        .get_runtime(&name("cv-abcdefgh-0011"))
        .await
        .unwrap_err();
    assert_eq!(err, ColabError::NotFound);
    assert_eq!(e.fake.requests_for(Route::GetRuntime).len(), 1);
}

#[tokio::test]
async fn exf_col_001_create_lost_response_replays_with_same_request_id() {
    let mut cfg = fast_config();
    cfg.timeouts.rest = Duration::from_millis(200);
    let e = env_with(
        cfg,
        FakeTokens::constant(collabview_testkit::fake::DEFAULT_ACCESS_TOKEN),
    )
    .await;
    // Réponse perdue après réception : la création a eu lieu côté serveur.
    e.fake.inject(Route::CreateRuntime, Fault::ResponseLost, 1);
    let req = create_req("cv-abcdefgh-0012");
    let n = req.name.clone();
    let op = e.client.create_runtime(req).await.unwrap();
    let calls = e.fake.requests_for(Route::CreateRuntime);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].param("requestId"), calls[1].param("requestId"));
    let rt = e.client.await_runtime(&op, &n).await.unwrap();
    assert_eq!(rt.name, n);
}

#[tokio::test]
async fn exf_col_001_server_errors_are_retried_on_idempotent_calls() {
    let e = env().await;
    e.fake.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 503,
            status: "UNAVAILABLE",
            retry_after: None,
        },
        1,
    );
    e.fake
        .inject(Route::ListRuntimes, Fault::CloseConnection, 1);
    assert!(e.client.list_runtimes().await.unwrap().is_empty());
    assert_eq!(e.fake.requests_for(Route::ListRuntimes).len(), 3);
}

#[tokio::test]
async fn enf_res_010_missing_connection_token_is_contract_violation() {
    let (logs, _g) = LogCapture::install();
    let e = env().await;
    e.fake.inject(
        Route::GetRuntime,
        Fault::RawBody(
            json!({
                "name": "runtimes/cv-abcdefgh-0013",
                "runtimeSpec": {"variant": "VARIANT_CPU", "accelerator": "NONE", "shape": "SHAPE_STANDARD"},
                "connectionInfo": {"url": "http://127.0.0.1:1/rt/x", "expireTime": "2026-12-11T16:00:00Z"}
            })
            .to_string(),
        ),
        1,
    );
    let err = e
        .client
        .get_runtime(&name("cv-abcdefgh-0013"))
        .await
        .unwrap_err();
    match &err {
        ColabError::ContractViolation { revision, detail } => {
            assert_eq!(revision, CONTRACT_REVISION);
            assert!(detail.contains("connectionInfo.token"), "{detail}");
        }
        other => panic!("attendu ContractViolation, obtenu {other:?}"),
    }
    assert_eq!(err.kind(), ErrorKind::Fatal);
    assert!(
        err.to_string().contains(CONTRACT_REVISION),
        "révision affichée"
    );
    assert_eq!(
        e.fake.requests_for(Route::GetRuntime).len(),
        1,
        "jamais relancé"
    );
    let errors: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|l| {
            l.level == tracing::Level::ERROR && l.field("revision") == Some(CONTRACT_REVISION)
        })
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "journal ERROR avec la révision : {}",
        logs.text()
    );
}

#[tokio::test]
async fn enf_res_010_invalid_json_and_missing_operation_name_are_violations() {
    let e = env().await;
    e.fake.inject(
        Route::Subscription,
        Fault::RawBody("{pas du json".to_owned()),
        1,
    );
    assert!(matches!(
        e.client.get_subscription().await.unwrap_err(),
        ColabError::ContractViolation { .. }
    ));
    e.fake.inject(
        Route::CreateRuntime,
        Fault::RawBody("{\"done\": false}".to_owned()),
        1,
    );
    assert!(matches!(
        e.client
            .create_runtime(create_req("cv-abcdefgh-0014"))
            .await
            .unwrap_err(),
        ColabError::ContractViolation { .. }
    ));
    e.fake.inject(
        Route::Subscription,
        Fault::RawBody("{\"name\": \"subscription\"}".to_owned()),
        1,
    );
    assert!(matches!(
        e.client.get_subscription().await.unwrap_err(),
        ColabError::ContractViolation { .. }
    ));
}

#[tokio::test]
async fn exf_col_004_unknown_enum_values_are_kept_raw_with_warn() {
    let (logs, _g) = LogCapture::install();
    let e = env().await;
    e.fake.set_tier("SUBSCRIPTION_TIER_ULTRA");
    e.fake.set_specs(vec![
        json!({"key": {"variant": "VARIANT_QPU", "accelerator": "Q1", "shape": "SHAPE_HUGE"}, "eligible": true}),
    ]);
    let s = e.client.get_subscription().await.unwrap();
    assert_eq!(
        s.tier,
        SubscriptionTier::Unknown("SUBSCRIPTION_TIER_ULTRA".to_owned())
    );
    let specs = e.client.list_runtime_specs().await.unwrap();
    assert_eq!(
        specs[0].key.variant,
        Variant::Unknown("VARIANT_QPU".to_owned())
    );
    assert_eq!(specs[0].key.shape, Shape::Unknown("SHAPE_HUGE".to_owned()));
    let warns = logs.with_message("valeur d'énumération inconnue");
    assert_eq!(warns.len(), 3, "{}", logs.text());
    assert!(warns.iter().all(|w| w.level == tracing::Level::WARN));
}

#[tokio::test]
async fn exf_col_001_request_id_must_be_uuid_v4() {
    // Le contrat exige une UUID v4 pour `requestId` : refus avant tout appel.
    let e = env().await;
    for bad in [
        Uuid::nil(),
        Uuid::max(),
        // Version 1 (horodatée), variante RFC 4122.
        Uuid::from_u128(0x6ba7_b810_9dad_11d1_80b4_00c0_4fd4_30c8),
    ] {
        let mut req = create_req("cv-abcdefgh-0011");
        req.request_id = bad;
        let err = e.client.create_runtime(req).await.unwrap_err();
        assert!(
            matches!(&err, ColabError::ContractViolation { detail, .. } if detail.contains("requestId")),
            "{bad} : {err:?}"
        );
    }
    assert!(e.fake.requests().is_empty(), "aucune requête envoyée");
    assert_eq!(e.client.limiter_tokens_consumed(), 0);
}

/// Décision du 2026-12-11 (pagination) confrontée au contrat épinglé :
/// `ListRuntimesResponse` n'a que `runtimes`, sans `nextPageToken`, et la
/// méthode `list` n'a pas de paramètre `pageToken` (04 §2). Une réponse
/// qui annonce une page suivante est donc une liste incomplète : refus
/// explicite (ENF-RES-010), jamais une liste partielle ; le pilotage n'en
/// tire aucune conclusion `lost`.
#[tokio::test]
async fn enf_res_010_paginated_runtime_list_is_refused_never_partial() {
    let e = env().await;
    e.fake.add_runtime("cv-abcdefgh-0040");
    e.fake.set_list_next_page_token(Some("page-2"));
    let err = e.client.list_runtimes().await.unwrap_err();
    match err {
        ColabError::ContractViolation { detail, .. } => {
            assert!(detail.contains("nextPageToken"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    // Jeton vide : aucune page suivante, liste acceptée.
    e.fake.set_list_next_page_token(Some(""));
    assert_eq!(e.client.list_runtimes().await.unwrap().len(), 1);
    e.fake.set_list_next_page_token(None);
    assert_eq!(e.client.list_runtimes().await.unwrap().len(), 1);
}
