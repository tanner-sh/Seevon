import { confirm } from "@tauri-apps/plugin-dialog";
import { toolbarStatus } from "../lib/transferState";
import { useEffect, useRef, useState } from "react";
import { AlertCircle, ArrowDown, ArrowUp, ArrowUpDown, Pause, FolderOpen, X } from "lucide-react";
import { api, SETTINGS_CHANGED_EVENT } from "../api";
import { formatDateTime, formatSize } from "../lib/format";
import { act, needsAction, notifyChanges, pending, percent, useTransfers, type Transfer } from "../lib/transfers";
import { useNav } from "../state/nav";
import { FilenameText } from "./common";
import { guarded } from "./Toast";

const states = {
  disconnected: "连接已变更", queued: "排队中", running: "传输中", saving: "正在保存", paused: "已暂停", pausing: "正在暂停",
  cancelling: "正在取消", cancelled: "已取消", done: "已完成", failed: "失败", uncertain: "结果待确认",
};
const group = (r: Transfer) => pending(r) ? 0 : needsAction(r) ? 1 : 2;
const badge = (value: number | string) => typeof value === "number" && value > 99 ? "99+" : value;
const services = { jira: "Jira", confluence: "Confluence", gitlab: "GitLab" };

export function TransferPanel() {
  const rows = useTransfers();
  const [open, setOpen] = useState(false);
  const [target, setTarget] = useState("");
  const [tab, setTab] = useState(0);
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const previous = useRef<Transfer[] | null>(null);
  const { navigate } = useNav();
  const { count, paused, uploads, downloads } = toolbarStatus(rows);
  const failed = rows.filter(needsAction).length;
  const triggerTone = failed > 0 ? " is-alert" : count ? " is-active" : paused > 0 ? " is-paused" : "";
  const summary = `文件传输 · 下载 ${downloads} · 上传 ${uploads} · 已暂停 ${paused} · 需处理 ${failed}`;
  const list = rows.filter((r) => [true, !r.upload, r.upload, needsAction(r)][tab])
    .sort((a, b) => group(a) - group(b) || b.ended - a.ended);
  function close() {
    setOpen(false);
    trigger.current?.focus({ preventScroll: true });
  }
  useEffect(() => api.subscribe<string>("show-transfers", (id) => {
    setTarget(id); setTab(0); setOpen(true);
  }), []);
  useEffect(() => api.subscribe(SETTINGS_CHANGED_EVENT, () => { previous.current = null; setOpen(false); }), []);
  useEffect(() => {
    if (previous.current) notifyChanges(previous.current, rows);
    previous.current = rows;
    if (open && target) {
      const item = document.getElementById("transfer-" + target);
      if (item) { item.scrollIntoView({ block: "nearest" }); item.focus(); setTarget(""); }
    }
  }, [rows, open, target]);
  useEffect(() => {
    if (!open) return;
    if (!root.current?.contains(document.activeElement) || document.activeElement === trigger.current) panel.current?.focus();
    function outside(e: Event) {
      if (e.target instanceof Node && !root.current?.contains(e.target)) setOpen(false);
    }
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
    };
  }, [open]);
  return (
    <div
      className="transfer-root"
      ref={root}
      onKeyDown={(e) => {
        if (open && e.key === "Escape") {
          e.stopPropagation();
          close();
        }
      }}
    >
      <button
        type="button"
        ref={trigger}
        className={`btn subtle transfer-trigger${triggerTone}`}
        aria-label={summary}
        aria-expanded={open}
        title={summary}
        onClick={() => {
          setTarget("");
          setTab(0);
          setOpen(!open);
        }}
      >
        <ArrowUpDown size={15} strokeWidth={1.8} />
        {(count || paused > 0) && (
          <span className="transfer-counts">
            {count && <span>{badge(count)}</span>}
            {paused > 0 && <span className="transfer-paused"><Pause size={10} />{badge(paused)}</span>}
          </span>
        )}
        {failed > 0 && (
          <span className="transfer-trigger-alert" aria-hidden="true">
            <AlertCircle size={12} />
            {badge(failed)}
          </span>
        )}
      </button>
      {open && (
        <div ref={panel} className="transfer-panel" tabIndex={-1} role="dialog" aria-label="文件传输">
          <div className="transfer-line">
            <strong>文件传输</strong>
            <span className="spacer" />
            <button type="button" className="transfer-header-btn" disabled={!rows.some((r) => r.phase === "done")} onClick={guarded(() => act("", "clear"))}>
              清除已完成
            </button>
            <button type="button" className="transfer-header-btn" onClick={close} aria-label="关闭">
              <X size={15} />
            </button>
          </div>
          <div className="transfer-tabs-wrap">
            <div className="segmented small-seg" role="tablist" aria-label="传输筛选">
              {["全部", "下载", "上传", `需处理 ${failed}`].map((label, i) => (
                <button
                  type="button"
                  key={i}
                  role="tab"
                  aria-selected={tab === i}
                  className={tab === i ? "active" : undefined}
                  onClick={() => setTab(i)}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
          <div className="transfer-list">
            {!list.length && <p className="muted small">{rows.length ? "暂无相关传输" : "暂无传输，下载或上传的文件会显示在这里"}</p>}
            {list.map((r) => {
              const action = (name: string) => guarded(() => act(r.id, name));
              const source = services[r.service] + (r.source ? " · " + r.source : "");
              const running = r.phase === "running";
              const goToSource = () => {
                close();
                navigate(r.service === "jira" ? { page: "jira", issueKey: r.source } : { page: "wiki", wikiPage: r.source });
              };
              return (
                <div className="transfer-item" id={"transfer-" + r.id} key={r.id} tabIndex={-1}>
                  <div className="transfer-line">
                    {r.upload ? <ArrowUp size={16} /> : <ArrowDown size={16} />}
                    <b className="grow" style={{ minWidth: 0 }}>
                      <FilenameText name={r.name} />
                    </b>
                    <span className={needsAction(r) ? "transfer-error" : "muted"}>
                      {running ? (r.upload ? "上传中 " : "下载中 ") + percent(r) : r.upload && r.phase === "saving" ? "等待服务器确认" : states[r.phase]}
                    </span>
                  </div>
                  {running && <progress aria-label={r.name} max={r.total || 1} value={r.total ? r.sent : undefined} />}
                  <div className="transfer-line muted">
                    {r.source ? <button type="button" className="transfer-action" onClick={goToSource}>{source}</button> : source}
                    <span className="spacer" />
                    {r.phase !== "queued" && r.phase !== "disconnected" && (
                      <span>{formatSize(r.sent)}{r.total > 0 && r.sent !== r.total && " / " + formatSize(r.total)}</span>
                    )}
                    {running && r.speed > 0 && <span>{formatSize(r.speed)}/s</span>}
                    {r.phase === "done" && <span>{formatDateTime(new Date(r.ended).toISOString())}</span>}
                  </div>
                  {r.error && <div className="transfer-error">{r.error}{r.linked && " · 请返回原编辑器处理"}</div>}
                  <div className="transfer-line transfer-actions">
                    {r.phase === "disconnected" && (
                      <>
                        {r.canRebind && <button type="button" className="transfer-action" onClick={action("rebind")}>核验并重新关联</button>}
                        <button
                          type="button"
                          className="transfer-action danger"
                          onClick={guarded(async () => {
                            if (await confirm("清理后将删除这条旧连接的下载记录和未完成文件，无法继续下载。", { title: "清理未完成下载", kind: "warning" })) {
                              await act(r.id, "discard");
                            }
                          })}
                        >
                          清理临时文件
                        </button>
                      </>
                    )}
                    {r.upload && r.source && (r.phase === "done" || r.phase === "uncertain") && (
                      <button type="button" className="transfer-action" onClick={goToSource}>{r.service === "jira" ? "查看问题" : "查看页面"}</button>
                    )}
                    {running && !r.upload && <button type="button" className="transfer-action" onClick={action("pause")}>暂停</button>}
                    {r.phase === "paused" && <button type="button" className="transfer-action" title="若服务器不支持安全续传，将从头下载" onClick={action("resume")}>继续下载</button>}
                    {!r.linked && (r.phase === "queued" || r.phase === "paused" || (running && !r.upload)) && (
                      <button type="button" className="transfer-action" onClick={action("cancel")}>取消</button>
                    )}
                    {r.phase === "done" && !r.upload && (
                      <>
                        <button type="button" className="transfer-action" onClick={action("reveal")}><FolderOpen size={14} />在文件夹中显示</button>
                        <button type="button" className="transfer-action" onClick={action("retry")}>重新下载</button>
                      </>
                    )}
                    {r.phase === "uncertain" && <button type="button" className="transfer-action" onClick={action("verified")}>已核对，附件存在</button>}
                    {r.error.includes("网页登录") && <button type="button" className="transfer-action" onClick={guarded(() => api.webLogin(r.service))}>重新登录</button>}
                    {r.error.includes("Token") && (
                      <button type="button" className="transfer-action" onClick={() => { close(); navigate({ page: "settings", anchor: r.service }); }}>
                        连接设置
                      </button>
                    )}
                    {!r.linked && (r.phase === "failed" || r.phase === "cancelled") && (
                      <button type="button" className="transfer-action" onClick={action("retry")}>重试</button>
                    )}
                    {!pending(r) && r.phase !== "disconnected" && (
                      <button type="button" className="transfer-action" onClick={action("remove")}>移除记录</button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
