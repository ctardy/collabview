import { describe, expect, test } from "vitest";
import type { Component, Mounted } from "./component";
import { createRouter, parseHash, type RouteProps } from "./router";

function tracked(name: string, log: string[]): Component<RouteProps> {
  return (parent) => {
    const node = document.createElement("div");
    node.textContent = name;
    parent.append(node);
    log.push(`mount:${name}`);
    const m: Mounted<RouteProps> = {
      update: () => {},
      dispose: () => {
        log.push(`dispose:${name}`);
        node.remove();
      },
    };
    return m;
  };
}

describe("router", () => {
  test("router_parses_hash_segments", () => {
    expect(parseHash("")).toEqual([]);
    expect(parseHash("#/")).toEqual([]);
    expect(parseHash("#/runs/01ABC")).toEqual(["runs", "01ABC"]);
  });

  test("router_disposes_the_left_screen_before_mounting_the_next", () => {
    const log: string[] = [];
    const outlet = document.createElement("main");
    window.location.hash = "#/";
    const router = createRouter(window, outlet, [{ path: "", screen: tracked("home", log) }], tracked("nf", log));
    router.start();
    window.location.hash = "#/nowhere";
    window.dispatchEvent(new HashChangeEvent("hashchange"));
    router.stop();
    expect(log).toEqual(["mount:home", "dispose:home", "mount:nf", "dispose:nf"]);
    expect(outlet.childElementCount).toBe(0);
  });
});
