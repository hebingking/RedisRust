mod redis_client;
mod commands;
pub mod search;
pub use search::worker::run_match_worker;
mod secrets;
mod conn_options;
mod ssh_tunnel;
mod secret_binding;
#[cfg(test)]
mod test_support;

/// The app installs a native-dialog confirmer; tests install their own.
pub use secrets::RebindConfirmer;

use redis_client::RedisState;
use commands::connection::*;
use commands::keys::*;
use commands::bullmq::*;
use commands::analysis::{estimate_db_memory, analysis_page, control_analysis, export_analysis, get_analysis, release_analysis, start_analysis, AnalysisState};
use commands::browse::*;
use commands::viewport::*;
use commands::content_search::{read_content_batch, start_content_search, stop_content_search, stream_range_page, ContentSearchState};
use commands::scope::*;
use commands::streams::{get_stream_entries, stream_add, stream_delete};
use commands::streams::groups::{stream_groups_scoped, stream_consumers_scoped, stream_pending_page};

/// Managed state and the command handler: every command the webview can invoke.
/// Public so the IPC tests (`tests/qa_ipc.rs`) drive exactly the same handler.
pub fn with_commands<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    with_worker(builder, std::env::current_exe().ok())
}

/// Integration tests run inside a test harness and pass the actual application binary.
#[doc(hidden)]
pub fn with_worker<R: tauri::Runtime>(builder: tauri::Builder<R>, worker: Option<std::path::PathBuf>) -> tauri::Builder<R> {
    builder
        .manage(RedisState::new())
        .manage(AnalysisState::default())
        .manage(ContentSearchState::new(worker))
        .invoke_handler(tauri::generate_handler![
            connect_redis,
            disconnect_redis,
            set_active_connection,
            rename_connection,
            set_read_only,
            get_connections,
            test_connection,
            get_server_info,
            scan_keys,
            search_keys,
            get_key_detail,
            set_key_value,
            set_hash_field,
            rename_hash_field,
            delete_keys,
            rename_key,
            set_key_ttl,
            delete_hash_field,
            add_list_item,
            set_list_item,
            delete_list_item,
            add_set_member,
            delete_set_member,
            add_zset_member,
            delete_zset_member,
            create_key,
            execute_command,
            bullmq_discover,
            bullmq_queue_counts,
            bullmq_list_jobs,
            bullmq_get_job,
            bullmq_retry_job,
            bullmq_promote_job,
            bullmq_remove_job,
            bullmq_set_paused,
            bullmq_clean,
            get_stream_entries,
            stream_add,
            stream_delete,
            estimate_db_memory,
            start_analysis,
            control_analysis,
            get_analysis,
            analysis_page,
            export_analysis,
            release_analysis,
            // 作用域化底层接口（RedisRust）
            connection_epoch,
            list_databases,
            get_instance_overview,
            slowlog_get,
            browse_keys,
            start_browse,
            append_browse,
            browse_window,
            release_browse,
            get_key_meta_batch,
            get_key_detail_scoped,
            set_key_value_scoped,
            set_hash_field_scoped,
            rename_hash_field_scoped,
            delete_hash_field_scoped,
            add_list_item_scoped,
            set_list_item_scoped,
            delete_list_item_scoped,
            add_set_member_scoped,
            delete_set_member_scoped,
            add_zset_member_scoped,
            delete_zset_member_scoped,
            delete_keys_scoped,
            rename_key_scoped,
            set_key_ttl_scoped,
            create_key_scoped,
            execute_command_scoped,
            start_content_search,
            read_content_batch,
            stream_range_page,
            stream_groups_scoped,
            stream_consumers_scoped,
            stream_pending_page,
            stop_content_search,
            secrets::secret_store,
            secrets::secret_delete,
            secrets::secret_copy,
            secrets::secret_exists,
            secrets::secret_bind_legacy,
            secrets::secret_rebind,
            // Connection layer: DB switcher, SSH host keys
            select_db,
            set_legacy_context,
            get_keyspace,
            ssh_forget_host_key,
        ])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    with_commands(tauri::Builder::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        // Rust-side only (no webview permission): confirms moving a saved password.
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            use tauri::Manager;
            let handle = app.handle().clone();
            app.manage(secrets::RebindConfirmer::new(move |message| {
                use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
                let mut dialog = handle
                    .dialog()
                    .message(message)
                    .title("Use saved password for a new server?")
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom("Use saved password".into(), "Cancel".into()));
                if let Some(main) = handle.get_webview_window("main") {
                    dialog = dialog.parent(&main);
                }
                dialog.blocking_show()
            }));
            if let Ok(dir) = app.path().app_config_dir() {
                ssh_tunnel::set_known_hosts_path(dir.join("ssh_known_hosts.json"));
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
