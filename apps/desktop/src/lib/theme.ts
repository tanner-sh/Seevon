// 主题偏好：跟随系统（默认）、浅色或深色。保存在本机，所有窗口共用；
// CSS 变量由 styles/tokens.css 按 html[data-theme] 与 prefers-color-scheme 控制，
// 在 Tauri 桌面宿主内同步窗口原生外观，使 macOS 侧栏材质与标题栏跟随切换。
import { useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

export type ThemePreference = "system" | "light" | "dark";

const KEY = "seevon.theme";
const EVENT = "seevon-theme";

let initialized = false;
let fallbackPreference: ThemePreference = "system";
let storageUnavailable = false;

export function parseThemePreference(raw: unknown): ThemePreference {
  return raw === "light" || raw === "dark" ? raw : "system";
}

export function getThemePreference(): ThemePreference {
  if (storageUnavailable) return fallbackPreference;
  try {
    return parseThemePreference(localStorage.getItem(KEY));
  } catch {
    return fallbackPreference;
  }
}

export function getResolvedTheme(pref?: ThemePreference): "light" | "dark" {
  const effective = pref ?? getThemePreference();
  if (effective === "light" || effective === "dark") return effective;
  try {
    return typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-color-scheme: dark)").matches
      ? "dark"
      : "light";
  } catch {
    return "light";
  }
}

function isViewerWindow(): boolean {
  try {
    return (
      (typeof location !== "undefined" && location.hash === "#viewer") ||
      (typeof document !== "undefined" && document.documentElement.classList.contains("viewer-window"))
    );
  } catch {
    return false;
  }
}

function syncNativeTheme(pref: ThemePreference): void {
  if (isViewerWindow()) return;
  try {
    if (!isTauri()) return;
    void getCurrentWindow()
      .setTheme(pref === "system" ? null : pref)
      .catch(() => {});
  } catch {
    // 非 Tauri 环境或宿主未授予权限时降级为纯 Web 主题切换
  }
}

function applyTheme(pref: ThemePreference): void {
  if (typeof document !== "undefined" && document.documentElement) {
    if (pref === "system") {
      delete document.documentElement.dataset.theme;
    } else {
      document.documentElement.dataset.theme = pref;
    }
  }
  syncNativeTheme(pref);
}

/** 启动时调用一次：在 React 挂载前应用保存的主题，并跟随其他窗口的修改。 */
export function initTheme(): void {
  const pref = getThemePreference();
  fallbackPreference = pref;
  applyTheme(pref);
  if (initialized || typeof window === "undefined") return;
  initialized = true;
  window.addEventListener("storage", (e) => {
    if (e.key !== null && e.key !== KEY) return;
    storageUnavailable = false;
    const next = getThemePreference();
    fallbackPreference = next;
    applyTheme(next);
    window.dispatchEvent(new Event(EVENT));
  });
}

export function setThemePreference(next: ThemePreference): void {
  const pref = parseThemePreference(next);
  fallbackPreference = pref;
  try {
    localStorage.setItem(KEY, pref);
    storageUnavailable = false;
  } catch {
    // 本地存储不可用时只在当前窗口生效
    storageUnavailable = true;
  }
  applyTheme(pref);
  if (typeof window !== "undefined") {
    window.dispatchEvent(new Event(EVENT));
  }
}

export function useThemePreference(): [ThemePreference, (next: ThemePreference) => void] {
  const [preference, setState] = useState<ThemePreference>(getThemePreference);
  useEffect(() => {
    const sync = () => setState(getThemePreference());
    window.addEventListener(EVENT, sync);
    return () => window.removeEventListener(EVENT, sync);
  }, []);
  return [preference, setThemePreference];
}
