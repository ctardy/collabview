//! Types TypeScript générés depuis Rust (08 §4, EXF-IPC-003) : un fichier
//! par type dans `ui/src/ipc/generated/`. Le test échoue si un fichier
//! commité diffère de la génération ; `COLLABVIEW_UPDATE_BINDINGS=1` les
//! réécrit (puis relire le diff avant de commiter).

// ENF-CNC-005 : module de test (`cfg(test)`), fichiers lus et écrits hors du
// code livré.
#![allow(clippy::disallowed_methods)]

use std::path::PathBuf;

use ts_rs::{Config, TS};

use crate::artifacts::RevealArtifactDirInput;
use crate::data_views::{
    BackupKindView, BackupView, DataDeleteOutput, DataExportOutput, DataExportView,
    DataRecoverInput, DataRecoverOutput, DataSizesView, DataStatusView, DeletedItemView,
    IntegrityView, RecoveryActionView,
};
use crate::directory::{DirectoryPurpose, PickDirectoryInput, PickDirectoryOutput};
use crate::error::{AppError, AppErrorKind, ErrorCode};
use crate::external::{ExternalLink, OpenExternalInput};
use crate::notices::{AppNotice, NoticeLevel};
use crate::pilot_views::{
    ClosureCostView, CountdownView, GuardAlert, GuardRaiseCapInput, PilotRuntimeView,
    PilotStatusView, RuntimeCreateInput, RuntimeIdInput, RuntimeStopAllInput, SpecKeyInput,
    StopAllView, StopOutcomeView, StopReport, UiLang, UiSetLangInput,
};
use crate::project_views::{
    DiffLineView, DiffOpView, ProjectDetailView, ProjectFileAddOutput, ProjectFileIdInput,
    ProjectFileView, ProjectIdInput, ProjectListInput, ProjectOutputDirOutput, ProjectPage,
    ProjectSaveInput, ProjectView, ProjectVolumesView, PromptDetailView, PromptDiffInput,
    PromptDiffView, PromptDuplicateInput, PromptGetInput, PromptIdInput, PromptKindView,
    PromptListInput, PromptPage, PromptSaveInput, PromptVersionSummary, PromptVersionView,
    PromptView,
};
use crate::run_views::{
    FailureReasonView, GuardEventPage, GuardEventView, OutputBatch, OutputGapView, OutputLineView,
    OutputSearchView, PageInput, RunDetailView, RunIdInput, RunKindView, RunListFilter,
    RunListInput, RunOutputPageInput, RunOutputSearchInput, RunOutputSubscribeInput,
    RunOutputUnsubscribeInput, RunPage, RunStartInput, RunStateView, RunView, SearchHitView,
    SubscriptionView,
};
use crate::views::{
    AuthStateView, AuthStatus, BalanceView, CatalogGetInput, CatalogView, CheckLineView,
    CheckStatusView, ClientImportOutcome, ClientImportOutput, DoctorReport, EstimateView,
    ExpirySourceView, ExpiryView, OAuthScopesView, RateEntry, RateSourceView, RateView,
    RuntimeListView, RuntimeSpecView, RuntimeView, Settings, SettingsSaveInput,
    UsageRecordBalanceInput, UsageSample, UsageSampleSource, UsageSummary, UsageSummaryInput,
    VaultCauseView,
};

fn generated_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ui/src/ipc/generated")
}

/// (nom du fichier, contenu généré) de chaque type IPC.
pub(crate) fn generate() -> Vec<(String, String)> {
    fn one<T: TS + 'static>(cfg: &Config) -> (String, String) {
        let text = T::export_to_string(cfg).unwrap_or_else(|e| panic!("{e}"));
        (format!("{}.ts", T::ident(cfg)), text)
    }
    let cfg = Config::new();
    vec![
        one::<AppError>(&cfg),
        one::<AppErrorKind>(&cfg),
        one::<ErrorCode>(&cfg),
        one::<ExternalLink>(&cfg),
        one::<OpenExternalInput>(&cfg),
        one::<DirectoryPurpose>(&cfg),
        one::<PickDirectoryInput>(&cfg),
        one::<PickDirectoryOutput>(&cfg),
        one::<RevealArtifactDirInput>(&cfg),
        one::<AppNotice>(&cfg),
        one::<NoticeLevel>(&cfg),
        one::<AuthStateView>(&cfg),
        one::<VaultCauseView>(&cfg),
        one::<ExpirySourceView>(&cfg),
        one::<ExpiryView>(&cfg),
        one::<AuthStatus>(&cfg),
        one::<ClientImportOutcome>(&cfg),
        one::<ClientImportOutput>(&cfg),
        one::<CatalogGetInput>(&cfg),
        one::<RateSourceView>(&cfg),
        one::<RateView>(&cfg),
        one::<RuntimeSpecView>(&cfg),
        one::<CatalogView>(&cfg),
        one::<RuntimeView>(&cfg),
        one::<RuntimeListView>(&cfg),
        one::<UsageSummaryInput>(&cfg),
        one::<EstimateView>(&cfg),
        one::<BalanceView>(&cfg),
        one::<UsageSummary>(&cfg),
        one::<UsageRecordBalanceInput>(&cfg),
        one::<UsageSampleSource>(&cfg),
        one::<UsageSample>(&cfg),
        one::<OAuthScopesView>(&cfg),
        one::<RateEntry>(&cfg),
        one::<Settings>(&cfg),
        one::<SettingsSaveInput>(&cfg),
        one::<CheckStatusView>(&cfg),
        one::<CheckLineView>(&cfg),
        one::<DoctorReport>(&cfg),
        one::<SpecKeyInput>(&cfg),
        one::<RuntimeCreateInput>(&cfg),
        one::<RuntimeIdInput>(&cfg),
        one::<RuntimeStopAllInput>(&cfg),
        one::<GuardRaiseCapInput>(&cfg),
        one::<CountdownView>(&cfg),
        one::<ClosureCostView>(&cfg),
        one::<PilotRuntimeView>(&cfg),
        one::<PilotStatusView>(&cfg),
        one::<StopOutcomeView>(&cfg),
        one::<StopReport>(&cfg),
        one::<StopAllView>(&cfg),
        one::<GuardAlert>(&cfg),
        one::<UiLang>(&cfg),
        one::<UiSetLangInput>(&cfg),
        one::<ProjectListInput>(&cfg),
        one::<ProjectOutputDirOutput>(&cfg),
        one::<ProjectIdInput>(&cfg),
        one::<ProjectSaveInput>(&cfg),
        one::<ProjectFileIdInput>(&cfg),
        one::<ProjectView>(&cfg),
        one::<ProjectPage>(&cfg),
        one::<ProjectFileView>(&cfg),
        one::<ProjectDetailView>(&cfg),
        one::<ProjectVolumesView>(&cfg),
        one::<ProjectFileAddOutput>(&cfg),
        one::<PromptKindView>(&cfg),
        one::<PromptListInput>(&cfg),
        one::<PromptGetInput>(&cfg),
        one::<PromptSaveInput>(&cfg),
        one::<PromptIdInput>(&cfg),
        one::<PromptDuplicateInput>(&cfg),
        one::<PromptDiffInput>(&cfg),
        one::<PromptView>(&cfg),
        one::<PromptPage>(&cfg),
        one::<PromptVersionView>(&cfg),
        one::<PromptVersionSummary>(&cfg),
        one::<PromptDetailView>(&cfg),
        one::<DiffOpView>(&cfg),
        one::<DiffLineView>(&cfg),
        one::<PromptDiffView>(&cfg),
        one::<IntegrityView>(&cfg),
        one::<DataSizesView>(&cfg),
        one::<BackupKindView>(&cfg),
        one::<BackupView>(&cfg),
        one::<DataStatusView>(&cfg),
        one::<RecoveryActionView>(&cfg),
        one::<DataRecoverInput>(&cfg),
        one::<DataRecoverOutput>(&cfg),
        one::<DataExportView>(&cfg),
        one::<DataExportOutput>(&cfg),
        one::<DeletedItemView>(&cfg),
        one::<DataDeleteOutput>(&cfg),
        one::<RunStateView>(&cfg),
        one::<RunKindView>(&cfg),
        one::<FailureReasonView>(&cfg),
        one::<RunView>(&cfg),
        one::<RunDetailView>(&cfg),
        one::<RunListFilter>(&cfg),
        one::<RunListInput>(&cfg),
        one::<RunPage>(&cfg),
        one::<RunIdInput>(&cfg),
        one::<RunStartInput>(&cfg),
        one::<RunOutputPageInput>(&cfg),
        one::<OutputLineView>(&cfg),
        one::<OutputGapView>(&cfg),
        one::<OutputBatch>(&cfg),
        one::<RunOutputSearchInput>(&cfg),
        one::<SearchHitView>(&cfg),
        one::<OutputSearchView>(&cfg),
        one::<RunOutputSubscribeInput>(&cfg),
        one::<SubscriptionView>(&cfg),
        one::<RunOutputUnsubscribeInput>(&cfg),
        one::<PageInput>(&cfg),
        one::<GuardEventView>(&cfg),
        one::<GuardEventPage>(&cfg),
    ]
}

#[test]
fn exf_ipc_003_generated_typescript_matches_committed_files() {
    let dir = generated_dir();
    let update = std::env::var("COLLABVIEW_UPDATE_BINDINGS").as_deref() == Ok("1");
    let files = generate();
    if update {
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in &files {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }
    let mut expected: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    expected.sort();
    let mut present: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    present.sort();
    assert_eq!(present, expected, "fichiers générés en trop ou manquants");
    for (name, text) in files {
        let committed = std::fs::read_to_string(dir.join(&name))
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(
            committed, text,
            "{name} diffère de la génération : COLLABVIEW_UPDATE_BINDINGS=1 cargo test -p collabview-app exf_ipc_003"
        );
    }
}

/// Noms des champs (`nom:` ou `nom?:`) d'un fichier généré.
fn field_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with("//") || line.starts_with('*') || line.starts_with("/*") {
            continue;
        }
        for part in line.split(['{', ',', ';']) {
            if let Some((name, _)) = part.split_once(':') {
                let name = name.trim().trim_end_matches('?');
                if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    out.push(name.to_owned());
                }
            }
        }
    }
    out
}

#[test]
fn exf_ipc_002_generated_types_carry_no_secret_field() {
    // Champs qui porteraient un secret (jeton OAuth, jeton court,
    // `connectionInfo.url`) : aucun type IPC ne doit en avoir. Seule
    // exception, nommée : le booléen `refresh` de `CatalogGetInput`
    // (`catalog_get { refresh }`, 08 §4), qui ne porte aucun jeton.
    const FORBIDDEN: &[&str] = &[
        "token",
        "secret",
        "refresh",
        "password",
        "connection",
        "proxy",
        "verifier",
        "url",
    ];
    let mut all = Vec::new();
    for (name, text) in generate() {
        for field in field_names(&text) {
            let lower = field.to_lowercase();
            if name == "CatalogGetInput.ts" && field == "refresh" {
                all.push(field);
                continue;
            }
            for f in FORBIDDEN {
                assert!(!lower.contains(f), "{name} : champ « {field} »");
            }
            all.push(field);
        }
    }
    // Le lecteur de champs voit bien les champs (preuve qu'il sait échouer).
    for expected in [
        "code",
        "messageKey",
        "correlationId",
        "link",
        "path",
        "run_id",
        "active",
        "refresh",
        "account_email",
        "fetched_at",
    ] {
        assert!(
            all.iter().any(|f| f == expected),
            "{expected} non lu : {all:?}"
        );
    }
    assert_eq!(
        field_names("export type X = { accessToken: string, };"),
        ["accessToken"]
    );
}
