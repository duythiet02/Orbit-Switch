export const thresholds = [0, 5, 10, 15, 20, 25];
export const pollMs = 2 * 60_000;
export const switchCooldownMs = 60_000;

export function rotationAction(
  { automatic, eligible, background, options, expected, actual, lastAttempt },
  now = Date.now(),
) {
  if (
    !automatic ||
    !eligible ||
    !expected ||
    actual !== expected ||
    now - lastAttempt < switchCooldownMs
  )
    return null;
  // Only an explicit click may use quick_switch, even with Orbit in focus.
  if (!background) return "auto_switch";
  return options?.background && options?.rotation
    ? "background_switch"
    : null;
}

function windowsFor(card, now, maxAge, model) {
  const age = now - card?.at * 1000;
  if (!(age >= 0 && age <= maxAge) || !card.rows?.length) return null;
  const windows = new Map();
  for (const row of card.rows) {
    if (model && row.group !== model) continue;
    const isUntouchedFull = row.time == null && row.fraction === 1;
    if (
      (!isUntouchedFull && !(Date.parse(row.time) > now)) ||
      !Number.isFinite(row.fraction) ||
      row.fraction < 0 ||
      row.fraction > 1 ||
      !(row.id || row.name)
    )
      return null;
    const key = JSON.stringify([row.group, row.id || row.name, row.window]);
    if (windows.has(key)) return null;
    windows.set(key, row.fraction);
  }
  return windows.size ? windows : null;
}

export function chooseAccount(state, threshold, now = Date.now(), model = "") {
  if (
    !threshold ||
    !thresholds.includes(threshold) ||
    !state.active ||
    state.notice
  )
    return null;
  if (
    new Set(state.list.map((c) => c.email.trim().toLowerCase())).size !==
    state.list.length
  )
    return null;
  const source = state.list.find((card) => card.email === state.active);
  if (!source?.has_snapshot) return null;
  const current = windowsFor(source, now, 60_000, model);
  if (!current || Math.min(...current.values()) > threshold / 100) return null;
  let best = null;
  let score = threshold / 100;
  const rank = (card) => {
    const tier =
      { free: 1, plus: 2, paid: 2, pro_trial: 2, pro: 3, ultra: 4 }[card.plan] ||
      0;
    const resets = card.rows
      .filter((r) => !model || r.group === model)
      .map((r) => Date.parse(r.time))
      .filter(Number.isFinite);
    const reset = resets.length ? Math.min(...resets) : Number.MAX_SAFE_INTEGER;
    return [tier, -reset, card.at];
  };
  for (const card of state.list) {
    if (!card.has_snapshot || !card.email || card.email === state.active)
      continue;
    if ((card.group || "") !== (source.group || "")) continue;
    const candidate = windowsFor(card, now, 60 * 60_000, model);
    if (!candidate || ![...current.keys()].every((key) => candidate.has(key)))
      continue;
    const remaining = Math.min(...candidate.values());
    const betterTie = () => {
      const other = rank(best);
      for (const [i, value] of rank(card).entries()) {
        if (value !== other[i]) return value > other[i];
      }
      return false;
    };
    if (remaining > score || (best && remaining === score && betterTie())) {
      best = card;
      score = remaining;
    }
  }
  return best;
}

export function forecast(card, now = Date.now()) {
  if (!card?.previous || !windowsFor(card, now, 3600000)) return null;
  const [at, previous] = card.previous;
  const span = (card.at - at) * 1000;
  if (span < pollMs || span > 86400000) return null;
  const estimates = [];
  for (const row of card.rows) {
    const rowTime = Date.parse(row.time);
    if (!Number.isFinite(rowTime)) continue;
    const old = previous.find(
      (r) =>
        r.group === row.group &&
        (r.id || r.name) === (row.id || row.name) &&
        r.window === row.window &&
        Date.parse(r.time) === rowTime,
    );
    const used = old?.fraction - row.fraction;
    if (!(used >= 0.01) || row.fraction === 0) continue;
    const end = card.at * 1000 + (row.fraction * span) / used;
    if (end > now && end < rowTime) estimates.push(end);
  }
  return estimates.length ? Math.min(...estimates) : null;
}

export function quotaLevel(card, now = Date.now()) {
  const values = windowsFor(card, now, 3600000);
  return values ? Math.round(Math.min(...values.values()) * 100) : null;
}

export function nextPoll(card, failures, now = Date.now()) {
  if (failures) return pollMs * 2 ** Math.min(4, failures);
  const level = quotaLevel(card, now);
  const base = level != null && level <= 20 ? 45_000 : pollMs;
  const resets = (card?.rows || [])
    .map((r) => Date.parse(r.time) - now)
    .filter((t) => t > 0);
  if (!resets.length) return base;
  return Math.min(base, Math.min(...resets) + 5000);
}

/**
 * Pure helper for toggling Antigravity Auto-Switch (BUG-29).
 * Leaves independent settings (`orbitAlerts`, `orbitHotSwitch`) untouched,
 * remembers prior `orbitBackground` / `orbitRotation` when turning on,
 * and restores them when turning off.
 */
export function applyAutoSwitchToggle(
  storage,
  options,
  currentThreshold,
  enabled,
  thresholdKey = "orbit.agy.switchThreshold",
  lastThresholdKey = "orbit.agy.lastThreshold",
) {
  const prevBgKey = "orbit.agy.prevBackground";
  const prevRotKey = "orbit.agy.prevRotation";
  if (enabled) {
    if (!currentThreshold) {
      if (storage.getItem(prevBgKey) === null) {
        storage.setItem(
          prevBgKey,
          storage.getItem("orbitBackground") === "yes" ? "yes" : "no",
        );
      }
      if (storage.getItem(prevRotKey) === null) {
        storage.setItem(
          prevRotKey,
          storage.getItem("orbitRotation") === "yes" ? "yes" : "no",
        );
      }
    }
    const remembered = Number(storage.getItem(lastThresholdKey));
    const nextThreshold =
      thresholds.includes(remembered) && remembered > 0 ? remembered : 10;
    storage.setItem(thresholdKey, String(nextThreshold));
    storage.setItem(lastThresholdKey, String(nextThreshold));
    storage.setItem("orbitBackground", "yes");
    storage.setItem("orbitRotation", "yes");
    return {
      threshold: nextThreshold,
      options: { ...options, background: true, rotation: true },
    };
  }
  if (currentThreshold > 0) {
    storage.setItem(lastThresholdKey, String(currentThreshold));
  }
  const hasPrevBg = storage.getItem(prevBgKey) !== null;
  const hasPrevRot = storage.getItem(prevRotKey) !== null;
  // On upgrade without saved prior flags, preserve existing background setting and stop rotation only (BUG-29).
  const restoreBg = hasPrevBg
    ? storage.getItem(prevBgKey) === "yes"
    : storage.getItem("orbitBackground") === "yes";
  const restoreRot =
    restoreBg && hasPrevRot && storage.getItem(prevRotKey) === "yes";
  storage.setItem(thresholdKey, "0");
  storage.setItem("orbitBackground", restoreBg ? "yes" : "no");
  storage.setItem("orbitRotation", restoreRot ? "yes" : "no");
  storage.removeItem(prevBgKey);
  storage.removeItem(prevRotKey);
  return {
    threshold: 0,
    options: { ...options, background: restoreBg, rotation: restoreRot },
  };
}
