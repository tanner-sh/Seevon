mod appearance;
mod asset;
mod capture;
mod commands;
mod context_menu;
mod detail_window;
mod devbridge;
mod shortcuts;
mod state;
mod transfers;
mod tray;
mod updater;
mod viewer_window;

use commands::{
    activity, attention, code_refs, gitlab, jira, jira_index, jira_tools, search, session,
    settings, tasks, webhooks, weekly, wiki, worklog, workspace,
};
use seevon_core::secrets::Store;
use tauri::Manager;

macro_rules! app_invoke_handler {
    ($($extra:path),* $(,)?) => {
        tauri::generate_handler![
            transfers::transfer_list,
            transfers::transfer_download,
            transfers::transfer_upload,
            transfers::transfer_action,
            transfers::transfer_show,
            updater::app_update_state,
            updater::app_update_save_settings,
            updater::app_update_check,
            updater::app_update_download,
            updater::app_update_cancel,
            updater::app_update_preflight,
            updater::app_update_install,
            appearance::ui_glass,
            detail_window::ui_open_detail_window,
            viewer_window::ui_open_viewer_window,
            viewer_window::ui_viewer_target,
            detail_window::ui_navigate_main,
            context_menu::menu_popup,
            settings::get_settings,
            settings::save_settings,
            settings::clear_token,
            settings::test_connection,
            settings::mcp_get_settings,
            settings::mcp_save_settings,
            settings::audit_logs,
            settings::cli_mcp_status,
            settings::cli_install_path,
            webhooks::webhook_settings_get,
            webhooks::webhook_settings_save,
            webhooks::webhook_endpoints_list,
            webhooks::webhook_endpoint_save,
            webhooks::webhook_endpoint_delete,
            webhooks::webhook_endpoint_test,
            webhooks::webhook_deliveries_list,
            webhooks::webhook_delivery_retry,
            webhooks::webhook_poll_now,
            jira::jira_cached_search,
            jira::jira_search,
            jira::jira_lookup_issue,
            jira::jira_fields,
            jira::jira_my_worklogs,
            jira::jira_issue,
            jira::jira_transitions,
            jira::jira_transition,
            jira::jira_add_comment,
            jira::jira_update_comment,
            jira::jira_comment_levels,
            jira::jira_delete_comment,
            jira::jira_me,
            jira::jira_assign,
            jira::jira_watchers,
            jira::jira_set_watching,
            jira::jira_set_watcher,
            jira::jira_votes,
            jira::jira_set_vote,
            jira::jira_priorities,
            jira::jira_set_priority,
            jira::jira_favourite_filters,
            jira_index::jira_similar_issues,
            jira_index::jira_index_status,
            jira_index::jira_index_sync,
            jira_index::jira_index_rebuild,
            jira_index::jira_index_search,
            jira_index::jira_viewed,
            jira_index::jira_mark_viewed,
            jira_tools::jira_tools_settings,
            jira_tools::jira_save_tools_settings,
            jira_tools::jira_reminders,
            activity::jira_activity,
            activity::jira_activity_poll,
            activity::jira_activity_read,
            jira::jira_upload_attachments,
            jira::jira_delete_attachment,
            jira::jira_copy_attachment,
            jira::copy_asset_image,
            jira::local_image_preview,
            jira::jira_open_attachment,
            jira::jira_download_attachment,
            jira::jira_preview_attachment,
            jira::jira_personal_stats,
            jira::jira_edit_fields,
            jira::jira_update_issue,
            jira::jira_cached_create_projects,
            jira::jira_create_projects,
            jira::jira_create_fields,
            jira::jira_create_issue,
            jira::jira_find_users,
            jira::jira_suggested_assignees,
            jira::jira_suggest_labels,
            jira::jira_search_epics,
            jira::jira_epic_issues,
            jira::jira_pick_issues,
            jira::jira_link_types,
            jira::jira_add_link,
            jira::jira_delete_link,
            jira::jira_worklogs,
            jira::jira_save_worklog,
            jira::jira_delete_worklog,
            jira::jira_history,
            jira::jira_render_wiki,
            jira::jira_save_pasted_image,
            weekly::weekly_load,
            weekly::weekly_save,
            weekly::weekly_create_week,
            weekly::weekly_draft,
            wiki::wiki_cached_spaces,
            wiki::wiki_spaces,
            wiki::wiki_space_roots,
            wiki::wiki_children,
            wiki::wiki_page,
            wiki::wiki_resolve,
            wiki::wiki_attachments,
            commands::wiki_attachments::wiki_upload_attachment,
            commands::wiki_attachments::wiki_stage_attachment,
            commands::wiki_attachments::wiki_discard_attachments,
            wiki::wiki_recent,
            wiki::wiki_versions,
            wiki::wiki_diff,
            wiki::wiki_version_html,
            wiki::wiki_page_version,
            wiki::wiki_comments,
            wiki::wiki_add_comment,
            wiki::wiki_set_task,
            wiki::wiki_users,
            wiki::wiki_search,
            wiki::wiki_issue_pages,
            code_refs::issue_code_refs,
            code_refs::code_related_issues,
            wiki::wiki_edit,
            wiki::wiki_new_page,
            wiki::wiki_templates,
            wiki::wiki_preview_save,
            wiki::wiki_binding,
            wiki::wiki_save,
            wiki::wiki_create,
            wiki::wiki_prepare_kb_storage,
            wiki::wiki_conflict_diff,
            wiki::wiki_index_status,
            wiki::wiki_index_sync,
            wiki::wiki_index_rebuild,
            wiki::wiki_tools_settings,
            wiki::wiki_save_tools_settings,
            gitlab::gl_cached_projects,
            gitlab::gl_projects,
            gitlab::gl_project,
            gitlab::gl_project_by_path,
            gitlab::gl_branches,
            gitlab::gl_tree,
            gitlab::gl_file,
            gitlab::gl_commits,
            gitlab::gl_commit,
            gitlab::gl_compare,
            gitlab::gl_me,
            gitlab::gl_merge_requests,
            gitlab::gl_project_merge_requests,
            gitlab::gl_merge_request,
            gitlab::gl_mr_changes,
            gitlab::gl_mr_commits,
            gitlab::gl_mr_discussions,
            gitlab::gl_mr_approvals,
            gitlab::gl_mr_add_note,
            gitlab::gl_mr_reply,
            gitlab::gl_mr_edit_note,
            gitlab::gl_mr_delete_note,
            gitlab::gl_mr_resolve,
            gitlab::gl_mr_approve,
            gitlab::gl_mr_merge,
            gitlab::gl_mr_update,
            gitlab::gl_mr_create,
            gitlab::gl_pipelines,
            gitlab::gl_pipeline_jobs,
            search::global_search,
            session::web_access_status,
            session::web_login,
            session::web_logout,
            workspace::ws_todos,
            workspace::ws_save_todo,
            workspace::ws_set_todo_done,
            workspace::ws_move_todo,
            workspace::ws_delete_todo,
            workspace::ws_restore_todo,
            workspace::ws_deleted_todos,
            workspace::ws_refresh_jira_todos,
            workspace::ws_docs,
            workspace::ws_doc,
            workspace::ws_full_docs,
            workspace::ws_save_doc,
            workspace::ws_patch_doc_with_summary,
            workspace::ws_move_doc,
            workspace::ws_delete_doc,
            workspace::ws_deleted_docs,
            workspace::ws_restore_doc,
            workspace::ws_tags,
            workspace::ws_backlinks,
            workspace::ws_search,
            workspace::ws_save_asset,
            workspace::ws_open_asset,
            workspace::ws_download_asset,
            workspace::ws_preview_asset,
            workspace::ws_backup,
            workspace::ws_restore,
            workspace::ws_settings,
            workspace::ws_save_settings,
            workspace::ws_sync,
            workspace::ws_wiki_page,
            workspace::ws_publish_to_wiki,
            workspace::kb_publish_to_wiki,
            workspace::kb_clip_jira,
            workspace::kb_clip_wiki,
            devbridge::dev_eval_result,
            workspace::ws_save_capture_shortcut,
            attention::today_attention,
            worklog::ws_worklog,
            capture::capture_hide,
            capture::capture_clipboard,
            capture::clipboard_read_text,
            $($extra,)*
        ]
    };
}

pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .register_asynchronous_uri_scheme_protocol("seevon", asset::handle)
        .setup(|app| {
            let base_paths = if std::env::var_os("SEEVON_HOME").is_some_and(|v| !v.is_empty())
                || std::env::var("SEEVON_PROFILE")
                    .ok()
                    .map(|p| p.trim().to_string())
                    .is_some_and(|p| !p.is_empty() && p != "default")
            {
                seevon_core::AppPaths::resolve(None)?
            } else {
                seevon_core::AppPaths {
                    config_dir: app.path().app_config_dir()?,
                    data_dir: app.path().app_data_dir()?,
                    cache_dir: app.path().app_cache_dir()?,
                }
            };
            // 开发版每次编译签名都会变，钥匙串会反复要求授权，因此统一由 Store::default_for 按构建模式与 Profile 选择后端
            let store = Store::default_for(&base_paths.config_dir);
            app.manage(state::AppState::load(
                app.handle().clone(),
                base_paths.config_dir,
                base_paths.cache_dir,
                base_paths.data_dir,
                store,
            )?);
            app.manage(transfers::Transfers::load(app.handle()));
            let initial_updates = app.state::<state::AppState>().ctx.config().updates;
            app.manage(updater::AppUpdater::new(app.handle(), initial_updates));
            app.manage(viewer_window::ViewerWindows::default());
            appearance::setup(app.handle());
            updater::spawn_background_check_loop(app.handle().clone());
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    handle.state::<state::AppState>().start_ipc().await;
                });
            }
            tauri::async_runtime::spawn(session::keep_alive_loop(app.handle().clone()));
            tauri::async_runtime::spawn(workspace::sync_loop(app.handle().clone()));
            tauri::async_runtime::spawn(jira_index::sync_loop(app.handle().clone()));
            tauri::async_runtime::spawn(wiki::sync_loop(app.handle().clone()));
            tauri::async_runtime::spawn(attention::alert_loop(app.handle().clone()));
            tray::setup(app.handle())?;
            capture::setup(app.handle())?;
            // 本机测试通道只在开发构建中启动
            if cfg!(debug_assertions) {
                devbridge::start(app.handle());
            }
            Ok(())
        });

    let builder = builder.invoke_handler(app_invoke_handler![
        tasks::task_list,
        tasks::task_get,
        tasks::task_workbench,
        tasks::task_source_references,
        tasks::task_coordinate,
        tasks::task_workspace_preview,
        tasks::task_group_list,
        tasks::task_group_create,
        tasks::task_group_retry_failed,
        tasks::task_events,
        tasks::task_diff,
        tasks::task_create,
        tasks::task_update_draft,
        tasks::task_submit,
        tasks::task_archive_answer,
        tasks::task_recover_delivery,
        tasks::task_transition_status,
        tasks::task_steer,
        tasks::task_queue_input,
        tasks::task_queue_update,
        tasks::task_queue_remove,
        tasks::task_interrupt,
        tasks::task_revert_checkpoint,
        tasks::task_switch_modes,
        tasks::task_switch_profile,
        tasks::task_provide_input,
        tasks::task_decide_approval,
        tasks::task_pause,
        tasks::task_resume,
        tasks::task_retry,
        tasks::task_cancel,
        tasks::task_delete,
        tasks::task_run_validation,
        tasks::task_land_deliverables,
        tasks::task_apply_patch,
        tasks::task_open_terminal,
        tasks::workflow_templates,
        tasks::agent_providers_discover,
        tasks::agent_profiles,
        tasks::agent_profile_probe,
        tasks::agent_provider_models,
        tasks::agent_profile_save,
        tasks::agent_profile_delete,
        tasks::task_approvals,
        tasks::artifact_list,
        tasks::artifact_get,
        tasks::intelligence_get_settings,
        tasks::intelligence_save_settings,
        tasks::daemon_status,
        tasks::daemon_start,
        tasks::daemon_stop,
        tasks::object_links_for,
    ]);

    builder
        // 关闭主窗口只是隐藏，应用继续在后台同步、提醒；从托盘或程序坞图标重新打开，⌘Q 或托盘菜单“退出”才退出
        .on_window_event(|window, event| match (window.label(), event) {
            ("main", tauri::WindowEvent::CloseRequested { api, .. }) => {
                api.prevent_close();
                let _ = window.hide();
            }
            // 快速记录窗口：关闭只是隐藏；切到别的应用时自动收起
            (capture::CAPTURE_LABEL, tauri::WindowEvent::CloseRequested { api, .. }) => {
                api.prevent_close();
                capture::hide(window.app_handle());
            }
            (capture::CAPTURE_LABEL, tauri::WindowEvent::Focused(false)) => {
                let _ = window.hide();
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("启动 Seevon 失败")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { api, .. } => {
                tray::handle_exit_requested(app, &api);
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => {
                tray::show_main(app);
            }
            _ => {}
        });
}
