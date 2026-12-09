// 共享时钟：让“x 分钟前”“今天到期”“明天”这类相对时间随时间推移自动更新。
// 所有界面共用一个计时器；休眠期间计时器会暂停，所以窗口重新获得焦点或变为可见时也立即校准一次。
import { useSyncExternalStore } from "react";
import { dayString } from "./workspace";

/** 校准间隔：比一分钟短，保证“x 分钟前”最多晚几秒更新。 */
const TICK_MS = 15_000;

const currentMinute = () => Math.floor(Date.now() / 60_000);

let minute = currentMinute();
let day = dayString(new Date());
let timer: number | null = null;
const listeners = new Set<() => void>();

function tick() {
  const m = currentMinute();
  if (m === minute) return;
  minute = m;
  day = dayString(new Date());
  for (const listener of [...listeners]) listener();
}

const onVisible = () => document.visibilityState === "visible" && tick();

function subscribe(listener: () => void) {
  if (listeners.size === 0) {
    tick();
    timer = window.setInterval(tick, TICK_MS);
    window.addEventListener("focus", tick);
    document.addEventListener("visibilitychange", onVisible);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0 && timer !== null) {
      window.clearInterval(timer);
      timer = null;
      window.removeEventListener("focus", tick);
      document.removeEventListener("visibilitychange", onVisible);
    }
  };
}

/**
 * 每分钟重新渲染一次，返回当前的分钟数（自 1970 年起）。
 * 在显示 `formatTime`（“x 分钟前”“今天 10:30”）等相对时间的组件里调用。
 */
export function useMinute(): number {
  return useSyncExternalStore(subscribe, () => minute);
}

/** 当前日期（YYYY-MM-DD），只在跨天时重新渲染。用于“今天”“明天”“逾期”这类按天计算的显示和筛选。 */
export function useToday(): string {
  return useSyncExternalStore(subscribe, () => day);
}
