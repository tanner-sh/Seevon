import { useEffect, useState } from "react";
import { BarChart3, Bell, CircleDot } from "lucide-react";
import { useActivityFeed } from "../../lib/activity";
import { ToolbarPortal } from "../../components/ToolbarSlot";
import { useNav } from "../../state/nav";
import { ActivityPage } from "./ActivityPage";
import { JiraPage } from "./JiraPage";
import { StatsPage } from "./StatsPage";

type Tab = "issues" | "activity" | "stats";

/** Jira 收敛视图：将原独立的“问题列表 / 动态 / 统计”收纳为统一分段切换，保持主侧栏精简。 */
export function JiraHubPage() {
  const { current } = useNav();
  const [tab, setTab] = useState<Tab>(current.jiraTab ?? "issues");
  const activity = useActivityFeed();

  useEffect(() => {
    if (current.page !== "jira") return;
    if (current.issueKey || current.jql) setTab("issues");
    else if (current.jiraTab) setTab(current.jiraTab);
  }, [current]);

  return (
    <div className="hub-page">
      <ToolbarPortal>
        <div className="segmented toolbar-segmented" role="tablist" aria-label="Jira">
          <button role="tab" aria-selected={tab === "issues"} className={tab === "issues" ? "active" : ""} onClick={() => setTab("issues")}>
            <CircleDot size={13} /> 问题列表
          </button>
          <button role="tab" aria-selected={tab === "activity"} className={tab === "activity" ? "active" : ""} onClick={() => setTab("activity")}>
            <Bell size={13} /> 动态 {activity && activity.unread > 0 && <span className="seg-count">{activity.unread}</span>}
          </button>
          <button role="tab" aria-selected={tab === "stats"} className={tab === "stats" ? "active" : ""} onClick={() => setTab("stats")}>
            <BarChart3 size={13} /> 统计
          </button>
        </div>
      </ToolbarPortal>
      <div className="hub-body">
        {tab === "issues" && <JiraPage />}
        {tab === "activity" && <ActivityPage />}
        {tab === "stats" && <StatsPage />}
      </div>
    </div>
  );
}
