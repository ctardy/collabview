//! Aides communes des tests de `collabview-store` : dossiers temporaires
//! seulement (ENF-TST-004), horloge simulée (ENF-TST-003).

#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use collabview_core::RuntimeId;
use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::ports::Clock;
use collabview_core::repo::{
    NewProject, NewPrompt, NewRun, Project, ProjectRepo, Prompt, PromptKind, PromptRepo, Run,
    RunRepo, RuntimeRecord, RuntimeRepo,
};
use collabview_core::runtime::Origin;
use collabview_core::state::RuntimeState;
use collabview_store::{OpenReport, Storage};
use collabview_testkit::clock::SimClock;
use sha2::{Digest, Sha256};

/// 2026-12-11T10:00:00Z.
pub fn start() -> UtcDateTime {
    UtcDateTime::from_unix_timestamp(1_796_983_200).unwrap()
}

pub fn clock() -> SimClock {
    SimClock::new(start())
}

pub fn open(dir: &Path, clock: &SimClock) -> (Storage, OpenReport) {
    let c: Arc<dyn Clock> = Arc::new(clock.clone());
    Storage::open(dir, c).expect("ouverture de la base")
}

pub fn sha256_file(path: &Path) -> Vec<u8> {
    Sha256::digest(std::fs::read(path).unwrap()).to_vec()
}

pub fn raw(dir: &Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(dir.join(collabview_store::MAIN_FILE)).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

pub fn raw_outputs(dir: &Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(dir.join(collabview_store::OUTPUTS_FILE)).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

pub fn user_version(path: &Path) -> i64 {
    let c = rusqlite::Connection::open(path).unwrap();
    c.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

pub async fn project(store: &Storage, name: &str) -> Project {
    ProjectRepo::create(
        store,
        NewProject {
            name: name.to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap()
}

pub async fn prompt(store: &Storage, project: &Project, title: &str) -> Prompt {
    PromptRepo::create(
        store,
        NewPrompt {
            project_id: project.id.clone(),
            title: title.to_owned(),
            kind: PromptKind::Code,
            body: format!("print('{title}')"),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap()
    .0
}

pub async fn runtime(store: &Storage, clock: &SimClock, id: &str) -> RuntimeId {
    let id = RuntimeId::parse(id).unwrap();
    let now = clock.now();
    RuntimeRepo::insert(
        store,
        RuntimeRecord {
            id: id.clone(),
            origin: Origin::App,
            key: t4(),
            request_id: Some(uuid::Uuid::from_u128(
                0x8c1d_1a8e_2f4e_4c1a_9b5e_0f0e_5e4c_3b2a,
            )),
            operation_name: None,
            state: RuntimeState::Ready,
            stop_reason: None,
            requested_at: Some(now),
            first_seen_at: now,
            ready_at: Some(now),
            stopped_at: None,
            last_activity_at: now,
            rate: Some(CuRate::new(1.96).unwrap()),
            confirmed_expensive: false,
            session_cap_cu: None,
            stopping_since: None,
        },
    )
    .await
    .unwrap();
    id
}

/// Type T4 standard.
pub fn t4() -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Gpu,
        accelerator: "T4".to_owned(),
        shape: Shape::Standard,
    }
}

pub async fn run(store: &Storage, project: &Project, prompt: &Prompt, rt: &RuntimeId) -> Run {
    RunRepo::create(
        store,
        NewRun {
            project_id: project.id.clone(),
            prompt_id: prompt.id.clone(),
            prompt_version: prompt.current_version,
            runtime_id: rt.clone(),
            kind: collabview_core::repo::RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap()
}

pub fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}
