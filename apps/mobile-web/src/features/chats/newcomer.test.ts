import { test } from "node:test";
import assert from "node:assert/strict";
import { isNewcomer } from "./newcomer.ts";

test("no chats, or only Saved messages, is a newcomer", () => {
  assert.equal(isNewcomer([]), true);
  assert.equal(isNewcomer([{ type: "saved" }]), true);
});

test("any chat with someone ends it", () => {
  assert.equal(isNewcomer([{ type: "saved" }, { type: "direct" }]), false);
  assert.equal(isNewcomer([{ type: "group" }]), false);
  assert.equal(isNewcomer([{ type: "room" }]), false);
});
