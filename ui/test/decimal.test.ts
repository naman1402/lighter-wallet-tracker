import assert from "node:assert/strict";
import { test } from "node:test";
import { negate, sign, subtract, sum } from "../lib/decimal.ts";

test("sums keep digits that floats lose", () => {
  assert.equal(sum(["0.1", "0.2"]), "0.3");
  assert.equal(sum(["9007199254740993.000001", "0.000000000000000000000001"]), "9007199254740993.000001000000000000000001");
});

test("signs survive crossing zero and values below one", () => {
  assert.equal(subtract("0.25", "1"), "-0.75");
  assert.equal(sum(["-0.5", "0.500"]), "0");
  assert.equal(negate("-0.00"), "0");
});

test("sign ignores how zero is written", () => {
  assert.deepEqual(["0", "-0.000", "-0.001", "100"].map(sign), [0, 0, -1, 1]);
});

test("whole numbers keep their zeros", () => {
  assert.equal(sum(["100", "200.00"]), "300");
});
