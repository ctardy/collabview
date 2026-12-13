// Modèle de la sortie affichée d'un run (jalon 5, lot D) : lignes
// positionnées en octets (EXF-RUN-014), morceaux de ligne raccordés,
// trou unique (`gap`) remplacé par un marqueur, mémoire bornée.
// Aucun accès au DOM : la vue (`outputView`) n'en affiche qu'une fenêtre.
import type { OutputBatch } from "../ipc/generated/OutputBatch";
import type { OutputGapView } from "../ipc/generated/OutputGapView";

/** Une ligne affichée, ou le marqueur du trou (`gap`). */
export interface Row {
  /** Position en octets du début de la ligne (du trou pour le marqueur). */
  offset: number;
  text: string;
  /** La ligne est terminée (sinon le morceau suivant la continue). */
  complete: boolean;
  gap: OutputGapView | null;
}

/** Longueur maximale d'une ligne affichée : au-delà, une nouvelle ligne
 * commence (le texte complet reste dans la base, EXF-RUN-004). */
export const ROW_CHARS_MAX = 4096;
/** Lignes gardées en mémoire par la vue en direct : au-delà, les plus
 * anciennes sont oubliées (la recherche porte toujours sur toute la sortie
 * conservée, EXF-UI-009). */
export const MODEL_ROWS_MAX = 100_000;

export class OutputModel {
  readonly rows: Row[] = [];
  /** Position où reprend la sortie (après le dernier octet reçu). */
  next = 0;
  gap: OutputGapView | null = null;
  /** Lignes oubliées en tête (mémoire bornée). */
  dropped = 0;

  constructor(private readonly maxRows = MODEL_ROWS_MAX) {}

  /** Applique un lot reçu, dans l'ordre. */
  apply(b: OutputBatch): void {
    if (b.gap !== null && (this.gap === null || this.gap.from !== b.gap.from || this.gap.to !== b.gap.to)) {
      this.setGap(b.gap);
    }
    // Lot déjà reçu (reprise d'un abonnement) : ignoré.
    if (b.next_offset <= this.next && b.lines.length > 0 && b.offset < this.next) return;
    for (const l of b.lines) this.add(l.offset, l.text, l.complete);
    this.next = Math.max(this.next, b.next_offset);
    this.trim();
  }

  /**
   * Ajoute un morceau de ligne : il complète la dernière ligne ouverte
   * jusqu'à `ROW_CHARS_MAX`, puis le reste est découpé en lignes d'au plus
   * `ROW_CHARS_MAX` caractères (Rust envoie des morceaux jusqu'à 16 Kio).
   * Une coupe ne sépare jamais une paire de substitution ; la position
   * d'une ligne coupée avance de la taille UTF-8 du texte qui la précède.
   */
  private add(offset: number, text: string, complete: boolean): void {
    let rest = text;
    let at = offset;
    const last = this.rows[this.rows.length - 1];
    if (last !== undefined && last.gap === null && !last.complete) {
      const head = cut(rest, ROW_CHARS_MAX - last.text.length);
      last.text += head;
      rest = rest.slice(head.length);
      at += utf8Length(head);
      if (rest.length === 0) {
        last.complete = complete;
        return;
      }
    }
    do {
      const piece = cut(rest, ROW_CHARS_MAX);
      rest = rest.slice(piece.length);
      this.rows.push({ offset: at, text: piece, complete: rest.length === 0 ? complete : false, gap: null });
      at += utf8Length(piece);
    } while (rest.length > 0);
  }

  /** Trou nouveau ou déplacé : ses lignes disparaissent, un seul marqueur. */
  private setGap(g: OutputGapView): void {
    this.gap = g;
    const kept = this.rows.filter((r) => r.gap === null && (r.offset < g.from || r.offset >= g.to));
    const at = kept.findIndex((r) => r.offset >= g.to);
    const marker: Row = { offset: g.from, text: "", complete: true, gap: g };
    if (at === -1) kept.push(marker);
    else kept.splice(at, 0, marker);
    // Pas d'étalement (`...kept`) : jusqu'à 100 000 arguments.
    this.rows.length = 0;
    for (const r of kept) this.rows.push(r);
  }

  private trim(): void {
    const extra = this.rows.length - this.maxRows;
    if (extra > 0) {
      this.rows.splice(0, extra);
      this.dropped += extra;
    }
  }

  /** Indice de la ligne qui contient `offset`, ou -1. */
  indexOf(offset: number): number {
    for (let i = this.rows.length - 1; i >= 0; i -= 1) {
      const r = this.rows[i];
      if (r !== undefined && r.gap === null && r.offset <= offset) return i;
    }
    return -1;
  }
}

/** Début de `s` d'au plus `max` unités, sans couper une paire de
 * substitution (au moins un caractère si `max` ≥ 2). */
function cut(s: string, max: number): string {
  if (max <= 0) return "";
  if (s.length <= max) return s;
  const code = s.charCodeAt(max - 1);
  const end = code >= 0xd800 && code <= 0xdbff ? max - 1 : max;
  return s.slice(0, end);
}

const encoder = new TextEncoder();

/** Taille UTF-8 de `s`, en octets. */
function utf8Length(s: string): number {
  return encoder.encode(s).length;
}
