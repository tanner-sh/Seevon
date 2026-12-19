import { StrictMode, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { api, type DetailWindowTarget } from "./api";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { initDensity } from "./lib/density";
import { initTheme } from "./lib/theme";
import "./styles.css";

// macOS 上窗口透明，侧边栏显示系统材质
if (navigator.userAgent.includes("Mac")) document.documentElement.classList.add("mac");
initDensity();

// 快速记录窗口与主窗口共用同一份前端，按地址中的 #capture 区分
const capture = location.hash === "#capture";
const viewer = location.hash === "#viewer";
const detail = readDetail(location.hash);
if (capture) document.documentElement.classList.add("capture-window");
if (detail) document.documentElement.classList.add("detail-window");
if (viewer) document.documentElement.classList.add("viewer-window");
initTheme();

function readDetail(hash: string): DetailWindowTarget | undefined {
  if (!hash.startsWith("#detail=")) return;
  try {
    const target = JSON.parse(decodeURIComponent(hash.slice("#detail=".length)));
    if (["jira", "wiki", "gitlab-project", "gitlab-mr", "gitlab-commit"].includes(target?.kind)) return target;
  } catch {
    // 地址损坏时仍可进入主界面。
  }
}

const load: Promise<ReactNode> = capture
  ? Promise.all([import("./components/menuTargets"), import("./pages/workspace/CaptureWindow")]).then(([{ BasicMenuHost }, { CaptureWindow }]) => (
      <BasicMenuHost>
        <CaptureWindow />
      </BasicMenuHost>
    ))
  : viewer
    ? import("./pages/ViewerWindow").then(({ ViewerWindow }) => <ViewerWindow />)
  : detail
    ? import("./pages/DetailWindow").then(({ DetailWindow }) => <DetailWindow initial={detail} />)
    : import("./App").then(({ App }) => <App />);

const glass = !detail && !viewer && navigator.userAgent.includes("Mac")
  ? api.uiGlass().then(
      (on) => on && document.documentElement.classList.add("glass"),
      () => {},
    )
  : Promise.resolve();

void Promise.all([load, glass]).then(([ui]) =>
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <ErrorBoundary resetKey={location.hash || "main"}>{ui}</ErrorBoundary>
    </StrictMode>,
  ),
);
