// Seevon 共享领域与前后端契约类型（桌面端与未来企业 Web 端共用）。

export type Service = "jira" | "confluence" | "gitlab";

// ---------- 设置与连接 ----------

export interface ServiceSettings {
  service: Service;
  label: string;
  baseUrl: string;
  hasToken: boolean;
  supportsWebLogin: boolean;
  webUsername: string;
  hasWebPassword: boolean;
}

export interface Settings {
  proxy: string;
  services: ServiceSettings[];
  weeklyPageId: string;
  weeklyPersonName: string;
  intelligenceEnabled: boolean;
}

export interface SettingsInput {
  proxy: string;
  baseUrls: Partial<Record<Service, string>>;
  tokens: Partial<Record<Service, string>>;
  weeklyPage: string;
  weeklyPersonName: string;
  webAccounts: Partial<Record<Service, { username: string; password: string }>>;
}

export type WebAccess = "token" | "session" | "loginRequired" | "unavailable";

export interface ConnectionInfo {
  service: Service;
  username: string;
  displayName: string;
  serverVersion: string | null;
}

// ---------- 客户端版本检测与在线升级 ----------

export type AppUpdatePhase =
  | "idle"
  | "checking"
  | "upToDate"
  | "available"
  | "downloading"
  | "ready"
  | "installing"
  | "error";

export type InstallKind = "macos_app" | "windows_nsis" | "linux_appimage" | "linux_deb" | "dev";

export interface AppUpdateSettings {
  autoCheck: boolean;
  autoDownload: boolean;
  skippedVersion: string | null;
  customEndpoint: string | null;
}

export interface AppUpdateRelease {
  version: string;
  currentVersion: string;
  pubDate: string | null;
  notes: string;
  downloadUrl: string;
  releasePageUrl: string;
}

export interface AppUpdateProgress {
  downloadedBytes: number;
  totalBytes: number | null;
}

export interface AppUpdatePreflight {
  activeTransfers: number;
  activeTasks: number;
  externalDaemonOnline: boolean;
}

export interface AppUpdateState {
  currentVersion: string;
  platformLabel: string;
  installKind: InstallKind;
  canInstallInApp: boolean;
  installDisabledReason: string | null;
  phase: AppUpdatePhase;
  lastCheckedAt: number | null;
  release: AppUpdateRelease | null;
  progress: AppUpdateProgress | null;
  error: string | null;
  errorIsSilent: boolean;
  settings: AppUpdateSettings;
  defaultEndpoint: string;
  releasesPageUrl: string;
}

// ---------- 智能工作领域模型（PRD §06 / §07 / §08 / §14） ----------

export type TaskStatus =
  | "DRAFT"
  | "QUEUED"
  | "CONTEXTUALIZING"
  | "NEEDS_INPUT"
  | "PLANNING"
  | "AWAITING_APPROVAL"
  | "RUNNING"
  | "VERIFYING"
  | "DELIVERING"
  | "PAUSED"
  | "CANCELLING"
  | "DELIVERED"
  | "FAILED"
  | "CANCELLED";

export type TaskSourceKind = "manual" | "todo_delegation" | "doc_delegation" | "jira" | "gitlab" | "api_webhook";
export type ExecutionTrack = "fast_thread" | "governed_workflow";
export type InteractionMode = "build" | "plan";
export type PermissionMode = "auto_edit" | "supervised" | "auto";
export type CheckoutMode = "isolated_worktree" | "in_place_local" | "scratch_workspace";

export interface TaskSource {
  kind: TaskSourceKind;
  refId?: string | null;
  refTitle?: string | null;
}

export type DeliverableKind = "patch" | "test_report" | "merge_request" | "document" | "summary";

export interface TaskApprovalPolicy {
  planRequired: boolean;
  deliveryRequired: boolean;
}

export interface TaskExecutionConfig {
  runtime: string;
  workspacePath?: string | null;
  repositoryRef?: string | null;
  targetBranch?: string | null;
  baseCommit?: string | null;
  worktreeRecipe?: string | null;
  allowedPaths?: string[];
  allowedDomains?: string[];
  validationCommands?: string[][];
  maxParallelNodes: number;
  maxDurationSeconds: number;
  maxRepairAttempts: number;
  idleHibernateSeconds?: number;
}

export interface TaskSpec {
  schemaVersion: number;
  source: TaskSource;
  objective: string;
  track?: ExecutionTrack;
  interactionMode?: InteractionMode;
  permissionMode?: PermissionMode;
  checkoutMode?: CheckoutMode;
  projectId?: string | null;
  workflowId: string;
  defaultProfileId?: string | null;
  model?: string | null;
  reasoningEffort?: string | null;
  roleProfiles: Record<string, string>;
  acceptanceCriteria: string[];
  contextRefs: string[];
  approval: TaskApprovalPolicy;
  execution: TaskExecutionConfig;
  deliverables: DeliverableKind[];
  groupId?: string | null;
  groupTitle?: string | null;
  customNodes?: PlanNode[];
}

export type RoleKind = "context" | "planner" | "developer" | "qa" | "reviewer" | "integrator" | "validator" | "delivery";

export interface PlanNode {
  id: string;
  title: string;
  objective?: string;
  role: RoleKind;
  dependsOn: string[];
  inputs?: string[];
  outputs?: string[];
  allowedPaths: string[];
  writePaths?: string[];
  maxAttempts: number;
  timeoutSeconds: number;
}

export interface Plan {
  version: number;
  summary: string;
  nodes: PlanNode[];
  acceptanceCriteria: string[];
  frozen: boolean;
}

export interface Task {
  id: string;
  title: string;
  objective: string;
  status: TaskStatus;
  revision: number;
  spec: TaskSpec;
  plan: Plan | null;
  createdAt: number;
  updatedAt: number;
}

export interface CreateTaskInput {
  title?: string | null;
  spec: TaskSpec;
  submit?: boolean;
}

export interface WorkflowStepTemplate {
  id: string;
  title: string;
  role: RoleKind;
  description: string;
  dependsOn?: string[];
  requiresApproval: boolean;
}

export interface WorkflowTemplate {
  id: string;
  name: string;
  version: number;
  track?: ExecutionTrack;
  description: string;
  defaultDeliverables: DeliverableKind[];
  steps: WorkflowStepTemplate[];
}

export type ProviderType = "codex_cli" | "claude_code" | "acp_generic" | "open_code" | "gemini_cli" | "antigravity" | "deepseek_harness" | "custom";

export interface AgentProfile {
  id: string;
  name: string;
  providerType: ProviderType;
  roleDefault: string | null;
  model: string | null;
  reasoningEffort?: string | null;
  executablePath: string | null;
  defaultInteractionMode?: InteractionMode;
  defaultPermissionMode?: PermissionMode;
  customArgs?: string[];
  hasApiKey?: boolean;
  enabled: boolean;
  updatedAt: number;
}

export interface SaveAgentProfileInput {
  id?: string | null;
  name: string;
  providerType: ProviderType;
  roleDefault?: string | null;
  model?: string | null;
  reasoningEffort?: string | null;
  executablePath?: string | null;
  defaultInteractionMode?: InteractionMode;
  defaultPermissionMode?: PermissionMode;
  customArgs?: string[];
  apiKey?: string | null;
  clearApiKey?: boolean;
  enabled?: boolean;
}

export type ApprovalStatus = "pending" | "approved" | "rejected" | "expired";

export interface Approval {
  id: string;
  taskId: string;
  subjectType: string;
  subjectId?: string | null;
  subjectVersion: number;
  requestedAction: string;
  status: ApprovalStatus;
  actor?: string | null;
  decisionNote: string | null;
  payloadJson?: string | null;
  expiresAt?: number | null;
  createdAt: number;
  decidedAt: number | null;
}

export type ArtifactKind = "patch" | "merge_request" | "document" | "test_report" | "summary";

export interface Artifact {
  id: string;
  taskId: string;
  kind: ArtifactKind;
  title: string;
  summary: string;
  storageRef: string | null;
  externalUrl: string | null;
  candidateHash?: string | null;
  idempotencyKey?: string | null;
  receiptJson?: string | null;
  verified: boolean;
  createdAt: number;
}

export interface ObjectLink {
  sourceType: string;
  sourceId: string;
  targetType: string;
  targetId: string;
  relation: string;
  createdAt: number;
}

export interface LineAnnotation {
  file: string;
  oldLine?: number | null;
  newLine?: number | null;
  comment: string;
}

export interface ProposedPlan {
  version: number;
  summary: string;
  steps: string[];
  affectedPaths: string[];
  acceptanceCriteria: string[];
}

export interface UserQuestionOption {
  label: string;
  description?: string | null;
}

export interface UserQuestion {
  id: string;
  header?: string | null;
  question: string;
  options: UserQuestionOption[];
  multiSelect: boolean;
}

export interface ContextSnapshotItem {
  kind: string;
  id: string;
  title: string;
  versionOrSha: string;
  contentHash: string;
  untrustedExternal: boolean;
}

export interface ContextSnapshot {
  taskId: string;
  baseCommit?: string | null;
  contentHash: string;
  items: ContextSnapshotItem[];
  createdAt: number;
}

export interface TaskCheckpoint {
  taskId: string;
  turnSeq: number;
  gitRef: string;
  commitHash: string;
  treeHash: string;
  summary: string;
  filesChanged: number;
  createdAt: number;
}

export type QueuedFollowupStatus = "queued" | "dispatched" | "cancelled";

export interface QueuedFollowup {
  id: string;
  taskId: string;
  seq: number;
  message: string;
  lineAnnotations: LineAnnotation[];
  status: QueuedFollowupStatus;
  createdAt: number;
  updatedAt: number;
}

export interface WorkflowRun {
  id: string;
  taskId: string;
  attempt: number;
  runtime: string;
  status: string;
  checkoutMode: CheckoutMode;
  worktreePath: string | null;
  branchName: string | null;
  baseCommit: string | null;
  externalSessionId: string | null;
  activeProfileId: string | null;
  activeTurnId: string | null;
  activeTurnSeq: number;
  candidateHash: string | null;
  leaseId: string | null;
  fencingToken: number;
  error: string | null;
  startedAt: number;
  updatedAt: number;
}

export interface NodeAttempt {
  id: string;
  runId: string;
  taskId: string;
  nodeId: string;
  role: string;
  attempt: number;
  status: string;
  profileId: string | null;
  worktreePath: string | null;
  branchName: string | null;
  externalSessionId: string | null;
  outputHash: string | null;
  summary: string;
  error: string | null;
  startedAt: number;
  finishedAt: number | null;
}

export interface ValidationCheckResult {
  checkId: string;
  passed: boolean;
  required: boolean;
  summary: string;
  command: string | null;
  exitCode: number | null;
  durationMs: number;
  outputExcerpt: string;
}

export interface ValidationResult {
  contractVersion: number;
  candidateHash: string;
  evidenceHash: string;
  checks: ValidationCheckResult[];
  validatedAt: number;
}

export interface NodeRequest {
  id: string; attemptId: string; nodeId: string; providerId: string; createdAt: number;
  status: "pending" | "recorded" | "delivered" | "unknown" | "expired";
  permission: string | null; questions: UserQuestion[]; answers: Record<string,string>; approved: boolean | null;
}
export type WorkflowChange =
  | { type: "attempt"; record: NodeAttempt }
  | { type: "request"; request: NodeRequest }
  | { type: "review"; candidate: string; version: number; approved: boolean; summary: string; attemptId: string }
  | { type: "integrated"; candidate: string; attempts: string[] }
  | { type: "usage"; attemptId: string; input: number; output: number; cost: number | null }
  | { type: "source"; nodeId: string; runId: string; base: string; dependencies: string[] }
  | { type: "output"; nodeId: string; attemptId: string; version: number; files: string[]; commit: string; base: string; fingerprint: string }
  | { type: "feedback"; id: string; nodeId: string; candidate: string; message: string; annotations: LineAnnotation[] }
  | { type: "resolved"; id: string; candidate: string }
  | { type: "message"; nodeId: string; from: string; message: string }
  | { type: "notice"; nodeId: string; message: string }
  | { type: "retry"; nodeId: string; id: string; fresh: boolean }
  | { type: "invalidated"; reason: string }
  | { type: "planRequest"; previousPaths?:string[]; criteria?:string[]|null; allowedPaths?:string[]|null; instruction: string; dynamic: boolean; version: number; previous: Plan | null; customNodes?: PlanNode[] | null; summary?: string | null }
  | { type: "released"; attemptId: string }
  | { type: "hibernated"; attemptId: string; nodeId: string; reason: string; externalSessionId: string | null; hibernatedAt: number }
  | { type: "resumed"; attemptId: string; nodeId: string; mode: string; fromAttemptId: string }
  | { type: "candidateEvaluated"; nodeId: string; attemptId: string; commit: string; treeHash: string; files: string[]; validationPassed: boolean; validationSummary: string; diffSummary: string }
  | { type: "candidateSelected"; nodeId: string; attemptId: string; commit: string; treeHash: string };

export interface TaskGroupMember {
  taskId: string;
  title: string;
  repositoryLabel: string;
  workspacePath: string | null;
  targetBranch: string | null;
  status: TaskStatus;
  validationPassed: boolean | null;
  deliveryReady: boolean;
  mrUrl: string | null;
  latestError: string | null;
  updatedAt: number;
}

export interface TaskGroupView {
  groupId: string;
  groupTitle: string;
  total: number;
  delivered: number;
  failed: number;
  running: number;
  needsAttention: number;
  updatedAt: number;
  members: TaskGroupMember[];
}

export interface RepositoryPreview {
  root: string;
  branch: string | null;
  head: string | null;
  defaultBranch: string | null;
  dirty: boolean | null;
}

export interface WorkspacePreview {
  path: string;
  /** Recognized relative names only. Contents require explicit file selection. */
  projectGuides?: string[];
  repositories: RepositoryPreview[];
  warnings: string[];
  container: boolean;
}

export interface GroupRepoInput {
  expectedHead?: string;
  workspacePath: string;
  repositoryRef?: string;
  targetBranch?: string;
  validationCommands?: string[][];
  objectiveNote?: string;
}

export interface CreateTaskGroupInput {
  referenceFiles?: Record<string, string>;
  contextRefs?: string[];
  permissionMode?: PermissionMode;
  interactionMode?: InteractionMode;
  groupTitle: string;
  objective: string;
  workflowId?: string;
  track?: ExecutionTrack;
  defaultProfileId?: string;
  submit?: boolean;
  repos: GroupRepoInput[];
}

export interface CreateTaskGroupOutput {
  groupId: string;
  groupTitle: string;
  tasks: Task[];
}

export interface RetryGroupOutput {
  groupId: string;
  retriedTaskIds: string[];
}

export interface NodeResource {
  nodeId: string; attemptId: string; branch: string; path: string;
  bytes: number | null; reason: string | null; patch: boolean;
}
export type NodeAction =
  | {action: "reply"; requestId:string; answers?: Record<string,string>; approved?:boolean}
  | {action: "pause" | "resume"; nodeId:string; runId:string}
  | {action: "hibernate"; nodeId:string; runId:string; reason?:string}
  | {action: "wake"; nodeId:string; revision:number; fresh:boolean}
  | {action: "retry"; nodeId:string; revision:number; fresh:boolean}
  | {action: "selectCandidate"; revision:number; nodeId:string; attemptId:string}
  | {action: "editPlan"; revision:number; summary:string; nodes:PlanNode[]; allowedPaths?:string[]; criteria?:string[]}
  | {action: "replan"; revision:number; dynamic:boolean; instruction:string; allowedPaths?:string[]; criteria?:string[]}
  | {action: "rework"; nodeId:string; revision:number; candidate:string; message:string; annotations:LineAnnotation[]}
  | {action: "resolve"; id:string; candidate:string}
  | {action: "message"; nodeId:string; message:string; runId:string}
  | {action: "resources"}
  | {action: "patch" | "release"; attemptId:string};

export interface TaskAggregate {
  workflow?: WorkflowChange[];
  task: Task | null;
  contextSnapshot: ContextSnapshot | null;
  proposedPlan: ProposedPlan | null;
  pendingQuestions: UserQuestion[];
  checkpoints: TaskCheckpoint[];
  queuedFollowups: QueuedFollowup[];
  approvals: Approval[];
  latestValidation: ValidationResult | null;
  artifacts: Artifact[];
  activeRunId: string | null;
  activeTurnId: string | null;
  activeTurnSeq: number;
  candidateHash: string | null;
  resumeTargetStatus: TaskStatus | null;
}

export interface TaskEventEnvelope {
  schemaVersion: number;
  seq: number;
  eventId: string;
  taskId: string;
  runId?: string | null;
  aggregateKind: string;
  type: string;
  payload: Record<string, unknown>;
  timestamp: number;
}

export type DiffScopeKind = "turn" | "unstaged" | "branch";

export interface TaskDiffLine {
  kind: "context" | "add" | "del";
  oldLine: number | null;
  newLine: number | null;
  content: string;
}

export interface TaskDiffHunk {
  header: string;
  oldStart?: number;
  oldLines?: number;
  newStart?: number;
  newLines?: number;
  lines: TaskDiffLine[];
}

export interface TaskDiffFile {
  path: string;
  oldPath: string | null;
  status: string;
  additions: number;
  deletions: number;
  binary?: boolean;
  hunks: TaskDiffHunk[];
}

export interface TaskDiffView {
  scope: DiffScopeKind;
  turnSeq: number | null;
  fromRef: string;
  toRef: string;
  files: TaskDiffFile[];
  rawPatch: string;
  totalAdditions: number;
  totalDeletions: number;
}

export interface AgentCapabilities {
  protocol: string;
  statefulMultiTurn: boolean;
  steerTurn: boolean;
  interruptTurn: boolean;
  planMode: boolean;
  structuredQuestions: boolean;
  dynamicPermissions: boolean;
  resumeSession: boolean;
  usageTelemetry: boolean;
}

export interface DiscoveredProvider {
  providerType: ProviderType;
  displayName: string;
  installed: boolean;
  executablePath: string | null;
  version: string | null;
  capabilities: AgentCapabilities;
}

export interface ReasoningEffortOption {
  value: string;
  label: string;
  description?: string | null;
}

export interface ProviderModelOption {
  id: string;
  label: string;
  description?: string | null;
  group?: string | null;
  isDefault: boolean;
  defaultReasoningEffort?: string | null;
  supportedReasoningEfforts: ReasoningEffortOption[];
}

export interface ProviderModelCatalog {
  providerType: ProviderType;
  profileId?: string | null;
  source: "dynamic" | "preset" | "unavailable" | string;
  models: ProviderModelOption[];
  reasoningEfforts: ReasoningEffortOption[];
  currentModel?: string | null;
  currentReasoningEffort?: string | null;
  fetchedAt: number;
  message?: string | null;
}

export interface ProviderModelsInput {
  profileId?: string | null;
  providerType?: ProviderType | null;
  executablePath?: string | null;
  apiKey?: string | null;
  refresh?: boolean;
}

export interface ProviderProbeResult {
  profileId: string;
  providerType: ProviderType;
  executablePath: string | null;
  version: string | null;
  capabilities: AgentCapabilities;
  readyForExecution: boolean;
  message: string;
}

export interface SteerOutcome {
  mode: "steered" | "queued";
  turnId: string | null;
  followupId: string | null;
  task: Task;
}

export interface LandDeliverablesInput {
  deliverables?: DeliverableKind[];
  applyPatchToRepo?: boolean;
  targetRepoPath?: string | null;
  gitlabProject?: string | null;
  targetBranch?: string | null;
  mrTitle?: string | null;
  mrDescription?: string | null;
  docId?: string | null;
  docTitle?: string | null;
  publishWikiParentId?: string | null;
  syncJiraComment?: boolean;
  completeTask?: boolean;
}

export interface LandDeliverablesOutput {
  task: Task;
  artifacts: Artifact[];
  appliedPatchTarget: string | null;
  jiraCommentSynced: string | null;
  sourceTodoCompleted: string | null;
}

export interface DaemonStatus {
  online: boolean;
  enabled: boolean;
  pid: number | null;
  startedAt: number | null;
  transport: string | null;
  activeTasks: number;
}

export interface IntelligenceConfig {
  enabled: boolean;
  daemonEnabled: boolean;
  defaultWorkspacePath: string;
  defaultCheckoutMode: CheckoutMode | string;
  defaultPermissionMode: PermissionMode | string;
  autoCompleteSourceTodo: boolean;
  approvedValidationCommands: string[][];
}

export interface IntelligenceSettingsView {
  config: IntelligenceConfig;
  daemon: DaemonStatus;
}

export interface TaskSourceReference {
  label: string;
  path: string | null;
  line: number;
  excerpt: string;
  problem: string | null;
}

export interface TaskWorkbenchView {
  heldNodes?: string[];
  deliveryReady?: boolean;
  task: Task;
  aggregate: TaskAggregate;
  latestRun: WorkflowRun | null;
  nodeAttempts: NodeAttempt[];
  checkpoints: TaskCheckpoint[];
  queuedFollowups: QueuedFollowup[];
  approvals: Approval[];
  latestValidation: ValidationResult | null;
  artifacts: Artifact[];
  links: ObjectLink[];
  sessionLive: boolean;
}

// ---------- Today 页实时关注项（无 Inbox 表） ----------

export interface AttentionItem {
  id: string;
  source: "task" | "todo" | "activity" | "due" | "mr";
  system: "task" | "todo" | "jira" | "wiki" | "gitlab" | null;
  key: string | null;
  title: string;
  reason: string;
  at: number;
  projectId: number | null;
  projectPath?: string | null;
  mrIid: number | null;
  activityIds: string[];
}

export interface AttentionView {
  items: AttentionItem[];
  notes: string[];
}

// ---------- Jira ----------

export interface JiraStatus {
  name: string;
  category: string;
}

export interface Named {
  name: string;
  iconUrl: string | null;
}

export interface IssueSummary {
  key: string;
  summary: string;
  status: JiraStatus;
  issueType: Named;
  priority: Named | null;
  project: Named;
  assignee: string | null;
  assigneeName: string | null;
  reporter: string | null;
  reporterName: string | null;
  lastViewed: string | null;
  resolution: string | null;
  created: string;
  updated: string;
  dueDate: string | null;
  extra?: Record<string, string>;
}

export interface FieldInfo {
  id: string;
  name: string;
  custom: boolean;
  kind: string;
}

export interface SearchResult {
  total: number;
  issues: IssueSummary[];
}

export interface DisplayField {
  id: string;
  name: string;
  text: string;
  html: string | null;
  issueKey?: string;
  hidden: boolean;
}

export interface IssueRef {
  key: string;
  summary: string;
  status: JiraStatus | null;
  issueType: Named | null;
}

export interface IssueLink extends IssueRef {
  id: string;
  relation: string;
}

export interface TimeTracking {
  originalEstimate: string | null;
  remainingEstimate: string | null;
  timeSpent: string | null;
  originalEstimateSeconds: number | null;
  remainingEstimateSeconds: number | null;
  timeSpentSeconds: number | null;
}

export interface Attachment {
  id: string;
  filename: string;
  size: number;
  mimeType: string;
  contentUrl: string;
  thumbnailUrl: string | null;
  author: string;
  created: string;
}

export interface Comment {
  id: string;
  author: string;
  authorName: string;
  mine: boolean;
  created: string;
  updated: string;
  body: string;
  bodyHtml: string;
  visibility: CommentVisibility | null;
}

export interface CommentVisibility {
  type: "role" | "group";
  value: string;
}

export interface CommentLevel {
  visibility: CommentVisibility;
  label: string;
}

export interface Watchers {
  watching: boolean;
  count: number;
  users: UserRef[];
}

export interface Votes {
  hasVoted: boolean;
  count: number;
  voters: UserRef[];
}

export interface TransferProgress {
  id: string;
  phase: "upload" | "download";
  sent: number;
  total: number;
  fraction: number;
  currentFile: string;
  index: number;
  count: number;
}

export interface SimilarIssues {
  jql: string | null;
  source: "local" | "jira";
  issues: IssueHit[];
}

export interface BriefComment {
  author: string;
  authorName: string;
  created: string;
  body: string;
}

export interface IssueHit extends IssueSummary {
  resolved: string | null;
  commentCount: number;
  snippet: { source: "description" | "comment"; author: string | null; text: string } | null;
  lastComments: BriefComment[];
}

export interface IndexQuery {
  text: string;
  project: string;
  state: "all" | "unresolved" | "resolved";
  mine: boolean;
  limit?: number;
}

export interface IndexStatus {
  enabled: boolean;
  count: number;
  projects: { key: string; name: string; count: number }[];
  lastSync: string | null;
  running: boolean;
  progress: { scope: string; done: number; total: number; finished: number; scopes: number } | null;
  error: string | null;
}

export interface JiraToolsSettings {
  indexEnabled: boolean;
  indexJql: string;
  indexDays: number;
  dueField: string;
  dueSoonDays: number;
  staleDays: number;
  remind: boolean;
}

export type ReminderKind = "overdue" | "today" | "soon" | "stale";

export interface Reminder extends IssueSummary {
  kind: ReminderKind;
  due: string | null;
  days: number;
}

export interface Reminders {
  dueField: { id: string; name: string } | null;
  items: Reminder[];
  dueDates: Record<string, string>;
  remind: boolean;
}

export type ReminderIssueChange = Pick<IssueSummary, "key" | "updated" | "resolution" | "assigneeName" | "dueDate"> & {
  dates: Record<string, string>;
};

export type ActivityKind = "comment" | "mention" | "status" | "assigned" | "field" | "created" | "edit" | "share" | "task" | "like" | "other";

export interface ActivityEvent {
  id: string;
  issueKey: string;
  issueSummary: string;
  issueTypeIcon: string | null;
  kind: ActivityKind;
  actor: string;
  at: string;
  text: string;
  read: boolean;
  system: "jira" | "wiki";
}

export interface ActivityFeed {
  events: ActivityEvent[];
  unread: number;
  lastCheck: string | null;
}

export type AttachmentPreview =
  | { kind: "text"; text: string; truncated: boolean; encoding: string }
  | { kind: "sheet"; sheets: { name: string; rows: string[][]; totalRows: number; totalCols: number }[] }
  | { kind: "document"; paragraphs: string[]; truncated: boolean }
  | { kind: "archive"; entries: { name: string; size: number; dir: boolean }[]; truncated: boolean }
  | { kind: "unsupported"; reason: string };

export interface JiraFilter {
  id: string;
  name: string;
  jql: string;
}

export interface Priority {
  id: string;
  name: string;
  iconUrl: string | null;
}

export interface EpicIssues {
  total: number;
  jql: string;
  issues: IssueSummary[];
}

export interface IssueDetail extends IssueSummary {
  id: string;
  isEpic: boolean;
  descriptionHtml: string | null;
  fields: DisplayField[];
  timeTracking: TimeTracking | null;
  parent: IssueRef | null;
  subtasks: IssueRef[];
  links: IssueLink[];
  attachments: Attachment[];
  comments: Comment[];
}

export type FieldKind =
  | "text"
  | "textarea"
  | "number"
  | "date"
  | "datetime"
  | "select"
  | "multiselect"
  | "cascading"
  | "user"
  | "multiuser"
  | "labels"
  | "timetracking"
  | "epic"
  | "parent"
  | "unsupported";

export interface FieldOption {
  id: string;
  name: string;
  children?: FieldOption[];
  disabled: boolean;
}

export interface UserRef {
  name: string;
  displayName: string;
}

export interface IssueChoice {
  key: string;
  summary: string;
}

export interface TimeTrackingValue {
  originalEstimate?: string;
  remainingEstimate?: string;
}

export type FieldValue = string | string[] | UserRef | UserRef[] | TimeTrackingValue | IssueChoice | null;

export interface FieldMeta {
  key: string;
  name: string;
  required: boolean;
  kind: FieldKind;
  options: FieldOption[];
  value: FieldValue;
}

export interface Transition {
  id: string;
  name: string;
  to: JiraStatus;
  fields: FieldMeta[];
}

export interface CreateIssueType {
  id: string;
  name: string;
  iconUrl: string | null;
  subtask: boolean;
}

export interface CreateProject {
  id: string;
  key: string;
  name: string;
  issueTypes: CreateIssueType[];
}

export interface LinkType {
  id: string;
  name: string;
  inward: string;
  outward: string;
}

export interface Worklog {
  id: string;
  author: string;
  mine: boolean;
  started: string;
  timeSpent: string;
  timeSpentSeconds: number;
  comment: string;
}

export interface WorklogInput {
  started: string;
  timeSpent: string;
  comment: string;
}

export interface HistoryItem {
  fieldId: string;
  field: string;
  from: string | null;
  to: string | null;
}

export interface HistoryEntry {
  id: string;
  author: string;
  authorName: string;
  created: string;
  items: HistoryItem[];
}

export interface BucketCount {
  name: string;
  count: number;
}

export interface JiraPersonalStats {
  period: string;
  from: string;
  to: string;
  handledTotal: number;
  resolvedTotal: number;
  assignedTotal: number;
  unresolvedTotal: number;
  worklogSeconds: number | null;
  medianResolutionDays: number | null;
  byProject: BucketCount[];
  byComponent: BucketCount[];
  byType: BucketCount[];
  handledIssues?: IssueSummary[];
  resolvedIssues?: IssueSummary[];
}

// ---------- 周报 ----------

export interface OutlineItem {
  level: number;
  text: string;
}

export interface SectionInfo {
  title: string;
  coversToday: boolean;
}

export interface WeekEntry {
  sectionTitle: string;
  rowFound: boolean;
  content: OutlineItem[];
  risk: OutlineItem[];
  contentRaw: string;
  riskRaw: string;
  lossy: boolean;
}

export interface WeeklyView {
  pageId: string;
  pageTitle: string;
  pageUrl: string;
  version: number;
  modifiedBy: string;
  modifiedAt: string;
  personName: string;
  sections: SectionInfo[];
  currentWeekTitle: string;
  currentWeekExists: boolean;
  entry: WeekEntry | null;
}

export interface SaveResult {
  changed: boolean;
  version: number;
}

export interface DraftItem {
  text: string;
  key: string | null;
  evidence: string[];
  lastWeek: string | null;
}

export interface DraftGroup {
  title: string;
  source: "jira" | "worklog" | "gitlab" | "wiki" | "todo";
  items: DraftItem[];
}

export interface CarryOver {
  group: string;
  text: string;
  progress: string | null;
  thisWeek: string | null;
}

export interface Draft {
  from: string;
  to: string;
  groups: DraftGroup[];
  carryOver: CarryOver[];
  lastWeekTitle: string | null;
  separator: string;
  notes: string[];
}

// ---------- GitLab ----------

export interface Project {
  id: number;
  name: string;
  pathWithNamespace: string;
  description: string | null;
  defaultBranch: string | null;
  webUrl: string;
  lastActivityAt: string;
  removeSourceBranchAfterMerge: boolean | null;
  squashOption: "never" | "always" | "default_on" | "default_off" | null;
}

export interface Commit {
  id: string;
  shortId: string;
  title: string;
  message: string;
  authorName: string;
  authoredDate: string;
  webUrl: string | null;
}

export interface CodeRefSource {
  kind: "description" | "comment" | "mrSearch" | "commitSearch";
  author: string | null;
  at: string | null;
  commentId: string | null;
}

export interface CodeRef {
  kind: "mr" | "branch" | "commit" | "external";
  url: string;
  projectId: number | null;
  projectPath: string;
  projectName: string;
  branch: string | null;
  sha: string | null;
  iid: number | null;
  title: string;
  state: string | null;
  pipeline: string | null;
  author: string | null;
  at: string | null;
  commits: Commit[];
  unavailable: string | null;
  sources: CodeRefSource[];
}

export interface IssueText {
  source: "description" | "comment";
  commentId?: string;
  author?: string;
  at?: string;
  html: string;
}

export interface CodeTarget {
  projectPath: string;
  branch?: string;
  sha?: string;
  iid?: number;
  text: string;
}

export interface RelatedIssue extends IssueHit {
  via: "key" | "link";
}

export interface Branch {
  name: string;
  default: boolean;
  protected: boolean;
  merged: boolean;
  commit: Commit;
}

export interface TreeEntry {
  name: string;
  path: string;
  kind: "tree" | "blob" | "commit";
}

export interface FileContent {
  path: string;
  size: number;
  text: string | null;
  imageDataUrl: string | null;
  tooLarge: boolean;
  binary: boolean;
}

export interface FileDiff {
  oldPath: string;
  newPath: string;
  diff: string;
  newFile: boolean;
  deletedFile: boolean;
  renamedFile: boolean;
}

export interface CommitDetail {
  commit: Commit;
  diffs: FileDiff[];
}

export interface Comparison {
  commits: Commit[];
  diffs: FileDiff[];
}

export interface GlUser {
  id: number;
  username: string;
  name: string;
}

export interface Pipeline {
  id: number;
  status: string;
  webUrl: string | null;
  ref?: string;
  refName?: string;
  sha?: string;
  source?: string;
  createdAt?: string;
  updatedAt?: string;
}

export interface PipelineJob {
  id: number;
  name: string;
  stage: string;
  status: string;
  webUrl?: string | null;
  duration?: number | null;
  failureReason?: string | null;
  finishedAt?: string | null;
}

export interface MergeRequest {
  id: number;
  iid: number;
  projectId: number;
  title: string;
  description: string;
  state: "opened" | "merged" | "closed" | "locked";
  draft: boolean;
  author: GlUser;
  assignees: GlUser[];
  reviewers: GlUser[];
  sourceBranch: string;
  targetBranch: string;
  sourceProjectId: number | null;
  createdAt: string;
  updatedAt: string;
  mergedAt: string | null;
  mergedBy: GlUser | null;
  closedAt: string | null;
  closedBy: GlUser | null;
  mergeStatus: string;
  hasConflicts: boolean;
  userNotesCount: number;
  upvotes: number;
  labels: string[];
  webUrl: string;
  reference: string;
  changesCount: string | null;
  sha: string | null;
  diffRefs: { baseSha: string; headSha: string; startSha: string } | null;
  headPipeline: Pipeline | null;
  squash: boolean;
  forceRemoveSourceBranch: boolean | null;
  blockingDiscussionsResolved: boolean;
  mergeError: string | null;
  mergeWhenPipelineSucceeds: boolean;
  canMerge: boolean;
}

export interface NotePosition {
  baseSha: string;
  startSha: string;
  headSha: string;
  oldPath: string;
  newPath: string;
  oldLine: number | null;
  newLine: number | null;
}

export interface MrNote {
  id: number;
  body: string;
  author: GlUser;
  createdAt: string;
  updatedAt: string | null;
  system: boolean;
  resolvable: boolean;
  resolved: boolean;
  resolvedBy: GlUser | null;
  position: NotePosition | null;
}

export interface Discussion {
  id: string;
  individualNote: boolean;
  notes: MrNote[];
}

export interface Approvals {
  approved: boolean;
  userHasApproved: boolean;
  userCanApprove: boolean;
  approvedBy: GlUser[];
}

export type MrScope = "created_by_me" | "assigned_to_me" | "reviewer";
export type MrState = "opened" | "merged" | "closed" | "all";

export interface MrQuery {
  state?: MrState;
  search?: string | null;
  sourceBranch?: string | null;
  page?: number;
}

export type GlProjectRef = number | string;

// ---------- 工作空间 ----------

export interface FileAttachment {
  id: string;
  name: string;
  mime: string;
  size: number;
  createdAt: number;
}

export type Repeat = "daily" | "weekdays" | "weekly" | "monthly";

export interface ChecklistItem {
  id: string;
  text: string;
  done: boolean;
}

export interface Todo {
  id: string;
  title: string;
  notes: string;
  markdownNotes: boolean;
  done: boolean;
  completedAt: number | null;
  due: string | null;
  priority: number;
  sort: number;
  refSystem: string | null;
  refKey: string | null;
  refTitle: string | null;
  source: string | null;
  sourceTitle: string | null;
  sourceDue: string | null;
  autoDone: boolean;
  createdAt: number;
  updatedAt: number;
  remindAt: number | null;
  repeat: Repeat | null;
  nextId: string | null;
  checklist: ChecklistItem[];
  attachments: FileAttachment[];
}

export interface TodoInput {
  id?: string | null;
  title: string;
  notes?: string;
  markdownNotes?: boolean | null;
  done?: boolean;
  due?: string | null;
  priority?: number;
  refSystem?: string | null;
  refKey?: string | null;
  refTitle?: string | null;
  remindAt?: number | null;
  repeat?: Repeat | null;
  checklist?: ChecklistItem[];
  attachments?: FileAttachment[] | null;
}

export interface WorkEvent {
  at: number;
  system: "jira" | "gitlab" | "wiki" | "todo" | "task";
  kind: string;
  title: string;
  key: string | null;
  detail: string;
  projectId: number | null;
}

export interface WorkLog {
  day: string;
  events: WorkEvent[];
  notes: string[];
}

export type DocKind = "note" | "page";

export interface Doc {
  id: string;
  kind: DocKind;
  title: string;
  content: string;
  parentId: string | null;
  sort: number;
  tags: string[];
  pinned: boolean;
  sourceSystem: string | null;
  sourceKey: string | null;
  sourceUrl: string | null;
  publishedUrl: string | null;
  attachments: FileAttachment[];
  createdAt: number;
  updatedAt: number;
}

export interface DocSummary {
  id: string;
  kind: DocKind;
  title: string;
  excerpt: string;
  parentId: string | null;
  sort: number;
  tags: string[];
  pinned: boolean;
  sourceSystem: string | null;
  sourceKey: string | null;
  publishedUrl: string | null;
  attachmentCount?: number;
  updatedAt: number;
}

export const TEMPLATE_KIND = "jira-template";

export type DocPatch = Partial<Pick<Doc, "title" | "content" | "tags" | "pinned" | "attachments">>;

export interface DocInput {
  id?: string | null;
  kind: DocKind | typeof TEMPLATE_KIND;
  title: string;
  content: string;
  parentId?: string | null;
  tags?: string[];
  pinned?: boolean;
  sourceSystem?: string | null;
  sourceKey?: string | null;
  sourceUrl?: string | null;
  attachments?: FileAttachment[];
}

export interface Backlink {
  itemType: "todo" | "doc" | "task";
  id: string;
  kind: DocKind | "todo" | "task";
  title: string;
  relation: string;
  done: boolean;
  updatedAt: number;
}

export interface WorkspaceHit {
  itemType: "todo" | "doc";
  id: string;
  kind: DocKind | "todo";
  title: string;
  snippet: string;
  done: boolean;
}

export interface SyncReport {
  exported: number;
  imported: number;
  conflicts: number;
  devices: number;
  finishedAt: number;
}

export interface WorkspaceBackupInfo {
  path: string;
  sizeBytes: number;
  createdAt: number;
  schemaVersion: number;
  todoCount: number;
  docCount: number;
  taskCount: number;
}

export interface WorkspaceSettings {
  syncDir: string;
  jiraTodos: boolean;
  deviceId: string;
  lastSync: SyncReport | null;
  lastError: string | null;
  captureShortcut: string;
  captureError: string | null;
}

export interface JiraTodoSync {
  added: number;
  completed: number;
  reopened: number;
}

// ---------- Confluence / Wiki ----------

export interface WikiSpace {
  key: string;
  name: string;
  homepageId: string | null;
  description: string;
}

export interface WikiNode {
  id: string;
  title: string;
  hasChildren: boolean;
}

export interface WikiAncestor {
  id: string;
  title: string;
}

export interface WikiPageDetail {
  id: string;
  kind: "page" | "blogpost";
  title: string;
  spaceKey: string;
  spaceName: string;
  version: number;
  modifiedBy: string;
  modified: string;
  versionMessage: string;
  createdBy: string;
  created: string;
  ancestors: WikiAncestor[];
  labels: string[];
  html: string;
  url: string;
  canEdit: boolean;
  /** 网络不可用时为 true：内容来自本机缓存的上次打开结果，只读。 */
  offline?: boolean;
}

export interface WikiRecent {
  id: string;
  title: string;
  space: string;
  at: number;
  source: "app" | "web";
}

export interface WikiVersion {
  number: number;
  by: string;
  when: string;
  message: string;
  minorEdit: boolean;
}

export interface WikiComment {
  id: string;
  author: string;
  created: string;
  html: string;
  parentId: string | null;
  inlineText: string | null;
  version: number;
}

export interface WikiPageHit {
  id: string;
  kind: string;
  title: string;
  spaceKey: string;
  spaceName: string;
  ancestors: WikiAncestor[];
  authorName: string;
  modified: string;
  snippet: string;
}

export interface WikiQuery {
  text: string;
  space?: string;
  mine?: boolean;
  days?: number;
  kind?: string;
  limit?: number;
}

export interface WikiSearchResult {
  source: "local" | "server";
  total: number;
  hits: WikiPageHit[];
}

export interface WikiTemplate {
  id: string;
  name: string;
  description: string;
  spaceKey: string | null;
}

export interface WikiEditSession {
  pageId: string | null;
  title: string;
  spaceKey: string;
  version: number;
  html: string;
  fragments: string[];
  users: string[];
}

export interface KbPublishResult {
  url: string;
  pageId: string;
  updated: boolean;
  doc: Doc;
}

export interface WikiSavePreview {
  storage: string;
  diff: string;
  changed: boolean;
}

export interface WikiConflictDiff {
  remoteVersion: number;
  remoteTitle: string;
  remoteUpdatedBy: string;
  remoteUpdatedWhen: string;
  diff: string;
}

export interface WikiDraftAttachment {
  id: string;
  filename: string;
  originalName: string;
  mimeType: string;
}

export type WikiAttachmentSource =
  | { kind: "file"; path: string }
  | { kind: "clipboard"; mimeType: string; data: string };

export interface WikiIndexStatus {
  enabled: boolean;
  count: number;
  spaces: { key: string; name: string; count: number }[];
  lastSync: string | null;
  running: boolean;
  progress: { done: number; total: number } | null;
  error: string | null;
}

export interface WikiToolsSettings {
  indexEnabled: boolean;
  indexSpaces: string[];
  taskTodos: boolean;
  activity: boolean;
  mutedPages: string[];
}

// ---------- 全局搜索 ----------

export interface WikiHit {
  id: string;
  title: string;
  space: string;
  url: string;
  excerpt: string;
}

export interface SearchResults {
  issues: IssueHit[];
  issuesSource: "local" | "jira" | null;
  projects: Project[];
  mergeRequests: MergeRequest[];
  pages: WikiHit[];
  workspace: WorkspaceHit[];
  tasks: Task[];
  errors: string[];
}

export interface SearchOptions {
  phase?: "local" | "remote";
  limit?: number;
}

// ---------- CLI 与 MCP 外部接入 ----------

export interface McpAccessConfig {
  readOnly: boolean;
  allowWriteServices: Service[];
  enabledToolsets: string[];
}

export interface CliMcpStatus {
  binaryPath: string | null;
  symlinkPath: string;
  localBinDir?: string;
  installedInLocalBin: boolean;
  localBinInPath: boolean;
  pathHint?: string;
  ipcOnline: boolean;
  ipcSocket: string;
  mcpJsonSnippet: string;
  claudeCodeCommand: string;
  codexTomlSnippet: string;
}

export interface AuditLogEntry {
  id: string;
  at: number;
  channel: "cli" | "mcp" | "desktop";
  actor: string;
  action: string;
  resource: string;
  riskLevel: string;
  allowed: boolean;
  detail: string;
  error: string | null;
}

// ---------- 出站 Webhook 与事件联动 ----------

export type WebhookPayloadFormat = "json" | "feishu" | "dingtalk" | "wecom" | "slack" | "custom_template";
export type WebhookProxyMode = "auto" | "direct" | "app_proxy";
export type WebhookDeliveryStatus = "pending" | "retrying" | "delivered" | "failed";

export interface WebhookSettingsConfig {
  enabled: boolean;
  pollIntervalSeconds: number;
}

export interface WebhookEventCatalogItem {
  eventType: string;
  group: string;
  label: string;
  description: string;
}

export interface WebhookSettingsView {
  settings: WebhookSettingsConfig;
  catalog: WebhookEventCatalogItem[];
}

export interface WebhookFilters {
  projects: string[];
  keywords: string[];
  ignoreSelfActions: boolean;
}

export interface WebhookLocalAction {
  autoCreateTodo: boolean;
  autoCreateTask?: boolean;
  autoTaskMode?: string;
  autoTaskWorkspacePath?: string | null;
}

export interface WebhookEndpointView {
  id: string;
  name: string;
  url: string;
  enabled: boolean;
  payloadFormat: WebhookPayloadFormat;
  customTemplate: string | null;
  events: string[];
  filters: WebhookFilters;
  localAction: WebhookLocalAction;
  proxyMode: string;
  timeoutMs: number;
  maxRetries: number;
  hasSigningSecret: boolean;
  secretHeaderNames: string[];
  consecutiveFailures: number;
  lastStatusAt: number | null;
  lastError: string | null;
  createdAt: number;
  updatedAt: number;
}

export interface SaveWebhookEndpointInput {
  id?: string | null;
  name: string;
  url: string;
  enabled: boolean;
  payloadFormat: WebhookPayloadFormat;
  customTemplate?: string | null;
  events: string[];
  filters: WebhookFilters;
  localAction: WebhookLocalAction;
  proxyMode?: string;
  timeoutMs?: number | null;
  maxRetries?: number | null;
  signingSecret?: string | null;
  clearSigningSecret?: boolean;
  secretHeaders?: Record<string, string> | null;
  clearSecretHeaders?: boolean;
}

export interface WebhookDeliveryRecord {
  id: string;
  endpointId: string;
  endpointName: string;
  dedupKey: string;
  eventType: string;
  objectKey: string;
  title: string;
  requestBody: string;
  status: WebhookDeliveryStatus;
  attempt: number;
  maxAttempts: number;
  nextRetryAt: number;
  httpStatus: number | null;
  durationMs: number | null;
  responseExcerpt: string | null;
  error: string | null;
  createdAt: number;
  updatedAt: number;
}

export interface WebhookTestResult {
  ok: boolean;
  endpointId: string;
  eventType: string;
  httpStatus: number | null;
  durationMs: number;
  requestBody: string;
  responseExcerpt: string;
  error: string | null;
}

export interface WebhookPollReport {
  eventsDetected: number;
  deliveriesEnqueued: number;
  deliveriesSucceeded: number;
  deliveriesFailed: number;
  todosCreated: number;
  tasksCreated: number;
  errors: string[];
}
