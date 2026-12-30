const { readFileSync } = require("node:fs");
const { homedir, tmpdir } = require("node:os");
const path = require("node:path");

const target = process.argv[2];
if (!target) {
  throw new Error("Usage: node src-tauri/check-paths.cjs <binary-path>");
}

const binary = readFileSync(target);
const rawPrefixes = [
  homedir(),
  tmpdir(),
  process.env.CARGO_HOME,
  process.env.RUSTUP_HOME,
  process.env.CARGO_TARGET_DIR,
  path.dirname(__dirname),
  "/Users/",
].filter(Boolean);
const prefixes = [...new Set(rawPrefixes.map((value) =>
  value.toLowerCase().replace(/\\+/g, "/").replace(/\/$/, ""),
))];

// Wide strings in the executable may start at either byte alignment.
for (const [encoding, offset] of [
  ["utf8", 0],
  ["utf16le", 0],
  ["utf16le", 1],
]) {
  const text = binary
    .toString(encoding, offset)
    .toLowerCase()
    .replace(/\\+/g, "/");
  if (prefixes.some((prefix) => text.includes(prefix))) {
    throw new Error("Local path found in release executable");
  }
}
