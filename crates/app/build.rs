//! Script de build de `collabview-app` : configuration Tauri, capabilities
//! compilées et liste exhaustive des commandes de l'application.
//!
//! Déclarer les commandes dans le manifeste de l'application fait générer
//! une permission `allow-<commande>` par commande : une commande n'est
//! alors appelable par la webview que si la capability la cite
//! (ENF-UIS-002). La liste est la même que celle de
//! `collabview_app::commands::COMMANDS` (test `enf_uis_002_*`).

#![forbid(unsafe_code)]

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&[
        "open_external",
        "pick_directory",
        "reveal_artifact_dir",
        "notice_list",
        "auth_status",
        "auth_start_login",
        "auth_cancel_login",
        "auth_logout",
        "auth_import_client_file",
        "catalog_get",
        "runtime_list",
        "usage_summary",
        "usage_record_balance",
        "settings_get",
        "settings_save",
        "doctor_run",
        "runtime_create",
        "runtime_stop",
        "runtime_stop_all",
        "guard_cancel_countdown",
        "guard_raise_cap",
        "ui_set_lang",
        "project_list",
        "project_get",
        "project_save",
        "project_archive",
        "project_delete",
        "project_add_file",
        "project_pick_output_dir",
        "project_remove_file",
        "prompt_list",
        "prompt_get",
        "prompt_save",
        "prompt_duplicate",
        "prompt_archive",
        "prompt_diff",
        "data_status",
        "data_recover",
        "data_export",
        "data_delete_all",
        "run_list",
        "run_get",
        "run_start",
        "run_output_page",
        "run_output_search",
        "run_output_subscribe",
        "run_output_unsubscribe",
        "guard_event_list",
    ]);
    // Échec explicite : pas de binaire sans capabilities valides.
    if let Err(e) = tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest)) {
        panic!("tauri-build : {e:#}");
    }
}
