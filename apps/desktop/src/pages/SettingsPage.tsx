import { PageHeader } from "../components/PageHeader";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type ComponentType } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  CircleDot,
  Cpu,
  FolderGit2,
  Globe,
  NotebookPen,
  Palette,
  Search,
  SlidersHorizontal,
  Terminal,
  X,
  type LucideProps,
} from "lucide-react";
import { useDensity } from "../lib/density";
import { useThemePreference, type ThemePreference } from "../lib/theme";
import { api, errorMessage, type ConnectionInfo, type Service, type Settings, type WebAccess } from "../api";
import { useNav, useNavLeaveGuard } from "../state/nav";
import { useSettings } from "../state/settings";
import { WorkspaceSettingsCard } from "./workspace/WorkspaceSettingsCard";
import { JiraToolsSettingsCard } from "./jira/JiraToolsSettingsCard";
import { WikiToolsSettingsCard } from "./wiki/WikiToolsSettingsCard";
import { CliMcpSettingsCard } from "./settings/CliMcpSettingsCard";
import { WebhooksSettingsCard } from "./settings/WebhooksSettingsCard";
import { BetaFeaturesCard } from "./settings/BetaFeaturesCard";
import { UpdateSettingsCard } from "./settings/UpdateSettingsCard";
import { Badge, ErrorBox, SettingsCardSkeleton, SettingsRow, SettingsSectionHeader, StatusBadge } from "../components/common";

const LazyIntelligenceSettingsCard = lazy(() =>
  import("./settings/IntelligenceSettingsCard").then((m) => ({
    default: m.IntelligenceSettingsCard,
  })),
);

export type SettingsTabId =
  | "general"
  | "intelligence"
  | "automation"
  | "network"
  | "jira"
  | "confluence"
  | "gitlab";

type SaveCardId = "network" | Service | "weekly";
type ServiceEntry = Settings["services"][number];

type TestState =
  | { status: "idle" }
  | { status: "testing" }
  | { status: "ok"; info: ConnectionInfo }
  | { status: "error"; message: string };

interface ServiceCardDraft {
  baseUrl: string;
  token: string;
  webUsername: string;
  webPassword: string;
}

interface WeeklyCardDraft {
  page: string;
  name: string;
}

interface SettingsDraftState {
  proxy: string;
  services: Record<Service, ServiceCardDraft>;
  weekly: WeeklyCardDraft;
}

interface SettingsTabDef {
  id: SettingsTabId;
  group: "应用" | "企业连接";
  label: string;
  icon: ComponentType<LucideProps>;
}

interface SearchIndexEntry {
  id: string;
  tab: SettingsTabId;
  anchorId?: string;
  title: string;
  tabLabel: string;
  keywords: string;
}

function buildSettingsTabs(intelligenceEnabled: boolean): SettingsTabDef[] {
  return [
    { id: "general", group: "应用", label: "通用", icon: SlidersHorizontal },
    ...(intelligenceEnabled
      ? ([{ id: "intelligence", group: "应用", label: "自主执行", icon: Cpu }] as SettingsTabDef[])
      : []),
    { id: "automation", group: "应用", label: "开发者与自动化", icon: Terminal },
    { id: "network", group: "企业连接", label: "网络", icon: Globe },
    { id: "jira", group: "企业连接", label: "Jira", icon: CircleDot },
    { id: "confluence", group: "企业连接", label: "Confluence", icon: BookOpen },
    { id: "gitlab", group: "企业连接", label: "GitLab", icon: FolderGit2 },
  ];
}

function buildSettingsSearchIndex(intelligenceEnabled: boolean): SearchIndexEntry[] {
  return [
    { id: "appearance-theme", tab: "general", anchorId: "settings-appearance", title: "主题与外观", tabLabel: "通用", keywords: "外观 主题 浅色 深色 跟随系统 theme light dark system" },
    { id: "appearance-density", tab: "general", anchorId: "settings-appearance", title: "显示密度", tabLabel: "通用", keywords: "外观 密度 紧凑 标准 行高 留白 density compact comfortable" },
    { id: "workspace-sync", tab: "general", anchorId: "settings-workspace", title: "工作空间与同步文件夹", tabLabel: "通用", keywords: "工作空间 同步 icloud 坚果云 nas workspace sync" },
    { id: "workspace-shortcut", tab: "general", anchorId: "settings-workspace", title: "快速记录快捷键", tabLabel: "通用", keywords: "快速记录 快捷键 capture shortcut" },
    { id: "workspace-backup", tab: "general", anchorId: "settings-workspace", title: "本地数据备份与恢复", tabLabel: "通用", keywords: "备份 恢复 导出 sqlite 快照 backup restore" },
    { id: "beta-intelligence", tab: "general", anchorId: "settings-beta", title: "实验性功能：智能工作（Beta）", tabLabel: "通用", keywords: "实验性 beta 智能工作 自主任务 开关 intelligence experimental" },
    { id: "about-update", tab: "general", anchorId: "settings-update", title: "关于与更新", tabLabel: "通用", keywords: "关于 更新 升级 版本 检查更新 自动更新 镜像 update version release about" },
    ...(intelligenceEnabled
      ? [
          { id: "intel-daemon", tab: "intelligence" as const, anchorId: "settings-intelligence", title: "守护进程与后台协同", tabLabel: "自主执行", keywords: "自主执行 守护进程 daemon unix tcp 后台 协同" },
          { id: "intel-workspace", tab: "intelligence" as const, anchorId: "settings-intelligence", title: "默认工作区与隔离策略", tabLabel: "自主执行", keywords: "默认工作区 检出策略 worktree 权限门禁 沙箱 checkout permission" },
          { id: "intel-validation", tab: "intelligence" as const, anchorId: "settings-intelligence", title: "独立验收命令白名单", tabLabel: "自主执行", keywords: "独立验收 命令 白名单 validation cargo test npm pytest" },
        ]
      : []),
    { id: "auto-cli-mcp", tab: "automation", anchorId: "settings-cli-mcp", title: "命令行与 MCP", tabLabel: "开发者与自动化", keywords: "命令行 cli mcp 桌面协同 只读 写权限 工具集 toolset claude codex cursor 审计 audit" },
    { id: "auto-webhooks", tab: "automation", anchorId: "settings-webhooks", title: "Webhook 与自动化", tabLabel: "开发者与自动化", keywords: "webhook 自动化 监控 轮询 飞书 钉钉 企微 slack 投递 签名" },
    { id: "conn-network", tab: "network", anchorId: "settings-network", title: "网络与代理", tabLabel: "网络", keywords: "网络 代理 proxy http socks" },
    { id: "conn-jira", tab: "jira", anchorId: "settings-jira", title: "Jira 连接与网页登录", tabLabel: "Jira", keywords: "jira 地址 访问令牌 token pat 网页登录 测试连接" },
    { id: "conn-jira-tools", tab: "jira", anchorId: "settings-jira-tools", title: "Jira 本机问题库、提醒与模板", tabLabel: "Jira", keywords: "jira 本机问题库 索引 同步 jql 到期提醒 停滞 模板 template" },
    { id: "conn-confluence", tab: "confluence", anchorId: "settings-confluence", title: "Confluence 连接与网页登录", tabLabel: "Confluence", keywords: "confluence wiki 地址 访问令牌 token 网页登录 测试连接" },
    { id: "conn-weekly", tab: "confluence", anchorId: "settings-weekly", title: "周报页面与人名", tabLabel: "Confluence", keywords: "周报 weekly 页面 表格 名字" },
    { id: "conn-wiki-tools", tab: "confluence", anchorId: "settings-wiki-tools", title: "Wiki 本机库、页面任务与动态", tabLabel: "Confluence", keywords: "wiki 本机库 空间 索引 页面任务 动态 不提示修改" },
    { id: "conn-gitlab", tab: "gitlab", anchorId: "settings-gitlab", title: "GitLab 连接", tabLabel: "GitLab", keywords: "gitlab 地址 访问令牌 token pat 代码 合并请求 mr" },
  ];
}

const SERVICE_META: Record<Service, { kind: string; placeholder: string; icon: ComponentType<LucideProps> }> = {
  jira: { kind: "Jira Server / Data Center", placeholder: "https://jira.example.com", icon: CircleDot },
  confluence: { kind: "Confluence Server / Data Center", placeholder: "https://wiki.example.com", icon: BookOpen },
  gitlab: { kind: "GitLab", placeholder: "https://gitlab.example.com", icon: FolderGit2 },
};

const KEYCHAIN_HINT = "凭据（访问令牌与网页密码）仅保存在本机系统钥匙串，不会随工作空间同步。";

function resolveSettingsAnchor(anchor: string | undefined, intelligenceEnabled: boolean): { tab: SettingsTabId; elementId?: string } {
  const key = (anchor ?? "").trim().toLowerCase();
  switch (key) {
    case "appearance":
      return { tab: "general", elementId: "settings-appearance" };
    case "workspace":
      return { tab: "general", elementId: "settings-workspace" };
    case "beta":
      return { tab: "general", elementId: "settings-beta" };
    case "update":
    case "updates":
    case "about":
      return { tab: "general", elementId: "settings-update" };
    case "general":
      return { tab: "general" };
    case "intelligence":
    case "daemon":
      return intelligenceEnabled ? { tab: "intelligence" } : { tab: "general", elementId: "settings-beta" };
    case "automation":
      return { tab: "automation" };
    case "cli":
    case "mcp":
    case "cli-mcp":
      return { tab: "automation", elementId: "settings-cli-mcp" };
    case "webhooks":
    case "webhook":
      return { tab: "automation", elementId: "settings-webhooks" };
    case "network":
    case "proxy":
      return { tab: "network" };
    case "jira":
      return { tab: "jira" };
    case "jira-tools":
      return { tab: "jira", elementId: "settings-jira-tools" };
    case "confluence":
    case "wiki":
      return { tab: "confluence" };
    case "weekly":
      return { tab: "confluence", elementId: "settings-weekly" };
    case "wiki-tools":
      return { tab: "confluence", elementId: "settings-wiki-tools" };
    case "gitlab":
      return { tab: "gitlab" };
    default:
      return { tab: "general" };
  }
}

function serviceDraftFrom(target: Settings | null, service: Service): ServiceCardDraft {
  const s = target?.services.find((item) => item.service === service);
  return {
    baseUrl: s?.baseUrl ?? "",
    token: "",
    webUsername: s?.supportsWebLogin ? s.webUsername : "",
    webPassword: "",
  };
}

function createDraftState(target: Settings | null): SettingsDraftState {
  return {
    proxy: target?.proxy ?? "",
    services: {
      jira: serviceDraftFrom(target, "jira"),
      confluence: serviceDraftFrom(target, "confluence"),
      gitlab: serviceDraftFrom(target, "gitlab"),
    },
    weekly: {
      page: target?.weeklyPageId ?? "",
      name: target?.weeklyPersonName ?? "",
    },
  };
}

function isNetworkDirty(draft: SettingsDraftState, target: Settings | null): boolean {
  if (!target) return false;
  return draft.proxy !== target.proxy;
}

function isServiceDirty(service: Service, draft: SettingsDraftState, target: Settings | null): boolean {
  if (!target) return false;
  const s = target.services.find((item) => item.service === service);
  if (!s) return false;
  const d = draft.services[service];
  return (
    d.baseUrl !== s.baseUrl ||
    Boolean(d.token.trim()) ||
    (s.supportsWebLogin && (d.webUsername !== s.webUsername || d.webPassword !== ""))
  );
}

function isWeeklyDirty(draft: SettingsDraftState, target: Settings | null): boolean {
  if (!target) return false;
  return draft.weekly.page !== target.weeklyPageId || draft.weekly.name !== target.weeklyPersonName;
}

async function confirmDiscardChanges(message: string, okLabel: string): Promise<boolean> {
  try {
    return await confirmDialog(message, {
      title: "放弃未保存的修改",
      kind: "warning",
      okLabel,
      cancelLabel: "留在当前页",
    });
  } catch {
    return window.confirm(message);
  }
}

export function SettingsPage() {
  const { current } = useNav();
  const { settings, setSettings, webAccess, refreshSessions, intelligenceEnabled } = useSettings();
  const settingsTabs = useMemo(() => buildSettingsTabs(intelligenceEnabled), [intelligenceEnabled]);
  const searchIndex = useMemo(() => buildSettingsSearchIndex(intelligenceEnabled), [intelligenceEnabled]);
  const initialTarget = resolveSettingsAnchor(current.anchor, intelligenceEnabled);
  const [activeTab, setActiveTab] = useState<SettingsTabId>(initialTarget.tab);
  const [pendingScrollId, setPendingScrollId] = useState<string | null>(initialTarget.elementId ?? null);
  const [searchQuery, setSearchQuery] = useState("");
  const lastAnchorRef = useRef<string | undefined>(current.anchor);

  useEffect(() => {
    if (!intelligenceEnabled && activeTab === "intelligence") {
      setActiveTab("general");
    }
  }, [intelligenceEnabled, activeTab]);

  const [baseline, setBaseline] = useState<Settings | null>(settings);
  const [draft, setDraft] = useState<SettingsDraftState>(() => createDraftState(settings));
  const [tests, setTests] = useState<Partial<Record<Service, TestState>>>({});
  const [notice, setNotice] = useState<{ kind: "ok" | "error"; text: string } | null>(null);
  const [savingCard, setSavingCard] = useState<SaveCardId | null>(null);
  const [loggingOut, setLoggingOut] = useState<Service | null>(null);

  // 响应外部深链接 anchor 变更
  useEffect(() => {
    if (current.anchor === lastAnchorRef.current) return;
    lastAnchorRef.current = current.anchor;
    if (!current.anchor) return;
    const resolved = resolveSettingsAnchor(current.anchor, intelligenceEnabled);
    setActiveTab(resolved.tab);
    setPendingScrollId(resolved.elementId ?? null);
    setSearchQuery("");
  }, [current.anchor]);

  // 切换分区后按需平滑滚至指定子卡片
  useEffect(() => {
    if (!pendingScrollId || !settings) return;
    const frame = requestAnimationFrame(() => {
      document.getElementById(pendingScrollId)?.scrollIntoView({ behavior: "smooth", block: "start" });
      setPendingScrollId(null);
    });
    return () => cancelAnimationFrame(frame);
  }, [activeTab, pendingScrollId, settings]);

  // 外部设置变更时，仅同步“未编辑”的卡片草稿，绝不覆盖兄弟卡片正在编辑的未保存输入
  if (settings !== baseline) {
    if (settings === null) {
      setBaseline(null);
    } else if (baseline === null) {
      setBaseline(settings);
      setDraft(createDraftState(settings));
    } else {
      const nextDraft: SettingsDraftState = {
        proxy: isNetworkDirty(draft, baseline) ? draft.proxy : settings.proxy,
        services: {
          jira: isServiceDirty("jira", draft, baseline) ? draft.services.jira : serviceDraftFrom(settings, "jira"),
          confluence: isServiceDirty("confluence", draft, baseline)
            ? draft.services.confluence
            : serviceDraftFrom(settings, "confluence"),
          gitlab: isServiceDirty("gitlab", draft, baseline) ? draft.services.gitlab : serviceDraftFrom(settings, "gitlab"),
        },
        weekly: isWeeklyDirty(draft, baseline)
          ? draft.weekly
          : { page: settings.weeklyPageId, name: settings.weeklyPersonName },
      };
      setBaseline(settings);
      setDraft(nextDraft);
    }
  }

  const networkDirty = isNetworkDirty(draft, settings);
  const jiraDirty = isServiceDirty("jira", draft, settings);
  const confluenceDirty = isServiceDirty("confluence", draft, settings);
  const gitlabDirty = isServiceDirty("gitlab", draft, settings);
  const weeklyDirty = isWeeklyDirty(draft, settings);
  const anyDirty = networkDirty || jiraDirty || confluenceDirty || gitlabDirty || weeklyDirty;

  const isTabDirty = (tab: SettingsTabId): boolean => {
    switch (tab) {
      case "network":
        return networkDirty;
      case "jira":
        return jiraDirty;
      case "confluence":
        return confluenceDirty || weeklyDirty;
      case "gitlab":
        return gitlabDirty;
      default:
        return false;
    }
  };

  const resetCardDraft = useCallback((card: SaveCardId, source: Settings) => {
    setDraft((prev) => {
      if (card === "network") return { ...prev, proxy: source.proxy };
      if (card === "weekly") return { ...prev, weekly: { page: source.weeklyPageId, name: source.weeklyPersonName } };
      return {
        ...prev,
        services: { ...prev.services, [card]: serviceDraftFrom(source, card) },
      };
    });
  }, []);

  const discardTabDrafts = useCallback(
    (tab: SettingsTabId) => {
      if (!settings) return;
      if (tab === "network") resetCardDraft("network", settings);
      else if (tab === "jira") resetCardDraft("jira", settings);
      else if (tab === "confluence") {
        resetCardDraft("confluence", settings);
        resetCardDraft("weekly", settings);
      } else if (tab === "gitlab") resetCardDraft("gitlab", settings);
    },
    [settings, resetCardDraft],
  );

  // 跨页面导航离开守卫（侧栏点击 / ⌘1-⌘9）
  useNavLeaveGuard(anyDirty, () =>
    confirmDiscardChanges("当前设置页存在未保存的连接修改，离开后将丢失这些修改，确定离开吗？", "放弃并离开"),
  );

  const selectTab = async (nextTab: SettingsTabId, elementId?: string) => {
    if (nextTab !== activeTab && isTabDirty(activeTab)) {
      const ok = await confirmDiscardChanges("当前分区有未保存的连接修改，切换后将放弃这些修改，确定继续吗？", "放弃并切换");
      if (!ok) return;
      discardTabDrafts(activeTab);
    }
    setActiveTab(nextTab);
    if (elementId) setPendingScrollId(elementId);
    setSearchQuery("");
  };

  const applySavedCard = (card: SaveCardId, next: Settings, okText: string) => {
    setSettings(next);
    setBaseline(next);
    resetCardDraft(card, next);
    setNotice({ kind: "ok", text: okText });
  };

  const saveNetwork = async () => {
    if (!settings) return;
    setSavingCard("network");
    setNotice(null);
    try {
      const next = await api.saveSettings({
        proxy: draft.proxy,
        baseUrls: {},
        tokens: {},
        webAccounts: {},
        weeklyPage: settings.weeklyPageId,
        weeklyPersonName: settings.weeklyPersonName,
      });
      applySavedCard("network", next, "网络代理设置已保存");
    } catch (e) {
      setNotice({ kind: "error", text: errorMessage(e) });
    } finally {
      setSavingCard(null);
    }
  };

  const saveWeekly = async () => {
    if (!settings) return;
    setSavingCard("weekly");
    setNotice(null);
    try {
      const next = await api.saveSettings({
        proxy: settings.proxy,
        baseUrls: {},
        tokens: {},
        webAccounts: {},
        weeklyPage: draft.weekly.page,
        weeklyPersonName: draft.weekly.name,
      });
      applySavedCard("weekly", next, "周报设置已保存");
    } catch (e) {
      setNotice({ kind: "error", text: errorMessage(e) });
    } finally {
      setSavingCard(null);
    }
  };

  const saveService = async (service: Service, label: string) => {
    if (!settings) return;
    const svc = settings.services.find((item) => item.service === service);
    if (!svc) return;
    const d = draft.services[service];
    setSavingCard(service);
    setNotice(null);
    try {
      const urlChanged = Boolean(svc.baseUrl) && d.baseUrl.trim() !== svc.baseUrl;
      const webAccounts: Partial<Record<Service, { username: string; password: string }>> = {};
      if (svc.supportsWebLogin) {
        if (urlChanged && d.webPassword === "" && d.webUsername === svc.webUsername) {
          webAccounts[service] = { username: "", password: "" };
        } else if (d.webUsername !== svc.webUsername || d.webPassword !== "") {
          webAccounts[service] = { username: d.webUsername, password: d.webPassword };
        }
      }
      const tokens: Partial<Record<Service, string>> = d.token.trim() ? { [service]: d.token } : {};
      const next = await api.saveSettings({
        proxy: settings.proxy,
        baseUrls: { [service]: d.baseUrl },
        tokens,
        webAccounts,
        weeklyPage: settings.weeklyPageId,
        weeklyPersonName: settings.weeklyPersonName,
      });
      setTests((prev) => ({ ...prev, [service]: { status: "idle" } }));
      applySavedCard(service, next, `${label} 连接设置已保存`);
    } catch (e) {
      setNotice({ kind: "error", text: errorMessage(e) });
    } finally {
      setSavingCard(null);
    }
  };

  const clearToken = async (service: Service, label: string) => {
    const confirmed = await confirmDialog(
      `确定删除「${label}」已保存的访问令牌吗？删除后会立即清除本机钥匙串凭据并断开该服务连接，后续可重新填写令牌恢复。`,
      { title: "删除访问令牌", kind: "warning", okLabel: "删除令牌", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    try {
      const next = await api.clearToken(service);
      setTests((prev) => ({ ...prev, [service]: { status: "idle" } }));
      applySavedCard(service, next, `已删除 ${label} 的访问令牌`);
    } catch (e) {
      setNotice({ kind: "error", text: errorMessage(e) });
    }
  };

  const logoutWeb = async (service: Service) => {
    setLoggingOut(service);
    setNotice(null);
    try {
      await api.webLogout(service);
      await refreshSessions();
    } catch (e) {
      setNotice({ kind: "error", text: errorMessage(e) });
    } finally {
      setLoggingOut(null);
    }
  };

  const test = async (service: Service) => {
    setTests((prev) => ({ ...prev, [service]: { status: "testing" } }));
    try {
      const info = await api.testConnection(service);
      setTests((prev) => ({ ...prev, [service]: { status: "ok", info } }));
    } catch (e) {
      setTests((prev) => ({ ...prev, [service]: { status: "error", message: errorMessage(e) } }));
    }
  };

  const patchServiceDraft = (service: Service, patch: Partial<ServiceCardDraft>) => {
    setDraft((prev) => ({
      ...prev,
      services: {
        ...prev.services,
        [service]: { ...prev.services[service], ...patch },
      },
    }));
  };

  const searchMatches = useMemo(() => {
    const tokens = searchQuery.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (tokens.length === 0) return [];
    return searchIndex.filter((entry) => {
      const haystack = `${entry.title} ${entry.tabLabel} ${entry.keywords}`.toLowerCase();
      return tokens.every((tk) => haystack.includes(tk));
    });
  }, [searchQuery, searchIndex]);

  const serviceById = (service: Service): ServiceEntry | undefined =>
    settings?.services.find((item) => item.service === service);

  const jiraStatus = serviceById("jira");
  const confluenceStatus = serviceById("confluence");
  const gitlabStatus = serviceById("gitlab");
  const jiraConnected = Boolean(jiraStatus?.baseUrl && jiraStatus?.hasToken);
  const wikiConnected = Boolean(confluenceStatus?.baseUrl && confluenceStatus?.hasToken);

  const navIndicator = (tabId: SettingsTabId): { tone: "ok" | "warn"; label: string } | null => {
    if (!settings) return null;
    if (tabId === "network") {
      return settings.proxy.trim() ? { tone: "ok", label: "已配置自定义代理" } : null;
    }
    if (tabId === "jira" || tabId === "confluence" || tabId === "gitlab") {
      const svc = serviceById(tabId);
      if (!svc || !svc.baseUrl || !svc.hasToken) return null;
      if (svc.supportsWebLogin && webAccess(tabId) === "loginRequired") {
        return { tone: "warn", label: "需要网页登录" };
      }
      return { tone: "ok", label: "已配置" };
    }
    return null;
  };

  const renderServiceCard = (s: ServiceEntry) => {
    const state = tests[s.service] ?? { status: "idle" };
    const meta = SERVICE_META[s.service];
    const Icon = meta.icon;
    const d = draft.services[s.service];
    const access = webAccess(s.service);
    const configured = Boolean(s.baseUrl && s.hasToken);
    const cardDirty = isServiceDirty(s.service, draft, settings);
    const isSaving = savingCard === s.service;

    return (
      <div className="card" key={s.service} id={`settings-${s.service}`}>
        <SettingsSectionHeader
          icon={<Icon size={16} />}
          title={s.label}
          description={meta.kind}
          actions={
            state.status !== "idle" ? (
              <TestResult state={state} />
            ) : (
              <StatusBadge
                tone={
                  !configured
                    ? "neutral"
                    : s.supportsWebLogin && access === "loginRequired"
                      ? "warn"
                      : "ok"
                }
              >
                {!configured ? "未配置" : s.supportsWebLogin && access === "loginRequired" ? "需网页登录" : "已配置"}
              </StatusBadge>
            )
          }
        />
        <label className="field">
          <span>地址</span>
          <input
            value={d.baseUrl}
            placeholder={meta.placeholder}
            onChange={(e) => patchServiceDraft(s.service, { baseUrl: e.target.value })}
          />
        </label>
        <label className="field">
          <span>访问令牌</span>
          <input
            type="password"
            value={d.token}
            placeholder={s.hasToken ? "已保存（留空则不修改）" : "个人访问令牌（Personal Access Token）"}
            onChange={(e) => patchServiceDraft(s.service, { token: e.target.value })}
          />
        </label>
        <div className="card-actions">
          <button
            type="button"
            className="btn"
            disabled={cardDirty || !configured || state.status === "testing" || isSaving}
            onClick={() => void test(s.service)}
          >
            {state.status === "testing" ? "测试中…" : "测试连接"}
          </button>
          {s.hasToken && (
            <button type="button" className="btn subtle" disabled={isSaving} onClick={() => void clearToken(s.service, s.label)}>
              删除令牌
            </button>
          )}
          {cardDirty && <span className="muted small">保存后可测试连接</span>}
        </div>

        {s.supportsWebLogin && (
          <div className="card-section">
            <div className="session-row">
              <div>
                <h3>网页登录</h3>
                <p className="muted small">附件、图片等网页内容不走 API。若服务器要求单独的网页登录（例如启用了 2FA 或 SSO），在这里登录一次即可。</p>
              </div>
              <WebAccessState access={access} configured={configured} />
            </div>
            <label className="field">
              <span>账号</span>
              <input
                value={d.webUsername}
                autoComplete="off"
                placeholder="可选，用于登录窗口自动填写"
                onChange={(e) => patchServiceDraft(s.service, { webUsername: e.target.value })}
              />
            </label>
            <label className="field">
              <span>密码</span>
              <input
                type="password"
                autoComplete="new-password"
                value={d.webPassword}
                placeholder={s.hasWebPassword ? "已保存（留空则不修改）" : "可选"}
                onChange={(e) => patchServiceDraft(s.service, { webPassword: e.target.value })}
              />
            </label>
            <div className="card-actions">
              {access === "session" ? (
                <button type="button" className="btn" disabled={loggingOut === s.service} onClick={() => void logoutWeb(s.service)}>
                  {loggingOut === s.service ? "退出中…" : "退出网页登录"}
                </button>
              ) : (
                <button
                  type="button"
                  className="btn"
                  disabled={!s.baseUrl || access === "token"}
                  onClick={() => api.webLogin(s.service).catch((e) => setNotice({ kind: "error", text: errorMessage(e) }))}
                >
                  网页登录
                </button>
              )}
              <span className="muted small">填写账号密码后，登录窗口会自动填写并提交，你只需完成额外的验证步骤。</span>
            </div>
          </div>
        )}

        {cardDirty && settings && (
          <CardSaveFooter
            saving={isSaving}
            onDiscard={() => resetCardDraft(s.service, settings)}
            onSave={() => void saveService(s.service, s.label)}
          />
        )}
      </div>
    );
  };

  if (!settings) {
    return (
      <section className="page">
        <PageHeader title="设置" />
        {notice ? (
          <ErrorBox message={notice.text} />
        ) : (
          <div className="card">
            <SettingsCardSkeleton rows={4} />
          </div>
        )}
      </section>
    );
  }

  return (
    <section className="page">
      <PageHeader title="设置" />

      {notice &&
        (notice.kind === "error" ? (
          <ErrorBox message={notice.text} />
        ) : (
          <div className="notice ok" role="status">
            <span className="grow">{notice.text}</span>
            <button type="button" className="btn subtle small-btn" onClick={() => setNotice(null)}>
              关闭
            </button>
          </div>
        ))}

      <div className="settings-layout">
        <aside className="settings-sidebar" aria-label="设置导航与筛选">
          <div className="settings-search">
            <Search size={13} className="settings-search-icon" aria-hidden />
            <input
              type="text"
              value={searchQuery}
              placeholder="搜索设置…"
              aria-label="搜索设置"
              onChange={(e) => setSearchQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape" && searchQuery) {
                  e.stopPropagation();
                  setSearchQuery("");
                }
              }}
            />
            {searchQuery && (
              <button
                type="button"
                className="settings-search-clear"
                aria-label="清除搜索"
                onClick={() => setSearchQuery("")}
              >
                <X size={12} />
              </button>
            )}
          </div>

          {searchQuery.trim() ? (
            <div className="settings-search-results" role="region" aria-label="设置搜索结果">
              {searchMatches.length === 0 ? (
                <div className="settings-search-empty">没有匹配的设置项</div>
              ) : (
                searchMatches.map((hit) => (
                  <button
                    key={hit.id}
                    type="button"
                    className="settings-search-hit"
                    onClick={() => void selectTab(hit.tab, hit.anchorId)}
                  >
                    <span className="settings-search-hit-title">{hit.title}</span>
                    <span className="settings-search-hit-meta">{hit.tabLabel}</span>
                  </button>
                ))
              )}
            </div>
          ) : (
            <nav className="settings-nav settings-nav-responsive" aria-label="设置分区">
              {settingsTabs.map((tab, i) => {
                const Icon = tab.icon;
                const indicator = navIndicator(tab.id);
                const tabDirty = isTabDirty(tab.id);
                return (
                  <div key={tab.id}>
                    {(i === 0 || tab.group !== settingsTabs[i - 1].group) && (
                      <div className="settings-nav-group">{tab.group}</div>
                    )}
                    <button
                      type="button"
                      className={`settings-nav-item${activeTab === tab.id ? " active" : ""}`}
                      aria-current={activeTab === tab.id ? "page" : undefined}
                      title={indicator ? `${tab.label}（${indicator.label}）` : tab.label}
                      onClick={() => void selectTab(tab.id)}
                    >
                      <Icon size={14} aria-hidden />
                      <span className="settings-nav-label">{tab.label}</span>
                      {tabDirty ? (
                        <span className="settings-nav-dot warn" title="有未保存的修改" aria-label="有未保存的修改" />
                      ) : (
                        indicator && (
                          <span
                            className={`settings-nav-dot ${indicator.tone}`}
                            title={indicator.label}
                            aria-label={indicator.label}
                          />
                        )
                      )}
                    </button>
                  </div>
                );
              })}
            </nav>
          )}
        </aside>

        <div className="settings-body">
          {activeTab === "general" && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>通用</h2>
                  <span className="muted small">外观与工作空间偏好修改后立即生效</span>
                </div>
              </div>
              <div id="settings-appearance">
                <AppearanceCard />
              </div>
              <div id="settings-workspace">
                <WorkspaceSettingsCard />
              </div>
              <div id="settings-beta">
                <BetaFeaturesCard />
              </div>
              <div id="settings-update">
                <UpdateSettingsCard />
              </div>
            </>
          )}

          {intelligenceEnabled && activeTab === "intelligence" && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>自主执行</h2>
                  <span className="muted small">守护进程、隔离工作区与独立验收策略</span>
                </div>
              </div>
              <div id="settings-intelligence">
                <Suspense fallback={<div className="card"><SettingsCardSkeleton rows={4} /></div>}>
                  <LazyIntelligenceSettingsCard />
                </Suspense>
              </div>
            </>
          )}

          {activeTab === "automation" && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>开发者与自动化</h2>
                  <span className="muted small">CLI、MCP 外部协同与出站 Webhook</span>
                </div>
              </div>
              <div id="settings-cli-mcp">
                <CliMcpSettingsCard />
              </div>
              <div id="settings-webhooks">
                <WebhooksSettingsCard />
              </div>
            </>
          )}

          {activeTab === "network" && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>网络</h2>
                  <span className="muted small">修改后点击保存生效</span>
                </div>
                <p className="muted small">{KEYCHAIN_HINT}</p>
              </div>
              <div className="card" id="settings-network">
                <SettingsSectionHeader
                  icon={<Globe size={16} />}
                  title="代理设置"
                  description="用于访问企业 Jira、Confluence 与 GitLab 实例；留空则自动跟随系统代理。"
                  actions={
                    <StatusBadge tone={settings.proxy.trim() ? "ok" : "neutral"}>
                      {settings.proxy.trim() ? "已配置代理" : "系统默认"}
                    </StatusBadge>
                  }
                />
                <label className="field">
                  <span>代理地址</span>
                  <input
                    value={draft.proxy}
                    placeholder="留空则使用系统代理，例如 http://127.0.0.1:7890"
                    onChange={(e) => setDraft((prev) => ({ ...prev, proxy: e.target.value }))}
                  />
                </label>
                {networkDirty && (
                  <CardSaveFooter
                    saving={savingCard === "network"}
                    onDiscard={() => resetCardDraft("network", settings)}
                    onSave={() => void saveNetwork()}
                  />
                )}
              </div>
            </>
          )}

          {activeTab === "jira" && jiraStatus && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>Jira</h2>
                  <span className="muted small">连接配置需保存生效；本机问题库与提醒修改后立即生效</span>
                </div>
                <p className="muted small">{KEYCHAIN_HINT}</p>
              </div>
              {renderServiceCard(jiraStatus)}
              {jiraConnected && (
                <div id="settings-jira-tools">
                  <JiraToolsSettingsCard />
                </div>
              )}
            </>
          )}

          {activeTab === "confluence" && confluenceStatus && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>Confluence</h2>
                  <span className="muted small">连接与周报配置需保存生效；Wiki 本机库与动态修改后立即生效</span>
                </div>
                <p className="muted small">{KEYCHAIN_HINT}</p>
              </div>
              {renderServiceCard(confluenceStatus)}
              <div className="card" id="settings-weekly">
                <SettingsSectionHeader
                  icon={<NotebookPen size={16} />}
                  title="周报"
                  description="每周一个以日期范围开头的一级标题，表格中第一列是人名的那一行即为你的周报。"
                  actions={
                    <StatusBadge tone={settings.weeklyPageId ? "ok" : "neutral"}>
                      {settings.weeklyPageId ? "已配置页面" : "未配置"}
                    </StatusBadge>
                  }
                />
                <label className="field">
                  <span>周报页面</span>
                  <input
                    value={draft.weekly.page}
                    placeholder="Wiki 页面地址或页面 ID"
                    onChange={(e) => setDraft((prev) => ({ ...prev, weekly: { ...prev.weekly, page: e.target.value } }))}
                  />
                </label>
                <label className="field">
                  <span>我的名字</span>
                  <input
                    value={draft.weekly.name}
                    placeholder="表格第一列中你的名字，留空则使用 Wiki 显示名"
                    onChange={(e) => setDraft((prev) => ({ ...prev, weekly: { ...prev.weekly, name: e.target.value } }))}
                  />
                </label>
                {weeklyDirty && (
                  <CardSaveFooter
                    saving={savingCard === "weekly"}
                    onDiscard={() => resetCardDraft("weekly", settings)}
                    onSave={() => void saveWeekly()}
                  />
                )}
              </div>
              {wikiConnected && (
                <div id="settings-wiki-tools">
                  <WikiToolsSettingsCard />
                </div>
              )}
            </>
          )}

          {activeTab === "gitlab" && gitlabStatus && (
            <>
              <div className="settings-category-head">
                <div className="settings-category-title-row">
                  <h2>GitLab</h2>
                  <span className="muted small">修改后点击保存生效</span>
                </div>
                <p className="muted small">{KEYCHAIN_HINT}</p>
              </div>
              {renderServiceCard(gitlabStatus)}
            </>
          )}
        </div>
      </div>
    </section>
  );
}

function CardSaveFooter({
  saving,
  onDiscard,
  onSave,
}: {
  saving: boolean;
  onDiscard: () => void;
  onSave: () => void;
}) {
  return (
    <div className="settings-card-footer">
      <span className="settings-card-dirty">有未保存的修改</span>
      <div className="row-actions">
        <button type="button" className="btn subtle" disabled={saving} onClick={onDiscard}>
          放弃修改
        </button>
        <button type="button" className="btn primary" disabled={saving} onClick={onSave}>
          {saving ? "保存中…" : "保存"}
        </button>
      </div>
    </div>
  );
}

const WEB_ACCESS_LABELS: Record<WebAccess, [tone: "ok" | "warn" | "neutral", text: string]> = {
  token: ["ok", "令牌即可访问，无需登录"],
  session: ["ok", "已登录"],
  loginRequired: ["warn", "需要登录"],
  unavailable: ["neutral", "暂时无法检测"],
};

function WebAccessState({ access, configured }: { access: WebAccess | undefined; configured: boolean }) {
  const [tone, text] = access ? WEB_ACCESS_LABELS[access] : ["neutral" as const, configured ? "检测中" : "未配置连接"];
  return <StatusBadge tone={tone}>{text}</StatusBadge>;
}

function TestResult({ state }: { state: TestState }) {
  switch (state.status) {
    case "idle":
      return null;
    case "testing":
      return <Badge pill>测试中…</Badge>;
    case "ok":
      return (
        <Badge pill tone="ok">
          ✓ {state.info.displayName}（{state.info.username}）{state.info.serverVersion && ` · v${state.info.serverVersion}`}
        </Badge>
      );
    case "error":
      return (
        <span title={state.message}>
          <Badge pill tone="error">✗ {state.message}</Badge>
        </span>
      );
  }
}

const THEME_OPTIONS: { value: ThemePreference; label: string }[] = [
  { value: "system", label: "跟随系统" },
  { value: "light", label: "浅色" },
  { value: "dark", label: "深色" },
];

/** 外观：主题与显示密度。保存在本机，所有窗口立即生效。 */
function AppearanceCard() {
  const [theme, setTheme] = useThemePreference();
  const [density, setDensity] = useDensity();
  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<Palette size={16} />}
        title="外观"
        description="自定义应用主题与界面信息密度，修改后会在所有窗口立即生效。"
      />
      <SettingsRow
        title="主题"
        description="选择浅色、深色，或自动跟随操作系统外观切换"
        control={
          <div className="segmented" role="group" aria-label="主题">
            {THEME_OPTIONS.map((opt) => (
              <button
                key={opt.value}
                type="button"
                aria-pressed={theme === opt.value}
                className={theme === opt.value ? "active" : ""}
                onClick={() => setTheme(opt.value)}
              >
                {opt.label}
              </button>
            ))}
          </div>
        }
      />
      <SettingsRow
        title="显示密度"
        description="紧凑模式减少留白和行高，同一屏显示更多内容；标准模式更宽松"
        control={
          <div className="segmented" role="group" aria-label="显示密度">
            <button
              type="button"
              aria-pressed={density === "compact"}
              className={density === "compact" ? "active" : ""}
              onClick={() => setDensity("compact")}
            >
              紧凑
            </button>
            <button
              type="button"
              aria-pressed={density === "comfortable"}
              className={density === "comfortable" ? "active" : ""}
              onClick={() => setDensity("comfortable")}
            >
              标准
            </button>
          </div>
        }
      />
    </div>
  );
}
