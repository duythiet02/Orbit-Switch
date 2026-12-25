import english from "./en.json";

export let language =
  localStorage.getItem("orbitLanguage") === "en" ? "en" : "vi";
document.documentElement.lang = language;

export function setLanguage(next) {
  if (next !== "vi" && next !== "en") return;
  localStorage.setItem("orbitLanguage", next);
  language = next;
  document.documentElement.lang = next;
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
      pattern: new RegExp("^" + pattern + "$"),
      translation,
    };
  });

export function tr(text) {
  if (language !== "en" || typeof text !== "string") return text;
  if (Object.hasOwn(english, text)) return english[text];
  for (const { prefix, pattern, translation } of messages) {
    if (!text.startsWith(prefix)) continue;
    const match = pattern.exec(text);
    if (!match) continue;
    let index = 1;
    return translation.replace(placeholder, () => match[index++]);
  }
  return text;
}
