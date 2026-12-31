import test from "node:test";
import assert from "node:assert/strict";
import {
  applyAutoSwitchToggle,
  chooseAccount,
  forecast,
  nextPoll,
  quotaLevel,
  pollMs,
  switchCooldownMs,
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
    lastAttempt: now - switchCooldownMs,
  };
  assert.equal(switchCooldownMs, 60_000);
  assert.equal(rotationAction(input, now), "background_switch");
  assert.equal(
    rotationAction({ ...input, background: false }, now),
    "auto_switch",
  );
  for (const change of [
    { automatic: false },
    { eligible: false },
    { actual: "b" },
    { lastAttempt: now - 1 },
    { lastAttempt: now - (switchCooldownMs - 1) },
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
test("an exhausted Antigravity window retries with a usable backup while the hub stays open", () => {
  const active = card("a", 0, 0.8);
  const backup = card("b", 0.7, 0.6);
  const state = { active: active.email, list: [active, card("c", 1, 0), backup] };
  const retry = now + nextPoll(active, 0, now);
  assert.equal(retry - now, 45_000);
  assert.equal(chooseAccount(state, 5, retry), backup);
  for (const background of [true, false]) {
    const action = rotationAction(
      {
        eligible: true,
        automatic: true,
        expected: active.email,
        actual: state.active,
        options: { hotSwitch: true, background: true, rotation: true },
        background,
        lastAttempt: 0,
      },
      retry,
    );
    assert.equal(action, background ? "background_switch" : "auto_switch");
  }
  active.rows[0].fraction = 1;
  assert.equal(chooseAccount(state, 5, retry), null);
});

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
test("poll on reset, accelerate when low quota, then back off on errors", () => {
  const a = card("a", 0.25, 1);
  assert.equal(nextPoll(a, 0, now), pollMs);
  const low = card("a", 0.2, 1);
  assert.equal(nextPoll(low, 0, now), 45_000);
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

test("rotationAction handles undefined options safely", () => {
  const input = {
    automatic: true,
    eligible: true,
    background: true,
    options: undefined,
    expected: "a",
    actual: "a",
    lastAttempt: now - 3 * pollMs,
  };
  assert.equal(rotationAction(input, now), null);
});

test("chooseAccount tie-breaker ranks plans, blocks duplicates and notices", () => {
  const active = card("a@example.com", 0.05, 0.9);
  const free = { ...card("free@example.com", 0.6, 0.6), plan: "free" };
  const paid = { ...card("paid@example.com", 0.6, 0.6), plan: "paid" };
  const pro = { ...card("pro@example.com", 0.6, 0.6), plan: "pro" };
  const ultra = { ...card("ultra@example.com", 0.6, 0.6), plan: "ultra" };
  assert.equal(
    chooseAccount({ active: active.email, list: [active, free, paid, pro, ultra] }, 10, now),
    ultra,
  );
  assert.equal(
    chooseAccount({ active: active.email, list: [active, free, paid] }, 10, now),
    paid,
  );
  // Duplicate emails (case-insensitive) block automatic switch
  assert.equal(
    chooseAccount(
      { active: active.email, list: [active, free, { ...free, email: "FREE@example.com" }] },
      10,
      now,
    ),
    null,
  );
  // Notice blocks automatic switch
  assert.equal(
    chooseAccount({ active: active.email, list: [active, ultra], notice: "check login" }, 10, now),
    null,
  );
});

test("forecast edge guards", () => {
  const a = card("a", 0.25, 1);
  // span shorter than pollMs
  a.previous = [a.at - 60, card("a", 0.5, 1).rows];
  assert.equal(forecast(a, now), null);
  // usage delta too small (< 0.01)
  a.previous = [a.at - 600, card("a", 0.255, 1).rows];
  assert.equal(forecast(a, now), null);
  // exhausted fraction === 0
  const zero = card("a", 0, 1);
  zero.previous = [zero.at - 600, card("a", 0.5, 1).rows];
  assert.equal(forecast(zero, now), null);
});

test("untouched 100% Antigravity buckets without reset_time remain valid", () => {
  const a = {
    email: "a@example.com",
    at: now / 1000,
    has_snapshot: true,
    rows: [
      { id: "gemini-5h", group: "Gemini", fraction: 0.1, time: new Date(now + hour).toISOString() },
      { id: "3p-weekly", group: "Claude", fraction: 1, time: null },
    ],
  };
  const b = {
    email: "b@example.com",
    at: now / 1000,
    has_snapshot: true,
    rows: [
      { id: "gemini-5h", group: "Gemini", fraction: 0.9, time: new Date(now + hour).toISOString() },
      { id: "3p-weekly", group: "Claude", fraction: 1, time: null },
    ],
  };
  assert.equal(quotaLevel(a, now), 10);
  assert.equal(quotaLevel(b, now), 90);
  assert.equal(nextPoll(a, 0, now), 45_000);
  assert.equal(chooseAccount({ active: a.email, list: [a, b] }, 10, now), b);
  // Explicit null reset_time on a partially consumed bucket (< 1) is still rejected.
  const invalidPartial = {
    email: "c@example.com",
    at: now / 1000,
    has_snapshot: true,
    rows: [{ id: "gemini-5h", group: "Gemini", fraction: 0.5, time: null }],
  };
  assert.equal(quotaLevel(invalidPartial, now), null);
});

test("BUG-29: applyAutoSwitchToggle keeps alerts/hotSwitch independent and restores prior background settings", () => {
  const map = new Map([
    ["orbitBackground", "no"],
    ["orbitRotation", "no"],
    ["orbitAlerts", "no"],
    ["orbitHotSwitch", "no"],
  ]);
  const storage = {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
  const baseOpts = {
    background: false,
    rotation: false,
    alerts: false,
    hotSwitch: false,
  };

  const on = applyAutoSwitchToggle(storage, baseOpts, 0, true);
  assert.equal(on.threshold, 10);
  assert.equal(on.options.background, true);
  assert.equal(on.options.rotation, true);
  assert.equal(on.options.alerts, false);
  assert.equal(on.options.hotSwitch, false);
  assert.equal(storage.getItem("orbitAlerts"), "no");
  assert.equal(storage.getItem("orbitHotSwitch"), "no");

  const off = applyAutoSwitchToggle(storage, on.options, on.threshold, false);
  assert.equal(off.threshold, 0);
  assert.equal(off.options.background, false);
  assert.equal(off.options.rotation, false);
  assert.equal(storage.getItem("orbitBackground"), "no");
  assert.equal(storage.getItem("orbitRotation"), "no");
  assert.equal(storage.getItem("orbitAlerts"), "no");

  // User already had background=yes, alerts=yes before enabling
  storage.setItem("orbitBackground", "yes");
  storage.setItem("orbitRotation", "no");
  storage.setItem("orbitAlerts", "yes");
  const opts2 = { background: true, rotation: false, alerts: true, hotSwitch: false };
  const on2 = applyAutoSwitchToggle(storage, opts2, 0, true);
  const off2 = applyAutoSwitchToggle(storage, on2.options, on2.threshold, false);
  assert.equal(off2.options.background, true);
  assert.equal(off2.options.rotation, false);
  assert.equal(off2.options.alerts, true);
  assert.equal(storage.getItem("orbitBackground"), "yes");
  assert.equal(storage.getItem("orbitRotation"), "no");
  assert.equal(storage.getItem("orbitAlerts"), "yes");

  // Upgrade case: turning off when prevBackground was never stored preserves orbitBackground
  const upgradeMap = new Map([
    ["orbitBackground", "yes"],
    ["orbitRotation", "yes"],
    ["orbitAlerts", "yes"],
    ["orbitHotSwitch", "yes"],
  ]);
  const upgradeStorage = {
    getItem: (k) => (upgradeMap.has(k) ? upgradeMap.get(k) : null),
    setItem: (k, v) => upgradeMap.set(k, String(v)),
    removeItem: (k) => upgradeMap.delete(k),
  };
  const offUpgrade = applyAutoSwitchToggle(
    upgradeStorage,
    { background: true, rotation: true, alerts: true, hotSwitch: true },
    10,
    false,
  );
  assert.equal(offUpgrade.options.background, true);
  assert.equal(offUpgrade.options.rotation, false);
  assert.equal(offUpgrade.options.alerts, true);
  assert.equal(offUpgrade.options.hotSwitch, true);
  assert.equal(upgradeStorage.getItem("orbitBackground"), "yes");
  assert.equal(upgradeStorage.getItem("orbitRotation"), "no");
  assert.equal(upgradeStorage.getItem("orbitAlerts"), "yes");
  assert.equal(upgradeStorage.getItem("orbitHotSwitch"), "yes");
});
