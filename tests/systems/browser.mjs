// As much of a browser as the pages of `cns` need, for tests in Node: a page with elements, a canvas for boxes, and what somebody does
// with keys, a mouse or fingers. There can only be one page in each process, as its scripts look for all of this in the names that
// everybody has.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

class Element {
    childNodes = [];
    parentNode = null;
    style = {};
    className = "";
    textContent = "";

    constructor(name) { this.name = name; }
    get firstChild() { return this.childNodes[0]; }
    appendChild(child) {
        child.parentNode = this;
        this.childNodes.push(child);
        return child;
    }
    removeChild(child) {
        if (child.parentNode !== this) throw new Error("this element is somewhere else");
        this.childNodes.splice(this.childNodes.indexOf(child), 1);
        child.parentNode = null;
        return child;
    }
    setAttribute(name, value) { this[name] = value; }
    focus() {}
}

// Draws boxes. In a browser, those that end between two dots would be blurred, so there must not be any.
class Canvas extends Element {
    fillStyle = "rgb(0,0,0)";
    #size = [300, 150];

    constructor() {
        super("canvas");
        this.#empty();
    }
    #empty() { this.data = new Uint8ClampedArray(4 * this.width * this.height).map((_, i) => (i % 4 === 3 ? 255 : 0)); }
    get width() { return this.#size[0]; }
    get height() { return this.#size[1]; }
    set width(width) {
        this.#size[0] = width;
        this.#empty();
    }
    set height(height) {
        this.#size[1] = height;
        this.#empty();
    }
    getContext() { return this; }
    getBoundingClientRect() {
        const [left, top, width, height] = ["left", "top", "width", "height"].map((name) => parseFloat(this.style[name]));
        return { left, top, width, height };
    }
    fillRect(...box) {
        if (!box.every(Number.isInteger)) throw new Error(`this box is between dots: ${box}`);
        const [x, y, width, height] = box;
        const [red, green, blue, alpha = 1] = this.fillStyle.match(/[\d.]+/g).map(Number);
        for (let row = Math.max(y, 0); row < Math.min(y + height, this.height); row++) {
            for (let column = Math.max(x, 0); column < Math.min(x + width, this.width); column++) {
                const at = 4 * (row * this.width + column);
                [red, green, blue].forEach((part, i) => { this.data[at + i] = part * alpha + this.data[at + i] * (1 - alpha); });
            }
        }
    }
    getImageData(x, y, width, height) {
        if (x || y || width !== this.width || height !== this.height) throw new Error("this can only give all of it");
        return { width, height, data: this.data.slice() };
    }
}

class Listeners {
    #all = {};
    add = (name, listener) => { (this.#all[name] ??= []).push(listener); };
    call(name, event) { (this.#all[name] ?? []).forEach((listener) => listener(event)); }
}

/// Opens a page, and gives what a test can see and do there. `settings` can have:
/// - `args`: what comes after the `?` in the address
/// - `screen`: the width and the height of the page, and how many dots of the screen each of its own has
/// - `jumps`: the clock stands still while the program runs. Whoever tests says with `goes_on` how much time passes
/// - `agent`: what the browser says about itself. If that has `Tizen` in it, there is also what TVs by Samsung have
/// - `downloads`: the folder for these
/// - `is_quiet`: nothing goes to the console of Node, only into `printed`
/// - `change`: gets the text of the page, and gives another one
/// - `ended`: gets what the program gave to `main` once it is over
export function open(file, settings = {}) {
    const { args = [], screen = [1280, 720, 1], jumps, agent = "", downloads, is_quiet, change = (text) => text, ended } = settings;
    const [body, lines] = [new Element("body"), new Element("pre")];
    const [on_window, on_document] = [new Listeners(), new Listeners()];
    const [real_time, begin] = [setTimeout, Date.UTC(2026, 11, 31, 12)];
    // What waits for a moment, if the clock jumps, and otherwise the timers of Node.
    let [now, waiting, timers] = [0, [], []];

    const page = {
        body,
        // How often the program was called again.
        turns: 0,
        // What the program gave to `main`, once it is over.
        code: undefined,
        // All that it wrote to the console, if it is quiet.
        printed: [],
        // How somebody has left the page, or started it again.
        left: undefined,
        // Whether the browser would show this instead of all lines.
        get canvas() { return body.childNodes.flatMap((child) => child.childNodes).find((child) => child instanceof Canvas); },
        get button() { return body.childNodes.find((child) => child.name === "button"); },
        get shown() { return lines.childNodes.map((line) => (line.className && `${line.className} `) + line.textContent).join(""); },
        // Something that somebody does. Gives whether the page keeps that from the browser.
        happens(name, event = {}) {
            let is_kept = false;
            const listeners = name === "visibilitychange" ? on_document : on_window;
            listeners.call(name, { type: name, preventDefault() { is_kept = true; }, ...event });
            return is_kept;
        },
        // Lets the browser do what it has to do before anything else, such as making the program ready.
        async is_ready() {
            while (!waiting.length && page.code === undefined) await new Promise((done) => { setImmediate(done); });
        },
        goes_on(milliseconds) {
            const end = now + milliseconds;
            while (waiting.length) {
                const next = waiting.reduce((first, other) => (other.at < first.at ? other : first));
                if (next.at > end) break;
                waiting = waiting.filter((other) => other !== next);
                now = Math.max(now, next.at);
                page.turns++;
                next.call();
            }
            now = end;
        },
    };

    body.setAttribute = (name, value) => {
        if (name !== "data-ended") throw new Error(`the page has something new: ${name}`);
        page.code = value;
        // Nobody has to wait for what is only there to clean up.
        timers.forEach((timer) => timer.unref());
        ended?.(value);
    };
    const createElement = (name) => {
        const element = name === "canvas" ? new Canvas() : new Element(name);
        // Only links for downloads are clicked by the page itself.
        if (name === "a") element.click = () => writeFileSync(join(downloads, element.download), element.href.parts[0]);
        return element;
    };
    Object.assign(globalThis, {
        window: globalThis,
        document: {
            title: "",
            hidden: false,
            body,
            documentElement: { scrollHeight: 100 },
            getElementById: () => lines,
            addEventListener: on_document.add,
            createElement,
        },
        innerWidth: screen[0],
        innerHeight: screen[1],
        devicePixelRatio: screen[2],
        pageYOffset: 0,
        scrollTo() {},
        focus() {},
        close() { page.left = "closed"; },
        addEventListener: on_window.add,
        location: { search: args.length ? `?${args.map(encodeURIComponent).join("&")}` : "", reload() { page.left = "again"; } },
        Blob: class { constructor(parts) { this.parts = parts; } },
        setTimeout(call, milliseconds) {
            if (jumps) return void waiting.push({ at: now + Math.max(milliseconds, 0), call });
            page.turns++;
            timers.push(real_time(call, milliseconds));
        },
    });
    Object.defineProperty(globalThis, "navigator", { value: { userAgent: agent }, configurable: true });
    if (agent.includes("Tizen")) globalThis.tizen = { application: { getCurrentApplication: () => ({ exit() { page.left = "closed"; } }) } };
    URL.createObjectURL = (blob) => blob;
    URL.revokeObjectURL = () => {};
    if (jumps) {
        performance.now = () => now;
        Date.now = () => begin + now;
    }
    if (is_quiet) console.log = console.error = (line) => { page.printed.push(String(line)); };

    const scripts = change(readFileSync(file, "utf8")).matchAll(/<script>([^]*?)<\/script>/g);
    for (const [, script] of scripts) (0, eval)(script);
    return page;
}
