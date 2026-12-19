import { useEffect, useMemo, useState } from "react";
import hljs from "highlight.js/lib/common";
import { ChevronRight, CornerLeftUp, FileCode2, Folder, Package } from "lucide-react";
import { api, errorMessage, type FileContent, type TreeEntry } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { useMenus } from "../../components/MenuHost";
import { formatSize } from "../../lib/format";
import { treeEntryMenu } from "./gitlabMenu";

/** 代码浏览的当前位置。 */
export interface CodeLocation {
  path: string;
  isFile: boolean;
}

/** 超过这个大小的文件不做语法高亮，避免卡顿。 */
const HIGHLIGHT_LIMIT = 300 * 1024;

const EXTENSION_LANGUAGES: Record<string, string> = {
  java: "java", kt: "kotlin", groovy: "java", gradle: "java", scala: "scala",
  js: "javascript", jsx: "javascript", mjs: "javascript", cjs: "javascript", ts: "typescript", tsx: "typescript", vue: "xml",
  py: "python", rb: "ruby", go: "go", rs: "rust", c: "c", h: "c", cpp: "cpp", hpp: "cpp", cs: "csharp", php: "php", swift: "swift",
  sql: "sql", xml: "xml", html: "xml", htm: "xml", svg: "xml", xsd: "xml", wsdl: "xml",
  css: "css", scss: "scss", less: "less", json: "json", yml: "yaml", yaml: "yaml", toml: "ini", ini: "ini", properties: "ini", conf: "ini",
  md: "markdown", sh: "bash", bash: "bash", zsh: "bash", bat: "dos", cmd: "dos", ps1: "powershell", dockerfile: "dockerfile",
};

export function languageOf(path: string): string | null {
  const name = path.split("/").pop()?.toLowerCase() ?? "";
  if (name === "dockerfile") return "dockerfile";
  if (name === "makefile") return "makefile";
  const ext = name.includes(".") ? name.split(".").pop()! : "";
  const lang = EXTENSION_LANGUAGES[ext];
  return lang && hljs.getLanguage(lang) ? lang : null;
}

export function highlight(code: string, lang: string | null): string | null {
  if (!lang || code.length > HIGHLIGHT_LIMIT) return null;
  try {
    return hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return null;
  }
}

export function CodeView({ code, path }: { code: string; path: string }) {
  const html = useMemo(() => highlight(code, languageOf(path)), [code, path]);
  const lineCount = useMemo(() => code.split("\n").length - (code.endsWith("\n") ? 1 : 0), [code]);

  return (
    <div className="code-view">
      <pre className="gutter" aria-hidden>
        {Array.from({ length: Math.max(lineCount, 1) }, (_, i) => i + 1).join("\n")}
      </pre>
      {html !== null ? (
        <pre className="code hljs">
          <code dangerouslySetInnerHTML={{ __html: html }} />
        </pre>
      ) : (
        <pre className="code">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

function Breadcrumb({ path, onPath, root }: { path: string; onPath: (p: string) => void; root: string }) {
  const parts = path ? path.split("/") : [];
  return (
    <nav className="breadcrumb" aria-label="代码路径">
      <button type="button" className="link" onClick={() => onPath("")}>
        {root}
      </button>
      {parts.map((part, i) => (
        <span key={i} className="breadcrumb">
          <ChevronRight size={13} className="sep" />
          {i === parts.length - 1 ? <strong>{part}</strong> : <button type="button" className="link" onClick={() => onPath(parts.slice(0, i + 1).join("/"))}>{part}</button>}
        </span>
      ))}
    </nav>
  );
}

function FileBody({ file }: { file: FileContent }) {
  if (file.tooLarge) return <p className="muted">文件过大（{formatSize(file.size)}），请在浏览器中查看。</p>;
  if (file.imageDataUrl) return <img className="file-image" src={file.imageDataUrl} alt={file.path} />;
  if (file.binary || file.text === null) return <p className="muted">二进制文件（{formatSize(file.size)}），无法预览。</p>;
  return <CodeView code={file.text} path={file.path} />;
}

/** 代码目录与文件浏览：支持接收深链传入的初始路径 `{ path, isFile }` 自动打开对应目录或代码文件。 */
export function CodeBrowser({
  projectId,
  projectUrl,
  gitRef,
  initialLocation,
  location: controlledLocation,
  onLocation,
}: {
  projectId: number;
  projectUrl: string;
  gitRef: string;
  initialLocation?: CodeLocation;
  location?: CodeLocation;
  onLocation?: (location: CodeLocation) => void;
}) {
  const [innerLocation, setInnerLocation] = useState<CodeLocation>(() => controlledLocation ?? initialLocation ?? { path: "", isFile: false });
  useEffect(() => {
    if (initialLocation) setInnerLocation(initialLocation);
  }, [initialLocation?.path, initialLocation?.isFile]);

  const active = controlledLocation ?? innerLocation;
  const { path, isFile } = active;
  const menus = useMenus();
  const [entries, setEntries] = useState<TreeEntry[] | null>(null);
  const [file, setFile] = useState<FileContent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadSeq, setReloadSeq] = useState(0);

  const go = (target: string, targetIsFile: boolean) => {
    const next = { path: target, isFile: targetIsFile };
    setInnerLocation(next);
    onLocation?.(next);
  };

  useEffect(() => {
    let cancelled = false;
    setError(null);
    setEntries(null);
    setFile(null);
    if (isFile) {
      api.glFile(projectId, gitRef, path).then(
        (f) => {
          if (!cancelled) setFile(f);
        },
        (e) => {
          if (!cancelled) setError(errorMessage(e));
        },
      );
    } else {
      api.glTree(projectId, gitRef, path).then(
        async (t) => {
          if (cancelled) return;
          // 当深链未携带 gitKind（例如仅传入含文件路径的 gitRef）且目录结果为空时，自动尝试按文件加载
          if (t.length === 0 && path) {
            const probed = await api.glFile(projectId, gitRef, path).catch(() => null);
            if (cancelled) return;
            if (probed) {
              setFile(probed);
              return;
            }
          }
          setEntries(t);
        },
        (e) => {
          if (!cancelled) setError(errorMessage(e));
        },
      );
    }
    return () => {
      cancelled = true;
    };
  }, [projectId, gitRef, path, isFile, reloadSeq]);

  const showingFile = isFile || file !== null;

  return (
    <section className="block">
      <Breadcrumb path={path} root={gitRef} onPath={(p) => go(p, false)} />
      {error && <ErrorBox message={error} onRetry={() => setReloadSeq((n) => n + 1)} />}
      {!error && !showingFile && !entries && <Skeleton lines={8} height={24} />}
      {entries && !file && (
        <ul className="tree">
          {path && (
            <li>
              <button type="button" className="tree-item" onClick={() => go(path.split("/").slice(0, -1).join("/"), false)}>
                <CornerLeftUp size={15} />..
              </button>
            </li>
          )}
          {entries.map((e) => (
            <li key={e.path}>
              <button
                type="button"
                className={`tree-item${menus.target === e.path ? " menu-target" : ""}`}
                onClick={() => e.kind !== "commit" && go(e.path, e.kind === "blob")}
                onContextMenu={(ev) => menus.open(ev, treeEntryMenu(e, projectUrl, gitRef, () => go(e.path, e.kind === "blob")), e.path)}
                disabled={e.kind === "commit"}
              >
                {e.kind === "tree" ? <Folder size={15} className="dir-icon" fill="currentColor" fillOpacity={0.15} /> : e.kind === "commit" ? <Package size={15} /> : <FileCode2 size={15} />}
                <span className={e.kind === "tree" ? "dir" : ""}>{e.name}</span>
              </button>
            </li>
          ))}
          {entries.length === 0 && <li className="muted list-empty">空目录</li>}
        </ul>
      )}
      {isFile && !file && !error && <Skeleton lines={12} height={16} />}
      {file && <FileBody file={file} />}
    </section>
  );
}
