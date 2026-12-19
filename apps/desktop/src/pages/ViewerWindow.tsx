import { useCallback, useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, errorMessage, type Attachment, type Service, type ViewerWindowTarget } from "../api";
import { AttachmentViewer, downloadAttachment } from "../components/AttachmentViewer";
import { ImageViewer } from "../components/ImageViewer";
import { BasicMenuHost } from "../components/menuTargets";
import { ErrorBox, Spinner } from "../components/common";
import { guarded, toast, Toasts } from "../components/Toast";
import { assetUrl } from "../lib/asset";
import { runWithTransferProgress } from "../lib/transfer";
import { SettingsProvider, useSettings } from "../state/settings";

export function ViewerWindow() {
  const [target, setTarget] = useState<ViewerWindowTarget | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    api.viewerWindowTarget().then(
      (target) => active && setTarget(target),
      (error) => active && setError(errorMessage(error)),
    );
    return () => { active = false; };
  }, []);

  return (
    <SettingsProvider>
      <BasicMenuHost>
        {target ? (
          <Preview target={target} />
        ) : (
          <main className="viewer-window-loading dark-surface" aria-label="附件预览">
            {error ? <ErrorBox message={error} /> : <Spinner />}
          </main>
        )}
        <Toasts />
      </BasicMenuHost>
    </SettingsProvider>
  );
}

const close = guarded(() => getCurrentWindow().close());

function updateViewerWindowTitle(rawTitle: string | undefined) {
  const trimmed = rawTitle?.trim() ?? "";
  const title = trimmed ? `${trimmed} · 预览` : "附件预览";
  void getCurrentWindow().setTitle(title).catch(() => {});
}

async function openExternal(attachment: Attachment, service: Service) {
  await runWithTransferProgress({ prefix: "open-att", label: `正在下载 ${attachment.filename}` }, (transferId) =>
    api.jiraOpenAttachment(attachment.contentUrl, attachment.filename, service, transferId),
  );
  toast("已保存到“下载”文件夹并打开");
}

function Preview({ target }: { target: ViewerWindowTarget }) {
  const { sessionVersion } = useSettings();
  const { service, index } = target;
  const onIndexChange = useCallback(
    (current: number) => {
      if (target.kind === "attachments") {
        updateViewerWindowTitle(target.attachments[current]?.filename);
      } else {
        const img = target.images[current];
        updateViewerWindowTitle(img?.title || img?.filename);
      }
    },
    [target],
  );
  if (target.kind === "attachments") {
    return (
      <AttachmentViewer
        attachments={target.attachments}
        source={target.source}
        index={index}
        service={service}
        onClose={close}
        onIndexChange={onIndexChange}
        onOpenExternal={(attachment) => void guarded(() => openExternal(attachment, service))()}
      />
    );
  }
  const images = target.images.map(({ source, title, filename }) => ({
    src: filename ? assetUrl(service, source, sessionVersion) : source,
    title,
    onCopy: filename ? guarded(async () => {
      await api.copyAssetImage(service, source);
      toast("已复制图片");
    }) : undefined,
    onDownload: filename ? guarded(() => downloadAttachment({ contentUrl: source, filename }, service)) : undefined,
  }));
  return <ImageViewer images={images} index={index} onClose={close} onIndexChange={onIndexChange} />;
}
