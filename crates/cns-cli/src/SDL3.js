// SDL 3 in a page, for programs with `extern "SDL3"`. It has what a game needs that consists of a window, keys, touches, coloured
// boxes and letters. All names, numbers and places in memory are those of the headers of SDL, see https://wiki.libsdl.org/SDL3.
//
// Whoever needs more can add it to a copy of this file. `--libraries` names the folder with that copy. What waits, as `SDL_Delay`
// does, cannot be here: a page never waits. The program itself can, with `sleep`.
//
// There is only what browsers knew in 2018, as a TV mostly keeps the one that it was sold with.
function SDL3(page) {
    "use strict";

    // The letters of SDL, from `SDL_render_debug_font.h`. Marcel Sondaar has made them out of those of old computers by IBM, and nobody
    // has any rights in them. Each has 8 rows of 8 bits, with the lowest bit on the left. First come the characters 33 to 126, then 161 to 255,
    // and one for all others.
    var LETTERS = atob(
        "GDw8GBgAGAA2NgAAAAAAADY2fzZ/NjYADD4DHjAfDAAAYzMYDGZjABw2HG47M24ABgYDAAAAAAAYDAYGBgwYAAYMGBgYDAYAAGY8/zxmAAAADAw/DAwA" +
        "AAAAAAAADAwGAAAAPwAAAAAAAAAAAAwMAGAwGAwGAwEAPmNze29nPgAMDgwMDAw/AB4zMBwGMz8AHjMwHDAzHgA4PDYzfzB4AD8DHzAwMx4AHAYDHzMz" +
        "HgA/MzAYDAwMAB4zMx4zMx4AHjMzPjAYDgAADAwAAAwMAAAMDAAADAwGGAwGAwYMGAAAAD8AAD8AAAYMGDAYDAYAHjMwGAwADAA+Y3t7ewMeAAweMzM/" +
        "MzMAP2ZmPmZmPwA8ZgMDA2Y8AB82ZmZmNh8Af0YWHhZGfwB/RhYeFgYPADxmAwNzZnwAMzMzPzMzMwAeDAwMDAweAHgwMDAzMx4AZ2Y2HjZmZwAPBgYG" +
        "RmZ/AGN3f39rY2MAY2dve3NjYwAcNmNjYzYcAD9mZj4GBg8AHjMzMzseOAA/ZmY+NmZnAB4zBw44Mx4APy0MDAwMHgAzMzMzMzM/ADMzMzMzHgwAY2Nj" +
        "a393YwBjYzYcHDZjADMzMx4MDB4Af2MxGExmfwAeBgYGBgYeAAMGDBgwYEAAHhgYGBgYHgAIHDZjAAAAAAAAAAAAAAD/DAwYAAAAAAAAAB4wPjNuAAcG" +
        "Bj5mZjsAAAAeMwMzHgA4MDA+MzNuAAAAHjM/Ax4AHDYGDwYGDwAAAG4zMz4wHwcGNm5mZmcADAAODAwMHgAwADAwMDMzHgcGZjYeNmcADgwMDAwMHgAA" +
        "ADN/f2tjAAAAHzMzMzMAAAAeMzMzHgAAADtmZj4GDwAAbjMzPjB4AAA7bmYGDwAAAD4DHjAfAAgMPgwMLBgAAAAzMzMzbgAAADMzMx4MAAAAY2t/fzYA" +
        "AABjNhw2YwAAADMzMz4wHwAAPxkMJj8AOAwMBwwMOAAYGBgAGBgYAAcMDDgMDAcAbjsAAAAAAAAYGAAYGBgYABgYfgMDfhgYHDYmDwZnPwAAAGM+Nj5j" +
        "ADMzHj8MPwwMGBgYABgYGAB8xhw2NhwzHjMAAAAAAAAAPEKZhYWZQjw8NjZ8AAAAAADMZjNmzAAAAAAAPzAwAAAAAAAAAAAAADxCnaWdpUI8fgAAAAAA" +
        "AAAcNjYcAAAAABgYfhgYAH4AHDAYDDwAAAAcMBgwHAAAABgMAAAAAAAAAABmZmY+BgP+29ve2NjYAAAAABgYAAAAAAAAAAAYMB4IDAgcAAAAABw2NhwA" +
        "AAAAADNmzGYzAADDYzO97PbzA8NjM3vMZjPwA8RjtNus5oAMAAwGAzMeAAcAHDZjf2MAcAAcNmN/YwAcNgA+Y39jAG47AD5jf2MAYxw2Y39jYwAMDAAe" +
        "Mz8zAHw2M38zM3MAHjMDMx4YMB4HAD8GHgY/ADgAPwYeBj8ADBI/Bh4GPwA2AD8GHgY/AAcAHgwMDB4AOAAeDAwMHgAMEgAeDAweADMAHgwMDB4AP2Zv" +
        "b2ZmPwA/ADM3PzszAA4AGDxmPBgAcAAYPGY8GAA8Zhg8ZjwYAG47AD5jYz4Awxg8ZmY8GAAANhwIHDYAAFw2c3tvNh0ADgBmZmZmPABwAGZmZmY8ADxm" +
        "AGZmZjwAMwAzMzMzHgBwAGZmPBgYAA8GPmZmPgYPAB4zHzMfAwMHAB4wPjN+ADgAHjA+M34AfsM8YHxm/ABuOx4wPjN+ADMAHjA+M34ADAweMD4zfgAA" +
        "AP4w/jP+AAAAHgMDHjAcBwAeMz8DHgA4AB4zPwMeAH7DPGZ+BjwAMwAeMz8DHgAHAA4MDAweABwADgwMDB4APmMcGBgYPAAzAA4MDAweABsOGzA+Mx4A" +
        "AB8AHzMzMwAABwAeMzMeAAA4AB4zMx4AHjMAHjMzHgBuOwAeMzMeAAAzAB4zMx4AGBgAfgAYGAAAYDx2fm48BgAHADMzM34AADgAMzMzfgAeMwAzMzN+" +
        "AAAzADMzM34AADgAMzM+MB8AAAY+Zj4GAAAzADMzPjAfVapVqlWqVao=");

    // The keys, by the names that browsers have for their places. SDL counts them in this order.
    var KEYS = {};
    [
        [4, "KeyA KeyB KeyC KeyD KeyE KeyF KeyG KeyH KeyI KeyJ KeyK KeyL KeyM KeyN KeyO KeyP KeyQ KeyR KeyS KeyT KeyU KeyV KeyW KeyX KeyY KeyZ"],
        [30, "Digit1 Digit2 Digit3 Digit4 Digit5 Digit6 Digit7 Digit8 Digit9 Digit0 Enter Escape Backspace Tab Space Minus Equal"],
        [47, "BracketLeft BracketRight Backslash IntlHash Semicolon Quote Backquote Comma Period Slash CapsLock"],
        [58, "F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 PrintScreen ScrollLock Pause Insert Home PageUp Delete End PageDown"],
        [79, "ArrowRight ArrowLeft ArrowDown ArrowUp NumLock NumpadDivide NumpadMultiply NumpadSubtract NumpadAdd NumpadEnter"],
        [89, "Numpad1 Numpad2 Numpad3 Numpad4 Numpad5 Numpad6 Numpad7 Numpad8 Numpad9 Numpad0 NumpadDecimal IntlBackslash ContextMenu"],
        [224, "ControlLeft ShiftLeft AltLeft MetaLeft ControlRight ShiftRight AltRight MetaRight"],
        [282, "BrowserBack"]
    ].forEach(function (part) {
        part[1].split(" ").forEach(function (name, i) { KEYS[name] = part[0] + i; });
    });
    // Remote controls have no names for them, but numbers: OK, the four arrows, and Back, which has one by Samsung and one by LG.
    var REMOTE = { 13: 40, 37: 80, 38: 82, 39: 79, 40: 81, 10009: 282, 461: 282 };
    // What SDL calls a key after what is on it, if that is no letter: Return, Escape, Backspace, Tab and Delete.
    var NAMED = { 40: 13, 41: 27, 42: 8, 43: 9, 76: 127 };

    var KEY_DOWN = 0x300, KEY_UP = 0x301, MOUSE_MOTION = 0x400, MOUSE_DOWN = 0x401, MOUSE_UP = 0x402;
    var FINGER_DOWN = 0x700, FINGER_UP = 0x701, FINGER_MOTION = 0x702, FINGER_CANCELED = 0x703;
    var FOCUS_GAINED = 0x20e, FOCUS_LOST = 0x20f;
    // There is only one of each, and the program has these addresses for them.
    var WINDOW = 1, RENDERER = 2;
    // What the mouse is among the fingers, and a finger among mice.
    var OTHER = 0xffffffff;
    var MOST_EVENTS = 1000;

    var start = performance.now();
    var platform = 0, error = "", errors = {}, hints = {}, events = [], surfaces = {}, last_surface = RENDERER;
    // The keys that somebody holds, with their letters, and where the mouse and the fingers were last.
    var held = {}, mouse_at, fingers = {}, first_finger;
    // The canvas with the picture, and what fills the page around it. `size` is what the program has asked for, and `picture` the size
    // that it draws in.
    var frame, canvas, pen, size, picture;
    var color, blends, scale;
    // The boxes that are not shown yet, and those that are, to draw them again in another size.
    var next = [], shown = [];

    function fail(why) {
        error = why;
        return false;
    }

    function now() { return Math.round((performance.now() - start) * 1e6); }

    function memory(at, size) { return new DataView(page.memory(), at, size); }

    // JavaScript has no whole numbers with 64 bits, but these are never that large.
    function put_long(view, at, value) {
        view.setUint32(at, value % 0x100000000, true);
        view.setUint32(at + 4, value / 0x100000000, true);
    }

    function put_floats(view, at, values) {
        values.forEach(function (value, i) { view.setFloat32(at + 4 * i, value, true); });
    }

    // Notes what has happened. `write` puts the rest of it into the memory of the program.
    function add(kind, write) {
        if (events.length < MOST_EVENTS) events.push({ kind: kind, time: now(), write: write || function () {} });
    }

    function is_open() { return !!frame && !!frame.parentNode; }

    // Keys

    function key(kind, scancode, letter, modifiers, repeats) {
        add(kind, function (view) {
            view.setUint32(16, WINDOW, true);
            view.setUint32(24, scancode, true);
            view.setUint32(28, letter, true);
            view.setUint16(32, modifiers, true);
            view.setUint8(36, kind === KEY_DOWN);
            view.setUint8(37, repeats);
        });
    }

    function on_key(event) {
        var scancode = KEYS[event.code] || REMOTE[event.keyCode];
        if (!is_open() || !scancode) return;
        // The browser keeps what belongs to it, such as F5 and Ctrl-W.
        if (!event.ctrlKey && !event.altKey && !event.metaKey && !/^F\d/.test(event.code)) event.preventDefault();
        var letter = /^Digit\d$/.test(event.code) ? event.code.slice(5) : event.key || "";
        var is_letter = Array.from(letter).length === 1 && !/^Numpad/.test(event.code);
        letter = is_letter ? letter.toLowerCase().codePointAt(0) : NAMED[scancode] || scancode + 0x40000000;
        var modifiers = event.shiftKey * 1 + event.ctrlKey * 0x40 + event.altKey * 0x100 + event.metaKey * 0x400;
        var is_down = event.type === "keydown";
        // Somebody may have pressed it before the program had its window.
        if (!is_down && !(scancode in held)) return;
        if (is_down) held[scancode] = letter; else delete held[scancode];
        key(is_down ? KEY_DOWN : KEY_UP, scancode, letter, modifiers, is_down && event.repeat);
    }

    // The mouse and fingers

    // Where it is in the window. That goes from 0 to 1, and further next to the picture.
    function place(where) {
        var box = canvas.getBoundingClientRect();
        return [(where.clientX - box.left) / box.width, (where.clientY - box.top) / box.height];
    }

    function mouse(kind, at, which, button, buttons, clicks) {
        var x = at[0] * size[0], y = at[1] * size[1], from = mouse_at || [x, y];
        mouse_at = [x, y];
        add(kind, function (view) {
            view.setUint32(16, WINDOW, true);
            view.setUint32(20, which, true);
            if (kind === MOUSE_MOTION) {
                view.setUint32(24, buttons, true);
                return put_floats(view, 28, [x, y, x - from[0], y - from[1]]);
            }
            view.setUint8(24, button);
            view.setUint8(25, kind === MOUSE_DOWN);
            view.setUint8(26, clicks);
            put_floats(view, 28, [x, y]);
        });
    }

    function finger(kind, at, id, pressure) {
        var from = fingers[id] || at, is_mouse = id === OTHER;
        if (kind === FINGER_DOWN || kind === FINGER_MOTION) fingers[id] = at; else delete fingers[id];
        add(kind, function (view) {
            // The device, which has 64 bits, and which finger it is there.
            view.setUint32(16, is_mouse ? OTHER : 1, true);
            view.setUint32(20, is_mouse ? OTHER : 0, true);
            put_long(view, 24, is_mouse ? 1 : id);
            put_floats(view, 32, [at[0], at[1], at[0] - from[0], at[1] - from[1], pressure]);
            view.setUint32(52, WINDOW, true);
        });
    }

    function on_touch(event) {
        if (!is_open()) return;
        event.preventDefault();
        window.focus();
        var kind = { touchstart: FINGER_DOWN, touchend: FINGER_UP, touchmove: FINGER_MOTION, touchcancel: FINGER_CANCELED }[event.type];
        Array.from(event.changedTouches).forEach(function (touch) {
            // No finger has the number 0.
            var id = touch.identifier + 1, at = place(touch);
            finger(kind, at, id, kind === FINGER_UP ? 0 : touch.force || 1);
            // For games that only know a mouse, the first finger is one.
            if (kind === FINGER_DOWN && !first_finger) first_finger = id;
            if (id !== first_finger || hints.SDL_TOUCH_MOUSE_EVENTS === "0") return;
            mouse(MOUSE_MOTION, at, OTHER, 0, kind === FINGER_MOTION ? 1 : 0);
            if (kind === FINGER_DOWN) mouse(MOUSE_DOWN, at, OTHER, 1, 0, 1);
            if (kind === FINGER_UP || kind === FINGER_CANCELED) mouse(MOUSE_UP, at, OTHER, 1, 0, 1);
        });
        if (kind !== FINGER_DOWN && kind !== FINGER_MOTION && !fingers[first_finger]) first_finger = undefined;
    }

    function on_mouse(event) {
        if (!is_open()) return;
        event.preventDefault();
        window.focus();
        var kind = { mousedown: MOUSE_DOWN, mouseup: MOUSE_UP, mousemove: MOUSE_MOTION }[event.type], at = place(event);
        // A browser and SDL number the buttons in the same order, one from 0 and one from 1. When they are held, the last two of three
        // have each other's place.
        var held_buttons = event.buttons & ~6 | event.buttons << 1 & 4 | event.buttons >> 1 & 2;
        mouse(kind, at, 0, event.button + 1, held_buttons, event.detail || 1);
        var is_finger = hints.SDL_MOUSE_TOUCH_EVENTS === "1" && (kind === MOUSE_MOTION ? fingers[OTHER] : event.button === 0);
        if (!is_finger) return;
        var as_finger = { 0x401: FINGER_DOWN, 0x402: FINGER_UP, 0x400: FINGER_MOTION };
        finger(as_finger[kind], at, OTHER, kind === MOUSE_UP ? 0 : 1);
    }

    // The window

    // A canvas gets as many dots as the screen has there, so nothing is blurred. That empties it.
    function fit() {
        if (!canvas) return;
        var dots = 1, fits = 1;
        if (is_open()) {
            dots = window.devicePixelRatio || 1;
            fits = Math.min(window.innerWidth / picture[0], window.innerHeight / picture[1]);
        }
        canvas.width = Math.max(1, Math.round(picture[0] * fits * dots));
        canvas.height = Math.max(1, Math.round(picture[1] * fits * dots));
        canvas.style.width = canvas.width / dots + "px";
        canvas.style.height = canvas.height / dots + "px";
        canvas.style.left = Math.floor((window.innerWidth * dots - canvas.width) / 2) / dots + "px";
        canvas.style.top = Math.floor((window.innerHeight * dots - canvas.height) / 2) / dots + "px";
        draw(shown);
    }

    function open(title, width, height) {
        if (canvas) return fail("a page has only one window");
        if (width < 1 || height < 1) return fail("a window needs a width and a height");
        size = picture = [width, height];
        color = [0, 0, 0, 255];
        blends = false;
        scale = [1, 1];
        next = [];
        shown = [];
        canvas = document.createElement("canvas");
        canvas.style.position = "absolute";
        pen = canvas.getContext("2d", { alpha: false });
        frame = document.createElement("div");
        frame.style.cssText = "position: fixed; left: 0; top: 0; width: 100%; height: 100%; overflow: hidden; background: #000; " +
            "touch-action: none; -webkit-user-select: none; user-select: none";
        frame.appendChild(canvas);
        // With this driver, nobody wants to see it.
        if (hints.SDL_VIDEO_DRIVER !== "dummy") {
            document.title = title;
            page.show(frame);
            window.focus();
        }
        fit();
        return true;
    }

    function close() {
        if (is_open()) page.show(null);
        frame = canvas = pen = undefined;
        mouse_at = first_finger = undefined;
        events = [];
        held = {};
        fingers = {};
    }

    // Drawing

    // A box covers each dot whose middle is in it, so nothing is between two boxes that touch each other.
    function dot(at) { return Math.ceil(at - 0.5); }

    function draw(boxes) {
        var across = canvas.width / picture[0], down = canvas.height / picture[1], used;
        boxes.forEach(function (box) {
            var left = dot(box[1] * across), top = dot(box[2] * down);
            if (box[0] !== used) pen.fillStyle = used = box[0];
            pen.fillRect(left, top, dot((box[1] + box[3]) * across) - left, dot((box[2] + box[4]) * down) - top);
        });
    }

    function paint(blends) {
        return blends && color[3] < 255 ? "rgba(" + color.slice(0, 3) + "," + color[3] / 255 + ")" : "rgb(" + color.slice(0, 3) + ")";
    }

    function box(paint, x, y, width, height) {
        next.push([paint, x * scale[0], y * scale[1], width * scale[0], height * scale[1]]);
    }

    function fill(at) {
        var parts = memory(at, 16);
        box(paint(blends), parts.getFloat32(0, true), parts.getFloat32(4, true), parts.getFloat32(8, true), parts.getFloat32(12, true));
    }

    // The boxes that a letter consists of. They are as large as they can be, as each takes time to draw.
    var known = {};
    function letter(code) {
        if (code <= 32 || code >= 127 && code <= 160) return [];
        if (known[code]) return known[code];
        var at = 8 * (code < 127 ? code - 33 : code < 256 ? code - 67 : 189), rows = [], boxes = [];
        for (var i = 0; i < 8; i++) rows.push(LETTERS.charCodeAt(at + i));
        for (var y = 0; y < 8; y++) {
            for (var x = 0; x < 8; x++) {
                if (!(rows[y] >> x & 1)) continue;
                var width = 1, height = 1;
                while (rows[y] >> x + width & 1) width++;
                var part = (1 << width) - 1 << x;
                while (y + height < 8 && (rows[y + height] & part) === part) rows[y + height++] &= ~part;
                boxes.push([x, y, width, height]);
                x += width;
            }
        }
        return known[code] = boxes;
    }

    // Files. A page can only offer them to whoever reads it, so this looks like any other download.

    function as_file(surface) {
        var row = surface.width * 3 + 3 & ~3, all = 54 + row * surface.height;
        var bytes = new Uint8Array(all), view = new DataView(bytes.buffer);
        view.setUint16(0, 0x424d);
        view.setUint32(2, all, true);
        view.setUint32(10, 54, true);
        view.setUint32(14, 40, true);
        view.setInt32(18, surface.width, true);
        view.setInt32(22, surface.height, true);
        view.setUint16(26, 1, true);
        view.setUint16(28, 24, true);
        view.setUint32(34, row * surface.height, true);
        for (var y = 0; y < surface.height; y++) {
            // The lowest row comes first, and blue before red.
            var to = all - row * (y + 1);
            for (var from = 4 * surface.width * y, end = from + 4 * surface.width; from < end; from += 4) {
                bytes[to++] = surface.data[from + 2];
                bytes[to++] = surface.data[from + 1];
                bytes[to++] = surface.data[from];
            }
        }
        return bytes;
    }

    function save(bytes, path) {
        var link = document.createElement("a");
        link.href = URL.createObjectURL(new Blob([bytes], { type: "image/bmp" }));
        link.download = path.split("/").pop();
        document.body.appendChild(link);
        link.click();
        document.body.removeChild(link);
        setTimeout(function () { URL.revokeObjectURL(link.href); }, 60000);
    }

    ["keydown", "keyup"].forEach(function (name) { window.addEventListener(name, on_key); });
    ["mousedown", "mouseup", "mousemove"].forEach(function (name) { window.addEventListener(name, on_mouse); });
    ["touchstart", "touchend", "touchmove", "touchcancel"].forEach(function (name) {
        window.addEventListener(name, on_touch, { passive: false });
    });
    window.addEventListener("contextmenu", function (event) { if (is_open()) event.preventDefault(); });
    window.addEventListener("resize", fit);
    window.addEventListener("focus", function () { if (is_open()) add(FOCUS_GAINED, function (view) { view.setUint32(16, WINDOW, true); }); });
    window.addEventListener("blur", function () {
        if (!is_open()) return;
        // Nobody says when these are let go.
        Object.keys(held).forEach(function (scancode) { key(KEY_UP, +scancode, held[scancode], 0, false); });
        held = {};
        add(FOCUS_LOST, function (view) { view.setUint32(16, WINDOW, true); });
    });

    return {
        SDL_GetError: function () { return errors[error] || (errors[error] = page.keep(error)); },
        SDL_GetPlatform: function () { return platform || (platform = page.keep("Web")); },
        SDL_SetHint: function (name, value) {
            hints[page.text(name)] = page.text(value);
            return true;
        },
        SDL_Init: function (parts) {
            // Windows, and what happens.
            return !(parts & ~0x4020) || fail("a page only has windows and their events here, and no sound");
        },
        SDL_Quit: close,
        SDL_GetTicks: function () { return Math.floor(now() / 1e6); },
        SDL_GetTicksNS: now,

        SDL_PollEvent: function (to) {
            if (!events.length) return false;
            if (!to) return true;
            var event = events.shift();
            new Uint8Array(page.memory(), to, 128).fill(0);
            var view = memory(to, 128);
            view.setUint32(0, event.kind, true);
            put_long(view, 8, event.time);
            event.write(view);
            return true;
        },
        // From the window to what the program draws in.
        SDL_ConvertEventToRenderCoordinates: function (renderer, at) {
            var view = memory(at, 128), kind = view.getUint32(0, true);
            var is_finger = kind >= FINGER_DOWN && kind <= FINGER_CANCELED;
            if (!is_finger && (kind < MOUSE_MOTION || kind > MOUSE_UP)) return true;
            // A finger has numbers from 0 to 1.
            var from = is_finger ? [1, 1] : size;
            for (var i = 0; i < (is_finger || kind === MOUSE_MOTION ? 4 : 2); i++) {
                var place = (is_finger ? 32 : 28) + 4 * i;
                view.setFloat32(place, view.getFloat32(place, true) / from[i % 2] * picture[i % 2] / scale[i % 2], true);
            }
            return true;
        },

        // The window has the size that the program asks for, and the page shows it as large as it can.
        SDL_CreateWindow: function (title, width, height) { return open(page.text(title), width, height) ? WINDOW : 0; },
        SDL_CreateRenderer: function () { return canvas ? RENDERER : 0; },
        SDL_CreateWindowAndRenderer: function (title, width, height, flags, window_at, renderer_at) {
            if (!open(page.text(title), width, height)) return false;
            memory(window_at, 4).setUint32(0, WINDOW, true);
            memory(renderer_at, 4).setUint32(0, RENDERER, true);
            return true;
        },
        SDL_DestroyRenderer: function () {},
        SDL_DestroyWindow: close,
        SDL_SetWindowTitle: function (window, title) {
            document.title = page.text(title);
            return true;
        },
        SDL_GetWindowSize: function (window, width_at, height_at) {
            if (width_at) memory(width_at, 4).setInt32(0, size[0], true);
            if (height_at) memory(height_at, 4).setInt32(0, size[1], true);
            return true;
        },
        // Whatever the program wants to do with the edges, the page shows all of the picture.
        SDL_SetRenderLogicalPresentation: function (renderer, width, height, how) {
            picture = how === 0 ? size : [width, height];
            shown = [];
            fit();
            return true;
        },

        SDL_SetRenderDrawColor: function (renderer, red, green, blue, alpha) {
            color = [red, green, blue, alpha];
            return true;
        },
        SDL_SetRenderDrawBlendMode: function (renderer, mode) {
            blends = mode === 1;
            return mode < 2 || fail("a page only has the first two ways to blend");
        },
        SDL_SetRenderScale: function (renderer, x, y) {
            scale = [x, y];
            return true;
        },
        SDL_RenderClear: function () {
            next = [[paint(false), 0, 0, picture[0], picture[1]]];
            return true;
        },
        SDL_RenderFillRect: function (renderer, at) {
            if (at) fill(at); else next.push([paint(blends), 0, 0, picture[0], picture[1]]);
            return true;
        },
        SDL_RenderFillRects: function (renderer, at, count) {
            for (var i = 0; i < count; i++) fill(at + 16 * i);
            return true;
        },
        SDL_RenderDebugText: function (renderer, x, y, text) {
            var with_color = paint(true);
            Array.from(page.text(text)).forEach(function (one, i) {
                letter(one.codePointAt(0)).forEach(function (part) {
                    box(with_color, x + 8 * i + part[0], y + part[1], part[2], part[3]);
                });
            });
            return true;
        },
        // Only now somebody sees it.
        SDL_RenderPresent: function () {
            shown = next;
            next = [];
            draw(shown);
            return true;
        },

        SDL_RenderReadPixels: function (renderer, part) {
            if (part) return +fail("a page only gives the whole picture");
            draw(next);
            surfaces[++last_surface] = pen.getImageData(0, 0, canvas.width, canvas.height);
            return last_surface;
        },
        SDL_SaveBMP: function (surface, path) {
            save(as_file(surfaces[surface]), page.text(path));
            return true;
        },
        SDL_DestroySurface: function (surface) { delete surfaces[surface]; }
    };
}
