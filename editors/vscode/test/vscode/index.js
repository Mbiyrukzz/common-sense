// Runs inside of VS Code, see `run.js`.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

const project = process.env.CNS_TEST_PROJECT;

/** Waits until this gives something. */
async function until(what, get) {
  const end = Date.now() + 30_000;
  for (;;) {
    const got = await get();
    if (got) return got;
    if (Date.now() > end) throw new Error(`it never happens: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

const open = (file) => vscode.workspace.openTextDocument(path.join(project, file));
const mistakes = (document) => vscode.languages.getDiagnostics(document.uri).filter((mistake) => mistake.source === "cns");

/** Replaces a text that is there once, without saving. */
async function replace(document, from, to) {
  const text = document.getText();
  assert.equal(text.split(from).length, 2, from);
  const at = text.indexOf(from);
  const edit = new vscode.WorkspaceEdit();
  edit.replace(document.uri, new vscode.Range(document.positionAt(at), document.positionAt(at + from.length)), to);
  assert.ok(await vscode.workspace.applyEdit(edit));
}

const tests = {
  async "a mistake comes, also in files that are not open, and goes"() {
    const shop = await open("src/shop.cns");
    assert.equal(shop.languageId, "cns");
    await vscode.window.showTextDocument(shop);
    await replace(shop, "id: Option<String>\n", "id: Option<String>\n    day: Int\n");
    const buying = vscode.Uri.file(path.join(project, "src/buying.cns"));
    const [mistake] = await until("a mistake", () => {
      const found = vscode.languages.getDiagnostics(buying);
      return found.length > 0 && found;
    });
    assert.match(mistake.message, /day/);
    assert.equal(mistake.severity, vscode.DiagnosticSeverity.Error);
    await replace(shop, "id: Option<String>\n    day: Int\n", "id: Option<String>\n");
    await until("no mistake", () => vscode.languages.getDiagnostics().every(([, found]) => found.length === 0));
  },

  async "saving formats"() {
    const shop = await open("src/shop.cns");
    const before = shop.getText();
    await vscode.window.showTextDocument(shop);
    // VS Code itself needs a while after the start until it formats anything.
    await until("it is formatted", async () => {
      await replace(shop, "let changed = change", "let   changed=change");
      // What Ctrl+S does.
      await vscode.commands.executeCommand("workbench.action.files.save");
      assert.ok(!shop.isDirty);
      assert.equal(fs.readFileSync(shop.uri.fsPath, "utf8"), shop.getText());
      if (shop.getText() === before) return true;
      await replace(shop, "let   changed=change", "let changed = change");
      await new Promise((resolve) => setTimeout(resolve, 500));
    });
  },

  async "a test can be run"() {
    const tests = await open("src/shop_test.cns");
    await vscode.window.showTextDocument(tests);
    const above = await until("the tests", async () => {
      const found = await vscode.commands.executeCommand("vscode.executeCodeLensProvider", tests.uri);
      return found.length > 0 && found;
    });
    assert.deepEqual(above.map((lens) => lens.command.title), ["Run test", "Run test", "Run test"]);
    const { command, arguments: args } = above[0].command;
    for (const [from, to, code] of [["== 404", "== 405", 3], ["== 405", "== 404", 0]]) {
      // It is not saved, but what counts is what one can see.
      await replace(tests, `"/stock/tea")).status ${from}`, `"/stock/tea")).status ${to}`);
      const ended = new Promise((resolve) => {
        const listener = vscode.tasks.onDidEndTaskProcess((event) => {
          listener.dispose();
          resolve(event.exitCode);
        });
      });
      await vscode.commands.executeCommand(command, ...args);
      assert.equal(await ended, code);
    }
  },

  async "without cns, there are still colours, and it can come later"() {
    const settings = vscode.workspace.getConfiguration("commonSense");
    const cns = settings.get("path");
    const shop = await open("src/shop.cns");
    await replace(shop, "let changed =", "let changes =");
    await until("a mistake", () => mistakes(shop).length > 0);
    await settings.update("path", "/nowhere/cns", vscode.ConfigurationTarget.Global);
    await until("nobody looks for mistakes", () => mistakes(shop).length === 0);
    assert.equal(shop.languageId, "cns");
    await settings.update("path", cns, vscode.ConfigurationTarget.Global);
    await until("a mistake", () => mistakes(shop).length > 0);
    await replace(shop, "let changes =", "let changed =");
    await until("no mistake", () => mistakes(shop).length === 0);
  },
};

exports.run = async () => {
  for (const [name, test] of Object.entries(tests)) {
    try {
      await test();
      console.log(`ok: ${name}`);
    } catch (error) {
      console.log(`not ok: ${name}`);
      throw error;
    }
  }
};
