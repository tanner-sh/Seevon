// 同一文档串行提交。失败时保留未确认字段，后续输入优先于旧值。
export function createPatchQueue<P extends object, R>(write: (id: string, patch: P) => Promise<R>) {
  const pending = new Map<string, P>();
  const running = new Map<string, Promise<R | undefined>>();
  async function drain(id: string) {
    let result: R | undefined;
    while (pending.has(id)) {
      const patch = pending.get(id)!;
      pending.delete(id);
      try {
        result = await write(id, patch);
      } catch (error) {
        pending.set(id, { ...patch, ...pending.get(id) });
        throw error;
      }
    }
    return result;
  }
  return {
    pending: (id: string) => pending.get(id),
    add(id: string, patch: P) {
      pending.set(id, { ...pending.get(id), ...patch });
    },
    async flush(id: string): Promise<R | undefined> {
      let value: R | undefined;
      while (running.has(id) || pending.has(id)) {
        const active = running.get(id) ?? drain(id).finally(() => running.delete(id));
        running.set(id, active);
        value = await active;
      }
      return value;
    },
  };
}
