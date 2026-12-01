import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api, type Attachment, type WikiDraftAttachment } from "../../api";
import { assetUrl, wikiDraftImageUrl } from "../../lib/asset";

const INLINE_IMAGE = /^image\/(png|jpeg|gif|webp|bmp|tiff|avif)$/i;
const INLINE_EXT = /\.(png|jpe?g|gif|webp|bmp|tiff?|avif)$/i;

export async function pickWikiFiles(): Promise<string[]> {
  const picked = await openDialog({ multiple: true, directory: false });
  return picked ? Array.isArray(picked) ? picked : [picked] : [];
}

export async function stageClipboardImage(file: File): Promise<WikiDraftAttachment> {
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
  return api.wikiStageAttachment({ kind: "clipboard", mimeType: file.type, data: dataUrl.slice(dataUrl.indexOf(",") + 1) });
}

export function attachmentNode(file: WikiDraftAttachment | Attachment, sessionVersion: number): HTMLElement {
  const draft = "originalName" in file;
  const image = INLINE_IMAGE.test(file.mimeType) || (!draft && !file.mimeType && INLINE_EXT.test(file.filename));
  const label = draft ? file.originalName : file.filename;
  const node = document.createElement("span");
  node.className = image ? "wiki-inserted-attachment wiki-inserted-image" : "wiki-inserted-attachment";
  node.dataset.wikiFile = file.filename;
  if (draft) node.dataset.wikiDraft = file.id;
  else node.dataset.wikiDownload = file.contentUrl;
  if (image) {
    const img = document.createElement("img");
    img.alt = label;
    node.append(img);
    fillAttachmentImage(node, sessionVersion);
  } else {
    node.textContent = label;
  }
  return node;
}

export function fillAttachmentImage(node: HTMLElement, sessionVersion: number) {
  const img = node.querySelector("img");
  if (!img) return;
  if (node.dataset.wikiDraft) img.src = wikiDraftImageUrl(node.dataset.wikiDraft);
  else if (node.dataset.wikiDownload) img.src = assetUrl("confluence", node.dataset.wikiDownload, sessionVersion);
}

const escapeXml = (value: string) => value.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");

export function serializeWikiEditor(editor: HTMLElement, original: string[], omitDraftFiles = false) {
  const root = editor.cloneNode(true) as HTMLElement;
  root.querySelectorAll("br[data-wiki-empty-line]").forEach((placeholder) => placeholder.remove());
  const fragments = [...original];
  const attachmentIds = new Set<string>();
  const marker = (index: string | number | undefined) => document.createComment(`seevon:${index}`);
  root.querySelectorAll<HTMLElement>("[data-sv]").forEach((el) => el.replaceWith(marker(el.dataset.sv)));
  root.querySelectorAll<HTMLElement>(".sv-container").forEach((el) => {
    const parent = el.parentNode!;
    parent.insertBefore(marker(el.dataset.svOpen), el);
    while (el.firstChild) parent.insertBefore(el.firstChild, el);
    parent.insertBefore(marker(el.dataset.svClose), el);
    el.remove();
  });
  root.querySelectorAll<HTMLElement>("[data-wiki-file]").forEach((el) => {
    const id = el.dataset.wikiDraft;
    if (id && omitDraftFiles) {
      el.remove();
      return;
    }
    if (id) attachmentIds.add(id);
    const file = `<ri:attachment ri:filename="${escapeXml(el.dataset.wikiFile!)}" />`;
    const storage = el.querySelector("img")
      ? `<ac:image>${file}</ac:image>`
      : `<ac:link>${file}<ac:link-body>${escapeXml(el.textContent ?? "")}</ac:link-body></ac:link>`;
    el.replaceWith(marker(fragments.push(storage) - 1));
  });
  const serializer = new XMLSerializer();
  const xhtml = Array.from(root.childNodes)
    .map((node) => serializer.serializeToString(node))
    .join("")
    .replace(/ xmlns="http:\/\/www\.w3\.org\/1999\/xhtml"/g, "");
  return { xhtml, fragments, attachmentIds: [...attachmentIds] };
}
