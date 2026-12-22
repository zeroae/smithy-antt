#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "../..");
const NPM_DIR = path.resolve(__dirname, "..");
const DIST_DIR = path.join(NPM_DIR, "dist");

function parseArgs(argv) {
  let version = null;
  const binaries = new Map();
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--version") {
      version = argv[++i];
    } else if (argv[i] === "--binary") {
      const spec = argv[++i];
      const eq = spec.indexOf("=");
      if (eq < 1) throw new Error(`invalid --binary spec: ${spec}`);
      binaries.set(spec.slice(0, eq), path.resolve(spec.slice(eq + 1)));
    }
  }
  if (!version) {
    const cargo = fs.readFileSync(path.join(ROOT, "Cargo.toml"), "utf8");
    const m = cargo.match(/^version\s*=\s*"([^"]+)"/m);
    if (!m) throw new Error("could not determine version from Cargo.toml");
    version = m[1];
  }
  return { version, binaries };
}

function writeJson(file, obj) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(obj, null, 2) + "\n");
}

function main() {
  const { version, binaries } = parseArgs(process.argv.slice(2));
  fs.rmSync(DIST_DIR, { recursive: true, force: true });
  fs.mkdirSync(DIST_DIR, { recursive: true });

  const common = {
    version,
    license: "Apache-2.0",
    repository: {
      type: "git",
      url: "git+https://github.com/zeroae/smithy-antt.git",
    },
    homepage: "https://github.com/zeroae/smithy-antt#readme",
    engines: { node: ">=18" },
  };

  const optionalDependencies = {};

  for (const [platform, binPath] of binaries.entries()) {
    const [osName, cpuName] = platform.split("-");
    const pkgName = `@zeroae/smithy-antt-${platform}`;
    const pkgDir = path.join(DIST_DIR, `zeroae-smithy-antt-${platform}`);
    const destBin = path.join(pkgDir, "bin", "smithy-antt");
    fs.mkdirSync(path.dirname(destBin), { recursive: true });
    fs.copyFileSync(binPath, destBin);
    fs.chmodSync(destBin, 0o755);
    fs.copyFileSync(path.join(ROOT, "LICENSE"), path.join(pkgDir, "LICENSE"));
    writeJson(path.join(pkgDir, "package.json"), {
      name: pkgName,
      description: `Prebuilt smithy-antt compiler binary for ${platform}`,
      ...common,
      os: [osName],
      cpu: [cpuName],
      files: ["bin", "LICENSE"],
    });
    optionalDependencies[pkgName] = version;
  }

  for (const [dirName, pkgName] of [
    ["zeroae-smithy-antt", "@zeroae/smithy-antt"],
    ["smithy-antt", "smithy-antt"],
  ]) {
    const pkgDir = path.join(DIST_DIR, dirName);
    const destLauncher = path.join(pkgDir, "bin", "smithy-antt.js");
    fs.mkdirSync(path.dirname(destLauncher), { recursive: true });
    fs.copyFileSync(path.join(NPM_DIR, "bin", "smithy-antt.js"), destLauncher);
    fs.chmodSync(destLauncher, 0o755);
    fs.copyFileSync(path.join(ROOT, "LICENSE"), path.join(pkgDir, "LICENSE"));
    fs.copyFileSync(path.join(ROOT, "README.md"), path.join(pkgDir, "README.md"));
    const manifest = {
      name: pkgName,
      description:
        "Compiler from AWS Smithy models (JSON AST v2 and .smithy IDL + mathematical overlays) to checked AnTT formal libraries",
      ...common,
      keywords: ["smithy", "antt", "compiler", "aws", "formal-verification"],
      bin: { "smithy-antt": "bin/smithy-antt.js" },
      files: ["bin", "LICENSE", "README.md"],
    };
    if (Object.keys(optionalDependencies).length > 0) {
      manifest.optionalDependencies = optionalDependencies;
    }
    writeJson(path.join(pkgDir, "package.json"), manifest);
  }

  console.log(`Assembled npm packages for v${version} in ${DIST_DIR}`);
}

main();
