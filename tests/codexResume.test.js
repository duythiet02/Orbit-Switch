import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {
  createCodexResumePoller,
  executeResumeAction,
  formatResumePhase,
  formatRollbackNotice,
  formatWaitReason,
  messages,
  resolveTargetLabel,
  rollbackMessages,
  waitReasonMessages,
} from "../src/lib/codexResumeLogic.js";

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("BUG-13: slow refresh from older watching response never overwrites countdown", async () => {
  const states = [];
  const dRefresh = deferred();
  let callCount = 0;
  let notifyCount = 0;
  const poller = createCodexResumePoller({
    fetchStatus: async () => {
      callCount += 1;
      if (callCount === 1) {
        return {
          phase: "watching",
          continuous: true,
          switches: 1,
          target_label: "Acct A",
        };
      }
      return {
        phase: "countdown",
        continuous: true,
        switches: 1,
        countdown_id: "cid-1",
        target_label: "Acct B",
      };
    },
    onState: (s) => states.push(s),
    onRefresh: () => dRefresh.promise,
    onCountdownNotify: () => {
      notifyCount += 1;
    },
    setTimeoutFn: () => 1,
    clearTimeoutFn: () => {},
  });

  await poller.trigger();
  assert.equal(states.at(-1).phase, "watching");

  // Second poll returns countdown while first refresh is still pending
  await poller.trigger();
  assert.equal(states.at(-1).phase, "countdown");
  assert.equal(notifyCount, 1);

  // Now resolve the slow refresh; countdown MUST stay intact
  dRefresh.resolve();
  await new Promise((r) => setImmediate(r));
  assert.equal(states.at(-1).phase, "countdown");
  assert.equal(states.at(-1).target_label, "Acct B");
  poller.stop();
});

test("BUG-13: invalidate prevents stale in-flight poll from overwriting mutation", async () => {
  const states = [];
  const slowPoll = deferred();
  const poller = createCodexResumePoller({
    fetchStatus: () => slowPoll.promise,
    onState: (s) => states.push(s),
    setTimeoutFn: () => 1,
    clearTimeoutFn: () => {},
  });
  const pending = poller.trigger();
  poller.invalidate({ phase: "countdown", countdown_id: "new" });
  slowPoll.resolve({ phase: "watching" });
  await pending;
  assert.equal(states.length, 0);
  poller.stop();
});

test("BUG-13: IPC errors back off bounded and clear error on recovery", async () => {
  const errors = [];
  const delays = [];
  let shouldFail = true;
  const poller = createCodexResumePoller({
    fetchStatus: async () => {
      if (shouldFail) throw new Error("IPC blip");
      return { phase: "watching", continuous: true };
    },
    onError: (e) => errors.push(e),
    onState: () => {},
    setTimeoutFn: (_fn, ms) => {
      delays.push(ms);
      return delays.length;
    },
    clearTimeoutFn: () => {},
  });
  await poller.trigger();
  await poller.trigger();
  assert.equal(delays[0], 2000);
  assert.equal(delays[1], 4000);
  assert.match(errors.at(-1), /IPC blip/);

  shouldFail = false;
  await poller.trigger();
  assert.equal(errors.at(-1), "");
  poller.stop();
});

test("BUG-06, BUG-10, BUG-15, BUG-30 runtime formatters", () => {
  // BUG-06: draft overrides stale state and masks under privacy
  assert.equal(
    resolveTargetLabel(
      { card: { label: "Acct B" } },
      { target_label: "Acct A", target: "a" },
      [{ id: "a", label: "Acct A" }],
      false,
    ),
    "Acct B",
  );
  assert.equal(
    resolveTargetLabel({ card: { label: "Acct B" } }, null, [], true),
    "••••••",
  );

  // BUG-15: continuous vs one-shot watching
  assert.match(
    formatResumePhase({ phase: "watching", continuous: true }),
    /liên tục/,
  );
  assert.match(
    formatResumePhase({ phase: "watching", continuous: false }),
    /8 giờ/,
  );

  // BUG-30: wait_reason distinguishes read/auth/no-backup errors from exhaustion
  assert.match(
    formatWaitReason({ wait_reason: "quota_read_error" }, "21:00"),
    /Không đọc được hạn mức/,
  );
  assert.match(
    formatWaitReason({ wait_reason: "backup_auth_error" }),
    /đăng nhập lại/,
  );
  assert.match(
    formatWaitReason({ wait_reason: "no_backups" }),
    /Chưa có tài khoản dự phòng/,
  );

  // BUG-10: rollback notice masks email under privacy
  assert.match(
    formatRollbackNotice({
      rollback_state: "kept_new",
      active_account: "b@example.com",
    }),
    /b@example\.com/,
  );
  assert.match(
    formatRollbackNotice(
      { rollback_state: "kept_new", active_account: "b@example.com" },
      true,
    ),
    /••••••/,
  );
});

test("API mode and unreadable config are not presented as a ChatGPT quota issue", () => {
  for (const [reason, message] of [
    ["api_mode", messages.resumeProvider],
    ["config_error", messages.resumeConfig],
  ]) {
    assert.equal(formatWaitReason({ wait_reason: reason }), message);
    assert.notEqual(message, waitReasonMessages.quota_exhausted);
  }
});

test("BUG-26: all codexResumeLogic strings exist in en.json", () => {
  const en = JSON.parse(
    fs.readFileSync(path.resolve(process.cwd(), "src/lib/en.json"), "utf8"),
  );
  for (const text of [
    ...Object.values(messages),
    ...Object.values(waitReasonMessages),
    ...Object.values(rollbackMessages),
  ]) {
    assert.ok(Object.hasOwn(en, text), `Missing EN translation for: ${text}`);
  }
});

test("BUG-42: executeResumeAction keeps mutation success and restarts poller on status read error", async () => {
  let mutated = false;
  let restarted = false;
  let errMsg = "";
  const ok = await executeResumeAction({
    action: async () => {},
    fetchStatus: async () => {
      throw new Error("status IPC blip");
    },
    onMutated: () => {
      mutated = true;
    },
    onError: (e) => {
      errMsg = e;
    },
    onRestartPoller: () => {
      restarted = true;
    },
  });
  assert.equal(ok, true);
  assert.equal(mutated, true);
  assert.equal(restarted, true);
  assert.match(errMsg, /status IPC blip/);

  let mutated2 = false;
  const fail = await executeResumeAction({
    action: async () => {
      throw new Error("command rejected");
    },
    onMutated: () => {
      mutated2 = true;
    },
    onError: (e) => {
      errMsg = e;
    },
  });
  assert.equal(fail, false);
  assert.equal(mutated2, false);
  assert.match(errMsg, /command rejected/);
});

test("BUG-43: poller skips initial seed and quota_failed, fires once per switch_event_id", async () => {
  const switched = [];
  let seq = 0;
  const responses = [
    { phase: "watching", switches: 2, switch_event_id: "ev-2", last_outcome: "started" },
    { phase: "watching", switches: 2, switch_event_id: "ev-2", last_outcome: "started" },
    { phase: "watching", switches: 2, switch_event_id: "ev-q", last_outcome: "quota_failed" },
    { phase: "watching", switches: 3, switch_event_id: "ev-3", last_outcome: "started" },
    { phase: "watching", switches: 3, switch_event_id: "ev-3", last_outcome: "started" },
  ];
  const poller = createCodexResumePoller({
    fetchStatus: async () => responses[seq++],
    onState: () => {},
    onSwitched: (s) => switched.push(s.switch_event_id),
    setTimeoutFn: () => 1,
    clearTimeoutFn: () => {},
  });
  for (let i = 0; i < responses.length; i++) {
    await poller.trigger();
  }
  assert.deepEqual(switched, ["ev-3"]);
  poller.stop();
});

test("A stale countdown cannot confirm an action and polling can recover independently", async () => {
  const events = [];
  const callbacks = {
    onError: (s) => events.push(s),
    onStatusError: (s) => events.push("read " + s),
    onMutated: () => events.push("changed"),
    onRestartPoller: () => events.push("poll"),
    fetchStatus: async () => { throw new Error("busy"); },
  };
  assert.equal(await executeResumeAction({ ...callbacks, action: async () => false }), false);
  assert.deepEqual(events, ["resumeChanged", "poll"]);
  events.length = 0;
  assert.equal(await executeResumeAction({ ...callbacks, action: async () => true }), true);
  assert.deepEqual(events, ["changed", "read Error: busy", "poll"]);
});
