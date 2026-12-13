// seq 是全局游标。同一任务的相邻两条记录不一定连续。
export function createEventReader<T extends { seq: number }>(
  read: (after: number, limit: number) => Promise<T[]>,
  append: (items: T[]) => void,
  size = 500,
) {
  let cursor = 0;
  let closed = false;
  let requested = false;
  let active: Promise<void> | undefined;
  async function drain() {
    while (requested && !closed) {
      requested = false;
      const page = await read(cursor, size);
      if (closed) return;
      let last = cursor;
      const fresh = page.filter(item => {
        if (item.seq <= last) return false;
        last = item.seq;
        return true;
      });
      if (fresh.length) {
        append(fresh);
        cursor = fresh[fresh.length - 1].seq;
        if (page.length === size) requested = true;
      }
    }
  }
  return {
    refresh() {
      requested = true;
      active ??= drain().finally(() => { active = undefined; });
      return active;
    },
    close() { closed = true; },
  };
}

export function mergeIssuePage<T extends { key: string }>(current: T[], page: T[]) {
  const keys = new Set(current.map(item => item.key));
  const merged = current.slice();
  for (const item of page) {
    if (keys.has(item.key)) continue;
    keys.add(item.key);
    merged.push(item);
  }
  return merged;
}
