#!/usr/bin/env node
"use strict";

const { spawnSync } = require("node:child_process");
const path = require("node:path");

const PLATFORMS = Object.keys(require("../package.json").optionalDependencies || {})
  .map((name) => name.replace(/^@zeroae\/smithy-antt-/, ""));

function resolveBinary() {
  if (process.env.SMITHY_ANTT_BINARY) return process.env.SMITHY_ANTT_BINARY;
  const platform = `${process.platform}-${process.arch}`;
  try {
    return require.resolve(`@zeroae/smithy-antt-${platform}/bin/smithy-antt`);
  } catch {
    // Fall back to a cargo-installed `smithy-antt` binary on PATH if present.
    const probe = spawnSync("smithy-antt", ["--version"], { stdio: "ignore" });
    if (probe.status === 0) return "smithy-antt";
    process.stderr.write(
      `smithy-antt: no prebuilt binary for ${platform} (packaged: ${PLATFORMS.join(", ") || "none"}).\n` +
        "Install the Rust CLI directly with `cargo install smithy-antt`, or set SMITHY_ANTT_BINARY.\n",
    );
    process.exit(2);
  }
}

const bin = resolveBinary();
const res = spawnSync(bin, process.argv.slice(2), { stdio: "inherit" });
if (res.error) {
  process.stderr.write(`smithy-antt: failed to launch ${path.basename(bin)}: ${res.error.message}\n`);
  process.exit(2);
}
process.exit(res.status ?? 1);
