import { describe, expect, test } from "vitest";
import { formatBytes, formatDate, formatDateTime, formatDuration, formatNumber } from "./format";
import { CATALOGS, detectLang, MissingTranslation, translate } from "./i18n";

describe("ENF-I18N-001", () => {
  test("enf_i18n_001_fr_and_en_catalogs_have_the_same_keys", () => {
    expect(Object.keys(CATALOGS.en).sort()).toEqual(Object.keys(CATALOGS.fr).sort());
  });

  test("enf_i18n_001_no_catalog_entry_is_empty_and_params_match", () => {
    for (const [key, fr] of Object.entries(CATALOGS.fr)) {
      const en = CATALOGS.en[key] ?? "";
      expect(fr.trim(), key).not.toBe("");
      expect(en.trim(), key).not.toBe("");
      const params = (s: string): string[] => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1] ?? "").sort();
      expect(params(en), key).toEqual(params(fr));
    }
  });

  test("enf_i18n_001_system_language_is_the_default", () => {
    expect(detectLang(["fr-FR", "en-US"])).toBe("fr");
    expect(detectLang(["en-GB"])).toBe("en");
    expect(detectLang(["de-DE", "fr-CA"])).toBe("fr");
    expect(detectLang(["de-DE"])).toBe("en");
    expect(detectLang([])).toBe("en");
  });

  test("enf_i18n_001_missing_key_or_param_fails_instead_of_inventing_text", () => {
    expect(() => translate("fr", "absent.key")).toThrow(MissingTranslation);
    expect(() => translate("fr", "notice.CONFIG_IO")).toThrow(/detail/);
    expect(translate("en", "notice.CONFIG_IO", { detail: "x" })).toBe("Configuration unavailable: x");
  });
});

describe("ENF-I18N-002", () => {
  const date = new Date(2026, 11, 11);

  test("enf_i18n_002_dates_follow_the_chosen_language", () => {
    expect(formatDate(date, "fr")).toBe("11/12/2026");
    expect(formatDate(date, "en")).toBe("12/11/2026");
  });

  test("enf_i18n_002_decimal_separator_follows_the_chosen_language", () => {
    expect(formatNumber(1.5, "fr")).toBe("1,5");
    expect(formatNumber(1.5, "en")).toBe("1.5");
  });

  test("enf_i18n_002_durations_are_formatted_and_invalid_ones_refused", () => {
    expect(formatDuration(3725, "en")).toBe("1 hr 2 min 5 sec");
    expect(formatDuration(0, "fr")).toMatch(/^0\s?s$/);
    expect(() => formatDuration(-1, "fr")).toThrow(RangeError);
    expect(() => formatDuration(Number.NaN, "fr")).toThrow(RangeError);
  });
});

describe("EXF-DAT-006", () => {
  test("exf_dat_006_one_utc_instant_is_shown_in_the_local_time_of_each_zone", () => {
    // Instant stocké en ms UTC : 11/12/2026 12:00 UTC.
    const instant = new Date(Date.UTC(2026, 11, 11, 12, 0, 0));
    expect(formatDateTime(instant, "fr", "Europe/Paris")).toBe("11/12/2026 13:00");
    expect(formatDateTime(instant, "fr", "Asia/Tokyo")).toBe("11/12/2026 21:00");
    expect(formatDateTime(instant, "fr", "America/New_York")).toBe("11/12/2026 07:00");
    // Sans fuseau : celui du système (comportement d'avant inchangé).
    const system = Intl.DateTimeFormat().resolvedOptions().timeZone;
    expect(formatDateTime(instant, "fr")).toBe(formatDateTime(instant, "fr", system));
    expect(() => formatDateTime(instant, "fr", "Nowhere/Nothing")).toThrow(RangeError);
  });
});

describe("EXF-DAT-025 (format)", () => {
  test("exf_dat_025_sizes_are_shown_in_readable_units_and_invalid_ones_refused", () => {
    expect(formatBytes(512, "en")).toBe("512 byte");
    expect(formatBytes(1_500_000, "en")).toBe("1.5 MB");
    expect(formatBytes(2_000_000_000, "fr")).toMatch(/^2\s?Go$/);
    expect(() => formatBytes(-1, "fr")).toThrow(RangeError);
    expect(() => formatBytes(1.5, "fr")).toThrow(RangeError);
  });
});
