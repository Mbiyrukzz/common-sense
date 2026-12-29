// The colours come from patterns, and the compiler knows nothing about them. So this compares what both take
// each word for, in all programs of the project.

const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const oniguruma = require("vscode-oniguruma");
const { INITIAL, Registry, parseRawGrammar } = require("vscode-textmate");

const syntaxes = path.join(__dirname, "../syntaxes");
const root = path.join(__dirname, "../../..");

const files = {
  "source.cns": path.join(syntaxes, "cns.tmLanguage.json"),
  "markdown.cns.codeblock": path.join(syntaxes, "markdown.tmLanguage.json"),
  // Only what makes trouble in the real ones: something that begins in a query and has no end there.
  "source.sql": path.join(__dirname, "sql.tmLanguage.json"),
  "text.html.markdown": path.join(__dirname, "page.tmLanguage.json"),
};

const wasm = fs.readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm"));
const registry = new Registry({
  onigLib: oniguruma.loadWASM(wasm).then(() => ({
    createOnigScanner: (patterns) => new oniguruma.OnigScanner(patterns),
    createOnigString: (text) => new oniguruma.OnigString(text),
  })),
  loadGrammar: async (scope) => {
    const file = files[scope];
    return file ? parseRawGrammar(fs.readFileSync(file, "utf8"), file) : null;
  },
  getInjections: (scope) => (scope === "text.html.markdown" ? ["markdown.cns.codeblock"] : []),
});

/** The names of each character: what a theme goes by. */
async function colours(text, scope = "source.cns") {
  const grammar = await registry.loadGrammar(scope);
  const all = [];
  let state = INITIAL;
  for (const line of text.split("\n")) {
    const { tokens, ruleStack } = grammar.tokenizeLine(line, state);
    state = ruleStack;
    for (const token of tokens) {
      const names = token.scopes.slice(1).join(" ");
      for (let at = token.startIndex; at < token.endIndex; at++) all.push(names);
    }
    // The end of the line, which has no colour.
    all.length = all.length - (tokens.at(-1).endIndex - line.length);
    all.push("");
  }
  return all;
}

const KEYWORD = /\b(keyword\.(?!operator)|storage\.|constant\.language|variable\.language)/;
/** What the innermost names say. */
const KINDS = {
  comment: (names) => /\bcomment\.line\.double-slash\.cns/.test(names),
  keyword: (names) => KEYWORD.test(names),
  number: (names) => /\bconstant\.numeric[.\w]*$/.test(names),
  // The path in an import looks like one word.
  sign: (names, word) =>
    /\b(keyword\.operator|punctuation)[.\w-]*$/.test(names) || (word === "/" && names === "entity.name.namespace.cns"),
  // These are only words of the language in some places, and names in all others.
  name: (names, word) =>
    /\b(entity\.name|variable\.other)[.\w-]*$/.test(names) ||
    (["test", "with", "faults", "limit", "as", "from", "extern", "type", "unsafe"].includes(word) && KEYWORD.test(names)),
};
const IN_TEXT = /\b(string\.quoted\.double\.cns|meta\.embedded\.block\.sql\.cns)/;

/** What is around the code in the innermost `${...}`. */
const inner = (names) => names.slice(Math.max(0, names.lastIndexOf("meta.embedded.expression.cns")));

/** Asks the compiler what each word of all programs is. */
function programs() {
  const args = "test -q -p cns-syntax --lib -- --ignored --nocapture words".split(" ");
  const out = execFileSync("cargo", args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 });
  const programs = [];
  for (const line of out.split("\n")) {
    const [kind, ...rest] = line.split(" ");
    if (kind === "file") programs.push({ file: rest.join(" "), words: [] });
    else if (rest.length === 2) programs.at(-1)?.words.push([kind, ...rest.map(Number)]);
  }
  return programs;
}

/** Whether the colours from `start` to `end` fit what the compiler says. */
function fits(kind, names, text, start, end) {
  const depth = (names) => (names.match(/string\.quoted\.double\.cns|meta\.query\.cns/g) ?? []).length;
  switch (kind) {
    case "string":
    case "query": {
      const open = names[kind === "string" ? start : start + 3];
      const close = names[end - 1];
      return (
        /string\.begin\.cns$/.test(open) &&
        /string\.end\.cns$/.test(close) &&
        depth(open) === depth(close) &&
        // What comes after it is no part of it.
        depth(names[end] ?? "") < depth(close)
      );
    }
    case "hole":
      return /expression\.begin\.cns$/.test(names[start]) && /expression\.end\.cns$/.test(names[end - 1]);
    default: {
      const word = text.slice(start, end);
      return names.slice(start, end).every((names) => {
        const own = inner(names);
        return KINDS[kind](own, word) && !IN_TEXT.test(own) && (kind === "comment" || !/\bcomment\b/.test(own));
      });
    }
  }
}

test("each word of each program has the colour of what the compiler takes it for", async () => {
  const all = programs();
  assert.ok(all.length > 250, `${all.length} programs`);
  let count = 0;
  const wrong = [];
  for (const { file, words } of all) {
    const bytes = fs.readFileSync(file);
    const text = bytes.toString("utf8");
    const names = await colours(text);
    // The compiler counts bytes, and an editor counts what JavaScript has as characters.
    const at = (byte) => (text.length === bytes.length ? byte : bytes.toString("utf8", 0, byte).length);
    for (const [kind, from, to] of words) {
      const [start, end] = [at(from), at(to)];
      if (!fits(kind, names, text, start, end)) {
        const line = text.slice(0, start).split("\n").length;
        const word = text.slice(start, end);
        wrong.push(`${path.basename(file)}:${line}: ${kind} ${word} has ${names[start]}`);
      }
      count++;
    }
  }
  assert.deepEqual(wrong.slice(0, 20), [], `${wrong.length} of ${count}`);
  assert.ok(count > 50_000, `${count} words`);
});

/** The part of a text that is between two «», and the names of its first character. */
async function marked(text, scope) {
  const start = text.indexOf("«");
  const names = await colours(text.replace(/[«»]/g, ""), scope);
  return names[start];
}

test("some words are only special in their place", async () => {
  assert.match(await marked('«test» "nobody pays twice" { }'), /storage\.type\.test/);
  assert.match(await marked('test "a" «with» faults { }'), /keyword\.control/);
  assert.match(await marked('test "a" with «faults» { }'), /storage\.modifier/);
  assert.match(await marked('test "«a»" with faults { }'), /string\.quoted/);
  assert.match(await marked("fn f() { «test»() }"), /entity\.name\.function/);
  assert.match(await marked("let «test» = 1"), /variable\.other/);
  assert.match(await marked("let «with» = faults"), /variable\.other/);
  assert.match(await marked("enum A { B(«from» sql.Error) }"), /keyword\.control\.from/);
  assert.match(await marked("fn f(«from»: Int) { }"), /variable\.other/);
  assert.match(await marked("let b = f(«from», 1)"), /variable\.other/);
  assert.match(await marked('«extern» "SDL3" { }'), /storage\.type\.extern/);
  assert.match(await marked('extern "SDL3" { «type» Window }'), /storage\.type\.type/);
  assert.match(await marked("    pub «type» Window"), /storage\.type\.type/);
  assert.match(await marked("    type «Window»"), /entity\.name\.type/);
  assert.match(await marked("let a = «unsafe» { f() }"), /keyword\.control/);
  assert.match(await marked("let «extern» = 1"), /variable\.other/);
  assert.match(await marked("for «type» in types { }"), /variable\.other/);
  assert.match(await marked("    «type» = 1"), /variable\.other/);
  assert.match(await marked("let my_«sql» = 1"), /variable\.other/);
  assert.match(await marked("let «sql» = 1"), /variable\.other/);
});

test("nothing goes on behind a query", async () => {
  for (const query of ["select 1 -- all", "select 'a", "select /* a", "select `a", 'select \\"a\\"', "select ${n}", "select 1\n-- b\n"]) {
    const text = `let a = sql"${query}"; «let» b = 2`;
    assert.match(await marked(text), /^storage\.type\.cns$/, query);
  }
  assert.match(await marked('sql"«select» 1"'), /meta\.embedded\.block\.sql\.cns .*keyword/);
  assert.match(await marked('sql"select -- «one»"'), /comment/);
  assert.match(await marked('sql"select ${«n» + 1}"'), /meta\.embedded\.expression\.cns variable\.other/);
  assert.match(await marked('sql"select \'${«n»}\'"'), /meta\.embedded\.expression\.cns variable\.other/);
});

test("a mistake in a string ends with its line", async () => {
  for (const text of ['let a = "b\n«let» c = 1', 'let a = "${b\n«let» c = 1', 'let a = "${ {b\n«let» c = 1']) {
    assert.match(await marked(text), /^storage\.type\.cns$/, text);
  }
});

test("Markdown has colours too", async () => {
  const scope = "text.html.markdown";
  assert.match(await marked("a\n```cns\n«let» a = 1\n```\n", scope), /meta\.embedded\.block\.cns .*storage\.type/);
  assert.doesNotMatch(await marked("a\n```cns\nlet a = \"b\n```\n«let» a = 1\n", scope), /cns/);
  assert.doesNotMatch(await marked("a\n```rust\n«let» a = 1\n```\n", scope), /cns/);
});
