import { PageHeader } from "../../components/PageHeader";
import { useToday } from "../../lib/clock";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ExternalLink } from "lucide-react";
import { api, errorMessage, type BucketCount, type IssueSummary, type JiraPersonalStats } from "../../api";
import { ErrorBox, NotConfigured, Skeleton, SysImg } from "../../components/common";
import { useMenus } from "../../components/MenuHost";
import { parseTime } from "../../lib/format";
import { addDays, dayString, today } from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { jqlString, MY_UNRESOLVED_JQL, projectKeyOf } from "./jql";

type PeriodId = "thisWeek" | "lastWeek" | "thisMonth" | "lastMonth" | "last90" | "thisYear";

const PERIODS: { id: PeriodId; label: string }[] = [
  { id: "thisWeek", label: "本周" },
  { id: "lastWeek", label: "上周" },
  { id: "thisMonth", label: "本月" },
  { id: "lastMonth", label: "上月" },
  { id: "last90", label: "近 90 天" },
  { id: "thisYear", label: "今年" },
];

/** 时间段的起止日期（含两端，仅在后端返回前用于页眉预览）。 */
function rangeOf(id: PeriodId): { from: string; to: string } {
  const t = today();
  const now = new Date();
  const monday = addDays(t, -((now.getDay() + 6) % 7));
  const firstOfMonth = dayString(new Date(now.getFullYear(), now.getMonth(), 1));
  switch (id) {
    case "thisWeek":
      return { from: monday, to: t };
    case "lastWeek":
      return { from: addDays(monday, -7), to: addDays(monday, -1) };
    case "thisMonth":
      return { from: firstOfMonth, to: t };
    case "lastMonth":
      return { from: dayString(new Date(now.getFullYear(), now.getMonth() - 1, 1)), to: addDays(firstOfMonth, -1) };
    case "last90":
      return { from: addDays(t, -89), to: t };
    case "thisYear":
      return { from: `${now.getFullYear()}-01-01`, to: t };
  }
}

function queries(from: string, to: string) {
  const end = addDays(to, 1);
  const during = `DURING ("${from}", "${end}")`;
  const handledClause = `status changed by currentUser() ${during}`;
  return {
    handledClause,
    handled: `${handledClause} ORDER BY updated DESC`,
    resolved: `resolved >= "${from}" AND resolved < "${end}" AND (assignee = currentUser() OR status changed by currentUser() ${during}) ORDER BY resolved DESC`,
    assigned: `assignee changed to currentUser() ${during}`,
  };
}

/** 个人统计：一段时间内处理、解决的问题，处理时长，按项目、模块、类型的分布。 */
export function StatsPage() {
  const { isReady } = useSettings();
  const { navigate } = useNav();
  const [period, setPeriod] = useState<PeriodId>("thisMonth");
  const [stats, setStats] = useState<JiraPersonalStats | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // 跨天后“本周”“本月”等时间段随之变化，重新统计
  const day = useToday();
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const previewRange = useMemo(() => rangeOf(period), [period, day]);
  const activeRange = useMemo(
    () => (stats && stats.period === period ? { from: stats.from, to: stats.to } : stats ? { from: stats.from, to: stats.to } : previewRange),
    [stats, period, previewRange],
  );
  const headerRange = stats?.period === period ? { from: stats.from, to: stats.to } : previewRange;
  const q = useMemo(() => queries(activeRange.from, activeRange.to), [activeRange]);

  const [reloadSeq, setReloadSeq] = useState(0);

  useEffect(() => {
    if (!isReady("jira")) return;
    let alive = true;
    setLoading(true);
    setError(null);
    api.jiraPersonalStats(period, true).then(
      (res) => {
        if (!alive) return;
        setStats(res);
        setLoading(false);
      },
      (e) => {
        if (!alive) return;
        setError(errorMessage(e));
        setLoading(false);
      },
    );
    return () => {
      alive = false;
    };
  }, [period, isReady, day, reloadSeq]);

  if (!isReady("jira")) {
    return (
      <section className="page">
        <NotConfigured label="Jira" onOpenSettings={() => navigate({ page: "settings", anchor: "jira" })} />
      </section>
    );
  }

  return (
    <section className="page stats-page">
      <PageHeader title="统计" description="处理过：你修改过状态的问题；解决：这段时间内解决、经办人是你或由你流转的问题；解决用时：从创建到解决" />
      <div className="page-filter-row">
        <div className="segmented" role="tablist" aria-label="统计周期">
          {PERIODS.map((p) => (
            <button type="button" role="tab" aria-selected={period === p.id} key={p.id} className={period === p.id ? "active" : ""} onClick={() => setPeriod(p.id)}>
              {p.label}
            </button>
          ))}
        </div>
        <span className="muted small">
          {headerRange.from} 至 {headerRange.to}
        </span>
      </div>
      {error && <ErrorBox message={error} onRetry={() => setReloadSeq((n) => n + 1)} />}
      {!stats && !error && <Skeleton lines={8} height={18} />}
      {stats && <StatsBody stats={stats} range={activeRange} queries={q} loading={loading} />}
    </section>
  );
}

const DAY_MS = 86400000;

function formatDays(days: number): string {
  if (days < 1) return `${Math.max(1, Math.round(days * 24))} 小时`;
  return `${days < 10 ? days.toFixed(1) : Math.round(days)} 天`;
}

function formatHours(seconds: number): string {
  const hours = seconds / 3600;
  return hours < 10 ? `${Number(hours.toFixed(1))}h` : `${Math.round(hours)}h`;
}

function StatsBody({ stats, range, queries: q, loading }: { stats: JiraPersonalStats; range: { from: string; to: string }; queries: ReturnType<typeof queries>; loading: boolean }) {
  const { navigate } = useNav();
  const menus = useMenus();
  const resolved = stats.resolvedIssues ?? [];
  const handled = stats.handledIssues ?? [];
  const durationCount = useMemo(
    () =>
      resolved.filter((i) => {
        const at = i.extra?.resolutiondate;
        return Boolean(at && parseTime(at).getTime() >= parseTime(i.created).getTime());
      }).length,
    [resolved],
  );
  const medianDays = stats.medianResolutionDays;
  const buckets = useMemo(() => bucketize(resolved, range.from, range.to), [resolved, range]);
  const projectKeys = useMemo(() => {
    const map = new Map<string, string>();
    for (const issue of handled) {
      if (!map.has(issue.project.name)) map.set(issue.project.name, projectKeyOf(issue.key));
    }
    return map;
  }, [handled]);
  const open = (jql: string) => navigate({ page: "jira", jql });

  return (
    <div className={`stats-body${loading ? " refreshing" : ""}`} aria-busy={loading || undefined}>
      <div className="kpi-row">
        <Kpi label="处理过的问题" value={stats.handledTotal} onClick={() => open(q.handled)} />
        <Kpi label="解决的问题" value={stats.resolvedTotal} onClick={() => open(q.resolved)} />
        <Kpi label="新分配给我" value={stats.assignedTotal} onClick={() => open(q.assigned)} />
        <Kpi label="当前未解决" value={stats.unresolvedTotal} onClick={() => open(MY_UNRESOLVED_JQL)} />
        <Kpi label="解决用时（中位数）" value={medianDays === null ? "—" : formatDays(medianDays)} hint={durationCount > 0 ? `共 ${durationCount} 个问题` : undefined} />
        <Kpi label="登记工时" value={stats.worklogSeconds === null ? "—" : formatHours(stats.worklogSeconds)} hint={stats.worklogSeconds === 0 ? "这段时间没有登记" : undefined} />
      </div>

      <div className="card">
        <div className="card-title">
          <h2>解决的问题 · 按{buckets.unit}</h2>
        </div>
        {resolved.length === 0 ? <p className="muted">这段时间没有解决的问题</p> : <ColumnChart buckets={buckets.items} />}
      </div>

      <div className="stats-grid">
        <Breakdown
          title="按项目"
          buckets={stats.byProject}
          onSelect={(name, isOther, topNames) => {
            if (isOther) {
              const excluded = topNames.map((n) => jqlString(projectKeys.get(n) ?? n)).join(", ");
              open(`project not in (${excluded}) AND ${q.handledClause} ORDER BY updated DESC`);
            } else {
              open(`project = ${jqlString(projectKeys.get(name) ?? name)} AND ${q.handledClause} ORDER BY updated DESC`);
            }
          }}
        />
        <Breakdown
          title="按模块"
          buckets={stats.byComponent}
          onSelect={(name, isOther) => {
            if (isOther) {
              open(q.handled);
            } else if (name === "未设置模块") {
              open(`component is EMPTY AND ${q.handledClause} ORDER BY updated DESC`);
            } else {
              open(`component = ${jqlString(name)} AND ${q.handledClause} ORDER BY updated DESC`);
            }
          }}
        />
        <Breakdown
          title="按问题类型"
          buckets={stats.byType}
          onSelect={(name, isOther, topNames) => {
            if (isOther) {
              const excluded = topNames.map(jqlString).join(", ");
              open(`issuetype not in (${excluded}) AND ${q.handledClause} ORDER BY updated DESC`);
            } else {
              open(`issuetype = ${jqlString(name)} AND ${q.handledClause} ORDER BY updated DESC`);
            }
          }}
        />
      </div>

      <div className="card">
        <div className="card-title">
          <h2>解决的问题 {stats.resolvedTotal > resolved.length && <span className="muted small">（显示前 {resolved.length} 个）</span>}</h2>
          <button className="btn subtle" onClick={() => open(q.resolved)}>
            在列表中查看 <ExternalLink size={13} />
          </button>
        </div>
        <table className="stats-table">
          <thead>
            <tr>
              <th>问题</th>
              <th>项目</th>
              <th className="num">解决时间</th>
              <th className="num">解决用时</th>
            </tr>
          </thead>
          <tbody>
            {resolved.slice(0, 200).map((i) => {
              const at = i.extra?.resolutiondate;
              const days = at ? (parseTime(at).getTime() - parseTime(i.created).getTime()) / DAY_MS : null;
              return (
                <tr
                  key={i.key}
                  className={menus.target === i.key ? "menu-target" : undefined}
                  tabIndex={0}
                  role="button"
                  aria-label={`打开 ${i.key} ${i.summary}`}
                  onClick={() => navigate({ page: "jira", issueKey: i.key })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      navigate({ page: "jira", issueKey: i.key });
                    }
                  }}
                  onContextMenu={(e) => menus.open(e, menus.issue(i), i.key)}
                >
                  <td>
                    <span className="stats-issue">
                      <SysImg service="jira" src={i.issueType.iconUrl} className="icon16" />
                      <span className="issue-key nowrap">{i.key}</span>
                      <span className="ellipsis">{i.summary}</span>
                    </span>
                  </td>
                  <td className="muted ellipsis">{i.project.name}</td>
                  <td className="num muted">{at ? at.slice(0, 10) : "—"}</td>
                  <td className="num">{days === null ? "—" : formatDays(days)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function Kpi({ label, value, hint, onClick }: { label: string; value: number | string; hint?: string; onClick?: () => void }) {
  const body = (
    <>
      <span className="kpi-label">{label}</span>
      <span className="kpi-value">{value}</span>
      {hint && <span className="muted small">{hint}</span>}
    </>
  );
  return onClick ? (
    <button className="kpi" onClick={onClick} title="在问题列表中查看">
      {body}
    </button>
  ) : (
    <div className="kpi">{body}</div>
  );
}

// ---------- 按时间分桶 ----------

interface Bucket {
  label: string;
  /** 悬停时显示的完整范围 */
  title: string;
  count: number;
}

/** 按本地时区解析 YYYY-MM-DD（new Date("YYYY-MM-DD") 会按 UTC 解析）。 */
function localDate(day: string): Date {
  const [y, m, d] = day.split("-").map(Number);
  return new Date(y, m - 1, d);
}

/** 31 天以内按天，半年以内按周，更长按月。 */
function bucketize(issues: IssueSummary[], from: string, to: string): { unit: string; items: Bucket[] } {
  const span = Math.round((localDate(to).getTime() - localDate(from).getTime()) / DAY_MS) + 1;
  const unit = span <= 31 ? "天" : span <= 190 ? "周" : "月";
  const keyOf = (day: string): string => {
    if (unit === "天") return day;
    if (unit === "月") return day.slice(0, 7);
    return addDays(day, -((localDate(day).getDay() + 6) % 7));
  };
  const items: Bucket[] = [];
  const index = new Map<string, Bucket>();
  for (let day = from; day <= to; day = addDays(day, 1)) {
    const key = keyOf(day);
    if (index.has(key)) continue;
    const [y, m, d] = key.split("-");
    const bucket: Bucket =
      unit === "月" ? { label: `${Number(m)}月`, title: `${y}年${Number(m)}月`, count: 0 } : unit === "周" ? { label: `${Number(m)}/${Number(d)}`, title: `${key} 起的一周`, count: 0 } : { label: `${Number(d)}`, title: key, count: 0 };
    index.set(key, bucket);
    items.push(bucket);
  }
  for (const issue of issues) {
    const at = issue.extra?.resolutiondate;
    if (!at) continue;
    const bucket = index.get(keyOf(dayString(parseTime(at))));
    if (bucket) bucket.count++;
  }
  return { unit, items };
}

/** 刻度：取 1、2、5 × 10ⁿ 中不小于最大值的整齐数。 */
function niceMax(value: number): number {
  if (value <= 4) return Math.max(1, value);
  const step = 10 ** Math.floor(Math.log10(value));
  return [1, 2, 5, 10].map((m) => m * step).find((n) => n >= value) ?? value;
}

/** 单一系列的柱状图：柱宽不超过 24px，顶部 4px 圆角，悬停显示数值，只在最高的柱子上标数值。 */
function ColumnChart({ buckets }: { buckets: Bucket[] }) {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(600);
  const [hover, setHover] = useState<number | null>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setWidth(el.clientWidth));
    observer.observe(el);
    setWidth(el.clientWidth);
    return () => observer.disconnect();
  }, []);

  const height = 200;
  const pad = { top: 20, right: 8, bottom: 24, left: 32 };
  const plotW = Math.max(1, width - pad.left - pad.right);
  const plotH = height - pad.top - pad.bottom;
  const max = niceMax(Math.max(...buckets.map((b) => b.count)));
  const ticks = max <= 4 ? Array.from({ length: max + 1 }, (_, i) => i) : [0, max / 2, max];
  const band = plotW / buckets.length;
  const barW = Math.min(24, Math.max(2, band * 0.6));
  const peak = buckets.reduce((best, b, i) => (b.count > buckets[best].count ? i : best), 0);
  // x 轴标签太密时隔几个显示一个
  const labelEvery = Math.ceil(buckets.length / Math.max(1, Math.floor(plotW / 36)));
  const y = (v: number) => pad.top + plotH - (v / max) * plotH;

  return (
    <div className="column-chart" ref={ref}>
      <svg width={width} height={height} role="img" aria-label="解决的问题数量">
        {ticks.map((t) => (
          <g key={t}>
            <line x1={pad.left} x2={width - pad.right} y1={y(t)} y2={y(t)} className="chart-grid" />
            <text x={pad.left - 8} y={y(t)} className="chart-tick" textAnchor="end" dominantBaseline="middle">
              {t}
            </text>
          </g>
        ))}
        {buckets.map((b, i) => {
          const x = pad.left + band * i + (band - barW) / 2;
          const h = (b.count / max) * plotH;
          const top = pad.top + plotH - h;
          const r = Math.min(4, h, barW / 2);
          return (
            <g
              key={b.title}
              tabIndex={0}
              role="img"
              aria-label={`${b.title}：解决 ${b.count} 个问题`}
              onPointerEnter={() => setHover(i)}
              onPointerLeave={() => setHover((v) => (v === i ? null : v))}
              onFocus={() => setHover(i)}
              onBlur={() => setHover((v) => (v === i ? null : v))}
            >
              {/* 命中区域为整个分段，比柱子本身大 */}
              <rect x={pad.left + band * i} y={pad.top} width={band} height={plotH} fill="transparent" />
              {h > 0 && <path d={`M${x},${pad.top + plotH} V${top + r} Q${x},${top} ${x + r},${top} H${x + barW - r} Q${x + barW},${top} ${x + barW},${top + r} V${pad.top + plotH} Z`} className={`chart-bar${hover === i ? " hover" : ""}`} />}
              {i === peak && b.count > 0 && (
                <text x={x + barW / 2} y={top - 6} className="chart-value" textAnchor="middle">
                  {b.count}
                </text>
              )}
              {i % labelEvery === 0 && (
                <text x={x + barW / 2} y={height - 6} className="chart-tick" textAnchor="middle">
                  {b.label}
                </text>
              )}
            </g>
          );
        })}
      </svg>
      {hover !== null && (
        <div className="chart-tooltip" style={{ left: Math.min(width - 140, Math.max(0, pad.left + band * hover + band / 2 - 60)), top: 0 }}>
          <strong>{buckets[hover].count} 个</strong>
          <span className="muted small">{buckets[hover].title}</span>
        </div>
      )}
    </div>
  );
}

/** 分布：横向条形，最多 8 项，其余合并为“其他”；点击单行可在问题列表中下钻查看。 */
function Breakdown({
  title,
  buckets,
  onSelect,
}: {
  title: string;
  buckets: BucketCount[];
  onSelect?: (name: string, isOther: boolean, topNames: string[]) => void;
}) {
  const { rows, topNames } = useMemo(() => {
    const sorted = [...buckets].sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
    if (sorted.length <= 8) {
      return {
        rows: sorted.map((b) => ({ name: b.name, count: b.count, isOther: false })),
        topNames: sorted.map((b) => b.name),
      };
    }
    const top = sorted.slice(0, 7);
    const rest = sorted.slice(7).reduce((n, b) => n + b.count, 0);
    return {
      rows: [
        ...top.map((b) => ({ name: b.name, count: b.count, isOther: false })),
        { name: `其他 ${sorted.length - 7} 项`, count: rest, isOther: true },
      ],
      topNames: top.map((b) => b.name),
    };
  }, [buckets]);
  const max = Math.max(1, ...rows.map((r) => r.count));
  return (
    <div className="card breakdown">
      <h2>{title}</h2>
      {rows.length === 0 && <p className="muted small">没有数据</p>}
      <ul>
        {rows.map(({ name, count, isOther }) => (
          <li
            key={name}
            title={onSelect ? `${name}：${count} 个（点击在问题列表中查看）` : `${name}：${count} 个`}
            style={onSelect ? { cursor: "pointer" } : undefined}
            role={onSelect ? "button" : undefined}
            tabIndex={onSelect ? 0 : undefined}
            onClick={onSelect ? () => onSelect(name, isOther, topNames) : undefined}
            onKeyDown={
              onSelect
                ? (e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onSelect(name, isOther, topNames);
                    }
                  }
                : undefined
            }
          >
            <span className="ellipsis breakdown-name">{name}</span>
            <span className="breakdown-track">
              <span className="breakdown-bar" style={{ width: `${(count / max) * 100}%` }} />
            </span>
            <span className="breakdown-count">{count}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
