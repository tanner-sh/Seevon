import { useEffect, useState } from "react";
import { Bell, BookText, NotebookPen } from "lucide-react";
import { useActivityFeed } from "../../lib/activity";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { ToolbarPortal } from "../../components/ToolbarSlot";
import { ActivityPage } from "../jira/ActivityPage";
import { WeeklyPage } from "../weekly/WeeklyPage";
import { WikiPage } from "./WikiPage";

type Tab = "browse" | "weekly" | "activity";

/** Confluence 收敛视图：将“空间文档浏览”与“本周周报”收纳为统一分段切换。 */
export function WikiHubPage() {
  const { current } = useNav();
  const { isReady } = useSettings();
  const activity = useActivityFeed();
  // 动态通常位于 Jira。只连接 Confluence 时，这里也需要可见的入口。
  const showActivity = isReady("confluence") && !isReady("jira");
  const [selectedTab, setTab] = useState<Tab>(current.wikiTab ?? "browse");
  const tab = selectedTab === "activity" && !showActivity ? "browse" : selectedTab;

  useEffect(() => {
    if (current.page !== "wiki") return;
    if (current.wikiPage || current.wikiSearch) setTab("browse");
    else if (current.wikiTab === "activity") {
      if (showActivity) setTab("activity");
    } else if (current.wikiTab) {
      setTab(current.wikiTab);
    }
  }, [current, showActivity]);

  return (
    <div className="hub-page">
      <ToolbarPortal>
        <div className="segmented toolbar-segmented" role="tablist" aria-label="Confluence">
          <button role="tab" aria-selected={tab === "browse"} className={tab === "browse" ? "active" : ""} onClick={() => setTab("browse")}>
            <BookText size={13} /> 空间与文档
          </button>
          <button role="tab" aria-selected={tab === "weekly"} className={tab === "weekly" ? "active" : ""} onClick={() => setTab("weekly")}>
            <NotebookPen size={13} /> 本周周报
          </button>
          {showActivity && (
            <button role="tab" aria-selected={tab === "activity"} className={tab === "activity" ? "active" : ""} onClick={() => setTab("activity")}>
              <Bell size={13} /> 动态 {activity && activity.unread > 0 && <span className="seg-count">{activity.unread}</span>}
            </button>
          )}
        </div>
      </ToolbarPortal>
      <div className="hub-body">
        {tab === "browse" && <WikiPage />}
        {tab === "weekly" && <WeeklyPage />}
        {tab === "activity" && <ActivityPage />}
      </div>
    </div>
  );
}
