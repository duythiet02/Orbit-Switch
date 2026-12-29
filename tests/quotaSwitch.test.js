import test from "node:test";
import assert from "node:assert/strict";
import {
  chooseAccount,
  forecast,
  nextPoll,
  quotaLevel,
  pollMs,
  rotationAction,
} from "../src/lib/quotaSwitch.js";

const now = Date.UTC(2026, 1, 1);
const hour = 3600_000;
test("background rotation needs separate opt-in, steady identity and cooldown", () => {
  const input = {
    automatic: true,
    eligible: true,
    background: true,
    options: { background: true, rotation: true },
    expected: "a",
    actual: "a",
    lastAttempt: now - 3 * pollMs,
  };
  assert.equal(rotationAction(input, now), "background_switch");
  assert.equal(
    rotationAction({ ...input, background: false }, now),
    "quick_switch",
  );
  for (const change of [
    { automatic: false },
    { eligible: false },
    { actual: "b" },
    { lastAttempt: now - 1 },
    { options: { background: true } },
    { options: { rotation: true } },
    { options: {} },
  ]) {
    assert.equal(rotationAction({ ...input, ...change }, now), null);
  }
});
function card(email, short, weekly) {
  return {
    email,
    at: now / 1000,
    has_snapshot: true,
    rows: [short, weekly].map((fraction, i) => ({
      id: ["5h", "weekly"][i],
      group: "Gemini",
      fraction,
      time: new Date(now + hour).toISOString(),
    })),
  };
}
function pick(target, active = card("a", 0.1, 0.8), limit = 10) {
  return chooseAccount(
    { active: active.email, list: [active, target] },
    limit,
    now,
  );
}
test("disabled, unknown thresholds and healthy accounts never switch", () => {
  for (const limit of [0, 4, 101, null])
    assert.equal(pick(card("b", 1, 1), undefined, limit), null);
  assert.equal(pick(card("b", 1, 1), card("a", 0.101, 1)), null);
});
test("select the strongest minimum across matching quota windows", () => {
  const best = card("b", 0.5, 0.6);
  const list = [card("a", 1, 0.1), card("c", 0.95, 0.2), best];
  assert.equal(chooseAccount({ active: "a", list }, 10, now), best);
  assert.equal(pick(card("b", 0.1, 1)), null);
});
test("group boundaries and per-model selection", () => {
  const a = card("a", 0.04, 0.9),
    b = card("b", 0.8, 0.01);
  const state = { active: "a", list: [a, b] };
  a.rows[1].group = b.rows[1].group = "Claude";
  a.group = "work";
  assert.equal(chooseAccount(state, 10, now, "Gemini"), null);
  b.group = "work";
  assert.equal(chooseAccount(state, 10, now, "Gemini"), b);
  assert.equal(chooseAccount(state, 10, now, "Claude"), null);
  assert.equal(chooseAccount(state, 10, now, "missing"), null);
  assert.equal(chooseAccount(state, 10, now), null);
});
test("predictions require measured usage in the same window and before reset", () => {
  const a = card("a", 0.25, 1);
  assert.equal(forecast(a, now), null);
  a.previous = [a.at - 600, card("a", 0.5, 1).rows];
  assert.equal(forecast(a, now), now + 600000);
  a.previous[1][0].time = new Date(now + hour * 2).toISOString();
  assert.equal(forecast(a, now), null);
  assert.equal(quotaLevel(a, now), 25);
  assert.equal(quotaLevel(a, now + hour), null);
});
test("poll on reset, then back off on errors", () => {
  const a = card("a", 0.25, 1);
  assert.equal(nextPoll(a, 0, now), pollMs);
  a.rows[0].time = new Date(now + 10000).toISOString();
  assert.equal(nextPoll(a, 0, now), 15000);
  assert.equal(nextPoll(a, 1, now), 2 * pollMs);
  assert.equal(nextPoll(a, 25, now), 16 * pollMs);
});
test("reject stale, missing, expired, invalid and ambiguous readings", () => {
  for (const change of [
    (c) => {
      c.at -= 3601;
    },
    (c) => {
      c.at++;
    },
    (c) => {
      c.has_snapshot = false;
    },
    (c) => {
      c.rows.pop();
    },
    (c) => {
      c.rows[0].time = new Date(now).toISOString();
    },
    (c) => {
      c.rows[1].time = "";
    },
    (c) => {
      c.rows[0].fraction = NaN;
    },
    (c) => {
      c.rows[1].group = "other";
    },
    (c) => {
      c.rows.push(c.rows[0]);
    },
  ]) {
    const target = card("b", 1, 1);
    change(target);
    assert.equal(pick(target), null);
  }
  const source = card("a", 0, 1);
  source.at -= 61;
  assert.equal(pick(card("b", 1, 1), source), null);
});
