// Starts a real VS Code, with nothing but this extension and a copy of `examples/stock`. What it does there is in `index.js`.
//
//     node test/vscode/run.js <cns> [VS Code] [extension]
//
// VS Code is the program itself, and not the command `code`, which starts it and ends at once. The extension can be the folder
// that is in a `.vsix`. With CNS_CODE_ARGS=--ozone-platform=headless, there is no window.

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const own = path.join(__dirname, "../..");
const [cns, code = "/usr/share/code/code", extension = own] = process.argv.slice(2);
if (!cns) throw new Error("say where `cns` is");

const place = fs.mkdtempSync(path.join(os.tmpdir(), "cns-"));
const project = path.join(place, "stock");
fs.cpSync(path.join(own, "../../examples/stock"), project, { recursive: true });
fs.mkdirSync(path.join(place, "data/User"), { recursive: true });
const settings = { "commonSense.path": path.resolve(cns), "telemetry.telemetryLevel": "off", "update.mode": "none", "extensions.autoUpdate": false };
fs.writeFileSync(path.join(place, "data/User/settings.json"), JSON.stringify(settings));

const env = { ...process.env, CNS_TEST_PROJECT: project };
// Otherwise it would believe to be started by the VS Code that this terminal is in.
for (const name of Object.keys(env)) if (/^(VSCODE|ELECTRON)_/.test(name)) delete env[name];
const args = [
  project,
  `--extensionDevelopmentPath=${path.resolve(extension)}`,
  `--extensionTestsPath=${path.join(__dirname, "index.js")}`,
  `--user-data-dir=${path.join(place, "data")}`,
  `--extensions-dir=${path.join(place, "extensions")}`,
  "--disable-workspace-trust",
  "--skip-welcome",
  "--skip-release-notes",
  "--disable-gpu",
  "--no-sandbox",
  ...(process.env.CNS_CODE_ARGS ?? "").split(" ").filter(Boolean),
];
const { status, signal, error } = spawnSync(code, args, { env, stdio: "inherit", timeout: 180_000 });
fs.rmSync(place, { recursive: true, force: true });
if (error) throw error;
if (signal) throw new Error(`VS Code was ended by ${signal}`);
process.exitCode = status ?? 1;
