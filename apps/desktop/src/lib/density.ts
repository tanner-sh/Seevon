// 显示密度：紧凑（默认）或标准。保存在本机，所有窗口共用；各尺寸由 styles.css 中的变量按 data-density 取值。
import { useEffect, useState } from "react";

export type Density = "compact" | "comfortable";

const KEY = "seevon.density";
const EVENT = "seevon-density";

export function loadDensity(): Density {
  try {
    return localStorage.getItem(KEY) === "comfortable" ? "comfortable" : "compact";
  } catch {
    return "compact";
  }
}

function apply(density: Density) {
  document.documentElement.dataset.density = density;
}

/** 启动时调用一次：应用保存的密度，并跟随其他窗口的修改。 */
export function initDensity() {
  apply(loadDensity());
  window.addEventListener("storage", (e) => {
    if (e.key === KEY) {
      apply(loadDensity());
      window.dispatchEvent(new Event(EVENT));
    }
  });
}

export function setDensity(density: Density) {
  try {
    localStorage.setItem(KEY, density);
  } catch {
    // 本地存储不可用时只在当前窗口生效
  }
  apply(density);
  window.dispatchEvent(new Event(EVENT));
}

export function useDensity(): [Density, (density: Density) => void] {
  const [density, setState] = useState(loadDensity);
  useEffect(() => {
    const sync = () => setState(loadDensity());
    window.addEventListener(EVENT, sync);
    return () => window.removeEventListener(EVENT, sync);
  }, []);
  return [density, setDensity];
}
