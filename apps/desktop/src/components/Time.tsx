import { useMinute } from "../lib/clock";
import { formatTime } from "../lib/format";

/**
 * 相对时间（“x 分钟前”“今天 10:30”“12-08 16:30”），每分钟自动更新。
 * `value` 可以是三个系统返回的时间字符串，也可以是毫秒时间戳。
 */
export function Time({ value }: { value: string | number | null | undefined }) {
  useMinute();
  return <>{formatTime(typeof value === "number" ? new Date(value).toISOString() : value)}</>;
}
