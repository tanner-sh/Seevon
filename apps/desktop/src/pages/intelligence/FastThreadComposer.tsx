import { useEffect, useId, useRef, useState } from "react";
import { AtSign, FolderGit2, SlidersHorizontal, X } from "lucide-react";
import { api, errorMessage } from "../../api";
import { Chip, ErrorBox } from "../../components/common";
import { useSettings } from "../../state/settings";
import { changeDirectory, type LaunchForm, type Reference } from "./taskLaunch";
import { repoName } from "./workspacePreview";

interface Props {
  form: LaunchForm;
  update: (patch: Partial<LaunchForm>) => void;
  compact: boolean;
  advanced: boolean;
  onSettings: () => void;
  onDirectory: () => void;
  onStart: () => void;
}

export function FastThreadComposer({ form, update, compact, advanced, onSettings, onDirectory, onStart }: Props) {
  const { isReady } = useSettings();
  const jiraReady = isReady("jira");
  const input = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const listId = useId();
  // undefined = closed, null = opened by button, number = @ position.
  const [mention, setMention] = useState<number | null>();
  const open = mention !== undefined;
  const [query, setQuery] = useState("");
  const [items, setItems] = useState<Reference[]>([]);
  const [active, setActive] = useState(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);

  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!root.current?.contains(e.target as Node)) setMention(undefined);
    };
    document.addEventListener("mousedown", outside);
    return () => document.removeEventListener("mousedown", outside);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    let current = true;
    setLoading(true);
    setError(null);
    setItems([]);
    setActive(0);
    const term = query.trim().toLowerCase();
    const timer = setTimeout(async () => {
      const results = await Promise.allSettled([
        api.wsTodos().then(list => list.filter(t => !t.done && t.title.toLowerCase().includes(term))
          .slice(0, 12).map(t => ({ ref: "todo:" + t.id, label: t.title || "无标题待办", badge: "待办" }))),
        ...(["note", "page"] as const).map(kind => api.wsDocs(kind).then(list =>
          list.filter(d => (d.title + " " + d.excerpt).toLowerCase().includes(term)).slice(0, 10)
            .map(d => ({ ref: "doc:" + d.id, label: d.title || "未命名", badge: kind === "note" ? "笔记" : "知识库" })))),
        jiraReady && term.length >= 2
          ? api.jiraPickIssues(term, null, false).then(list => list.slice(0, 10)
            .map(i => ({ ref: "jira:" + i.key, label: i.key + " · " + i.summary, badge: "Jira" })))
          : Promise.resolve([]),
      ]);
      if (!current) return;
      const failed = results.find(r => r.status === "rejected");
      if (failed) setError(errorMessage(failed.reason));
      setItems(results.flatMap(r => r.status === "fulfilled" ? r.value : []));
      setLoading(false);
    }, 120);
    return () => { current = false; clearTimeout(timer); };
  }, [open, query, jiraReady, retry]);

  function close() {
    setMention(undefined);
    input.current?.focus();
  }
  function add(item: Reference) {
    const { objective, refs } = form;
    const removeTrigger = typeof mention === "number" && objective[mention] === "@";
    update({
      objective: removeTrigger ? objective.slice(0, mention) + objective.slice(mention + 1) : objective,
      refs: refs.some(r => r.ref === item.ref) ? refs : [...refs, item],
    });
    close();
    if (removeTrigger) requestAnimationFrame(() => input.current?.setSelectionRange(mention, mention));
  }
  const manual = /^(?:(?:todo|doc|note|page|jira|wiki|confluence|gitlab|mr|file|task):|ws:\/\/(?:todo|doc|note|page)\/)\S/.test(query.trim());
  const options = manual ? [{ ref: query.trim(), label: query.trim(), badge: "引用标识" }, ...items] : items;
  return (
    <div className={"fast-composer" + (compact ? " compact" : "")} ref={root}
      onKeyDown={event => {
        if (event.key === "Escape" && open && !event.nativeEvent.isComposing) {
          event.preventDefault();
          event.stopPropagation();
          close();
        }
      }}>
      {!!form.refs.length && <div className="composer-chips">
        {form.refs.map((item, index) => <Chip key={index} title={item.ref} removeLabel={"移除引用 " + item.label}
          onRemove={() => update({ refs: form.refs.filter((_, i) => i !== index) })}>
          {item.badge && item.badge + " · "}{item.label}
        </Chip>)}
      </div>}
      <textarea
        ref={input}
        rows={compact ? 2 : 3}
        className="fast-composer-input"
        aria-label="任务目标"
        required
        value={form.objective}
        placeholder="想让 Seevon 做什么？输入 @ 引用资料"
        onChange={event => {
          const { value, selectionStart } = event.target;
          update({ objective: value });
          if (open) setMention(undefined);
          const native = event.nativeEvent as InputEvent;
          if (!native.isComposing && (native.data === "@" || (!native.data && value.length === form.objective.length + 1)) && /(^|\s)@$/.test(value.slice(0, selectionStart))) {
            setQuery("");
            setMention(selectionStart - 1);
          }
        }}
        onKeyDown={event => {
          if ((event.metaKey || event.ctrlKey) && event.key === "Enter" && !event.nativeEvent.isComposing) {
            event.preventDefault();
            if (!open && !event.repeat) onStart();
          }
        }}
      />
      <div className="fast-composer-bar">
        <button type="button" className="composer-pill" title={form.path || "选择项目目录"} onClick={onDirectory}>
          <FolderGit2 size={14} /><span className="ellipsis fast-composer-folder">{form.path ? repoName(form.path) : "空沙箱"}</span>
        </button>
        {form.path && <button type="button" className="btn subtle icon small-icon" title="改用空沙箱"
          aria-label="清除绑定目录，改用空沙箱" onClick={() => update(changeDirectory(""))}><X size={13} /></button>}
        <button type="button" className="composer-pill" title="引用资料" aria-label="引用" aria-expanded={open} onClick={() => {
          if (open) close();
          else { setMention(null); setQuery(""); }
        }}><AtSign size={13} />{!compact && "引用"}</button>
        <button type="button" className="btn subtle small-btn" aria-expanded={advanced}
          onClick={onSettings}><SlidersHorizontal size={13} />{advanced ? "收起设置" : "更多设置"}</button>
      </div>
      {open && <div className="composer-picker">
        <div className="composer-picker-head">
          <AtSign size={13} className="muted" />
          <input autoFocus role="combobox" aria-label="搜索或输入引用标识" aria-expanded="true" aria-controls={listId}
            aria-activedescendant={options[active] ? listId + active : undefined}
            value={query}
            placeholder="搜索待办、文档或输入引用标识"
            onChange={event => setQuery(event.target.value)}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing) return;
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                if (!options.length) return;
                const next = (active + (event.key === "ArrowDown" ? 1 : -1) + options.length) % options.length;
                setActive(next);
                document.getElementById(listId + next)?.scrollIntoView({ block: "nearest" });
              } else if (event.key === "Enter") {
                event.preventDefault();
                if (options[active] && !event.metaKey && !event.ctrlKey) add(options[active]);
              }
            }}
          />
          <button type="button" className="btn subtle icon" onClick={close} aria-label="关闭引用选择"><X size={13} /></button>
        </div>
        {error && <ErrorBox message={error} compact onRetry={() => setRetry(n => n + 1)} />}
        <ul id={listId} className="composer-picker-list" role="listbox" aria-label="上下文引用">
          {loading && <li className="composer-picker-empty muted" role="presentation">加载中…</li>}
          {!loading && !error && !options.length && <li className="composer-picker-empty muted" role="presentation">未找到匹配的工作对象</li>}
          {options.map((item, idx) => <li key={idx} role="presentation">
            <button id={listId + idx} type="button" role="option" aria-selected={active === idx}
              className={"composer-picker-row" + (active === idx ? " active" : "")}
              onMouseEnter={() => setActive(idx)} onClick={() => add(item)}>
              <span className="pill small">{item.badge}</span><span className="ellipsis">{item.label}</span>
            </button>
          </li>)}
        </ul>
      </div>}
    </div>
  );
}
