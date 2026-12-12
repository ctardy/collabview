// Dates, nombres et durées formatés par `Intl` selon la langue choisie
// (ENF-I18N-002).
import { LOCALES, type Lang } from "./i18n";

/** Date courte : `11/12/2026` (fr), `12/11/2026` (en). */
export function formatDate(date: Date, lang: Lang): string {
  return new Intl.DateTimeFormat(LOCALES[lang], {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(date);
}

/** Nombre décimal : `1,5` (fr), `1.5` (en). */
export function formatNumber(value: number, lang: Lang, maxFractionDigits = 2): string {
  return new Intl.NumberFormat(LOCALES[lang], { maximumFractionDigits: maxFractionDigits }).format(
    value,
  );
}

/** Durée en heures, minutes et secondes (unités `Intl`, forme courte). */
export function formatDuration(totalSeconds: number, lang: Lang): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0) {
    throw new RangeError(`durée invalide : ${totalSeconds}`);
  }
  const s = Math.floor(totalSeconds);
  const parts: [number, "hour" | "minute" | "second"][] = [
    [Math.floor(s / 3600), "hour"],
    [Math.floor((s % 3600) / 60), "minute"],
    [s % 60, "second"],
  ];
  const shown = parts.filter(([n]) => n > 0);
  const list = shown.length > 0 ? shown : [[0, "second"] as [number, "second"]];
  return list
    .map(([n, unit]) =>
      new Intl.NumberFormat(LOCALES[lang], { style: "unit", unit, unitDisplay: "short" }).format(n),
    )
    .join(" ");
}

/**
 * Date et heure courtes : `11/12/2026 14:05` (fr). Fuseau : `timeZone`
 * (identifiant IANA, ex. `Europe/Paris`) s'il est donné, sinon celui du
 * système (EXF-DAT-006 : instants stockés en UTC, affichés en local). Un
 * fuseau inconnu lève une `RangeError` (`Intl`).
 */
export function formatDateTime(date: Date, lang: Lang, timeZone?: string): string {
  return new Intl.DateTimeFormat(LOCALES[lang], {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    ...(timeZone === undefined ? {} : { timeZone }),
  }).format(date);
}

const BYTE_UNITS = ["byte", "kilobyte", "megabyte", "gigabyte", "terabyte"] as const;

/** Taille lisible, unités décimales `Intl` (1 ko = 1000 octets) :
 * `1,5 Mo` (fr), `1.5 MB` (en). Valeur négative ou non entière refusée. */
export function formatBytes(bytes: number, lang: Lang): string {
  if (!Number.isSafeInteger(bytes) || bytes < 0) throw new RangeError(`taille invalide : ${bytes}`);
  let value = bytes;
  let i = 0;
  while (value >= 1000 && i < BYTE_UNITS.length - 1) {
    value /= 1000;
    i += 1;
  }
  return new Intl.NumberFormat(LOCALES[lang], {
    style: "unit",
    unit: BYTE_UNITS[i],
    unitDisplay: "short",
    maximumFractionDigits: i === 0 ? 0 : 1,
  }).format(value);
}
