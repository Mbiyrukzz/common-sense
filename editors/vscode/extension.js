// Starts `cns lsp`, which finds mistakes, formats and knows where tests are. What is here is only what an
// editor has to do itself: finding `cns`, and running a test in the terminal.

// @ts-check
const { execFile } = require("node:child_process");
const os = require("node:os");
const path = require("node:path");
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");

const DOWNLOADS = "https://github.com/Mbiyrukzz/common-sense/releases";

/** @type {LanguageClient | undefined} */
let client;

/** Where `cns` is. A project cannot change this, as `package.json` says. */
function program() {
  const set = vscode.workspace.getConfiguration("commonSense").get("path", "cns").trim() || "cns";
  return set.startsWith("~/") ? path.join(os.homedir(), set.slice(2)) : set;
}

/** Why `cns` cannot be used, if it cannot. */
function problem() {
  return new Promise((resolve) => {
    // Not in the folder of the project, which could have a `cns` of its own.
    execFile(program(), ["help"], { cwd: os.homedir(), timeout: 10_000 }, (error, out) => {
      if (error && "code" in error && error.code === "ENOENT") {
        resolve(`There is no \`${program()}\`, so there are only colours.`);
      } else if (error) {
        resolve(`\`${program()}\` does not work: ${error.message}`);
      } else if (!/^ {2}lsp\b/m.test(out)) {
        resolve(`\`${program()}\` is too old to find mistakes while you type.`);
      } else {
        resolve(undefined);
      }
    });
  });
}

async function start() {
  const why = await problem();
  if (why) {
    // Nobody has to answer this, so nothing waits for it.
    vscode.window.showWarningMessage(why, "Get cns", "Say where it is").then((answer) => {
      if (answer === "Get cns") vscode.env.openExternal(vscode.Uri.parse(DOWNLOADS));
      if (answer === "Say where it is") {
        vscode.commands.executeCommand("workbench.action.openSettings", "commonSense.path");
      }
    });
    return;
  }
  client = new LanguageClient(
    "commonSense",
    "Common Sense",
    { command: program(), args: ["lsp"], options: { cwd: os.homedir() } },
    {
      documentSelector: [
        { scheme: "file", language: "cns" },
        { scheme: "untitled", language: "cns" },
      ],
      initializationOptions: { runTest: true },
    },
  );
  await client.start();
}

async function stop() {
  const old = client;
  client = undefined;
  // It can have ended by itself, and then there is nothing to stop.
  await old?.stop().catch(() => {});
}

/** One start or stop after the other, however fast somebody asks for them. */
let last = Promise.resolve();
function restart() {
  last = last.then(stop).then(start).catch((error) => {
    vscode.window.showErrorMessage(`cns lsp does not start: ${error.message}`);
  });
  return last;
}

/** @param {{ folder: string, file: string, name: string }} test */
async function runTest({ folder, file, name }) {
  // `cns test` reads files from the disk.
  const unsaved = vscode.workspace.textDocuments.filter((open) => open.languageId === "cns" && !open.isUntitled);
  await Promise.all(unsaved.filter((open) => open.isDirty).map((open) => open.save()));
  const uri = vscode.Uri.file(folder);
  const task = new vscode.Task(
    { type: "process" },
    vscode.workspace.getWorkspaceFolder(uri) ?? vscode.TaskScope.Global,
    name,
    "cns",
    // Without a shell, which could take something in the name for a command.
    new vscode.ProcessExecution(program(), ["test", file, name], { cwd: folder }),
    [],
  );
  task.presentationOptions = { reveal: vscode.TaskRevealKind.Always, clear: true, focus: false };
  return vscode.tasks.executeTask(task);
}

/** @param {vscode.ExtensionContext} context */
async function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand("commonSense.runTest", runTest),
    vscode.commands.registerCommand("commonSense.restart", restart),
    vscode.workspace.onDidChangeConfiguration((change) => {
      if (change.affectsConfiguration("commonSense.path")) restart();
    }),
  );
  await restart();
}

module.exports = { activate, deactivate: () => last.then(stop) };
