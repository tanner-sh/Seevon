import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, SETTINGS_CHANGED_EVENT, WEB_SESSION_EVENT, type Service, type Settings, type WebAccess } from "../api";

let currentIntelligenceEnabled = false;

/** 运行期读取当前是否启用「智能工作（Beta）」开关（供非 React 工具函数使用）。 */
export function isIntelligenceEnabled(): boolean {
  return currentIntelligenceEnabled;
}

interface SettingsContextValue {
  settings: Settings | null;
  /** 是否开启「智能工作（Beta）」实验性功能（默认关闭）。 */
  intelligenceEnabled: boolean;
  /** 设置页保存后调用，刷新全局设置。 */
  setSettings: (settings: Settings) => void;
  baseUrl: (service: Service) => string;
  /** 地址与 Token 都已配置。 */
  isReady: (service: Service) => boolean;
  /** 网页路径访问状态；未配置或尚未检测时为 undefined。 */
  webAccess: (service: Service) => WebAccess | undefined;
  /** 每次网页访问状态变化时递增，用于让图片重新加载。 */
  sessionVersion: number;
  refreshSessions: () => void;
}

const SettingsContext = createContext<SettingsContextValue | null>(null);

export function SettingsProvider({ children }: { children: ReactNode }) {
  const [settings, setSettingsState] = useState<Settings | null>(null);
  const [access, setAccess] = useState<Partial<Record<Service, WebAccess>>>({});
  const [sessionVersion, setSessionVersion] = useState(0);
  const latestRefresh = useRef(0);

  const setSettings = useCallback((next: Settings | null) => {
    currentIntelligenceEnabled = Boolean(next?.intelligenceEnabled);
    setSettingsState(next);
  }, []);

  const refreshSessions = useCallback(() => {
    const request = ++latestRefresh.current;
    void api.webAccessStatus().then(
      (status) => {
        if (request !== latestRefresh.current) return;
        setAccess(status);
        setSessionVersion((v) => v + 1);
      },
      () => {},
    );
  }, []);

  const loadSettings = useCallback(() => {
    void api.getSettings().then(setSettings, () => setSettings(null));
  }, [setSettings]);

  useEffect(() => {
    loadSettings();
    const unsubSession = api.subscribe(WEB_SESSION_EVENT, refreshSessions);
    const unsubSettings = api.subscribe(SETTINGS_CHANGED_EVENT, loadSettings);
    window.addEventListener("online", refreshSessions);
    return () => {
      latestRefresh.current++;
      unsubSession();
      unsubSettings();
      window.removeEventListener("online", refreshSessions);
    };
  }, [loadSettings, refreshSessions]);

  // 保存设置后重新检测，覆盖替换 Token 或更改代理等情况。
  useEffect(() => {
    if (settings) {
      setAccess({});
      refreshSessions();
    }
  }, [settings, refreshSessions]);

  const find = useCallback((service: Service) => settings?.services.find((s) => s.service === service), [settings]);
  const intelligenceEnabled = Boolean(settings?.intelligenceEnabled);
  currentIntelligenceEnabled = intelligenceEnabled;

  const value = useMemo<SettingsContextValue>(
    () => ({
      settings,
      intelligenceEnabled,
      setSettings,
      baseUrl: (service) => find(service)?.baseUrl ?? "",
      isReady: (service) => {
        const s = find(service);
        return Boolean(s?.baseUrl && s.hasToken);
      },
      webAccess: (service) => (service === "gitlab" ? "token" : access[service]),
      sessionVersion,
      refreshSessions,
    }),
    [settings, intelligenceEnabled, setSettings, find, access, sessionVersion, refreshSessions],
  );

  return <SettingsContext.Provider value={value}>{children}</SettingsContext.Provider>;
}

export function useSettings(): SettingsContextValue {
  const value = useContext(SettingsContext);
  if (!value) throw new Error("useSettings 必须在 SettingsProvider 内使用");
  return value;
}
