type Versioned = { id: string; updatedAt: number };

// 全量请求决定哪些文档存在。请求期间的本地保存只更新仍在列表中的行。
export function createSummaryRefresh<T extends Versioned>() {
  let active: Map<string, T> | undefined;
  return {
    remember(item: T) {
      const previous = active?.get(item.id);
      if (!previous || previous.updatedAt <= item.updatedAt) active?.set(item.id, item);
    },
    begin() {
      const edits = new Map<string, T>();
      active = edits;
      return {
        finish(rows: T[], compare: (a: T, b: T) => number) {
          if (active !== edits) return;
          active = undefined;
          if (!edits.size) return rows;
          return rows.map(row => {
            const edit = edits.get(row.id);
            return edit && edit.updatedAt >= row.updatedAt ? edit : row;
          }).sort(compare);
        },
        fail() {
          if (active !== edits) return false;
          active = undefined;
          return true;
        },
      };
    },
  };
}
