const { readFileSync } = require("node:fs");
const { homedir } = require("node:os");
const path = require("node:path");

const binary = readFileSync(process.argv[2]);
const prefixes = [homedir(), path.dirname(__dirname), "/Users/"].map((value) =>
  value.toLowerCase().replaceAll("\\", "/"),
);

// Wide strings in the executable may start at either byte alignment.
for (const [encoding, offset] of [
  ["utf8", 0],
  ["utf16le", 0],
  ["utf16le", 1],
]) {
  const text = binary
    .toString(encoding, offset)
    .toLowerCase()
    .replaceAll("\\", "/");
  if (prefixes.some((prefix) => text.includes(prefix))) {
    throw new Error("Local path found in release executable");
  }
}
