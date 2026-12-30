import { tr, locale } from "../lib/i18n.js";
import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RefreshCw, Sparkles } from "lucide-react";
import { findReferencePrice } from "../data/catalog.js";

const count = (n) => (n || 0).toLocaleString(locale());
const fmtCost = (n) =>
  (n || 0).toLocaleString(locale(), {
    style: "currency",
    currency: "USD",
    maximumFractionDigits: 5,
  });

export default function UsageView({
  routerUsage,
  onRefreshRouter,
  onMessage,
}) {
  const [source, setSource] = useState("all");
  const [data, setData] = useState(null);
  const [error, setError] = useState("");
  const [rates, setRates] = useState(() => {
    try {
      return JSON.parse(localStorage.orbitRates || "{}");
    } catch {
      return {};
    }
  });

  const mountedRef = React.useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  function scan() {
    setData(null);
    setError("");
    Promise.all([
      invoke("usage"),
      onRefreshRouter ? onRefreshRouter() : Promise.resolve(),
    ])
      .then(([res]) => {
        if (mountedRef.current) setData(res);
      })
      .catch((e) => {
        if (mountedRef.current) setError(String(e));
      });
  }

  useEffect(scan, []);

  // Merge sources cleanly
  const merged = {};
  const addMap = (map) => {
    for (const [id, nums] of Object.entries(map || {})) {
      if (!merged[id]) merged[id] = [0, 0, 0, 0, 0];
      for (let i = 0; i < 5; i++) merged[id][i] += nums[i] || 0;
    }
  };
  if (source === "all" || source === "desktop") addMap(data?.totals);
  if (source === "all" || source === "router") addMap(routerUsage);

  const rows = Object.entries(merged)
    .map(([id, nums]) => {
      const ref = findReferencePrice(id);
      const custom = Object.hasOwn(rates, id) ? rates[id] : null;
      const prices = custom || ref?.rates || [];
      const tokens = nums.slice(0, 4);
      const priced = tokens.every(
        (n, i) =>
          !n ||
          (prices[i] !== "" && prices[i] != null && Number(prices[i]) >= 0),
      );
      const total = tokens.reduce(
        (s, n, i) => s + (n * Number(prices[i] || 0)) / 1e6,
        0,
      );
      const allTok = tokens.reduce((a, b) => a + b, 0);
      return {
        id,
        nums,
        prices,
        isRef: !custom && !!ref,
        priced,
        total,
        allTok,
      };
    })
    .sort((a, b) => b.allTok - a.allTok);

  const totalTurns = rows.reduce((s, r) => s + r.nums[4], 0);
  const totalIn = rows.reduce((s, r) => s + r.nums[0], 0);
  const totalOut = rows.reduce((s, r) => s + r.nums[1], 0);
  const totalCache = rows.reduce((s, r) => s + r.nums[2], 0);
  const totalCost = rows.reduce((s, r) => s + (r.priced ? r.total : 0), 0);
  const maxTok = Math.max(1, ...rows.map((r) => r.allTok));

  function updatePrice(id, prices, i, v) {
    const a = [...prices];
    a[i] = v;
    const next = { ...rates, [id]: a };
    setRates(next);
    localStorage.orbitRates = JSON.stringify(next);
  }

  function applyRefPrices() {
    const next = { ...rates };
    for (const r of rows) {
      const ref = findReferencePrice(r.id);
      if (ref) next[r.id] = [...ref.rates];
    }
    setRates(next);
    localStorage.orbitRates = JSON.stringify(next);
    onMessage?.(
      tr("Đã áp dụng bảng giá tham khảo cho các model được nhận diện."),
    );
  }

  return (
    <>
      <div
        className="actions"
        style={{
          justifyContent: "space-between",
          flexWrap: "wrap",
          marginBottom: 14,
        }}
      >
        <div className="subtabs" style={{ marginBottom: 0 }}>
          {[
            ["all", tr("Tất cả nguồn")],
            ["desktop", "Antigravity Desktop"],
            ["router", tr("Local Router (phiên hiện tại)")],
          ].map(([id, label]) => (
            <button
              key={id}
              className={source === id ? "active" : ""}
              onClick={() => setSource(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <div className="actions">
          <button onClick={applyRefPrices} disabled={!rows.length}>
            <Sparkles /> {tr("Áp dụng giá tham khảo")}
          </button>
          <button onClick={scan}>
            <RefreshCw /> {tr("Tính lại")}
          </button>
        </div>
      </div>

      {error && <div className="warn">{tr(error)}</div>}
      {!data && !error && <p>{tr("Đang tổng hợp bộ đếm cục bộ…")}</p>}

      <div className="kpiGrid">
        <div className="kpi">
          <small>{tr("Tổng lượt gọi")}</small>
          <strong>{count(totalTurns)}</strong>
          <div className="kpiSub">
            {source !== "router"
              ? `${data?.files || 0} ${tr("tệp nhật ký")}`
              : tr("Local Router (phiên hiện tại)")}
          </div>
        </div>
        <div className="kpi">
          <small>{tr("Token đầu vào / đầu ra")}</small>
          <strong>{count(totalIn + totalOut)}</strong>
          <div className="kpiSub">
            {tr("Vào:")} {count(totalIn)} · {tr("Ra:")} {count(totalOut)}
          </div>
        </div>
        <div className="kpi">
          <small>{tr("Đọc từ Cache")}</small>
          <strong>{count(totalCache)}</strong>
          <div className="kpiSub">Cache</div>
        </div>
        <div className="kpi">
          <small>{tr("Ước tính chi phí")}</small>
          <strong>
            {rows.some((r) => r.priced) ? fmtCost(totalCost) : "—"}
          </strong>
          <div className="kpiSub">USD</div>
        </div>
      </div>

      <div className="card">
        <h3 style={{ marginBottom: 10 }}>{tr("Chi tiết theo Model")}</h3>
        {!rows.length ? (
          <p>
            {tr(
              "Chưa có bộ đếm tương thích cho nguồn này. Hoàn tất một lượt trò chuyện rồi bấm Tính lại.",
            )}
          </p>
        ) : (
          rows.map(({ id, nums, prices, isRef, priced, total, allTok }) => (
            <div
              key={id}
              style={{
                padding: "13px 0",
                borderTop: "1px solid var(--border)",
              }}
            >
              <div
                className="actions"
                style={{ justifyContent: "space-between", flexWrap: "wrap" }}
              >
                <div className="actions">
                  <b>{id}</b>
                  <span className="pill local">
                    {count(nums[4])} {tr("lượt")}
                  </span>
                  {isRef && (
                    <span className="pill free">{tr("Giá tham khảo")}</span>
                  )}
                </div>
                <strong style={{ fontVariantNumeric: "tabular-nums" }}>
                  {priced ? fmtCost(total) : tr("Thiếu giá")}
                </strong>
              </div>
              <div className="distBar">
                <div
                  className="distFill"
                  style={{ width: `${Math.max(2, (allTok / maxTok) * 100)}%` }}
                />
              </div>
              <div className="prices">
                {[
                  tr("Đầu vào"),
                  tr("Đầu ra"),
                  tr("Đọc cache"),
                  tr("Ghi cache"),
                ].map((label, i) => (
                  <label key={label}>
                    {label} <small>({count(nums[i])})</small>
                    <input
                      type="number"
                      min="0"
                      step="any"
                      placeholder="USD"
                      value={prices[i] ?? ""}
                      onChange={(e) =>
                        updatePrice(id, prices, i, e.target.value)
                      }
                    />
                  </label>
                ))}
              </div>
            </div>
          ))
        )}
        {data?.skipped > 0 && (
          <p style={{ marginTop: 10 }}>
            {tr("Bỏ qua")} {data.skipped} {tr("tệp hoặc dòng không đọc được.")}
          </p>
        )}
      </div>
    </>
  );
}
