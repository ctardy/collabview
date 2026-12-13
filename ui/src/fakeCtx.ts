// Contexte de test des écrans (Vitest) : commandes simulées, événements
// Tauri simulés, presse-papiers et horloge fixes. Une commande sans
// réponse prévue rejette (jamais de valeur par défaut).
import { createEvents, type Listen } from "./events";
import type { Lang } from "./i18n/i18n";
import { IpcError, type Api, type Commands } from "./ipc/ipc";
import type { AppError } from "./ipc/generated/AppError";
import type { OutputBatch } from "./ipc/generated/OutputBatch";
import { createCtx, initialState, type AppState, type Ctx } from "./state";
import { createStore } from "./store";

export type Handlers = {
  [K in keyof Commands]?: (input: Commands[K]["input"]) => Commands[K]["output"] | AppError;
};

export interface FakeCtx {
  ctx: Ctx;
  calls: { cmd: string; input: unknown }[];
  /** Émet un événement Tauri simulé. */
  emit(event: string, payload: unknown): void;
  copied: string[];
  /** Pousse un lot dans chaque canal de sortie créé. */
  output(batch: OutputBatch): void;
}

/** Erreur de commande. */
export function appError(code: AppError["code"], params: Record<string, string> = {}, kind: AppError["kind"] = "retryable"): AppError {
  return { code, messageKey: `error.${code}`, params, kind, correlationId: "corr-1234" };
}

function isAppError(v: unknown): v is AppError {
  return typeof v === "object" && v !== null && "correlationId" in v && "messageKey" in v;
}

export function fakeCtx(handlers: Handlers, lang: Lang = "fr", now = Date.UTC(2026, 11, 11, 12, 0, 0)): FakeCtx {
  const calls: { cmd: string; input: unknown }[] = [];
  const listeners = new Map<string, Set<(e: { payload: unknown }) => void>>();
  const listen: Listen = <T>(event: string, handler: (e: { payload: T }) => void) => {
    const set = listeners.get(event) ?? new Set();
    listeners.set(event, set);
    const h = handler as (e: { payload: unknown }) => void;
    set.add(h);
    return Promise.resolve(() => {
      set.delete(h);
    });
  };
  const api: Api = (cmd, input) => {
    calls.push({ cmd, input });
    const handler = handlers[cmd] as ((i: unknown) => unknown) | undefined;
    if (handler === undefined) return Promise.reject(new Error(`commande non prévue : ${cmd}`));
    const out = handler(input);
    if (isAppError(out)) return Promise.reject(new IpcError(out));
    return Promise.resolve(out as never);
  };
  const copied: string[] = [];
  const channels: ((b: OutputBatch) => void)[] = [];
  const store = createStore<AppState>(initialState(lang));
  const ctx = createCtx(store, {
    api,
    events: createEvents(listen),
    clipboard: {
      writeText: (text: string) => {
        copied.push(text);
        return Promise.resolve();
      },
    },
    now: () => now,
    channel: (onBatch) => {
      channels.push(onBatch);
      return { fake: channels.length };
    },
    frame: (cb) => {
      setTimeout(cb, 0);
    },
  });
  return {
    ctx,
    calls,
    copied,
    output: (batch) => {
      for (const c of channels) c(batch);
    },
    emit: (event, payload) => {
      for (const h of listeners.get(event) ?? []) h({ payload });
    },
  };
}

/** Laisse passer les promesses en attente (réponses simulées). */
export async function settle(): Promise<void> {
  for (let i = 0; i < 10; i += 1) await new Promise((r) => setTimeout(r, 0));
}
