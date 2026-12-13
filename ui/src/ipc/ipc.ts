// Canal IPC typé (08 §4). Les types viennent de Rust (`ts-rs`,
// `ipc/generated`, EXF-IPC-003). Toute commande renvoie un `AppError` en
// cas d'échec ; un rejet qui n'en est pas un (refus de Tauri avant la
// commande) devient `IPC_REJECTED`, jamais une valeur par défaut.
import type { AppError } from "./generated/AppError";
import type { AppNotice } from "./generated/AppNotice";
import type { AuthStatus } from "./generated/AuthStatus";
import type { CatalogGetInput } from "./generated/CatalogGetInput";
import type { CatalogView } from "./generated/CatalogView";
import type { ClientImportOutput } from "./generated/ClientImportOutput";
import type { DataDeleteOutput } from "./generated/DataDeleteOutput";
import type { DataExportOutput } from "./generated/DataExportOutput";
import type { DataRecoverInput } from "./generated/DataRecoverInput";
import type { DataRecoverOutput } from "./generated/DataRecoverOutput";
import type { DataStatusView } from "./generated/DataStatusView";
import type { DoctorReport } from "./generated/DoctorReport";
import type { ErrorCode } from "./generated/ErrorCode";
import type { GuardEventPage } from "./generated/GuardEventPage";
import type { GuardRaiseCapInput } from "./generated/GuardRaiseCapInput";
import type { OutputBatch } from "./generated/OutputBatch";
import type { OutputSearchView } from "./generated/OutputSearchView";
import type { PageInput } from "./generated/PageInput";
import type { OpenExternalInput } from "./generated/OpenExternalInput";
import type { PickDirectoryInput } from "./generated/PickDirectoryInput";
import type { PickDirectoryOutput } from "./generated/PickDirectoryOutput";
import type { ProjectDetailView } from "./generated/ProjectDetailView";
import type { ProjectFileAddOutput } from "./generated/ProjectFileAddOutput";
import type { ProjectFileIdInput } from "./generated/ProjectFileIdInput";
import type { ProjectIdInput } from "./generated/ProjectIdInput";
import type { ProjectListInput } from "./generated/ProjectListInput";
import type { ProjectOutputDirOutput } from "./generated/ProjectOutputDirOutput";
import type { ProjectPage } from "./generated/ProjectPage";
import type { ProjectSaveInput } from "./generated/ProjectSaveInput";
import type { ProjectView } from "./generated/ProjectView";
import type { ProjectVolumesView } from "./generated/ProjectVolumesView";
import type { PromptDetailView } from "./generated/PromptDetailView";
import type { PromptDiffInput } from "./generated/PromptDiffInput";
import type { PromptDiffView } from "./generated/PromptDiffView";
import type { PromptDuplicateInput } from "./generated/PromptDuplicateInput";
import type { PromptGetInput } from "./generated/PromptGetInput";
import type { PromptIdInput } from "./generated/PromptIdInput";
import type { PromptListInput } from "./generated/PromptListInput";
import type { PromptPage } from "./generated/PromptPage";
import type { PromptSaveInput } from "./generated/PromptSaveInput";
import type { PromptView } from "./generated/PromptView";
import type { RevealArtifactDirInput } from "./generated/RevealArtifactDirInput";
import type { RunDetailView } from "./generated/RunDetailView";
import type { RunIdInput } from "./generated/RunIdInput";
import type { RunListInput } from "./generated/RunListInput";
import type { RunOutputPageInput } from "./generated/RunOutputPageInput";
import type { RunOutputSearchInput } from "./generated/RunOutputSearchInput";
import type { RunOutputSubscribeInput } from "./generated/RunOutputSubscribeInput";
import type { RunOutputUnsubscribeInput } from "./generated/RunOutputUnsubscribeInput";
import type { RunPage } from "./generated/RunPage";
import type { RunStartInput } from "./generated/RunStartInput";
import type { RunView } from "./generated/RunView";
import type { RuntimeCreateInput } from "./generated/RuntimeCreateInput";
import type { RuntimeIdInput } from "./generated/RuntimeIdInput";
import type { RuntimeListView } from "./generated/RuntimeListView";
import type { RuntimeStopAllInput } from "./generated/RuntimeStopAllInput";
import type { RuntimeView } from "./generated/RuntimeView";
import type { Settings } from "./generated/Settings";
import type { SettingsSaveInput } from "./generated/SettingsSaveInput";
import type { StopAllView } from "./generated/StopAllView";
import type { SubscriptionView } from "./generated/SubscriptionView";
import type { UiSetLangInput } from "./generated/UiSetLangInput";
import type { UsageRecordBalanceInput } from "./generated/UsageRecordBalanceInput";
import type { UsageSample } from "./generated/UsageSample";
import type { UsageSummary } from "./generated/UsageSummary";
import type { UsageSummaryInput } from "./generated/UsageSummaryInput";

type NoInput = Record<string, never>;

/** Commandes, entrées et sorties (une ligne par commande de `COMMANDS`). */
export interface Commands {
  open_external: { input: OpenExternalInput; output: null };
  pick_directory: { input: PickDirectoryInput; output: PickDirectoryOutput };
  reveal_artifact_dir: { input: RevealArtifactDirInput; output: null };
  notice_list: { input: NoInput; output: AppNotice[] };
  auth_status: { input: NoInput; output: AuthStatus };
  auth_start_login: { input: NoInput; output: AuthStatus };
  auth_cancel_login: { input: NoInput; output: AuthStatus };
  auth_logout: { input: NoInput; output: AuthStatus };
  auth_import_client_file: { input: NoInput; output: ClientImportOutput };
  catalog_get: { input: CatalogGetInput; output: CatalogView };
  runtime_list: { input: PageInput; output: RuntimeListView };
  usage_summary: { input: UsageSummaryInput; output: UsageSummary };
  usage_record_balance: { input: UsageRecordBalanceInput; output: UsageSample };
  settings_get: { input: NoInput; output: Settings };
  settings_save: { input: SettingsSaveInput; output: Settings };
  doctor_run: { input: NoInput; output: DoctorReport };
  runtime_create: { input: RuntimeCreateInput; output: RuntimeView };
  runtime_stop: { input: RuntimeIdInput; output: RuntimeView };
  runtime_stop_all: { input: RuntimeStopAllInput; output: StopAllView };
  guard_cancel_countdown: { input: RuntimeIdInput; output: RuntimeView };
  guard_raise_cap: { input: GuardRaiseCapInput; output: RuntimeView };
  ui_set_lang: { input: UiSetLangInput; output: null };
  project_list: { input: ProjectListInput; output: ProjectPage };
  project_get: { input: ProjectIdInput; output: ProjectDetailView };
  project_save: { input: ProjectSaveInput; output: ProjectView };
  project_archive: { input: ProjectIdInput; output: ProjectView };
  project_delete: { input: ProjectIdInput; output: ProjectVolumesView };
  project_add_file: { input: ProjectIdInput; output: ProjectFileAddOutput };
  project_pick_output_dir: { input: ProjectIdInput; output: ProjectOutputDirOutput };
  project_remove_file: { input: ProjectFileIdInput; output: null };
  prompt_list: { input: PromptListInput; output: PromptPage };
  prompt_get: { input: PromptGetInput; output: PromptDetailView };
  prompt_save: { input: PromptSaveInput; output: PromptDetailView };
  prompt_duplicate: { input: PromptDuplicateInput; output: PromptDetailView };
  prompt_archive: { input: PromptIdInput; output: PromptView };
  prompt_diff: { input: PromptDiffInput; output: PromptDiffView };
  data_status: { input: NoInput; output: DataStatusView };
  data_recover: { input: DataRecoverInput; output: DataRecoverOutput };
  data_export: { input: NoInput; output: DataExportOutput };
  data_delete_all: { input: NoInput; output: DataDeleteOutput };
  run_list: { input: RunListInput; output: RunPage };
  run_get: { input: RunIdInput; output: RunDetailView };
  run_start: { input: RunStartInput; output: RunView };
  run_output_page: { input: RunOutputPageInput; output: OutputBatch };
  run_output_search: { input: RunOutputSearchInput; output: OutputSearchView };
  run_output_subscribe: { input: RunOutputSubscribeInput; output: SubscriptionView };
  run_output_unsubscribe: { input: RunOutputUnsubscribeInput; output: null };
  guard_event_list: { input: PageInput; output: GuardEventPage };
}

/** Appel typé d'une commande, lié à un `Invoker`. */
export type Api = <K extends keyof Commands>(cmd: K, input: Commands[K]["input"]) => Promise<Commands[K]["output"]>;

/** `Api` sur un `Invoker` : rejette avec `IpcError`. */
export function createApi(invoker: Invoker): Api {
  return (cmd, input) => call(invoker, cmd, input);
}

export type Invoker = (cmd: string, args: Record<string, unknown>) => Promise<unknown>;

/** Erreur levée par `call` : porte l'`AppError`. */
export class IpcError extends Error {
  readonly appError: AppError;
  constructor(appError: AppError) {
    super(`${appError.code} (${appError.correlationId})`);
    this.name = "IpcError";
    this.appError = appError;
  }
}

const KINDS: readonly string[] = ["retryable", "user_action", "fatal"];

function isStringRecord(v: unknown): v is Record<string, string> {
  return (
    typeof v === "object" &&
    v !== null &&
    !Array.isArray(v) &&
    Object.values(v).every((x) => typeof x === "string")
  );
}

/** Vrai si `v` a exactement la forme d'un `AppError` (02 §4). */
export function isAppError(v: unknown): v is AppError {
  if (typeof v !== "object" || v === null) return false;
  const o = v as Record<string, unknown>;
  return (
    typeof o["code"] === "string" &&
    /^[A-Z][A-Z0-9_]*$/.test(o["code"]) &&
    typeof o["messageKey"] === "string" &&
    o["messageKey"] === `error.${o["code"]}` &&
    isStringRecord(o["params"]) &&
    typeof o["kind"] === "string" &&
    KINDS.includes(o["kind"]) &&
    typeof o["correlationId"] === "string"
  );
}

const DETAIL_MAX = 200;

/** Rejet quelconque → `AppError` (`IPC_REJECTED` s'il n'en est pas un). */
export function toAppError(rejection: unknown): AppError {
  if (isAppError(rejection)) return rejection;
  const code: ErrorCode = "IPC_REJECTED";
  const detail =
    rejection instanceof Error ? rejection.message : typeof rejection === "string" ? rejection : JSON.stringify(rejection);
  return {
    code,
    messageKey: `error.${code}`,
    params: { detail: (detail ?? "").slice(0, DETAIL_MAX) },
    kind: "fatal",
    correlationId: "",
  };
}

/** Appelle une commande ; rejette avec `IpcError` en cas d'échec. */
export async function call<K extends keyof Commands>(
  invoker: Invoker,
  cmd: K,
  input: Commands[K]["input"],
): Promise<Commands[K]["output"]> {
  try {
    return (await invoker(cmd, input as Record<string, unknown>)) as Commands[K]["output"];
  } catch (rejection: unknown) {
    throw new IpcError(toAppError(rejection));
  }
}
