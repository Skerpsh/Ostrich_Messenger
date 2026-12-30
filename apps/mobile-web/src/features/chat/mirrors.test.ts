/// <reference types="node" />
import assert from "node:assert/strict";
import { test } from "node:test";
import { fromMirrors, type FailureReason } from "./mirrors.ts";

const good = new Uint8Array([1, 2, 3]);
const bad = new Uint8Array([9, 9, 9]);
const matches = (sealed: Uint8Array) => sealed[0] === 1;

function recorder() {
  const reports: [string, FailureReason][] = [];
  return { reports, report: (nest: string, reason: FailureReason) => void reports.push([nest, reason]) };
}

test("mirrors: the first nest that serves the right file", async () => {
  const { reports, report } = recorder();
  const tried: string[] = [];
  const result = await fromMirrors(
    [
      { nest: "a", url: "https://a.example/b/x" },
      { nest: "b", url: "https://b.example/b/x" },
      { nest: "c", url: "https://c.example/b/x" },
    ],
    3,
    async (url) => {
      tried.push(url);

      if (url.startsWith("https://a.")) {
        throw new Error("HTTP 500");
      }

      return url.startsWith("https://b.") ? bad : good;
    },
    matches,
    report,
  );

  assert.deepEqual(result, good);
  assert.equal(tried.length, 3);
  assert.deepEqual(reports, [
    ["a", "error"],
    ["b", "hash"],
  ]);
});

test("mirrors: none works, or none over https", async () => {
  const { reports, report } = recorder();
  const fail = async () => {
    throw new Error("unreachable");
  };

  assert.equal(await fromMirrors([{ nest: "a", url: "https://a.example/b/x" }], 3, fail, matches, report), null);
  assert.deepEqual(reports, [["a", "error"]]);

  let asked = false;
  const result = await fromMirrors(
    [{ nest: "h", url: "http://h.example/b/x" }],
    3,
    async () => {
      asked = true;
      return good;
    },
    matches,
    report,
  );
  assert.equal(result, null);
  assert.equal(asked, false);
});

test("mirrors: a nest that is too slow is skipped", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { reports, report } = recorder();
  const pending = fromMirrors(
    [
      { nest: "slow", url: "https://slow.example/b/x" },
      { nest: "fast", url: "https://fast.example/b/x" },
    ],
    0,
    (url) => (url.includes("slow") ? new Promise<Uint8Array>(() => {}) : Promise.resolve(good)),
    matches,
    report,
  );

  await Promise.resolve();
  t.mock.timers.tick(10_000);
  assert.deepEqual(await pending, good);
  assert.deepEqual(reports, [["slow", "timeout"]]);
});
