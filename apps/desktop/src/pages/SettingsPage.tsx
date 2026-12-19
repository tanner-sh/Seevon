import { PageHeader } from "../components/PageHeader";
import { lazy, Suspense, useEffect, useRef, useState, type ComponentType, type RefObject } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { BookOpen, CircleDot, FolderGit2, Globe, NotebookPen, Palette, type LucideProps } from "lucide-react";
import { useDensity } from "../lib/density";
import { api, errorMessage, type ConnectionInfo, type Service, type Settings, type WebAccess } from "../api";
import { useSettings } from "../state/settings";
import { WorkspaceSettingsCard } from "./workspace/WorkspaceSettingsCard";
import { JiraToolsSettingsCard } from "./jira/JiraToolsSettingsCard";
import { WikiToolsSettingsCard } from "./wiki/WikiToolsSettingsCard";
import { CliMcpSettingsCard } from "./settings/CliMcpSettingsCard";
import { WebhooksSettingsCard } from "./settings/WebhooksSettingsCard";
import { ErrorBox, SettingsCardSkeleton, SettingsSectionHeader } from "../components/common";

const LazyIntelligenceSettingsCard = __SEEVON_INTELLIGENCE__
  ? lazy(() =>
      import("./settings/IntelligenceSettingsCard").then((m) => ({
        default: m.IntelligenceSettingsCard,
      })),
    )
  : null;

type TestState =
  | { status: "idle" }
  | { status: "testing" }
  | { status: "ok"; info: ConnectionInfo }
  | { status: "error"; message: string };

type WebAccounts = Partial<Record<Service, { username: string; password: string }>>;

interface ConnectionDraft {
  proxy: string;
  baseUrls: Partial<Record<Service, string>>;
  tokens: Partial<Record<Service, string>>;
  webAccounts: WebAccounts;
  weeklyPage: string;
  weeklyName: string;
}

function createDraft(next: Settings | null): ConnectionDraft {
  if (!next) {
    return { proxy: "", baseUrls: {}, tokens: {}, webAccounts: {}, weeklyPage: "", weeklyName: "" };
  }
  return {
    proxy: next.proxy,
    baseUrls: Object.fromEntries(next.services.map((s) => [s.service, s.baseUrl])),
    tokens: {},
    webAccounts: Object.fromEntries(
      next.services.filter((s) => s.supportsWebLogin).map((s) => [s.service, { username: s.webUsername, password: "" }]),
    ),
    weeklyPage: next.weeklyPageId,
    weeklyName: next.weeklyPersonName,
  };
}

function isDraftDirty(draft: ConnectionDraft, target: Settings | null): boolean {
  if (!target) return false;
  return (
    draft.proxy !== target.proxy ||
    target.services.some((s) => {
      const account = draft.webAccounts[s.service];
      return (
        (draft.baseUrls[s.service] ?? "") !== s.baseUrl ||
        Boolean(draft.tokens[s.service]?.trim()) ||
        (s.supportsWebLogin && ((account?.username ?? "") !== s.webUsername || (account?.password ?? "") !== ""))
      );
    }) ||
    draft.weeklyPage !== target.weeklyPageId ||
    draft.weeklyName !== target.weeklyPersonName
  );
}

const SERVICE_META: Record<Service, { kind: string; placeholder: string; icon: ComponentType<LucideProps> }> = {
  jira: { kind: "Jira Server / Data Center", placeholder: "https://jira.example.com", icon: CircleDot },
  confluence: { kind: "Confluence Server / Data Center", placeholder: "https://wiki.example.com", icon: BookOpen },
  gitlab: { kind: "GitLab", placeholder: "https://gitlab.example.com", icon: FolderGit2 },
};

export function SettingsPage() {
  const { settings, setSettings, webAccess, refreshSessions } = useSettings();
  const layoutRef = useRef<HTMLDivElement>(null);
  const clickedRef = useRef<string | null>(null);
  const [baseline, setBaseline] = useState<Settings | null>(settings);
  const [draft, setDraft] = useState<ConnectionDraft>(() => createDraft(settings));
  const [tests, setTests] = useState<Partial<Record<Service, TestState>>>({});
  const [notice, setNotice] = useState<{ kind: "ok" | "error"; text: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [loggingOut, setLoggingOut] = useState<Service | null>(null);

  const fill = (next: Settings) => {
    setBaseline(next);
    setDraft(createDraft(next));
  };

  const apply = (next: Settings) => {
    setSettings(next);
    fill(next);
  };

  // 初次拿到设置，或未基于旧基线编辑连接表单时，随外部设置变更同步刷新，避免覆盖正在编辑的内容
  if (settings !== baseline) {
    if (settings === null) {
      setBaseline(null);
    } else if (baseline === null || !isDraftDirty(draft, baseline)) {
      fill(settings);
    } else {
      setBaseline(settings);
    }
  }

  const { proxy, baseUrls, tokens, webAccounts, weeklyPage, weeklyName } = draft;
  const dirty = isDraftDirty(draft, settings);

  const save = async () => {
    setSaving(true);
    try {
      const cleanedWebAccounts: WebAccounts = { ...webAccounts };
      for (const s of settings?.services ?? []) {
        const account = cleanedWebAccounts[s.service];
        const urlChanged = Boolean(s.baseUrl) && (baseUrls[s.service] ?? "").trim() !== s.baseUrl;
        if (urlChanged && account && account.password === "" && account.username === s.webUsername) {
          cleanedWebAccounts[s.service] = { username: "", password: "" };
        }
      }
      apply(await api.saveSettings({ proxy, baseUrls, tokens, weeklyPage, weeklyPersonName: weeklyName, webAccounts: cleanedWebAccounts }));
      setTests({});
      setNotice({ kind: "ok", text: "设置已保存" });
    } catch (e) {
      setNotice({ kind: "error", text: errorMessage(e) });
    } finally {
      setSaving(false);
    }
  };

  const clearToken = async (service: Service, label: string) => {
    const confirmed = await confirmDialog(
      `确定删除「${label}」已保存的访问令牌吗？删除后会立即清除本机钥匙串凭据并断开该服务连接，后续可重新填写令牌恢复。`,
      { title: "删除访问令牌", kind: "warning", okLabel: "删除令牌", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    try {
      apply(await api.clearToken(service));
      setTests((t) => ({ ...t, [service]: { status: "idle" } }));
      setNotice({ kind: "ok", text: `已删除 ${label} 的访问令牌` });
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
    setTests((t) => ({ ...t, [service]: { status: "testing" } }));
    try {
      const info = await api.testConnection(service);
      setTests((t) => ({ ...t, [service]: { status: "ok", info } }));
    } catch (e) {
      setTests((t) => ({ ...t, [service]: { status: "error", message: errorMessage(e) } }));
    }
  };

  const setProxy = (value: string) => setDraft((d) => ({ ...d, proxy: value }));
  const setBaseUrl = (service: Service, value: string) =>
    setDraft((d) => ({ ...d, baseUrls: { ...d.baseUrls, [service]: value } }));
  const setToken = (service: Service, value: string) =>
    setDraft((d) => ({ ...d, tokens: { ...d.tokens, [service]: value } }));
  const setAccount = (service: Service, patch: Partial<{ username: string; password: string }>) =>
    setDraft((d) => ({
      ...d,
      webAccounts: { ...d.webAccounts, [service]: { username: "", password: "", ...d.webAccounts[service], ...patch } },
    }));
  const setWeeklyPage = (value: string) => setDraft((d) => ({ ...d, weeklyPage: value }));
  const setWeeklyName = (value: string) => setDraft((d) => ({ ...d, weeklyName: value }));

  const jiraConnected = Boolean(settings?.services.some((s) => s.service === "jira" && s.baseUrl && s.hasToken));
  const wikiConnected = Boolean(settings?.services.some((s) => s.service === "confluence" && s.baseUrl && s.hasToken));
  const sections = [
    { id: "settings-appearance", group: "常规", label: "外观" },
    { id: "settings-workspace", group: "常规", label: "工作空间" },
    ...(__SEEVON_INTELLIGENCE__ ? [{ id: "settings-intelligence", group: "常规", label: "自主执行与守护进程" }] : []),
    { id: "settings-cli-mcp", group: "常规", label: "命令行与 MCP" },
    { id: "settings-webhooks", group: "常规", label: "Webhook 与自动化" },
    ...(jiraConnected ? [{ id: "settings-jira-tools", group: "常规", label: "Jira 本机问题库" }] : []),
    ...(wikiConnected ? [{ id: "settings-wiki-tools", group: "常规", label: "Wiki 本机库" }] : []),
    { id: "settings-network", group: "连接", label: "网络" },
    ...(settings?.services ?? []).map((s) => ({ id: `settings-${s.service}`, group: "连接", label: s.label })),
    { id: "settings-weekly", group: "连接", label: "周报" },
  ];
  const sectionKey = sections.map((s) => s.id).join(",");
  const [activeSection, setActiveSection] = useScrollSpy(layoutRef, sectionKey, clickedRef, settings !== null);

  if (!settings) {
    return (
      <section className="page">
        <PageHeader title="设置" description="管理工作空间和企业系统连接。凭据仅保存在本机钥匙串。" />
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
      <PageHeader title="设置" description="管理工作空间和企业系统连接。凭据仅保存在本机钥匙串。" />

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

      <div className="settings-layout" ref={layoutRef}>
        <nav className="settings-nav settings-nav-responsive" aria-label="设置分区">
          {sections.map((sec, i) => (
            <div key={sec.id}>
              {(i === 0 || sec.group !== sections[i - 1].group) && <div className="settings-nav-group">{sec.group}</div>}
              <button
                type="button"
                className={`settings-nav-item${activeSection === sec.id ? " active" : ""}`}
                aria-current={activeSection === sec.id ? "true" : undefined}
                onClick={() => {
                  clickedRef.current = sec.id;
                  setActiveSection(sec.id);
                  document.getElementById(sec.id)?.scrollIntoView({ behavior: "smooth", block: "start" });
                }}
              >
                {sec.label}
              </button>
            </div>
          ))}
        </nav>
        <div className="settings-body">
          <h2 className="settings-group">
            常规<span className="muted small">修改后立即生效</span>
          </h2>
          <div id="settings-appearance">
            <AppearanceCard />
          </div>
          <div id="settings-workspace">
            <WorkspaceSettingsCard />
          </div>
          {__SEEVON_INTELLIGENCE__ && LazyIntelligenceSettingsCard && (
            <div id="settings-intelligence">
              <Suspense fallback={<div className="card"><SettingsCardSkeleton rows={4} /></div>}>
                <LazyIntelligenceSettingsCard />
              </Suspense>
            </div>
          )}
          <div id="settings-cli-mcp">
            <CliMcpSettingsCard />
          </div>
          <div id="settings-webhooks">
            <WebhooksSettingsCard />
          </div>
          {jiraConnected && (
            <div id="settings-jira-tools">
              <JiraToolsSettingsCard />
            </div>
          )}
          {wikiConnected && (
            <div id="settings-wiki-tools">
              <WikiToolsSettingsCard />
            </div>
          )}

          <h2 className="settings-group">
            连接<span className="muted small">修改后需要保存</span>
          </h2>
          <div className="card" id="settings-network">
            <SettingsSectionHeader icon={<Globe size={16} />} title="网络" />
            <label className="field">
              <span>代理</span>
              <input value={proxy} placeholder="留空则使用系统代理，例如 http://127.0.0.1:7890" onChange={(e) => setProxy(e.target.value)} />
            </label>
          </div>

          {settings.services.map((s) => {
            const state = tests[s.service] ?? { status: "idle" };
            const meta = SERVICE_META[s.service];
            const Icon = meta.icon;
            const account = webAccounts[s.service] ?? { username: "", password: "" };
            const access = webAccess(s.service);
            return (
              <div className="card" key={s.service} id={`settings-${s.service}`}>
                <SettingsSectionHeader
                  icon={<Icon size={16} />}
                  title={s.label}
                  description={meta.kind}
                  actions={<TestResult state={state} />}
                />
                <label className="field">
                  <span>地址</span>
                  <input value={baseUrls[s.service] ?? ""} placeholder={meta.placeholder} onChange={(e) => setBaseUrl(s.service, e.target.value)} />
                </label>
                <label className="field">
                  <span>访问令牌</span>
                  <input
                    type="password"
                    value={tokens[s.service] ?? ""}
                    placeholder={s.hasToken ? "已保存（留空则不修改）" : "个人访问令牌（Personal Access Token）"}
                    onChange={(e) => setToken(s.service, e.target.value)}
                  />
                </label>
                <div className="card-actions">
                  <button type="button" className="btn" disabled={dirty || !s.baseUrl || !s.hasToken || state.status === "testing"} onClick={() => void test(s.service)}>
                    测试连接
                  </button>
                  {s.hasToken && (
                    <button type="button" className="btn subtle" onClick={() => void clearToken(s.service, s.label)}>
                      删除令牌
                    </button>
                  )}
                  {dirty && <span className="muted small">保存后可测试</span>}
                </div>

                {s.supportsWebLogin && (
                  <div className="card-section">
                    <div className="session-row">
                      <div>
                        <h3>网页登录</h3>
                        <p className="muted small">附件、图片等网页内容不走 API。若服务器要求单独的网页登录（例如启用了 2FA 或 SSO），在这里登录一次即可。</p>
                      </div>
                      <WebAccessState access={access} configured={Boolean(s.baseUrl && s.hasToken)} />
                    </div>
                    <label className="field">
                      <span>账号</span>
                      <input value={account.username} autoComplete="off" placeholder="可选，用于登录窗口自动填写" onChange={(e) => setAccount(s.service, { username: e.target.value })} />
                    </label>
                    <label className="field">
                      <span>密码</span>
                      <input
                        type="password"
                        autoComplete="new-password"
                        value={account.password}
                        placeholder={s.hasWebPassword ? "已保存（留空则不修改）" : "可选"}
                        onChange={(e) => setAccount(s.service, { password: e.target.value })}
                      />
                    </label>
                    <div className="card-actions">
                      {access === "session" ? (
                        <button type="button" className="btn" disabled={loggingOut === s.service} onClick={() => void logoutWeb(s.service)}>
                          {loggingOut === s.service ? "退出中…" : "退出网页登录"}
                        </button>
                      ) : (
                        <button type="button" className="btn" disabled={!s.baseUrl || access === "token"} onClick={() => api.webLogin(s.service).catch((e) => setNotice({ kind: "error", text: errorMessage(e) }))}>
                          网页登录
                        </button>
                      )}
                      <span className="muted small">填写账号密码后，登录窗口会自动填写并提交，你只需完成额外的验证步骤。</span>
                    </div>
                  </div>
                )}
              </div>
            );
          })}

          <div className="card" id="settings-weekly">
            <SettingsSectionHeader
              icon={<NotebookPen size={16} />}
              title="周报"
              description="每周一个以日期范围开头的一级标题，表格中第一列是人名的那一行即为你的周报。"
            />
            <label className="field">
              <span>周报页面</span>
              <input value={weeklyPage} placeholder="Wiki 页面地址或页面 ID" onChange={(e) => setWeeklyPage(e.target.value)} />
            </label>
            <label className="field">
              <span>我的名字</span>
              <input value={weeklyName} placeholder="表格第一列中你的名字，留空则使用 Wiki 显示名" onChange={(e) => setWeeklyName(e.target.value)} />
            </label>
          </div>

          {/* 有未保存的修改时固定在底部，滚到哪里都能保存 */}
          {dirty && (
            <div className="save-bar">
              <span className="grow">连接设置有未保存的修改</span>
              <button type="button" className="btn subtle" disabled={saving} onClick={() => fill(settings)}>
                放弃修改
              </button>
              <button type="button" className="btn primary" disabled={saving} onClick={() => void save()}>
                {saving ? "保存中…" : "保存"}
              </button>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

const WEB_ACCESS_LABELS: Record<WebAccess, [dot: string, text: string]> = {
  token: ["ok", "令牌即可访问，无需登录"],
  session: ["ok", "已登录"],
  loginRequired: ["warn", "需要登录"],
  unavailable: ["", "暂时无法检测"],
};

function WebAccessState({ access, configured }: { access: WebAccess | undefined; configured: boolean }) {
  const [dot, text] = access ? WEB_ACCESS_LABELS[access] : ["", configured ? "检测中" : "未配置连接"];
  return (
    <span className="session-state nowrap">
      <span className={`dot ${dot}`} />
      {text}
    </span>
  );
}

function TestResult({ state }: { state: TestState }) {
  switch (state.status) {
    case "idle":
      return null;
    case "testing":
      return <span className="pill">测试中…</span>;
    case "ok":
      return (
        <span className="pill ok">
          ✓ {state.info.displayName}（{state.info.username}）{state.info.serverVersion && ` · v${state.info.serverVersion}`}
        </span>
      );
    case "error":
      return (
        <span className="pill error" title={state.message}>
          ✗ {state.message}
        </span>
      );
  }
}

/** 设置目录跟随滚动高亮：取顶部已经滚过的最后一个分区；滚到底时取最后一个。点击目录后的平滑滚动期间保持点击的分区。 */
function useScrollSpy(
  layoutRef: RefObject<HTMLDivElement | null>,
  sectionKey: string,
  clickedRef: RefObject<string | null>,
  ready: boolean,
): [string | null, (id: string) => void] {
  const [active, setActive] = useState<string | null>(null);
  useEffect(() => {
    if (!ready) return;
    const scroller = layoutRef.current?.closest(".content");
    if (!scroller) return;
    const ids = sectionKey.split(",");
    let frame = 0;
    let settle = 0;
    const compute = () => {
      frame = 0;
      const line = scroller.getBoundingClientRect().top + 96;
      const atBottom = scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 4;
      let current = ids[0];
      if (atBottom) current = ids[ids.length - 1];
      else
        for (const id of ids) {
          const el = document.getElementById(id);
          if (el && el.getBoundingClientRect().top <= line) current = id;
        }
      setActive(current);
    };
    const onScroll = () => {
      if (clickedRef.current) {
        // 点击目录引起的滚动：停下后只清除标记，不改高亮
        window.clearTimeout(settle);
        settle = window.setTimeout(() => {
          clickedRef.current = null;
        }, 160);
        return;
      }
      if (!frame) frame = requestAnimationFrame(compute);
    };
    compute();
    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      if (frame) cancelAnimationFrame(frame);
      window.clearTimeout(settle);
    };
  }, [layoutRef, sectionKey, clickedRef, ready]);
  return [active, setActive];
}

/** 外观：显示密度。保存在本机，所有窗口立即生效。 */
function AppearanceCard() {
  const [density, setDensity] = useDensity();
  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<Palette size={16} />}
        title="外观"
        description="紧凑模式减少留白和行高，同一屏显示更多内容；标准模式更宽松。"
      />
      <div className="field">
        <span>显示密度</span>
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
      </div>
    </div>
  );
}
