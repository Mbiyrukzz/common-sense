// Runs a program for browsers in Node: `node page.mjs <folder with index.html> [arguments]`. The script of the page does all the
// work, and gets as much of a browser as it needs, see `browser.mjs`. With `--shown` in front, this prints what is on the page in the
// end, after the number of times that it had its turn, and not what the script writes to the console.
//
// It can also be a file with WebAssembly, from the tests that make a program themselves. That comes into the same page. It can
// ask for environment variables, and has a few things of a system, as it says what is wrong with C.
import { readFileSync, statSync, writeSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { open } from "./browser.mjs";

const shows = process.argv[2] === "--shown";
const [path, ...args] = process.argv.slice(shows ? 3 : 2);
const is_folder = statSync(path).isDirectory();
const template = fileURLToPath(new URL("../../crates/cns-cli/src/page.html", import.meta.url));

/// Puts a program into the empty page.
function fill(page) {
    const change = (from, to) => {
        if (page.split(from).length !== 2) throw new Error(`the page has changed: ${from}`);
        page = page.replace(from, () => to);
    };
    change("{program}", readFileSync(path).toString("base64"));
    change("{is_app}", "false");
    change("{libraries}", "{}");
    change("variable: function () { return -1; }", `variable: function (at, size) {
        var value = system.env[text(at, size)];
        if (value === undefined) return -1;
        taken = new TextEncoder().encode(value);
        return taken.length;
    }`);
    change("{ cns: cns }", "{ cns: cns, wasi_snapshot_preview1: system.calls(cns, function () { return program.memory.buffer; }) }");
    return page;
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

const page = open(is_folder ? `${path}/index.html` : template, {
    args,
    is_quiet: shows,
    change: is_folder ? undefined : fill,
    ended(code) {
        process.exitCode = code;
        if (shows) writeSync(1, `${page.turns}\n${page.shown}`);
    },
});
