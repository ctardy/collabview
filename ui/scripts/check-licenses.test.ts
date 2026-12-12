import { describe, expect, test } from "vitest";
// @ts-expect-error : module JavaScript sans déclaration de types.
import { ALLOWED, checkLock, licenseAllowed } from "./check-licenses.mjs";

type Pkg = { license?: string; dev?: boolean };
const lock = (packages: Record<string, Pkg>): unknown => ({ packages: { "": {}, ...packages } });

describe("ENF-SUP-004", () => {
  test("enf_sup_004_spdx_expressions_are_evaluated", () => {
    expect(licenseAllowed("MIT", ALLOWED)).toBe(true);
    expect(licenseAllowed("Apache-2.0 OR MIT", ALLOWED)).toBe(true);
    expect(licenseAllowed("(GPL-3.0 OR MIT)", ALLOWED)).toBe(true);
    expect(licenseAllowed("MIT AND GPL-3.0", ALLOWED)).toBe(false);
    expect(licenseAllowed("GPL-3.0", ALLOWED)).toBe(false);
  });

  test("enf_sup_004_unknown_or_missing_licence_fails", () => {
    const v = checkLock(lock({
      "node_modules/ok": { license: "MIT" },
      "node_modules/gpl": { license: "GPL-3.0" },
      "node_modules/none": {},
    })) as { name: string }[];
    expect(v.map((x) => x.name)).toEqual(["gpl", "none"]);
  });

  test("enf_sup_004_mpl_exception_is_limited_to_lightningcss_in_development", () => {
    const v = checkLock(lock({
      "node_modules/lightningcss": { license: "MPL-2.0", dev: true },
      "node_modules/lightningcss-win32-x64-msvc": { license: "MPL-2.0", dev: true },
      "node_modules/other-mpl": { license: "MPL-2.0", dev: true },
      "node_modules/x/node_modules/lightningcss": { license: "MPL-2.0" },
    })) as { name: string }[];
    expect(v.map((x) => x.name)).toEqual(["other-mpl", "lightningcss"]);
  });
});
