import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Check, ChevronDown, Loader2, RefreshCw } from "lucide-react";
import {
  api,
  errorMessage,
  type ProviderModelCatalog,
  type ProviderModelsInput,
} from "../../api";
import {
  filterModelOptions,
  formatEffortLabel,
  resolveEffortOptions,
} from "./modelOptions";

export interface CatalogState {
  catalog: ProviderModelCatalog | null;
  loading: boolean;
  error: string | null;
  refresh: () => Promise<void>;
}

/** 按需加载单个 Profile 或 Provider 的可用模型与思考深度目录，自动复用后端本机缓存。 */
export function useProviderModelCatalog(
  input: ProviderModelsInput | null,
  enabled = true,
): CatalogState {
  const [catalog, setCatalog] = useState<ProviderModelCatalog | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);

  const profileId = input?.profileId ?? null;
  const providerType = input?.providerType ?? null;
  const executablePath = input?.executablePath ?? null;
  const apiKey = input?.apiKey ?? null;

  const fetchCatalog = useCallback(
    async (refresh: boolean) => {
      if (!enabled || (!profileId && !providerType)) {
        setCatalog(null);
        setError(null);
        setLoading(false);
        return;
      }
      const reqSeq = ++seqRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = await api.agentProviderModels({
          profileId,
          providerType,
          executablePath,
          apiKey,
          refresh,
        });
        if (seqRef.current !== reqSeq) return;
        setCatalog(res);
      } catch (e) {
        if (seqRef.current !== reqSeq) return;
        setError(errorMessage(e));
      } finally {
        if (seqRef.current === reqSeq) setLoading(false);
      }
    },
    [enabled, profileId, providerType, executablePath, apiKey],
  );

  // 自动拉取（命中本机缓存时毫秒返回；仅在 Profile/Provider/路径切换时触发，apiKey 改动由用户点刷新触发以免每次击键都启动探测）。
  useEffect(() => {
    if (!enabled || (!profileId && !providerType)) {
      setCatalog(null);
      setError(null);
      setLoading(false);
      return;
    }
    const reqSeq = ++seqRef.current;
    setLoading(true);
    setError(null);
    void api
      .agentProviderModels({
        profileId,
        providerType,
        executablePath,
        refresh: false,
      })
      .then(
        (res) => {
          if (seqRef.current !== reqSeq) return;
          setCatalog(res);
          setLoading(false);
        },
        (e) => {
          if (seqRef.current !== reqSeq) return;
          setError(errorMessage(e));
          setLoading(false);
        },
      );
  }, [enabled, profileId, providerType, executablePath]);

  const refresh = useCallback(() => fetchCatalog(true), [fetchCatalog]);
  return { catalog, loading, error, refresh };
}

interface ModelComboboxProps {
  value: string;
  onChange: (value: string) => void;
  catalog: ProviderModelCatalog | null;
  loading: boolean;
  error?: string | null;
  onRefresh?: () => void;
  emptyOptionLabel?: string;
  placeholder?: string;
  disabled?: boolean;
  compact?: boolean;
  ariaLabel?: string;
}

type ComboItem =
  | { kind: "empty"; value: ""; label: string }
  | {
      kind: "model";
      value: string;
      label: string;
      group?: string | null;
      description?: string | null;
      isDefault: boolean;
    }
  | { kind: "custom"; value: string; label: string };

/** 可下拉选择、可搜索过滤、且支持直接输入自定义模型 ID 的 Combobox。 */
export function ModelCombobox({
  value,
  onChange,
  catalog,
  loading,
  error,
  onRefresh,
  emptyOptionLabel = "跟随默认（留空）",
  placeholder = "选择或输入模型标识",
  disabled = false,
  compact = false,
  ariaLabel = "选择或输入模型",
}: ModelComboboxProps) {
  const rootRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [filterQuery, setFilterQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onMouseDown);
    return () => document.removeEventListener("mousedown", onMouseDown);
  }, [open]);

  const models = catalog?.models ?? [];
  const filtered = filterModelOptions(models, open ? filterQuery : "");
  const trimmedValue = value.trim();
  const hasExactMatch =
    !trimmedValue ||
    models.some((m) => m.id.toLowerCase() === trimmedValue.toLowerCase());

  const items: ComboItem[] = [
    { kind: "empty", value: "", label: emptyOptionLabel },
    ...filtered.map((m) => ({
      kind: "model" as const,
      value: m.id,
      label: m.label,
      group: m.group,
      description: m.description,
      isDefault: m.isDefault,
    })),
    ...(trimmedValue && !hasExactMatch
      ? [{ kind: "custom" as const, value: trimmedValue, label: `使用自定义模型「${trimmedValue}」` }]
      : []),
  ];

  const safeActive = items.length ? Math.min(activeIndex, items.length - 1) : 0;

  const commit = (next: string) => {
    onChange(next);
    setFilterQuery("");
    setOpen(false);
    inputRef.current?.focus();
  };

  return (
    <div
      className={`model-combo${compact ? " compact" : ""}`}
      ref={rootRef}
      onKeyDown={(e) => {
        if (e.key === "Escape" && open && !e.nativeEvent.isComposing) {
          e.preventDefault();
          e.stopPropagation();
          setOpen(false);
          setFilterQuery("");
          inputRef.current?.focus();
        }
      }}
    >
      <div className="model-combo-row">
        <input
          ref={inputRef}
          type="text"
          role="combobox"
          aria-label={ariaLabel}
          aria-expanded={open}
          aria-controls={listId}
          aria-activedescendant={open && items[safeActive] ? `${listId}-${safeActive}` : undefined}
          disabled={disabled}
          value={value}
          placeholder={placeholder}
          onFocus={() => {
            setFilterQuery("");
            setActiveIndex(0);
          }}
          onClick={() => {
            if (!disabled) {
              setFilterQuery("");
              setOpen(true);
            }
          }}
          onChange={(e) => {
            const next = e.target.value;
            onChange(next);
            setFilterQuery(next);
            setActiveIndex(0);
            if (!open) setOpen(true);
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if (e.key === "ArrowDown") {
              e.preventDefault();
              if (!open) {
                setOpen(true);
                setActiveIndex(0);
              } else if (items.length) {
                const next = (safeActive + 1) % items.length;
                setActiveIndex(next);
                document.getElementById(`${listId}-${next}`)?.scrollIntoView({ block: "nearest" });
              }
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              if (!open) {
                setOpen(true);
                setActiveIndex(Math.max(0, items.length - 1));
              } else if (items.length) {
                const next = (safeActive - 1 + items.length) % items.length;
                setActiveIndex(next);
                document.getElementById(`${listId}-${next}`)?.scrollIntoView({ block: "nearest" });
              }
            } else if (e.key === "Enter" && open) {
              e.preventDefault();
              if (items[safeActive]) commit(items[safeActive].value);
            }
          }}
        />
        <button
          type="button"
          className="btn subtle icon model-combo-btn"
          disabled={disabled}
          aria-label="展开可用模型列表"
          title="展开可用模型列表"
          onClick={() => {
            setFilterQuery("");
            setOpen((prev) => !prev);
            inputRef.current?.focus();
          }}
        >
          <ChevronDown size={13} />
        </button>
        {onRefresh && (
          <button
            type="button"
            className="btn subtle icon model-combo-btn"
            disabled={disabled || loading}
            aria-label="刷新可用模型列表"
            title="刷新可用模型列表"
            onClick={() => onRefresh()}
          >
            {loading ? <Loader2 size={13} className="spin" /> : <RefreshCw size={13} />}
          </button>
        )}
      </div>

      {open && (
        <ul id={listId} className="model-combo-popover" role="listbox" aria-label={ariaLabel}>
          {loading && models.length === 0 && (
            <li className="model-combo-hint muted small" role="presentation">
              正在探测可用模型…
            </li>
          )}
          {items.map((item, idx) => {
            const selected = item.value === value.trim();
            return (
              <li key={`${item.kind}-${item.value || "empty"}`} role="presentation">
                <button
                  id={`${listId}-${idx}`}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  className={`model-combo-option${idx === safeActive ? " active" : ""}${selected ? " selected" : ""}`}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => commit(item.value)}
                >
                  <span className="model-combo-option-main">
                    <span className="model-combo-option-title">
                      <span className="ellipsis">{item.label}</span>
                      {item.kind === "model" && item.label !== item.value && (
                        <code className="muted small">{item.value}</code>
                      )}
                      {item.kind === "model" && item.isDefault && (
                        <span className="pill small">默认</span>
                      )}
                      {item.kind === "model" && item.group && (
                        <span className="muted small">· {item.group}</span>
                      )}
                    </span>
                    {item.kind === "model" && item.description && (
                      <span className="muted small model-combo-option-desc ellipsis">
                        {item.description}
                      </span>
                    )}
                  </span>
                  {selected && <Check size={13} className="model-combo-check" />}
                </button>
              </li>
            );
          })}
          {!loading && models.length === 0 && (
            <li className="model-combo-hint muted small" role="presentation">
              {error || catalog?.message || "未获取到候选列表，可直接输入模型名称。"}
            </li>
          )}
        </ul>
      )}

      {!compact && (
        <div className="model-combo-meta small">
          {error ? (
            <span className="warn-text">{error}</span>
          ) : loading ? (
            <span className="muted">正在探测可用模型列表…</span>
          ) : catalog && catalog.models.length > 0 ? (
            <span className="muted">
              {catalog.source === "dynamic"
                ? `已探测 ${catalog.models.length} 个可用模型`
                : `已加载 ${catalog.models.length} 个常用预设`}
              {catalog.currentModel ? ` · 当前默认 ${catalog.currentModel}` : ""}
              {catalog.source === "preset" ? "（支持手填完整模型 ID）" : ""}
            </span>
          ) : catalog?.message ? (
            <span className="muted">{catalog.message}</span>
          ) : null}
        </div>
      )}
    </div>
  );
}

interface ReasoningEffortSelectProps {
  value: string;
  onChange: (value: string) => void;
  catalog: ProviderModelCatalog | null;
  selectedModel?: string | null;
  emptyOptionLabel?: string;
  disabled?: boolean;
  ariaLabel?: string;
}

/** 思考深度下拉选择（优先跟随所选模型或 ACP Agent 实际支持的档位，兜底通用标准档位）。 */
export function ReasoningEffortSelect({
  value,
  onChange,
  catalog,
  selectedModel,
  emptyOptionLabel = "跟随默认",
  disabled = false,
  ariaLabel = "思考深度",
}: ReasoningEffortSelectProps) {
  const options = resolveEffortOptions(catalog, selectedModel, value);
  return (
    <select
      aria-label={ariaLabel}
      disabled={disabled}
      value={value}
      onChange={(e) => onChange(e.target.value)}
    >
      <option value="">{emptyOptionLabel}</option>
      {options.map((opt) => (
        <option key={opt.value} value={opt.value} title={opt.description ?? undefined}>
          {opt.label || formatEffortLabel(opt.value)}
        </option>
      ))}
    </select>
  );
}
