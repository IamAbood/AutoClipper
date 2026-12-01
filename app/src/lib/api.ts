import { invoke, convertFileSrc } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export type ApiError = { message: string; detail?: string | null };
export type Progress = { id: number; stage: string; frac: number | null };
type TaskEvent = Progress & { done: boolean; error?: ApiError | null; result?: any };

const handlers = new Map<number, (e: TaskEvent) => void>();
const early = new Map<number, TaskEvent[]>();

listen<TaskEvent>('task', (ev) => {
  const e = ev.payload;
  const h = handlers.get(e.id);
  if (h) h(e);
  else early.set(e.id, [...(early.get(e.id) ?? []), e]);
});

export const call = <T = any>(cmd: string, args?: Record<string, unknown>) => invoke<T>(cmd, args);

/** Start a backend task and resolve with its result. `onProgress` gets the task id first, so callers can cancel. */
export async function task<T = any>(cmd: string, args: Record<string, unknown>, onProgress?: (p: Progress) => void): Promise<T> {
  const id = await invoke<number>(cmd, args);
  onProgress?.({ id, stage: 'Starting', frac: null });
  return new Promise<T>((resolve, reject) => {
    const h = (e: TaskEvent) => {
      if (e.done) {
        handlers.delete(e.id);
        if (e.error) reject(e.error);
        else resolve(e.result as T);
      } else onProgress?.({ id: e.id, stage: e.stage, frac: e.frac });
    };
    handlers.set(id, h);
    (early.get(id) ?? []).forEach(h);
    early.delete(id);
  });
}

export const cancelTask = (id: number) => invoke('cancel_task', { id });

export const fileUrl = (p: string) => convertFileSrc(p);

export function toError(e: unknown): ApiError {
  if (e && typeof e === 'object' && 'message' in e) return e as ApiError;
  return { message: String(e) };
}

export function fmtTime(s: number): string {
  if (!isFinite(s)) return '–';
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = (s % 60).toFixed(1).padStart(4, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`;
}
