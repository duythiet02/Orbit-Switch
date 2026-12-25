import { tr } from "../lib/i18n.js";
import React from "react";
import {
  Sparkles,
  Command,
  Sun,
  Layers,
  Waypoints,
  Server,
  Zap,
  Cpu,
  HardDrive,
} from "lucide-react";
import { PRESET_BY_VENDOR, TIER_LABELS } from "../data/catalog.js";

export function Glyph({ vendor, color }) {
  const map = {
    Gemini: Sparkles,
    OpenAI: Command,
    "OpenAI Chat": Command,
    Anthropic: Sun,
    DeepSeek: Layers,
    OpenRouter: Waypoints,
    "OpenRouter Free": Waypoints,
    Groq: Zap,
    Cerebras: Cpu,
    "Ollama Local": HardDrive,
    "LM Studio": HardDrive,
    "9Router Local": Waypoints,
  };
  const Icon = map[vendor] || Server;
  const c = color || PRESET_BY_VENDOR[vendor]?.color || "#617583";
  return (
    <span className="glyph" style={{ "--color": c }}>
      <Icon size={18} />
    </span>
  );
}

export function TierBadge({ tier }) {
  const info = TIER_LABELS[tier];
  if (!info) return null;
  return <span className={`pill ${info.cls}`}>{tr(info.text)}</span>;
}

export function Sky() {
  return (
    <svg className="sky" viewBox="0 0 380 190" fill="none" aria-hidden="true">
      <defs>
        <radialGradient id="orbit-planet" cx=".3" cy=".17" r=".85">
          <stop stopColor="#d2ffea" />
          <stop offset=".42" stopColor="#6bdebc" />
          <stop offset=".8" stopColor="#2d987e" />
          <stop offset="1" stopColor="#136656" />
        </radialGradient>
        <pattern
          id="orbit-stars"
          width="39"
          height="35"
          patternUnits="userSpaceOnUse"
        >
          <circle cx="13" cy="11" r="1" fill="#fff" opacity=".24" />
        </pattern>
      </defs>
      <path fill="url(#orbit-stars)" d="M0 0h380v190H0z" />
      <g transform="rotate(-25 225 95)">
        {[0, 1, 2].map((n) => (
          <ellipse
            key={n}
            cx="225"
            cy="95"
            rx={115 + n * 39}
            ry={32 + n * 27}
            stroke="#b2fee3"
            opacity={0.5 - n * 0.13}
          />
        ))}
        <circle cx="225" cy="95" r="61" fill="url(#orbit-planet)" />
        <path
          d="M110 95a115 32 0 0 0 230 0"
          stroke="#b7ffe4"
          strokeWidth="1.6"
        />
        <circle cx="115" cy="54" r="9" fill="#ffbd88" />
        <circle cx="299" cy="119" r="4" fill="white" />
      </g>
      <path
        d="M325 127l2 7 7 2-7 2-2 7-2-7-7-2 7-2zM137 27l2 6 6 2-6 2-2 6-2-6-6-2 6-2z"
        fill="#d7ffef"
      />
    </svg>
  );
}
