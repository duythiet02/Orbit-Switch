import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

function findDuplicateKeys(jsonText) {
  const duplicates = [];
  const stack = [];
  let i = 0;
  let expectingKey = false;
  while (i < jsonText.length) {
    const ch = jsonText[i];
    if (/\s/.test(ch)) {
      i++;
      continue;
    }
    if (ch === "{") {
      stack.push(new Set());
      expectingKey = true;
      i++;
      continue;
    }
    if (ch === "}") {
      stack.pop();
      expectingKey = false;
      i++;
      continue;
    }
    if (ch === ",") {
      expectingKey = stack.length > 0;
      i++;
      continue;
    }
    if (ch === ":") {
      expectingKey = false;
      i++;
      continue;
    }
    if (ch === '"') {
      let end = i + 1;
      while (end < jsonText.length) {
        if (jsonText[end] === "\\") {
          end += 2;
          continue;
        }
        if (jsonText[end] === '"') break;
        end++;
      }
      const key = JSON.parse(jsonText.slice(i, end + 1));
      if (expectingKey && stack.length > 0) {
        const seen = stack[stack.length - 1];
        if (seen.has(key)) duplicates.push(key);
        seen.add(key);
        expectingKey = false;
      }
      i = end + 1;
      continue;
    }
    i++;
  }
  return duplicates;
}

test("en.json has no duplicate keys", () => {
  const raw = fs.readFileSync(
    path.resolve(process.cwd(), "src/lib/en.json"),
    "utf8",
  );
  assert.deepEqual(findDuplicateKeys(raw), []);
});

import {
  formatResumePhase,
  resolveTargetLabel,
} from "../src/lib/codexResumeLogic.js";

test("resolveTargetLabel prefers draft over stale state and masks privacy (BUG-06)", () => {
  assert.equal(
    resolveTargetLabel(
      { card: { label: "Draft B" } },
      { target_label: "Old A", target: "a" },
      [{ id: "a", label: "Old A" }],
      false,
    ),
    "Draft B",
  );
  assert.equal(
    resolveTargetLabel(
      { card: { label: "Draft B" } },
      { target_label: "Old A", target: "a" },
      [],
      true,
    ),
    "••••••",
  );
  const source = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/CodexResume.jsx"),
    "utf8",
  );
  assert.match(source, /resolveTargetLabel\(draft, state, list, privacy\)/);
  assert.match(source, /createPortal\(/);
});

test("formatResumePhase distinguishes continuous vs one-shot watching (BUG-15)", () => {
  assert.match(
    formatResumePhase({ phase: "watching", continuous: true }),
    /liên tục/,
  );
  assert.match(
    formatResumePhase({ phase: "watching", continuous: false }),
    /8 giờ/,
  );
});

test("BUG-26: dynamic Google/Accounts messages translate to English with zero Vietnamese diacritics", () => {
  const en = JSON.parse(
    fs.readFileSync(path.resolve(process.cwd(), "src/lib/en.json"), "utf8"),
  );
  const placeholder = /\{\w*\}/g;
  const templates = Object.entries(en)
    .filter(([key]) => key.includes("{"))
    .map(([key, translation]) => {
      const parts = key.split(placeholder);
      const pattern = parts
        .map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
        .join("(.+?)");
      return {
        prefix: parts[0],
        pattern: new RegExp("^" + pattern + "$", "s"),
        translation,
      };
    });
  const translateEn = (text) => {
    if (Object.hasOwn(en, text)) return en[text];
    for (const { prefix, pattern, translation } of templates) {
      if (!text.startsWith(prefix)) continue;
      const match = pattern.exec(text);
      if (!match) continue;
      let i = 1;
      return translation.replace(placeholder, () => translateEn(match[i++]));
    }
    return text;
  };
  const viDiacritics =
    /[àáảãạăắằẳẵặâấầẩẫậèéẻẽẹêếềểễệìíỉĩịòóỏõọôốồổỗộơớờởỡợùúủũụưứừửữựỳýỷỹỵđĐ]/;
  const samples = [
    "Không xác minh được dịch vụ Antigravity khởi động lại sau khi đổi tài khoản. Đã khôi phục phiên cũ và xác minh qua CLI.",
    "Không xác minh được phiên qua CLI sau khi chuyển (CLI timeout). Đã khôi phục và xác minh phiên CLI cũ, nhưng chưa xác minh lại dịch vụ nền Desktop.",
    "Dịch vụ Antigravity chưa đồng bộ sang tài khoản mới. Chưa xác minh được trạng thái tài khoản sau khi khôi phục. Hãy kiểm tra lại đăng nhập trước khi tiếp tục.",
    "Phiên đã lưu của tài khoản này đã hết hạn hoặc bị đăng xuất trên CLI. Khôi phục phiên cũ thất bại. Hãy đóng Antigravity và đăng nhập lại qua Chrome.",
    "Đã chuyển sang test@example.com (giữ nguyên phiên cũ). Chưa đọc được hạn mức mới.",
    "Đã chuyển phiên CLI sang test@example.com. Cửa sổ Antigravity đang mở được giữ nguyên — hãy kiểm tra tài khoản trong ứng dụng trước khi tiếp tục.",
    "Đã đổi phiên CLI và khởi động lại dịch vụ nền sang test@example.com. Hãy kiểm tra tài khoản trong cửa sổ Antigravity (Reload Window nếu giao diện vẫn giữ phiên cũ).",
    "Chưa xác minh được phiên qua CLI sau đăng nhập (CLI timeout). Đã giữ lại phiên trước đó.",
    "Phiên Codex có thông tin workspace mâu thuẫn.",
    "Hạn mức một số tài khoản dự phòng đã hết và một số khác gặp lỗi kiểm tra.",
    "Orbit đang bận xử lý khóa phiên. Đợi thử lại.",
    "Đang xử lý khác · đợi thử lại",
    ", nhưng chưa lưu được phiên tự động. Hãy bấm Lưu phiên để lưu lại.",
  ];
  for (const s of samples) {
    const out = translateEn(s);
    assert.notEqual(out, s, `Untranslated message: ${s}`);
    assert.ok(!viDiacritics.test(out), `Vietnamese left in EN output: ${out}`);
  }
});
