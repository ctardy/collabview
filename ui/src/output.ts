// Abonnements à la sortie en direct d'un run (08 §4, EXF-IPC-006) : un
// canal Tauri par abonnement (`run_output_subscribe`), fermé par
// `run_output_unsubscribe`. Le nombre de canaux ouverts est lisible
// (absence de fuite à la navigation, EXF-UI-008).
import type { Api } from "./ipc/ipc";
import type { OutputBatch } from "./ipc/generated/OutputBatch";

/** Fabrique du canal : `Channel` de Tauri, ou un faux en test. Le canal
 * appelle `onBatch` pour chaque lot reçu. */
export type MakeChannel = (onBatch: (batch: OutputBatch) => void) => unknown;

export interface OutputSubscription {
  /** Ferme l'abonnement : plus aucun lot n'est remis après l'appel. */
  close(): Promise<void>;
}

export interface OutputPort {
  /** Ouvre un abonnement à la sortie de `runId` à partir de `fromOffset`. */
  subscribe(runId: string, fromOffset: number, onBatch: (batch: OutputBatch) => void): Promise<OutputSubscription>;
  /** Canaux ouverts. */
  count(): number;
}

export function createOutputPort(api: Api, makeChannel: MakeChannel): OutputPort {
  let open = 0;
  return {
    async subscribe(runId, fromOffset, onBatch) {
      let active = true;
      // Un lot déjà en route après la fermeture n'est jamais remis.
      const channel = makeChannel((b) => {
        if (active) onBatch(b);
      });
      const sub = await api("run_output_subscribe", { run_id: runId, from_offset: fromOffset, channel });
      open += 1;
      return {
        close: async () => {
          if (!active) return;
          active = false;
          open -= 1;
          await api("run_output_unsubscribe", { subscription_id: sub.subscription_id });
        },
      };
    },
    count: () => open,
  };
}
