import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { AlertCircle, AlertTriangle, Check, ChevronRight, Copy, KeyRound, Loader2, PlugZap, RotateCw, WifiOff, X } from "lucide-react";
import { api, errorMessage, isNetworkError, type JiraStatus, type Service } from "../api";
import { assetUrl, systemPath } from "../lib/asset";
import { copyText } from "../lib/clipboard";
import { useOverlayFocus } from "../lib/useOverlayFocus";
import { useSettings } from "../state/settings";
import { toast } from "./Toast";

/** 显示来自某个系统的图片（图标、头像等），需要认证时自动经由代理加载。 */
export function SysImg({ service, src, alt = "", className }: { service: Service; src: string | null | undefined; alt?: string; className?: string }) {
  const { baseUrl, sessionVersion } = useSettings();
  const [loaded, setLoaded] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  if (!src) return null;
  const path = systemPath(src, baseUrl(service));
  const url = path ? assetUrl(service, path, sessionVersion) : src;
  // 加载成功前不占位，失败（例如需要网页登录）时不显示破损的图片
  if (failed === url) return null;
  return (
    <img
      className={className}
      src={url}
      alt={alt}
      style={loaded === url ? undefined : { display: "none" }}
      onLoad={() => setLoaded(url)}
      onError={() => setFailed(url)}
    />
  );
}

/** 网页路径（附件、图片）需要网页登录时显示提示；Token 即可访问或已登录时不显示。 */
export function WebLoginHint({ service, label }: { service: Service; label: string }) {
  const { webAccess } = useSettings();
  const [opening, setOpening] = useState(false);
  if (webAccess(service) !== "loginRequired") return null;
  const login = async () => {
    setOpening(true);
    try {
      await api.webLogin(service);
    } finally {
      setOpening(false);
    }
  };
  return (
    <p className="login-hint">
      <KeyRound size={13} />
      <span>{label} 的附件和图片需要网页登录后才能显示。</span>
      <button type="button" className="link" onClick={login} disabled={opening}>
        网页登录
      </button>
    </p>
  );
}

/** 均满足与白色文字 ≥ 4.5:1 WCAG AA 对比度。 */
const AVATAR_COLORS = ["#4f46e5", "#0369a1", "#0f766e", "#15803d", "#b45309", "#dc2626", "#be185d", "#7c3aed", "#475569"];

/** 人名头像：中文名取最后两个字，其他取首字母。 */
export function Avatar({ name, size = 24 }: { name: string | null | undefined; size?: number }) {
  const text = (name ?? "").trim();
  if (!text) return null;
  const isCjk = /[一-鿿]/.test(text);
  const initials = isCjk ? text.slice(-2) : text.split(/\s+/).map((w) => w[0]).join("").slice(0, 2).toUpperCase();
  const hash = [...text].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 7);
  const color = AVATAR_COLORS[hash % AVATAR_COLORS.length];
  return (
    <span className="avatar" title={text} style={{ width: size, height: size, background: color, fontSize: Math.round(size * (isCjk ? 0.36 : 0.42)) }}>
      {initials}
    </span>
  );
}

const COMPOUND_EXT = /(\.tar\.(?:gz|bz2|xz|zst))$/i;

/** 将文件名拆分为可省略的主体与不可压缩的扩展名（保留 `.ext` 或 `.tar.gz` 等后缀）。 */
export function splitFilename(name: string): { stem: string; ext: string } {
  const compound = name.match(COMPOUND_EXT);
  if (compound && compound.index && compound.index > 0) {
    return { stem: name.slice(0, compound.index), ext: compound[1] };
  }
  const dot = name.lastIndexOf(".");
  if (dot > 0 && dot < name.length - 1 && name.length - dot <= 12) {
    return { stem: name.slice(0, dot), ext: name.slice(dot) };
  }
  return { stem: name, ext: "" };
}

/** 长文件名显示原语：主体省略，保留可识别扩展名，悬停显示完整文件名。 */
export function FilenameText({ name, className, title }: { name: string; className?: string; title?: string }) {
  const { stem, ext } = splitFilename(name);
  return (
    <span className={className ? `filename-text ${className}` : "filename-text"} title={title ?? name}>
      <span className="filename-stem">{stem}</span>
      {ext && <span className="filename-ext">{ext}</span>}
    </span>
  );
}

export type SemanticTone = "neutral" | "ok" | "warn" | "error" | "info" | "accent";

/** 静态计数/元信息小徽章原语。 */
export function Badge({
  children,
  tone = "neutral",
  size = "md",
  pill = false,
  className,
}: {
  children: ReactNode;
  tone?: SemanticTone;
  size?: "sm" | "md";
  pill?: boolean;
  className?: string;
}) {
  const classes = ["ui-badge", tone !== "neutral" && `tone-${tone}`, size === "sm" && "size-sm", pill && "pill", className]
    .filter(Boolean)
    .join(" ");
  return <span className={classes}>{children}</span>;
}

/** 带语义圆点的状态标签原语（不单靠颜色，始终带文字说明）。 */
export function StatusBadge({
  children,
  tone = "neutral",
  className,
}: {
  children: ReactNode;
  tone?: SemanticTone;
  className?: string;
}) {
  const classes = ["ui-status-badge", tone !== "neutral" && `tone-${tone}`, className].filter(Boolean).join(" ");
  return <span className={classes}>{children}</span>;
}

/** 可交互筛选/条目标签原语。 */
export function Chip({
  children,
  active,
  onClick,
  onRemove,
  removeLabel = "移除",
  className,
  title,
  disabled,
}: {
  children: ReactNode;
  active?: boolean;
  onClick?: () => void;
  onRemove?: () => void;
  removeLabel?: string;
  className?: string;
  title?: string;
  disabled?: boolean;
}) {
  const classes = ["ui-chip", active && "active", className].filter(Boolean).join(" ");
  if (onClick && !onRemove) {
    return (
      <button type="button" className={classes} onClick={onClick} title={title} disabled={disabled} aria-pressed={active}>
        {children}
      </button>
    );
  }
  return (
    <span className={classes} title={title}>
      {onClick ? (
        <button type="button" className="link-plain ellipsis" onClick={onClick} disabled={disabled}>
          {children}
        </button>
      ) : (
        <span className="ellipsis">{children}</span>
      )}
      {onRemove && (
        <button type="button" className="ui-chip-remove" onClick={onRemove} aria-label={removeLabel} disabled={disabled}>
          <X size={11} />
        </button>
      )}
    </span>
  );
}

/** 设置卡片统一标题行原语（对齐 CliMcpSettingsCard 视觉层次）。 */
export function SettingsSectionHeader({
  icon,
  title,
  description,
  actions,
  className,
}: {
  icon?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  className?: string;
}) {
  return (
    <>
      <div className={className ? `settings-section-header ${className}` : "settings-section-header"}>
        <div className="settings-section-title">
          {icon && <span className="service-icon" aria-hidden>{icon}</span>}
          <h2>{title}</h2>
        </div>
        {actions && <div className="row-actions">{actions}</div>}
      </div>
      {description && <p className="card-note">{description}</p>}
    </>
  );
}

/** 设置卡片加载占位原语。 */
export function SettingsCardSkeleton({ rows = 3 }: { rows?: number }) {
  return (
    <div className="settings-card-skeleton" aria-hidden>
      <Skeleton lines={rows} height={14} />
    </div>
  );
}

export function StatusPill({ status }: { status: JiraStatus }) {
  return <span className={`status status-${status.category}`}>{status.name}</span>;
}

export function Spinner({ label = "加载中…" }: { label?: string }) {
  return (
    <div className="spinner">
      <Loader2 size={15} className="spin" />
      {label}
    </div>
  );
}

/** 加载占位：若干行灰色条，宽度依次变化。 */
export function Skeleton({ lines = 4, height = 14 }: { lines?: number; height?: number }) {
  const widths = ["92%", "78%", "85%", "64%", "88%", "70%"];
  return (
    <div className="skeleton-stack" aria-hidden>
      {Array.from({ length: lines }, (_, i) => (
        <div key={i} className="skeleton" style={{ height, width: widths[i % widths.length] }} />
      ))}
    </div>
  );
}

/** 网络恢复的检测间隔：断网时自动重试，不需要用户反复点。 */
const NETWORK_RETRY_MS = 20_000;

/** 网络不可用期间自动重试：窗口重新获得焦点、系统报告联网，以及每隔一段时间各试一次。 */
export function useNetworkRetry(active: boolean, retry: (() => void) | undefined) {
  const retryRef = useRef(retry);
  retryRef.current = retry;
  useEffect(() => {
    if (!active) return;
    const run = () => retryRef.current?.();
    const onVisible = () => document.visibilityState === "visible" && run();
    const timer = window.setInterval(run, NETWORK_RETRY_MS);
    window.addEventListener("online", run);
    window.addEventListener("focus", run);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("online", run);
      window.removeEventListener("focus", run);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [active]);
}

/**
 * 错误提示。网络不可用时改用不打扰的灰色样式并自动重试（见 useNetworkRetry）；
 * 其他错误（权限、校验、服务器拒绝）保持红色。
 * 注意：仅只读/幂等查询允许传入 onRetry；外部写操作结果不明请使用 ExternalWriteError。
 */
export function ErrorBox({ message, onRetry, compact }: { message: string; onRetry?: () => void; compact?: boolean }) {
  const network = isNetworkError(message);
  const autoRetry = network && Boolean(onRetry);
  useNetworkRetry(autoRetry, onRetry);

  if (network) {
    return (
      <div className={`notice offline${compact ? " small" : ""}`} role="status">
        <WifiOff size={15} />
        <span className="grow">
          {message}
          {autoRetry && <span className="offline-hint">网络恢复后会自动重新加载</span>}
        </span>
        {onRetry && (
          <button type="button" className="btn subtle small-btn" onClick={onRetry}>
            <RotateCw size={13} />
            重试
          </button>
        )}
      </div>
    );
  }

  return (
    <div className={`notice error${compact ? " small" : ""}`} role="alert">
      <AlertCircle size={15} />
      <span className="grow">{message}</span>
      {onRetry && (
        <button type="button" className="btn" onClick={onRetry}>
          <RotateCw size={13} />
          重试
        </button>
      )}
    </div>
  );
}

/**
 * 外部写操作错误提示：
 * - 当 `ambiguous` 为 true（网络中断/超时等结果不明）时，明确提示“写入结果未确认，请先核对目标状态”，
 *   仅提供只读 `onVerify` 核对入口，绝不自动重发写请求。
 */
export function ExternalWriteError({
  message,
  ambiguous,
  onVerify,
  verifyLabel = "核对目标状态",
  compact,
}: {
  message: string;
  ambiguous?: boolean;
  onVerify?: () => void;
  verifyLabel?: string;
  compact?: boolean;
}) {
  if (!ambiguous) return <ErrorBox message={message} compact={compact} />;
  return (
    <div className={`notice warn${compact ? " small" : ""}`} role="alert">
      <AlertTriangle size={15} />
      <span className="grow">
        {message}
        <span className="offline-hint">写入结果未确认，远端可能已保存。请先核对目标状态，避免重复提交。</span>
      </span>
      {onVerify && (
        <button type="button" className="btn small-btn" onClick={onVerify}>
          <RotateCw size={13} />
          {verifyLabel}
        </button>
      )}
    </div>
  );
}

/** 设置行：左侧标题与说明，右侧控件（分段控件、下拉、按钮组或状态标签），与 SwitchRow 视觉对齐。 */
export function SettingsRow({
  title,
  description,
  control,
  align = "center",
  className,
}: {
  title: ReactNode;
  description?: ReactNode;
  control: ReactNode;
  align?: "center" | "top";
  className?: string;
}) {
  const classes = ["settings-row", align === "top" && "align-top", className].filter(Boolean).join(" ");
  return (
    <div className={classes}>
      <div className="settings-row-text">
        <span className="switch-row-title">{title}</span>
        {description && <span className="muted small">{description}</span>}
      </div>
      <div className="settings-row-control">{control}</div>
    </div>
  );
}

/** 可折叠的次级设置区块（如接入代码片段、审计记录、投递日志），默认收起以降低页面视觉噪音。 */
export function SettingsDisclosure({
  icon,
  title,
  description,
  badge,
  actions,
  defaultOpen = false,
  open,
  onOpenChange,
  children,
  className,
}: {
  icon?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  badge?: ReactNode;
  actions?: ReactNode;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (next: boolean) => void;
  children: ReactNode;
  className?: string;
}) {
  const [innerOpen, setInnerOpen] = useState(defaultOpen);
  const bodyId = useId();
  const isControlled = open !== undefined;
  const isOpen = isControlled ? open : innerOpen;
  const toggle = () => {
    const next = !isOpen;
    if (!isControlled) setInnerOpen(next);
    onOpenChange?.(next);
  };
  return (
    <div className={className ? `settings-disclosure ${className}` : "settings-disclosure"}>
      <div className="settings-disclosure-head">
        <button
          type="button"
          className="settings-disclosure-trigger"
          aria-expanded={isOpen}
          aria-controls={bodyId}
          onClick={toggle}
        >
          <ChevronRight size={14} className={`settings-disclosure-chevron${isOpen ? " open" : ""}`} aria-hidden />
          <span className="settings-disclosure-meta">
            <span className="settings-disclosure-title">
              {icon && <span className="settings-disclosure-icon" aria-hidden>{icon}</span>}
              <span>{title}</span>
              {badge}
            </span>
            {description && <span className="muted small">{description}</span>}
          </span>
        </button>
        {actions && <div className="row-actions">{actions}</div>}
      </div>
      {isOpen && (
        <div id={bodyId} className="settings-disclosure-body">
          {children}
        </div>
      )}
    </div>
  );
}

/** 设置行：左侧标题与说明，右侧开关。用于“立即生效”的布尔设置；表单和列表中的多选仍用复选框。 */
export function SwitchRow({ title, description, checked, disabled, onChange }: { title: ReactNode; description?: ReactNode; checked: boolean; disabled?: boolean; onChange: (checked: boolean) => void }) {
  return (
    <label className={`switch-row${disabled ? " disabled" : ""}`}>
      <span className="switch-row-text">
        <span className="switch-row-title">{title}</span>
        {description && <span className="muted small">{description}</span>}
      </span>
      <input type="checkbox" role="switch" className="switch" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
    </label>
  );
}

/** 只读的命令或配置片段：等宽字体、保留换行，右上角复制。 */
export function CodeSnippet({ label, code }: { label?: string; code: string }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<number | null>(null);
  useEffect(() => () => {
    if (timer.current) window.clearTimeout(timer.current);
  }, []);
  const copy = async () => {
    try {
      await copyText(code);
      setCopied(true);
      if (timer.current) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setCopied(false), 1600);
    } catch (err) {
      toast(`复制失败：${errorMessage(err)}`, true);
    }
  };
  return (
    <div className="code-snippet">
      {label && <div className="code-snippet-label">{label}</div>}
      <pre>
        <code>{code}</code>
      </pre>
      <button type="button" className="code-snippet-copy" onClick={() => void copy()} title={copied ? "已复制" : "复制"} aria-label={copied ? "已复制" : "复制"}>
        {copied ? <Check size={13} /> : <Copy size={13} />}
      </button>
    </div>
  );
}

/** 某个系统尚未配置时的占位提示。 */
export function NotConfigured({ label, onOpenSettings }: { label: string; onOpenSettings: () => void }) {
  return (
    <div className="empty">
      <PlugZap size={28} />
      <p>尚未配置 {label}</p>
      <button type="button" className="btn primary" onClick={onOpenSettings}>
        前往设置
      </button>
    </div>
  );
}

const MODAL_INITIAL_FOCUS =
  ".modal-body input:not([disabled]):not([type='hidden']), .modal-body select:not([disabled]), .modal-body textarea:not([disabled]), .modal-body [contenteditable]:not([contenteditable='false'])";

/** `wide` 用于字段较多的表单；`dirty` 或 `busy` 时防误关，并在关闭后归还触发焦点。 */
export function Modal(props: {
  title: string;
  children: ReactNode;
  onClose: () => void;
  notice?: ReactNode;
  footer?: ReactNode;
  wide?: boolean;
  dirty?: boolean;
  busy?: boolean;
  className?: string;
  icon?: ReactNode;
}) {
  const { title, children, onClose, notice, footer, wide, dirty, busy, className, icon } = props;
  const ref = useRef<HTMLDivElement>(null);
  const [confirmDiscard, setConfirmDiscard] = useState(false);

  useEffect(() => {
    if (!dirty) setConfirmDiscard(false);
  }, [dirty]);

  const requestClose = () => {
    if (busy) return;
    if (dirty) {
      setConfirmDiscard(true);
      return;
    }
    onClose();
  };

  const { onKeyDown } = useOverlayFocus({
    containerRef: ref,
    initialFocusSelector: MODAL_INITIAL_FOCUS,
    trapFocus: true,
    isModal: true,
    restoreFocus: true,
    onEscape: () => {
      if (busy) return;
      if (confirmDiscard) {
        setConfirmDiscard(false);
        return;
      }
      if (!dirty) onClose();
    },
  });

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && !dirty && !busy && onClose()}>
      <div
        ref={ref}
        tabIndex={-1}
        className={`modal${wide ? " wide" : ""}${className ? ` ${className}` : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        aria-busy={busy || undefined}
        onKeyDown={onKeyDown}
      >
        <header className="modal-header">
          <h2>{icon && <span className="modal-title-icon" aria-hidden>{icon}</span>}{title}</h2>
          <button type="button" className="btn subtle icon" onClick={requestClose} disabled={busy} aria-label="关闭">
            <X size={16} />
          </button>
        </header>
        {confirmDiscard && (
          <div className="modal-notice" role="alert">
            <div className="notice warn small">
              <AlertTriangle size={14} />
              <span className="grow">有未保存的修改，关闭后将丢失当前输入。</span>
              <button type="button" className="btn subtle small-btn" onClick={() => setConfirmDiscard(false)}>
                继续编辑
              </button>
              <button type="button" className="btn danger small-btn" onClick={onClose}>
                放弃并关闭
              </button>
            </div>
          </div>
        )}
        {notice && <div className="modal-notice" role="alert">{notice}</div>}
        <div className="modal-body">{children}</div>
        {footer && <footer className="modal-footer">{footer}</footer>}
      </div>
    </div>
  );
}
