// 把外部内容沉淀为知识库页面：统一委托后端 `seevon-document` 引擎转换并落库（ADR-0003）。
import { api, type Doc } from "../../api";
import { workspaceChanged } from "../../lib/workspace";

/** 由 Jira 问题生成知识库页面并保存，返回新页面。 */
export async function issueToPage(key: string, _jiraBase: string, parentId: string | null = null): Promise<Doc> {
  const doc = await api.kbClipJira(key, parentId);
  workspaceChanged();
  return doc;
}

/** 剪藏 Wiki 页面（地址或页面 id）为知识库页面，返回新页面。 */
export async function wikiToPage(page: string, _wikiBase: string, parentId: string | null = null): Promise<Doc> {
  const doc = await api.kbClipWiki(page, parentId, null);
  workspaceChanged();
  return doc;
}

/** 用原页面的最新内容重新剪藏（替换正文），返回更新后的页面。 */
export async function reclipWikiPage(doc: Doc, _wikiBase: string): Promise<Doc> {
  const saved = await api.kbClipWiki(doc.sourceKey!, doc.parentId, doc.id);
  workspaceChanged();
  return saved;
}

/** Wiki 地址中记录的版本（`pageVersion=`）。 */
export function wikiVersionOf(url: string | null | undefined): number | null {
  const m = url?.match(/[?&]pageVersion=(\d+)/);
  return m ? Number(m[1]) : null;
}
