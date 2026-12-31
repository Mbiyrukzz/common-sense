// Runs a program for browsers in Node: `node page.mjs <folder with index.html> [arguments]`. The script of the page does all the
// work, and gets as much of a browser as it needs. With `--shown` in front, this prints what is on the page in the end, after the
// number of times that it had its turn, and not what the script writes to the console.
//
// It can also be a file with WebAssembly, from the tests that make a program themselves. That comes into the same page. It can
// ask for environment variables, and has a few things of a system, as it says what is wrong with C.
import { readFileSync, statSync, writeSync } from "node:fs";

const shows = process.argv[2] === "--shown";
const [path, ...args] = process.argv.slice(shows ? 3 : 2);
const isFolder = statSync(path).isDirectory();
const template = new URL("../../crates/cns-cli/src/page.html", import.meta.url);
let page = readFileSync(isFolder ? `${path}/index.html` : template, "utf8");

function change(from, to) {
    if (page.split(from).length !== 2) throw new Error(`the page has changed: ${from}`);
    page = page.replace(from, () => to);
}

if (!isFolder) {
    change("{program}", readFileSync(path).toString("base64"));
    change("variable: function () { return -1; }", `variable: function (at, size) {
        var value = system.env[text(at, size)];
        if (value === undefined) return -1;
        taken = new TextEncoder().encode(value);
        return taken.length;
    }`);
    change("{ cns: cns }", "{ cns: cns, wasi_snapshot_preview1: system.calls(cns, function () { return program.memory.buffer; }) }");
}

// Only for what C says about itself.
const calls = (cns, memory) => ({
    proc_exit: cns.end,
    fd_write(file, parts, count, written) {
        const view = new DataView(memory());
        let all = 0;
        for (let at = parts; at < parts + 8 * count; at += 8) {
            const size = view.getUint32(at + 4, true);
            writeSync(file, new Uint8Array(memory(), view.getUint32(at, true), size));
            all += size;
        }
        view.setUint32(written, all, true);
        return 0;
    },
    // The bytes that are there are fine.
    random_get: () => 0,
});
const missing = (name) => () => { throw new Error(`nobody has ${name}`); };
globalThis.system = {
    env: process.env,
    calls: (...all) => new Proxy(calls(...all), { get: (known, name) => known[name] ?? missing(name) }),
};

const element = () => {
    const childNodes = [];
    return {
        childNodes,
        appendChild: (child) => childNodes.push(child),
        removeChild: () => childNodes.shift(),
        get firstChild() { return childNodes[0]; },
    };
};
const lines = element();
let turns = 0;
const later = setTimeout;

function ends(name, code) {
    if (name !== "data-ended") return;
    process.exitCode = code;
    if (!shows) return;
    const shown = lines.childNodes.map((line) => (line.className && `${line.className} `) + line.textContent);
    writeSync(1, `${turns}\n${shown.join("")}`);
}

Object.assign(globalThis, {
    window: globalThis,
    innerHeight: 100,
    pageYOffset: 0,
    scrollTo() {},
    setTimeout(...all) {
        turns++;
        return later(...all);
    },
    location: { search: args.length ? `?${args.map(encodeURIComponent).join("&")}` : "" },
    document: {
        createElement: element,
        getElementById: () => lines,
        documentElement: { scrollHeight: 100 },
        body: { setAttribute: ends },
    },
});
if (shows) console.log = console.error = () => {};
const start = page.indexOf("<script>") + "<script>".length;
(0, eval)(page.slice(start, page.lastIndexOf("</script>")));
