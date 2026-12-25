const { spawnSync } = require("node:child_process");
const { homedir, tmpdir } = require("node:os");
const path = require("node:path");

const env = process.env;
const flags = env.CARGO_ENCODED_RUSTFLAGS
  ? env.CARGO_ENCODED_RUSTFLAGS.split("\x1f")
  : (env.RUSTFLAGS || "").split(/ +/).filter(Boolean);

// Rust applies the last matching prefix, so put specific paths last.
const roots = new Set([
  homedir(),
  tmpdir(),
  env.CARGO_HOME,
  env.RUSTUP_HOME,
  env.CARGO_TARGET_DIR,
  path.dirname(__dirname),
]);
for (const root of roots) {
  if (!root) continue;
  const absolute = path.resolve(root);
  for (const prefix of new Set([absolute, absolute.toLowerCase()])) {
    for (const spelling of new Set([prefix, prefix.replaceAll("\\", "/")])) {
      flags.push(`--remap-path-prefix=${spelling}=/build`);
    }
  }
}

const result = spawnSync("cargo", process.argv.slice(2), {
  stdio: "inherit",
  env: { ...env, CARGO_ENCODED_RUSTFLAGS: flags.join("\x1f") },
});
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
