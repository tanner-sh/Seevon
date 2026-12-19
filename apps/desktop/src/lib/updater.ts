import { useEffect, useState } from "react";
import { api, APP_UPDATE_EVENT, isDesktopRuntime, type AppUpdateState } from "../api";
export { hasPendingUpdateBadge, normalizeVersionText, updateProgressPercent } from "./updaterState";

const LOCAL_UPDATE_EVENT = "seevon-app-update-local";
let cachedState: AppUpdateState | null = null;
let subscribed = false;

function publish(next: AppUpdateState) {
  cachedState = next;
  if (typeof window !== "undefined") {
    window.dispatchEvent(new Event(LOCAL_UPDATE_EVENT));
  }
}

function ensureSubscribed() {
  if (subscribed || !isDesktopRuntime()) return;
  subscribed = true;
  api.subscribe<AppUpdateState>(APP_UPDATE_EVENT, (next) => {
    if (next) publish(next);
  });
  void api.appUpdateState().then(publish, () => {});
}

export function useAppUpdate(): AppUpdateState | null {
  const [state, setState] = useState<AppUpdateState | null>(cachedState);

  useEffect(() => {
    ensureSubscribed();
    const sync = () => setState(cachedState);
    window.addEventListener(LOCAL_UPDATE_EVENT, sync);
    if (cachedState) setState(cachedState);
    return () => window.removeEventListener(LOCAL_UPDATE_EVENT, sync);
  }, []);

  return state;
}

export async function refreshAppUpdateState(): Promise<AppUpdateState | null> {
  if (!isDesktopRuntime()) return null;
  const next = await api.appUpdateState();
  publish(next);
  return next;
}
