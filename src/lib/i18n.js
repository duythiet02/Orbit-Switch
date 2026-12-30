import english from "./en.json";

const hasStorage = typeof localStorage !== "undefined";
const hasDocument = typeof document !== "undefined";

export let language =
  hasStorage && localStorage.getItem("orbitLanguage") === "vi" ? "vi" : "en";
if (hasDocument) document.documentElement.lang = language;

export function setLanguage(next) {
  if (next !== "vi" && next !== "en") return;
  if (hasStorage) localStorage.setItem("orbitLanguage", next);
  language = next;
  if (hasDocument) document.documentElement.lang = next;
}

export const locale = () => (language === "en" ? "en-US" : "vi-VN");

// Rust may include a path, account label or status code in its messages.
// Match only known formats and preserve the interpolated values verbatim.
const placeholder = /\{\w*\}/g;
const messages = Object.entries(english)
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

export function translate(text, lang = language) {
  if (lang !== "en" || typeof text !== "string") return text;
  if (Object.hasOwn(english, text)) return english[text];
  for (const { prefix, pattern, translation } of messages) {
    if (!text.startsWith(prefix)) continue;
    const match = pattern.exec(text);
    if (!match) continue;
    let index = 1;
    return translation.replace(placeholder, () =>
      translate(match[index++], lang),
    );
  }
  return text;
}

export function tr(text) {
  return translate(text, language);
}
