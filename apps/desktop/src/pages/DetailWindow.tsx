import { lazy, Suspense, useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, DETAIL_LOCATION_EVENT, errorMessage, type DetailWindowTarget } from "../api";
import { DetailWindowContext, detailWindowTarget } from "../components/DetailWindowActions";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { FileDropLayer } from "../components/FileDropLayer";
import { MenuHost } from "../components/MenuHost";
import { toast, Toasts } from "../components/Toast";
import { Spinner } from "../components/common";
import { useReminderIssueChanges } from "../lib/reminders";
import { NavProvider, type NavTarget } from "../state/nav";
import { SettingsProvider } from "../state/settings";

const Issue = lazy(() => import("./jira/IssueView").then(({ IssueView }) => ({ default: IssueView })));
const Wiki = lazy(() => import("./wiki/WikiWindow").then(({ WikiWindow }) => ({ default: WikiWindow })));
const Project = lazy(() => import("./gitlab/ProjectView").then(({ ProjectView }) => ({ default: ProjectView })));
const Commit = lazy(() => import("./gitlab/ProjectView").then(({ CommitDetailView }) => ({ default: CommitDetailView })));
const MergeRequest = lazy(() => import("./gitlab/MergeRequestView").then(({ MergeRequestView }) => ({ default: MergeRequestView })));

function initialNav(target: DetailWindowTarget): NavTarget {
  switch (target.kind) {
    case "jira": return { page: "jira", issueKey: target.key };
    case "wiki": return { page: "wiki", wikiPage: target.id, anchor: target.anchor };
    case "gitlab-project":
      return {
        page: "gitlab",
        projectId: target.projectId,
        gitRef: target.gitRef,
        gitPath: target.gitPath,
        gitKind: target.gitKind,
      };
    case "gitlab-mr": return { page: "gitlab", projectId: target.projectId, mrIid: target.iid };
    case "gitlab-commit": return { page: "gitlab", projectId: target.projectId, commitSha: target.sha };
  }
}

async function navigateFromDetail(nav: NavTarget) {
  try {
    if (nav.page === "gitlab" && !nav.projectId && nav.projectPath) {
      const project = await api.glProjectByPath(nav.projectPath).catch(() => null);
      if (project) nav = { ...nav, projectId: project.id };
    }
    const target = detailWindowTarget(nav);
    if (target) await api.openDetailWindow(target);
    else await api.navigateMain(nav);
  } catch (error) {
    toast(errorMessage(error), true);
  }
}

export function DetailWindow({ initial }: { initial: DetailWindowTarget }) {
  const [target, setTarget] = useState(initial);
  useReminderIssueChanges(initial.kind === "jira", initial.kind === "jira" ? initial.key : undefined);
  useEffect(() => {
    let active = true;
    const subscription = getCurrentWindow().listen<DetailWindowTarget>(DETAIL_LOCATION_EVENT, ({ payload }) => {
      if (active) setTarget(payload);
    });
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten());
    };
  }, []);
  const navSnapshot = initialNav(target);
  const navKey = JSON.stringify(navSnapshot);
  return (
    <SettingsProvider>
      <NavProvider key={navKey} initial={navSnapshot} onNavigate={navigateFromDetail}>
        <DetailWindowContext.Provider value={target}>
          <MenuHost>
            <main className="detail-pane standalone-detail">
              <ErrorBoundary resetKey={target.kind}>
                <Suspense fallback={<div className="detail-body"><Spinner /></div>}>
                  <Detail target={target} />
                </Suspense>
              </ErrorBoundary>
            </main>
            <FileDropLayer />
            <Toasts />
          </MenuHost>
        </DetailWindowContext.Provider>
      </NavProvider>
    </SettingsProvider>
  );
}

function Detail({ target }: { target: DetailWindowTarget }) {
  switch (target.kind) {
    case "jira": return <Issue issueKey={target.key} />;
    case "wiki": return <Wiki pageId={target.id} anchor={target.anchor} />;
    case "gitlab-project":
      return (
        <Project
          key={`${target.gitRef ?? ""}|${target.gitKind ?? ""}|${target.gitPath ?? ""}`}
          projectId={target.projectId}
          initialRef={target.gitRef}
          initialPath={target.gitPath}
          initialKind={target.gitKind}
          gitPath={target.gitPath}
          gitKind={target.gitKind}
        />
      );
    case "gitlab-mr": return <MergeRequest mrRef={{ project: target.projectId, iid: target.iid }} />;
    case "gitlab-commit": return <div className="detail-body"><Commit projectId={target.projectId} sha={target.sha} /></div>;
  }
}
