import React from "react";
import { tr } from "../lib/i18n.js";

const google = [
  "Free",
  "Plus",
  "Pro",
  "Ultra",
  "Business",
  "Enterprise",
  "Edu",
];
const claude = ["Free", "Pro", "Max", "Team", "Enterprise"];
const plans = {
  agy: google,
  gemini_cli: google,
  claude,
  claude_code: claude,
  codex: ["Free", "Go", "Plus", "Pro", "Team", "Business", "Enterprise", "Edu"],
};

export default function AccountPlan({
  app,
  card,
  busy,
  onChange,
  compact = false,
  privacy = false,
}) {
  const detected = card.detected_plan;
  const manual = card.manual_plan || "";
  const options = plans[app] || [
    ...new Set([...google, ...claude, ...plans.codex]),
  ];
  const label = tr("Gói đăng ký");
  const names = {
    paid: "Pro / Ultra",
    pro_trial: "Pro Trial",
    api_key: "API Key",
  };
  const key = (manual || card.plan || "").toLowerCase();
  const title =
    names[key] ||
    [...google, ...claude, ...plans.codex].find((p) => p.toLowerCase() === key);
  if (compact) {
    return title ? <span className={"planBadge " + key}>{title}</span> : null;
  }
  if (app === "agy") {
    const next = card.plan_locked
      ? { free: "pro", pro: "ultra" }[key] || ""
      : "free";
    const hint = [
      card.plan_locked ? tr("Thủ công") : tr("Tự động"),
      "→",
      next ? next[0].toUpperCase() + next.slice(1) : tr("Tự động"),
    ].join(" ");
    return (
      <button
        type="button"
        className={"planBadge " + (key || "unknown")}
        title={hint}
        aria-label={[label, privacy ? "" : card.email, title, hint]
          .filter(Boolean)
          .join(" · ")}
        disabled={!!busy}
        onClick={() => onChange(next)}
      >
        {title || tr("Tự động")}
      </button>
    );
  }
  const native = app === "codex" || app === "claude_code";
  if (native && title && !manual) {
    return (
      <span className={"planBadge " + key} title={tr("Tự động nhận diện")}>
        {title}
      </span>
    );
  }
  return (
    <label className="accountPlan">
      {!native && label}
      <select
        className={
          native && manual ? "planBadge " + manual.toLowerCase() : undefined
        }
        aria-label={privacy ? label : label + " · " + (card.email || card.label)}
        disabled={!!busy}
        value={manual}
        onChange={(event) => onChange(event.target.value)}
      >
        <option value="">
          {detected ? detected + " · " + tr("Tự động") : tr("Chọn gói")}
        </option>
        {options.map((plan) => (
          <option key={plan} value={plan}>
            {plan}
          </option>
        ))}
      </select>
    </label>
  );
}
