import React from "react";

export default function AutoSwitchToggle({
  checked,
  disabled = false,
  title,
  subtitle,
  badge,
  onChange,
  children,
  switchLabel,
}) {
  return (
    <div className={"autoSwitchBar" + (checked ? " on" : "")}>
      <div className="autoSwitchMain">
        <label className="toggleSwitch">
          <input
            type="checkbox"
            role="switch"
            aria-checked={checked}
            aria-label={switchLabel || title}
            checked={checked}
            disabled={disabled}
            onChange={(e) => onChange(e.target.checked)}
          />
          <span className="toggleTrack" aria-hidden="true">
            <span className="toggleThumb" />
          </span>
        </label>
        <div className="autoSwitchText">
          <div className="autoSwitchTitle">
            <strong>{title}</strong>
            {badge && (
              <span className={"autoSwitchBadge" + (checked ? " on" : "")}>
                {badge}
              </span>
            )}
          </div>
          {subtitle && <small className="autoSwitchSub">{subtitle}</small>}
        </div>
      </div>
      {children && <div className="autoSwitchControls">{children}</div>}
    </div>
  );
}
