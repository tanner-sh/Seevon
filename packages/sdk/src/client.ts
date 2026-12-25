import type {
  ActivityEvent,
  ActivityFeed,
  AgentProfile,
  AppUpdatePreflight,
  AppUpdateSettings,
  AppUpdateState,
  Approval,
  Approvals,
  Artifact,
  Attachment,
  AttachmentPreview,
  AttentionView,
  AuditLogEntry,
  Backlink,
  Branch,
  CliMcpStatus,
  CodeRef,
  CodeTarget,
  Comment,
  CommentLevel,
  CommentVisibility,
  Commit,
  CommitDetail,
  Comparison,
  ConnectionInfo,
  CreateProject,
  CreateTaskInput,
  DaemonStatus,
  DiffScopeKind,
  DiscoveredProvider,
  Discussion,
  Doc,
  DocInput,
  DocPatch,
  DocKind,
  DocSummary,
  Draft,
  EpicIssues,
  FieldInfo,
  FieldMeta,
  FileContent,
  FileDiff,
  GlProjectRef,
  GlUser,
  HistoryEntry,
  IndexQuery,
  IndexStatus,
  IntelligenceConfig,
  IntelligenceSettingsView,
  InteractionMode,
  IssueDetail,
  IssueHit,
  IssueRef,
  IssueSummary,
  IssueText,
  JiraFilter,
  JiraPersonalStats,
  JiraTodoSync,
  JiraToolsSettings,
  KbPublishResult,
  LandDeliverablesInput,
  LandDeliverablesOutput,
  LineAnnotation,
  LinkType,
  McpAccessConfig,
  MergeRequest,
  MrNote,
  MrQuery,
  MrScope,
  NotePosition,
  ObjectLink,
  OutlineItem,
  PermissionMode,
  Pipeline,
  PipelineJob,
  Priority,
  Project,
  ProviderModelCatalog,
  ProviderModelsInput,
  ProviderProbeResult,
  RelatedIssue,
  ReminderIssueChange,
  Reminders,
  SaveAgentProfileInput,
  SaveResult,
  SaveWebhookEndpointInput,
  SearchOptions,
  SearchResult,
  SearchResults,
  Service,
  Settings,
  SettingsInput,
  SimilarIssues,
  SteerOutcome,
  SyncReport,
  TEMPLATE_KIND,
  Task,
  TaskDiffView,
  TaskEventEnvelope,
  TaskSourceReference,
  TaskStatus,
  TaskWorkbenchView,
  CreateTaskGroupInput,
  CreateTaskGroupOutput,
  NodeAction,
  NodeResource,
  RetryGroupOutput,
  TaskGroupView,
  WorkspacePreview,
  Todo,
  TodoInput,
  Transition,
  TreeEntry,
  UserRef,
  ValidationResult,
  Votes,
  Watchers,
  WebAccess,
  WebhookDeliveryRecord,
  WebhookEndpointView,
  WebhookPollReport,
  WebhookSettingsConfig,
  WebhookSettingsView,
  WebhookTestResult,
  WeeklyView,
  WikiAttachmentSource,
  WikiComment,
  WikiConflictDiff,
  WikiDraftAttachment,
  WikiEditSession,
  WikiIndexStatus,
  WikiNode,
  WikiPageDetail,
  WikiPageHit,
  WikiQuery,
  WikiRecent,
  WikiSavePreview,
  WikiSearchResult,
  WikiSpace,
  WikiTemplate,
  WikiToolsSettings,
  WikiVersion,
  WorkLog,
  WorkflowTemplate,
  Worklog,
  WorklogInput,
  WorkspaceBackupInfo,
  WorkspaceHit,
  WorkspaceSettings,
} from "@seevon/types";

import type { SeevonTransport } from "./transport";

export type * from "@seevon/types";

export const WORKSPACE_SYNCED_EVENT = "workspace-synced";
export const TRAY_EVENT = "tray-action";
export const NAVIGATE_MAIN_EVENT = "navigate-main";
export const DETAIL_LOCATION_EVENT = "detail-window-location";
export const WIKI_PAGE_CHANGED_EVENT = "wiki-page-changed";
export const ATTENTION_EVENT = "attention-changed";
export const TASKS_EVENT = "tasks-changed";
export const TASK_STREAM_EVENT = "task-event-stream";
export const WEB_SESSION_EVENT = "web-session";
export const JIRA_INDEX_EVENT = "jira-index-changed";
export const WIKI_INDEX_EVENT = "wiki-index-changed";
export const TRANSFER_PROGRESS_EVENT = "transfer-progress";
export const SETTINGS_CHANGED_EVENT = "settings-changed";
export const ACTIVITY_CHANGED_EVENT = "activity-changed";
export const APP_UPDATE_EVENT = "app-update-state";
export const JIRA_ISSUE_CHANGED_EVENT = "seevon-jira-issue-changed";
export const WEBHOOKS_CHANGED_EVENT = "webhooks-changed";
export const CAPTURE_OPEN_EVENT = "capture-open";

export type DetailWindowTarget =
  | { kind: "jira"; key: string }
  | { kind: "wiki"; id: string; anchor?: string }
  | { kind: "gitlab-project"; projectId: number; gitRef?: string; gitPath?: string; gitKind?: "blob" | "tree" | "commits" }
  | { kind: "gitlab-mr"; projectId: number; iid: number }
  | { kind: "gitlab-commit"; projectId: number; sha: string };

type EditorFiles = { session: string; paths: string[] };

export type ViewerWindowTarget =
  | { kind: "images"; service: Service; images: { source: string; title: string; filename?: string }[]; index: number }
  | { kind: "attachments"; source?: string; service: Service; attachments: Attachment[]; index: number };

export function createSeevonClient(transport: SeevonTransport) {
  const call = <T>(cmd: string, args?: Record<string, unknown>) => transport.request<T>(cmd, args);

  return {
    transport,
    subscribe: transport.subscribe.bind(transport),
    emit: transport.emit.bind(transport),

    // ---------- 桌面外观与宿主辅助 ----------
    uiGlass: () => call<boolean>("ui_glass"),
    openDetailWindow: (target: DetailWindowTarget) => call<void>("ui_open_detail_window", { target }),
    openViewerWindow: (target: ViewerWindowTarget) => call<void>("ui_open_viewer_window", { target }),
    viewerWindowTarget: () => call<ViewerWindowTarget>("ui_viewer_target"),
    navigateMain: (target: object) => call<void>("ui_navigate_main", { target }),
    menuPopup: (rid: number, x: number, y: number) => call<void>("menu_popup", { rid, x, y }),

    // ---------- 设置与连接 ----------
    getSettings: () => call<Settings>("get_settings"),
    saveSettings: (input: SettingsInput) => call<Settings>("save_settings", { input }),
    clearToken: (service: Service) => call<Settings>("clear_token", { service }),
    testConnection: (service: Service) => call<ConnectionInfo>("test_connection", { service }),
    mcpGetSettings: () => call<McpAccessConfig>("mcp_get_settings"),
    mcpSaveSettings: (settings: McpAccessConfig) => call<McpAccessConfig>("mcp_save_settings", { settings }),
    cliMcpStatus: () => call<CliMcpStatus>("cli_mcp_status"),
    cliInstallPath: () => call<CliMcpStatus>("cli_install_path"),
    auditLogs: (limit = 50) => call<AuditLogEntry[]>("audit_logs", { limit }),

    // ---------- 客户端版本检测与在线升级 ----------
    appUpdateState: () => call<AppUpdateState>("app_update_state"),
    appUpdateSaveSettings: (settings: AppUpdateSettings) =>
      call<AppUpdateState>("app_update_save_settings", { settings }),
    appUpdateCheck: () => call<AppUpdateState>("app_update_check"),
    appUpdateDownload: () => call<AppUpdateState>("app_update_download"),
    appUpdateCancel: () => call<AppUpdateState>("app_update_cancel"),
    appUpdatePreflight: () => call<AppUpdatePreflight>("app_update_preflight"),
    appUpdateInstall: (force = false) => call<void>("app_update_install", { force }),

    // ---------- 出站 Webhook 与事件联动 ----------
    webhookSettingsGet: () => call<WebhookSettingsView>("webhook_settings_get"),
    webhookSettingsSave: (settings: WebhookSettingsConfig) =>
      call<WebhookSettingsView>("webhook_settings_save", { settings }),
    webhookEndpointsList: () => call<WebhookEndpointView[]>("webhook_endpoints_list"),
    webhookEndpointSave: (input: SaveWebhookEndpointInput) =>
      call<WebhookEndpointView>("webhook_endpoint_save", { input }),
    webhookEndpointDelete: (id: string) => call<boolean>("webhook_endpoint_delete", { id }),
    webhookEndpointTest: (id: string, eventType: string | null = null) =>
      call<WebhookTestResult>("webhook_endpoint_test", { id, eventType }),
    webhookDeliveriesList: (endpointId: string | null = null, limit = 40) =>
      call<WebhookDeliveryRecord[]>("webhook_deliveries_list", { endpointId, limit }),
    webhookDeliveryRetry: (id: string) =>
      call<WebhookDeliveryRecord>("webhook_delivery_retry", { id }),
    webhookPollNow: () => call<WebhookPollReport>("webhook_poll_now"),

    // ---------- Today 实时关注（无 Inbox 表） ----------
    todayAttention: () => call<AttentionView>("today_attention"),

    // ---------- 智能工作（双轨编排、流式工作台、独立验收、交付与守护进程） ----------
    taskList: () => call<Task[]>("task_list"),
    taskGet: (id: string) => call<Task | null>("task_get", { id }),
    taskCoordinate: (id: string, input: NodeAction) => call<unknown>("task_coordinate", { id, input }),
    taskResources: (id: string) => call<NodeResource[]>("task_coordinate", {id, input:{action:"resources"}}),
    taskNodePatch: (id: string,attemptId:string) => call<{patch:string}>("task_coordinate", {id, input:{action:"patch",attemptId}}),
    taskWorkspacePreview: (path: string) => call<WorkspacePreview>("task_workspace_preview", { path }),
    taskGroupList: () => call<TaskGroupView[]>("task_group_list"),
    taskGroupCreate: (input: CreateTaskGroupInput) => call<CreateTaskGroupOutput>("task_group_create", { input }),
    taskGroupRetryFailed: (groupId: string) => call<RetryGroupOutput>("task_group_retry_failed", { groupId }),
    taskSourceReferences: (id: string) => call<TaskSourceReference[]>("task_source_references", { id }),
    taskWorkbench: (id: string) => call<TaskWorkbenchView>("task_workbench", { id }),
    taskEvents: (taskId: string | null = null, afterSeq = 0, limit = 500) =>
      call<TaskEventEnvelope[]>("task_events", { taskId, afterSeq, limit }),
    taskDiff: (id: string, scope: DiffScopeKind = "branch", turnSeq: number | null = null) =>
      call<TaskDiffView>("task_diff", { id, scope, turnSeq }),
    taskCreate: (input: CreateTaskInput) => call<Task>("task_create", { input }),
    taskUpdateDraft: (id: string, input: CreateTaskInput, expectedRevision: number) =>
      call<Task>("task_update_draft", { id, input, expectedRevision }),
    taskSubmit: (id: string, expectedRevision: number | null = null) =>
      call<Task>("task_submit", { id, expectedRevision }),
    taskArchiveAnswer: (id: string, kind: "note" | "page", title: string, content: string) =>
      call<Doc>("task_archive_answer", { id, kind, title, content }),
    taskTransitionStatus: (id: string, status: TaskStatus, expectedRevision?: number | null) =>
      call<Task>("task_transition_status", { id, status, expectedRevision: expectedRevision ?? null }),
    taskSteer: (id: string, message: string, lineAnnotations: LineAnnotation[] = []) =>
      call<SteerOutcome>("task_steer", { id, message, lineAnnotations }),
    taskQueueInput: (id: string, message: string, lineAnnotations: LineAnnotation[] = []) =>
      call<Task>("task_queue_input", { id, message, lineAnnotations }),
    taskQueueUpdate: (id: string, followupId: string, message: string, lineAnnotations: LineAnnotation[] = []) =>
      call<Task>("task_queue_update", { id, followupId, message, lineAnnotations }),
    taskQueueRemove: (id: string, followupId: string) =>
      call<Task>("task_queue_remove", { id, followupId }),
    taskInterrupt: (id: string, reason: string | null = null) =>
      call<Task>("task_interrupt", { id, reason }),
    taskRevertCheckpoint: (id: string, turnSeq: number, expectedRevision: number | null = null) =>
      call<Task>("task_revert_checkpoint", { id, turnSeq, expectedRevision }),
    taskSwitchModes: (
      id: string,
      interactionMode: InteractionMode,
      permissionMode: PermissionMode,
      expectedRevision: number | null = null,
    ) => call<Task>("task_switch_modes", { id, interactionMode, permissionMode, expectedRevision }),
    taskSwitchProfile: (id: string, profileId: string, expectedRevision: number | null = null) =>
      call<Task>("task_switch_profile", { id, profileId, expectedRevision }),
    taskProvideInput: (id: string, answers: Record<string, string>, expectedRevision: number | null = null) =>
      call<Task>("task_provide_input", { id, answers, expectedRevision }),
    taskDecideApproval: (
      id: string,
      approvalId: string,
      approved: boolean,
      note: string | null = null,
      subjectVersion: number | null = null,
      expectedRevision: number | null = null,
      allowForSession = false,
    ) => call<Task>("task_decide_approval", { id, approvalId, approved, note, subjectVersion, expectedRevision, allowForSession }),
    taskPause: (id: string, expectedRevision: number | null = null) =>
      call<Task>("task_pause", { id, expectedRevision }),
    taskResume: (id: string, expectedRevision: number | null = null) =>
      call<Task>("task_resume", { id, expectedRevision }),
    taskRetry: (id: string, expectedRevision: number | null = null) =>
      call<Task>("task_retry", { id, expectedRevision }),
    taskCancel: (id: string, expectedRevision: number | null = null) =>
      call<Task>("task_cancel", { id, expectedRevision }),
    taskDelete: (id: string) => call<void>("task_delete", { id }),
    taskValidate: (id: string) => call<ValidationResult>("task_run_validation", { id }),
    taskRecoverDelivery: (id: string) => call<Task>("task_recover_delivery", { id }),
    taskLandDeliverables: (id: string, input: LandDeliverablesInput = {}) =>
      call<LandDeliverablesOutput>("task_land_deliverables", { id, input }),
    taskApplyPatch: (id: string, targetRepoPath: string | null = null) =>
      call<{ appliedTarget: string }>("task_apply_patch", { id, targetRepoPath }),
    taskOpenTerminal: (id: string) => call<{ workspacePath: string }>("task_open_terminal", { id }),
    workflowTemplates: () => call<WorkflowTemplate[]>("workflow_templates"),
    agentProvidersDiscover: () => call<DiscoveredProvider[]>("agent_providers_discover"),
    agentProfiles: () => call<AgentProfile[]>("agent_profiles"),
    agentProfileProbe: (id: string) => call<ProviderProbeResult>("agent_profile_probe", { id }),
    agentProviderModels: (input: ProviderModelsInput = {}) =>
      call<ProviderModelCatalog>("agent_provider_models", { input }),
    agentProfileSave: (input: SaveAgentProfileInput) => call<AgentProfile>("agent_profile_save", { input }),
    agentProfileDelete: (id: string) => call<void>("agent_profile_delete", { id }),
    taskApprovals: (taskId: string | null = null) => call<Approval[]>("task_approvals", { taskId }),
    artifactList: (taskId: string | null = null) => call<Artifact[]>("artifact_list", { taskId }),
    artifactGet: (id: string) => call<Artifact | null>("artifact_get", { id }),
    intelligenceGetSettings: () => call<IntelligenceSettingsView>("intelligence_get_settings"),
    intelligenceSaveSettings: (config: IntelligenceConfig) =>
      call<IntelligenceSettingsView>("intelligence_save_settings", { config }),
    daemonStatus: () => call<DaemonStatus>("daemon_status"),
    daemonStart: () => call<DaemonStatus>("daemon_start"),
    daemonStop: () => call<DaemonStatus>("daemon_stop"),
    objectLinksFor: (objectType: string, objectId: string) => call<ObjectLink[]>("object_links_for", { objectType, objectId }),

    // ---------- Jira ----------
    jiraCachedSearch: (jql: string, fields: string[] = []) => call<SearchResult | null>("jira_cached_search", { jql, fields }),
    jiraSearch: (jql: string, startAt = 0, maxResults = 100, fields: string[] = []) =>
      call<SearchResult>("jira_search", { jql, startAt, maxResults, fields }),
    jiraFields: (refresh = false) => call<FieldInfo[]>("jira_fields", { refresh }),
    jiraMyWorklogs: (from: string, to: string) => call<{ key: string; summary: string; seconds: number }[]>("jira_my_worklogs", { from, to }),
    jiraPersonalStats: (period: string, includeIssues = true) =>
      call<JiraPersonalStats>("jira_personal_stats", { period, includeIssues }),
    jiraLookupIssue: (key: string, fields: string[] = []) => call<IssueSummary | null>("jira_lookup_issue", { key, fields }),
    jiraIssue: (key: string) => call<IssueDetail>("jira_issue", { key }),
    jiraTransitions: (key: string) => call<Transition[]>("jira_transitions", { key }),
    jiraTransition: (key: string, transitionId: string, fields: Record<string, unknown>, comment: string | null, visibility: CommentVisibility | null = null, editor?: EditorFiles) =>
      call<IssueDetail>("jira_transition", { key, transitionId, fields, comment, visibility, editor }),
    jiraAddComment: (key: string, body: string, visibility: CommentVisibility | null = null, editor?: EditorFiles) => call<Comment>("jira_add_comment", { key, body, visibility, editor }),
    jiraUpdateComment: (key: string, id: string, body: string, visibility: CommentVisibility | null, editor?: EditorFiles) =>
      call<Comment>("jira_update_comment", { key, id, body, visibility, editor }),
    jiraCommentLevels: (key: string) => call<CommentLevel[]>("jira_comment_levels", { key }),
    jiraDeleteComment: (key: string, id: string) => call<void>("jira_delete_comment", { key, id }),
    jiraMe: () => call<string>("jira_me"),
    jiraAssign: (key: string, assignee: string | null) => call<IssueDetail>("jira_assign", { key, assignee }),
    jiraWatchers: (key: string) => call<Watchers>("jira_watchers", { key }),
    jiraSetWatching: (key: string, watching: boolean) => call<Watchers>("jira_set_watching", { key, watching }),
    jiraSetWatcher: (key: string, username: string, watching: boolean) => call<Watchers>("jira_set_watcher", { key, username, watching }),
    jiraVotes: (key: string) => call<Votes>("jira_votes", { key }),
    jiraSetVote: (key: string, vote: boolean) => call<Votes>("jira_set_vote", { key, vote }),
    jiraPriorities: () => call<Priority[]>("jira_priorities"),
    jiraSetPriority: (key: string, priorityId: string) => call<IssueDetail>("jira_set_priority", { key, priorityId }),
    jiraActivity: () => call<ActivityFeed>("jira_activity"),
    jiraActivityPoll: () => call<{ feed: ActivityFeed; fresh: ActivityEvent[] }>("jira_activity_poll"),
    jiraActivityRead: (ids: string[] | null) => call<ActivityFeed>("jira_activity_read", { ids }),
    jiraPreviewAttachment: (url: string, filename: string, mime: string, service: Service = "jira", transferId?: string) =>
      call<AttachmentPreview>("jira_preview_attachment", { url, filename, mime, service, transferId }),
    jiraFavouriteFilters: () => call<JiraFilter[]>("jira_favourite_filters"),
    jiraSimilarIssues: (key: string, summary: string, resolvedOnly: boolean) => call<SimilarIssues>("jira_similar_issues", { key, summary, resolvedOnly }),
    jiraIndexStatus: () => call<IndexStatus>("jira_index_status"),
    jiraIndexSync: () => call<void>("jira_index_sync"),
    jiraIndexRebuild: () => call<IndexStatus>("jira_index_rebuild"),
    jiraIndexSearch: (query: IndexQuery) => call<IssueHit[]>("jira_index_search", { query }),
    jiraViewed: (keys: string[]) => call<{ viewed: Record<string, number>; baseline: number }>("jira_viewed", { keys }),
    jiraMarkViewed: (key: string, updated: string | null) => call<number | null>("jira_mark_viewed", { key, updated }),
    jiraToolsSettings: () => call<JiraToolsSettings>("jira_tools_settings"),
    jiraSaveToolsSettings: (settings: JiraToolsSettings) => call<JiraToolsSettings>("jira_save_tools_settings", { settings }),
    jiraReminders: (changes?: ReminderIssueChange[]) => call<Reminders>("jira_reminders", { changes }),
    localImagePreview: (path: string) => call<string | null>("local_image_preview", { path }),
    jiraUploadAttachments: (key: string, paths: string[], transferId?: string) =>
      call<Attachment[]>("jira_upload_attachments", { key, paths, transferId }),
    jiraDeleteAttachment: (id: string) => call<void>("jira_delete_attachment", { id }),
    jiraCopyAttachment: (url: string, filename: string, service: Service = "jira", transferId?: string) =>
      call<void>("jira_copy_attachment", { url, filename, service, transferId }),
    copyAssetImage: (service: Service, url: string) => call<void>("copy_asset_image", { service, url }),
    jiraOpenAttachment: (url: string, filename: string, service: Service = "jira", transferId?: string) =>
      call<string>("jira_open_attachment", { url, filename, service, transferId }),
    downloadAttachment: (url: string, filename: string, service: Service, transferId?: string) =>
      call<string>("jira_download_attachment", { url, filename, service, transferId }),
    jiraEditFields: (key: string) => call<FieldMeta[]>("jira_edit_fields", { key }),
    jiraUpdateIssue: (key: string, fields: Record<string, unknown>, editor?: EditorFiles) => call<IssueDetail>("jira_update_issue", { key, fields, editor }),
    jiraCachedCreateProjects: () => call<CreateProject[] | null>("jira_cached_create_projects"),
    jiraCreateProjects: () => call<CreateProject[]>("jira_create_projects"),
    jiraCreateFields: (projectKey: string, issueTypeId: string) => call<FieldMeta[]>("jira_create_fields", { projectKey, issueTypeId }),
    jiraCreateIssue: (fields: Record<string, unknown>, attachments: string[]) =>
      call<{ key: string; attachmentError: string | null }>("jira_create_issue", { fields, attachments }),
    jiraFindUsers: (query: string, field: string, issueKey: string | null, projectKey: string | null) =>
      call<UserRef[]>("jira_find_users", { query, field, issueKey, projectKey }),
    jiraSuggestedAssignees: (key: string) => call<UserRef[]>("jira_suggested_assignees", { key }),
    jiraSuggestLabels: (query: string) => call<string[]>("jira_suggest_labels", { query }),
    jiraSearchEpics: (query: string, projectKey: string) => call<IssueRef[]>("jira_search_epics", { query, projectKey }),
    jiraEpicIssues: (key: string, startAt = 0, maxResults = 100) =>
      call<EpicIssues>("jira_epic_issues", { key, startAt, maxResults }),
    jiraPickIssues: (query: string, projectKey: string | null, standardOnly: boolean) =>
      call<IssueSummary[]>("jira_pick_issues", { query, projectKey, standardOnly }),
    jiraLinkTypes: () => call<LinkType[]>("jira_link_types"),
    jiraAddLink: (key: string, typeId: string, other: string, outward: boolean) => call<IssueDetail>("jira_add_link", { key, typeId, other, outward }),
    jiraDeleteLink: (key: string, linkId: string) => call<IssueDetail>("jira_delete_link", { key, linkId }),
    jiraWorklogs: (key: string) => call<Worklog[]>("jira_worklogs", { key }),
    jiraSaveWorklog: (key: string, id: string | null, input: WorklogInput) => call<Worklog[]>("jira_save_worklog", { key, id, input }),
    jiraDeleteWorklog: (key: string, id: string) => call<Worklog[]>("jira_delete_worklog", { key, id }),
    jiraHistory: (key: string) => call<HistoryEntry[]>("jira_history", { key }),
    jiraRenderWiki: (markup: string, issueKey: string | null) => call<string>("jira_render_wiki", { markup, issueKey }),
    jiraSavePastedImage: (base64: string, filename: string) => call<string>("jira_save_pasted_image", { data: base64, filename }),

    // ---------- 周报 ----------
    weeklyLoad: (section: string | null = null) => call<WeeklyView>("weekly_load", { section }),
    weeklySave: (input: { section: string; contentRaw: string; riskRaw: string; content: OutlineItem[]; risk: OutlineItem[] }) =>
      call<SaveResult>("weekly_save", { input }),
    weeklyCreateWeek: () => call<WeeklyView>("weekly_create_week"),
    weeklyDraft: (section: string | null) => call<Draft>("weekly_draft", { section }),

    // ---------- GitLab ----------
    glCachedProjects: () => call<Project[] | null>("gl_cached_projects"),
    glProjects: (search: string | null = null) => call<Project[]>("gl_projects", { search }),
    glProject: (id: number) => call<Project>("gl_project", { id }),
    glProjectByPath: (path: string) => call<Project>("gl_project_by_path", { path }),
    glBranches: (project: number) => call<Branch[]>("gl_branches", { project }),
    glTree: (project: number, gitRef: string, path: string) => call<TreeEntry[]>("gl_tree", { project, gitRef, path }),
    glFile: (project: number, gitRef: string, path: string) => call<FileContent>("gl_file", { project, gitRef, path }),
    glCommits: (project: number, gitRef: string, path: string | null, page: number) => call<Commit[]>("gl_commits", { project, gitRef, path, page }),
    glCommit: (project: number, sha: string) => call<CommitDetail>("gl_commit", { project, sha }),
    glCompare: (project: number, from: string, to: string) => call<Comparison>("gl_compare", { project, from, to }),
    glPipelines: (project: number, refName: string | null = null, perPage = 20) =>
      call<Pipeline[]>("gl_pipelines", { project, refName, perPage }),
    glPipelineJobs: (project: number, pipelineId: number) =>
      call<PipelineJob[]>("gl_pipeline_jobs", { project, pipelineId }),
    issueCodeRefs: (key: string, texts: IssueText[]) => call<CodeRef[]>("issue_code_refs", { key, texts }),
    codeRelatedIssues: (target: CodeTarget) => call<RelatedIssue[]>("code_related_issues", { target }),
    glMe: () => call<GlUser>("gl_me"),
    glMergeRequests: (scope: MrScope, query: MrQuery) => call<MergeRequest[]>("gl_merge_requests", { scope, query }),
    glProjectMergeRequests: (project: GlProjectRef, query: MrQuery) => call<MergeRequest[]>("gl_project_merge_requests", { project: String(project), query }),
    glMergeRequest: (project: GlProjectRef, iid: number) => call<MergeRequest>("gl_merge_request", { project: String(project), iid }),
    glMrChanges: (project: GlProjectRef, iid: number) => call<{ diffs: FileDiff[]; overflow: boolean }>("gl_mr_changes", { project: String(project), iid }),
    glMrCommits: (project: GlProjectRef, iid: number) => call<Commit[]>("gl_mr_commits", { project: String(project), iid }),
    glMrDiscussions: (project: GlProjectRef, iid: number) => call<Discussion[]>("gl_mr_discussions", { project: String(project), iid }),
    glMrApprovals: (project: GlProjectRef, iid: number) => call<Approvals>("gl_mr_approvals", { project: String(project), iid }),
    glMrAddNote: (project: GlProjectRef, iid: number, body: string, position: NotePosition | null = null) =>
      call<Discussion>("gl_mr_add_note", { project: String(project), iid, body, position }),
    glMrReply: (project: GlProjectRef, iid: number, discussion: string, body: string) =>
      call<MrNote>("gl_mr_reply", { project: String(project), iid, discussion, body }),
    glMrEditNote: (project: GlProjectRef, iid: number, note: number, body: string) => call<MrNote>("gl_mr_edit_note", { project: String(project), iid, note, body }),
    glMrDeleteNote: (project: GlProjectRef, iid: number, note: number) => call<void>("gl_mr_delete_note", { project: String(project), iid, note }),
    glMrResolve: (project: GlProjectRef, iid: number, discussion: string, resolved: boolean) =>
      call<Discussion>("gl_mr_resolve", { project: String(project), iid, discussion, resolved }),
    glMrApprove: (project: GlProjectRef, iid: number, approve: boolean) => call<Approvals>("gl_mr_approve", { project: String(project), iid, approve }),
    glMrMerge: (project: GlProjectRef, iid: number, options: { squash: boolean; removeSourceBranch: boolean; sha: string | null }) =>
      call<MergeRequest>("gl_mr_merge", { project: String(project), iid, options }),
    glMrUpdate: (
      project: GlProjectRef,
      iid: number,
      update: { title?: string; description?: string; targetBranch?: string; stateEvent?: "close" | "reopen"; removeSourceBranch?: boolean; squash?: boolean },
    ) => call<MergeRequest>("gl_mr_update", { project: String(project), iid, update }),
    glMrCreate: (
      project: GlProjectRef,
      mr: { sourceBranch: string; targetBranch: string; title: string; description: string; removeSourceBranch: boolean; squash: boolean },
    ) => call<MergeRequest>("gl_mr_create", { project: String(project), mr }),

    // ---------- 工作空间 ----------
    wsTodos: () => call<Todo[]>("ws_todos"),
    wsSaveTodo: (input: TodoInput) => call<Todo>("ws_save_todo", { input }),
    wsSetTodoDone: (id: string, done: boolean) => call<Todo>("ws_set_todo_done", { id, done }),
    wsMoveTodo: (id: string, sort: number) => call<void>("ws_move_todo", { id, sort }),
    wsDeleteTodo: (id: string) => call<void>("ws_delete_todo", { id }),
    wsRestoreTodo: (id: string) => call<Todo>("ws_restore_todo", { id }),
    wsDeletedTodos: (days = 30) => call<Todo[]>("ws_deleted_todos", { days }),
    wsRefreshJiraTodos: () => call<JiraTodoSync | null>("ws_refresh_jira_todos"),
    wsDocs: (kind: DocKind) => call<DocSummary[]>("ws_docs", { kind }),
    wsDoc: (id: string) => call<Doc | null>("ws_doc", { id }),
    wsFullDocs: (kind: DocKind | typeof TEMPLATE_KIND) => call<Doc[]>("ws_full_docs", { kind }),
    wsPatchDocWithSummary: (id: string, patch: DocPatch) => call<[Doc, DocSummary]>("ws_patch_doc_with_summary", { id, patch }),
    wsSaveDoc: (input: DocInput) => call<Doc>("ws_save_doc", { input }),
    wsMoveDoc: (id: string, parentId: string | null, sort: number) => call<Doc>("ws_move_doc", { id, parentId, sort }),
    wsDeleteDoc: (id: string) => call<number>("ws_delete_doc", { id }),
    wsDeletedDocs: (kind: DocKind | null = null, days = 30) => call<DocSummary[]>("ws_deleted_docs", { kind, days }),
    wsRestoreDoc: (id: string) => call<number>("ws_restore_doc", { id }),
    wsTags: () => call<{ name: string; count: number }[]>("ws_tags"),
    wsBacklinks: (system: string, key: string) => call<Backlink[]>("ws_backlinks", { system, key }),
    wsSearch: (query: string) => call<WorkspaceHit[]>("ws_search", { query }),
    wsSaveAsset: (base64: string, mime: string) => call<{ id: string; mime: string; createdAt: number }>("ws_save_asset", { data: base64, mime }),
    wsPreviewAsset: (id: string, filename: string) => call<AttachmentPreview>("ws_preview_asset", { id, filename }),
    wsOpenAsset: (id: string, filename: string) => call<string>("ws_open_asset", { id, filename }),
    wsDownloadAsset: (id: string, filename: string) => call<string>("ws_download_asset", { id, filename }),
    wsSettings: () => call<WorkspaceSettings>("ws_settings"),
    wsSaveSettings: (syncDir: string, jiraTodos: boolean) => call<WorkspaceSettings>("ws_save_settings", { syncDir, jiraTodos }),
    wsSync: () => call<SyncReport | null>("ws_sync"),
    wsBackup: (path: string) => call<WorkspaceBackupInfo>("ws_backup", { path }),
    wsRestore: (path: string) => call<WorkspaceBackupInfo>("ws_restore", { path }),
    wsSaveCaptureShortcut: (shortcut: string) => call<WorkspaceSettings>("ws_save_capture_shortcut", { shortcut }),
    wsWorklog: (day: string) => call<WorkLog>("ws_worklog", { day }),
    captureHide: () => call<void>("capture_hide"),
    captureClipboard: () => call<string | null>("capture_clipboard"),
    clipboardReadText: () => call<string | null>("clipboard_read_text"),

    // ---------- Confluence / Wiki ----------
    wsWikiPage: (page: string) => call<{ id: string; title: string; spaceKey: string; url: string; html: string; version: number }>("ws_wiki_page", { page }),
    wsPublishToWiki: (docId: string | null, mode: "create" | "update" | "overwrite", parent: string, title: string, storage: string, assets: string[]) =>
      call<{ url: string; updated: boolean; doc: Doc | null }>("ws_publish_to_wiki", { docId, mode, parent, title, storage, assets }),
    kbPublishToWiki: (docId: string, mode: "create" | "update" | "overwrite", parent: string, title: string | null = null) =>
      call<KbPublishResult>("kb_publish_to_wiki", { docId, mode, parent, title }),
    kbClipJira: (key: string, parentId: string | null = null) => call<Doc>("kb_clip_jira", { key, parentId }),
    kbClipWiki: (page: string, parentId: string | null = null, reclipDocId: string | null = null) =>
      call<Doc>("kb_clip_wiki", { page, parentId, reclipDocId }),
    wikiPrepareKbStorage: (markdown: string, pageId: string | null = null) =>
      call<{ storage: string; stripped: number }>("wiki_prepare_kb_storage", { markdown, pageId }),
    wikiConflictDiff: (pageId: string, draftHtml: string, draftFragments: string[]) =>
      call<WikiConflictDiff>("wiki_conflict_diff", { pageId, draftHtml, draftFragments }),
    wikiCachedSpaces: () => call<WikiSpace[] | null>("wiki_cached_spaces"),
    wikiSpaces: () => call<WikiSpace[]>("wiki_spaces"),
    wikiSpaceRoots: (space: string) => call<WikiNode[]>("wiki_space_roots", { space }),
    wikiChildren: (page: string) => call<WikiNode[]>("wiki_children", { page }),
    wikiPage: (page: string) => call<WikiPageDetail>("wiki_page", { page }),
    wikiResolve: (input: string) => call<string | null>("wiki_resolve", { input }),
    wikiAttachments: (page: string) => call<Attachment[]>("wiki_attachments", { page }),
    wikiUploadAttachment: (page: string, path: string) => call<void>("wiki_upload_attachment", { page, path }),
    wikiStageAttachment: (source: WikiAttachmentSource) => call<WikiDraftAttachment>("wiki_stage_attachment", { source }),
    wikiDiscardAttachments: (ids: string[]) => call<void>("wiki_discard_attachments", { ids }),
    wikiRecent: (limit = 30) => call<WikiRecent[]>("wiki_recent", { limit }),
    wikiVersions: (page: string) => call<WikiVersion[]>("wiki_versions", { page }),
    wikiDiff: (page: string, from: number, to: number) => call<string>("wiki_diff", { page, from, to }),
    wikiVersionHtml: (page: string, version: number) => call<string>("wiki_version_html", { page, version }),
    wikiPageVersion: (page: string) => call<{ title: string; version: number; by: string; when: string }>("wiki_page_version", { page }),
    wikiComments: (page: string) => call<WikiComment[]>("wiki_comments", { page }),
    wikiAddComment: (page: string, parent: string | null, text: string, markdown?: boolean) =>
      call<WikiComment[]>("wiki_add_comment", { page, parent, text, markdown }),
    wikiSetTask: (page: string, task: string, done: boolean) => call<void>("wiki_set_task", { page, task, done }),
    wikiUsers: (keys: string[]) => call<Record<string, string>>("wiki_users", { keys }),
    wikiSearch: (query: WikiQuery, server = false, start = 0) => call<WikiSearchResult>("wiki_search", { query: { limit: 50, ...query }, server, start }),
    wikiIssuePages: (key: string) => call<WikiPageHit[]>("wiki_issue_pages", { key }),
    wikiEdit: (page: string) => call<WikiEditSession>("wiki_edit", { page }),
    wikiNewPage: (space: string, template: string | null, storage: string | null) => call<WikiEditSession>("wiki_new_page", { space, template, storage }),
    wikiTemplates: (space: string | null) => call<WikiTemplate[]>("wiki_templates", { space }),
    wikiPreviewSave: (page: string | null, xhtml: string, fragments: string[]) => call<WikiSavePreview>("wiki_preview_save", { page, xhtml, fragments }),
    wikiSave: (input: { binding?: string; editorSession?: string; page: string; title: string; xhtml: string; fragments: string[]; baseVersion: number; minorEdit: boolean; message: string; attachmentIds?: string[] }) =>
      call<number>("wiki_save", input),
    wikiCreate: (input: { binding?: string; space: string; parent: string | null; title: string; xhtml: string; fragments: string[] }) => call<string>("wiki_create", input),
    wikiIndexStatus: () => call<WikiIndexStatus>("wiki_index_status"),
    wikiIndexSync: () => call<void>("wiki_index_sync"),
    wikiIndexRebuild: () => call<WikiIndexStatus>("wiki_index_rebuild"),
    wikiToolsSettings: () => call<WikiToolsSettings>("wiki_tools_settings"),
    wikiSaveToolsSettings: (settings: WikiToolsSettings) => call<WikiToolsSettings>("wiki_save_tools_settings", { settings }),

    // ---------- 全局搜索与网页会话 ----------
    globalSearch: (query: string, options?: SearchOptions) => call<SearchResults>("global_search", { query, options }),
    webAccessStatus: () => call<Partial<Record<Service, WebAccess>>>("web_access_status"),
    webLogin: (service: Service) => call<void>("web_login", { service }),
    webLogout: (service: Service) => call<void>("web_logout", { service }),
  };
}

export type SeevonClient = ReturnType<typeof createSeevonClient>;

export function errorMessage(error: unknown): string {
  return typeof error === "string" ? error : error instanceof Error ? error.message : String(error);
}

/** 与后端 `NETWORK_ERROR_PREFIX` 一致：连接、超时、TLS 等网络层失败的提示都以此开头。 */
export const NETWORK_ERROR_PREFIX = "暂时无法连接";

/** 是否为网络不可用（而不是服务器拒绝或业务错误）；这类错误应安静提示并在网络恢复后自动重试。 */
export function isNetworkError(error: unknown): boolean {
  return errorMessage(error).startsWith(NETWORK_ERROR_PREFIX);
}
