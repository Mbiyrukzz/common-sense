# 3D games and native UI

*Status: approved on 2026-12-31. [Vectors](language.md#vectors) are there, and games with [Godot](language.md#games-with-godot), which can call many of its functions. The rest is not in `cns` yet. The [steps](#steps) say what comes when. [An area that the program draws](#an-area-that-the-program-draws) was added on 2027-01-02, and its details are not approved yet.*

A program can open a window today, and draw boxes and letters in it. That is enough for `examples/blocks`. This document is about two things that need much more:

- **A realistic 3D game with a large world.** [Godot](https://godotengine.org) draws it, and cns-lang is the language in which the game is written.
- **Apps with buttons, lists and text fields,** from one source for Linux, Windows, macOS, phones and browsers.

They are two parts that do not need each other, and each has its own [steps](#steps).

## 3D with Godot

### What one gets

Godot is an engine: it draws, and it has physics, sound, animations, and an editor in which one builds the world with the mouse. It is free, also for games that are sold, and open source. It brings a language of its own, and has an interface for others. cns-lang becomes one of these.

A project for Godot has one more line in `common.toml`:

```
[package]
name = "island"

[godot]
```

```
$ cns build --native
wrote cns/libisland.linux-x86_64.so
wrote cns/island.gdextension
$ cns run --native
```

Godot finds both files by itself. `cns run --native` builds them and starts the game. `cns new --godot island` makes such a project, with a meadow, a sun and somebody who can walk.

### A script

Everything in a Godot world is a node: a tree, a lamp, a player. A struct with the trait `godot.Script` is a new kind of node. It appears in Godot's editor, next to those that Godot has:

```
import godot

struct Player: godot.Script {
    node: godot.CharacterBody3D
    speed: Float
    private fall: Float

    fn new(node: godot.CharacterBody3D) -> Player {
        return Player { node: node, speed: 6.0, fall: 0.0 }
    }

    fn physics_process(mut self, seconds: Float) {
        let way = godot.Input.get_vector("left", "right", "forward", "back")
        self.fall = if self.node.is_on_floor() { 0.0 } else { self.fall - 9.8 * seconds }
        self.node.set_velocity(Vector3.new(way.x * self.speed, self.fall, way.y * self.speed))
        let _ = self.node.move_and_slide()
    }
}
```

- **The names are those of Godot,** without the `_` at the beginning: `ready`, `process`, `physics_process`, `input`. So its documentation and all lessons for it also help here.
- **`new` says what the node is.** Here, it is a CharacterBody3D, which can walk and bumps into things.
- **Fields that are not `private` are in the editor.** There, one can give each player another `speed`, without changing the source.
- **Calls to Godot need no `unsafe`.** `cns` knows all of its functions with their types, so a wrong one is an error of the compiler. If a node is gone, a call to it is an error with a place in the source, and does not harm the memory.
- **An error ends the call, and not Godot.** The report is in Godot's list of errors, with the file and the line. That node gets no more calls, and everything else goes on. This is how an error in a [request](language.md#errors-and-limits) works too.

### Tasks in a game

Most of a game reacts: something happened, or the next picture is due. Some of it takes longer, such as building the part of the world behind the next hill. In most engines, that is where the difficult mistakes are, as several threads change the same things.

Tasks in cns-lang [share nothing that changes](tasks.md). So a game can use all cores without new rules. A script starts a task, and gets its result later:

```
struct World: godot.Script + godot.Waits<Piece> {
    node: godot.Node3D
    private asked: Map<Place, Bool>
    private pieces: List<Piece>

    fn new(node: godot.Node3D) -> World { return World { node: node, asked: [:], pieces: [] } }

    fn process(mut self, seconds: Float) {
        let place = ahead(self.node)
        if !self.asked.has(place) {
            self.asked[place] = true
            godot.start(self, build, place)
        }
    }

    fn arrives(mut self, piece: take Piece) { self.pieces.push(piece) }
}

// Runs on another core, while the game goes on.
fn build(place: take Place) -> Piece { ... }
```

Such a task can calculate, `sleep`, load something with HTTP, and use a database. It belongs to the node: if that goes away, the task is stopped, as at the end of a [`scope`](language.md#tasks). Only the script itself calls Godot, always in the same thread.
A script cannot wait, as the picture would stand still.

### A large world

| | |
|---|---|
| **How large** | Godot's [own advice](https://docs.godotengine.org/en/4.8/tutorials/physics/large_world_coordinates.html) is up to 8 × 8 km for a game on foot. Beyond that, numbers with 32 bits get too coarse. Then the program moves the whole world back to the middle from time to time. In cns-lang, positions have 64 bits, so it always knows exactly where everything is |
| **Ground** | [Terrain3D](https://github.com/TokisanGames/Terrain3D), a free addition to Godot, for up to 65 × 65 km. One paints mountains and paths in the editor |
| **Loading** | The world is in pieces. The program loads those near the player, and lets go of the others. Godot can load in the background |
| **Many things** | A forest is one call with the places of 10,000 trees, and not 10,000 calls. Godot shows simpler models further away |
| **Light** | Light that bounces off walls, fog between the trees, and reflections. Of the three ways in which Godot can draw, only the one for computers with a good graphics card [has all of this](https://docs.godotengine.org/en/4.8/tutorials/rendering/renderers.html). On a phone, the same world looks simpler |

### What Godot cannot take off us

- **What makes a game look realistic is mostly not code.** It is the models, the surfaces, the light and the animations. That is most of the work in such a game. [Poly Haven](https://polyhaven.com) and [ambientCG](https://ambientcg.com) have good ones that everybody may use for anything. [Blender](https://www.blender.org) is free, for making one's own.
- **It needs the right computer.** For its best way of drawing, Godot [recommends](https://docs.godotengine.org/en/4.8/about/system_requirements.html) a graphics card such as a GeForce GTX 1050, and that is for a simple project. A laptop without one is enough to build the game and to try it with less light, but not to see how it looks at its best.
- **Unreal shows more** in very large, realistic worlds. But it needs a much larger computer, and its interface is C++, which is far more work to connect. What we build for Godot is not lost: rules, tests and tasks do not know which engine draws.

### What is not there

- **Godot games in a browser.** Libraries for that have to be made with [Emscripten](https://emscripten.org), and not with Zig. A small 3D [of our own](#a-small-3d-of-our-own) would be the way for browsers.
- **iPhones and consoles,** as for all programs.
- **`cns test` with Godot in it.** Rules belong in files that do not import `godot`, as in `examples/blocks`. These can be tested with all seeds.
- **Making the finished game.** Godot's editor does that itself, for each system. It needs its templates (1.3 GB), and for Android also Java and tools by Google.

## Native UI

### What one gets

An app says what is on the screen, and what a click means. This one is complete:

```
import std/ui

enum Message {
    Typed(String)
    Add
    Done(Int)
}

struct Shopping: ui.App<Message> {
    wish: String
    all: List<String>

    fn view(self) -> ui.View<Message> {
        var parts = [ui.row([ui.field("Wish", self.wish, Message.Typed), ui.button("Add", Message.Add)])]
        for i, item in self.all {
            parts.push(ui.row([ui.text(item), ui.button("Done ${i + 1}", Message.Done(i))]))
        }
        return ui.column(parts)
    }

    fn update(mut self, message: take Message) {
        match message {
            Typed(text) => self.wish = text
            Add => {
                self.all.push(self.wish)
                self.wish = ""
            }
            Done(i) => { let _ = self.all.remove(i) }
        }
    }
}

fn main() { ui.run("Shopping", Shopping { wish: "", all: [] }) }
```

- **`view` says how it looks now.** Nobody has to remember to change a label. After each message, `cns` asks again, and only draws what is different.
- **`update` is the only place where something changes.** What a button does is a value, and not a function that remembers variables, which cns-lang does not have.
- **What takes long is a task,** such as a request: `ui.start(self, load, address)` in `update` starts it, and what `load` gives comes back as a message. So the window never stands still. It is the same as in a game.
- **A long list only asks for what one can see.** `ui.list("all", self.all.len())` stands in `view`, and `fn line(self, list: String, i: Int)` gives one line of it.

### Tests without a screen

What is on the screen is a value, so a test can look at it, and press what is there:

```
test "what is done goes away" {
    var window = ui.test(Shopping { wish: "", all: ["Tea", "Milk"] })
    window.press("Done 1")
    assert(!window.has("Tea"))
    assert(window.has("Milk"))
}
```

This runs in `cns test`, with all seeds, and needs no window. If a task answers late, or two answer in another order, a seed finds that too.

### What there is at first

| | |
|---|---|
| Show | text, headings, pictures, a bar for progress |
| Ask | buttons, checkboxes, a choice of several, text fields with one or more lines, sliders |
| Arrange | rows, columns, a grid, tabs, and lists that scroll, also with 100,000 lines |
| Of the system | choosing a file, copying and pasting, dark and light, the size of the text that somebody has set |

Later, if somebody needs them: tables that one can sort, menus, dragging, and charts.

### An area that the program draws

A map, a chart, a photo to draw on or a page of a browser cannot be put together from buttons and texts. For these, a part of the window belongs to the program. It says what is in there, and hears what somebody does with it. Everything around it stays as it is:

```
enum Message {
    Photo(ui.Event)
    Clear
}

struct Marks: ui.App<Message> {
    photo: ui.Picture
    marks: List<Vector2>

    fn view(self) -> ui.View<Message> {
        return ui.column([ui.area("Photo", Message.Photo), ui.button("Clear", Message.Clear)])
    }

    fn draw(self, area: String, space: ui.Space) -> List<ui.Shape> {
        var shapes = [ui.picture(self.photo, Vector2.new(0.0, 0.0), Vector2.new(space.width, space.height))]
        for mark in self.marks { shapes.push(ui.circle(mark, 6.0, ui.rgb(255, 51, 0))) }
        return shapes
    }

    fn update(mut self, message: take Message) {
        match message {
            Photo(event) => match event {
                Pressed(at) => self.marks.push(at)
                _ => {}
            }
            Clear => self.marks = []
        }
    }
}
```

It is the same idea as for a [list](#what-one-gets-1): `view` says where the area is, and `draw` what is in it. `draw` changes nothing. `cns` asks for it again after each message, and if the size is another one.

**What `draw` can give:**

| | |
|---|---|
| `box` `circle` `line` | with a colour, which can be half transparent. A `line` goes through as many points as one likes |
| `letters` | a text in one line, in the font of the controls. Its position is its left end, its middle or its right end, so nobody has to know how wide it is |
| `picture` | a `ui.Picture`: a width, a height, and Bytes with red, green, blue and alpha for each dot |
| `group` | other shapes, moved by some way and cut off at a border. That is how something scrolls |

Later ones cover earlier ones. Nothing can be drawn outside of the area.

`space` has the `width` and `height` in the units of all controls, and says with `dark` whether the system is dark. With `scale`, one knows how many real dots a unit has, which is 2 or 3 on many phones. Shapes and letters are always sharp. For a picture, the program needs this number if it wants that too.

**What it hears,** each as a `ui.Event`, with positions from the upper left corner of the area:

| | |
|---|---|
| `Pressed(at)` `Moved(at)` `Released(at)` | the mouse, or a finger. After `Pressed`, the area hears the other two until the end, also if they are outside of it |
| `Scrolled(by)` | the wheel, or two fingers on a touchpad |
| `Key(key)` `Typed(text)` | only while the area has the keyboard, which it gets by a click or with Tab. `Typed` is what was meant, also if it took several keys |
| `Focused(yes)` | it has got the keyboard, or lost it |
| `Sized(space)` | before the first picture, and whenever it changes. A browser needs it to arrange the page |

Several moves between two pictures are one event. So a slow program is not more and more behind.

**Large pictures are made of tiles.** Painting a whole screen again takes too long for each step of scrolling. So a browser paints a page in tiles of 256 × 256 dots, each a picture of its own. Bytes never change, and are passed on without a copy. If a tile has the same Bytes as before, it is still on the graphics card, and `cns` only says where it is now. There is nothing to remember and no "this part is new".

**Painting is a task.** `update` starts it with `ui.start(self, paint, tile)`, it runs on another core, and the finished tile comes back as a message. Until then, one sees the old one. So also a page that takes long to paint never stops the window.

**Tests and screen readers need to know what is there.** For both, a picture is only dots. So an app can also say which parts of the area mean something:

```
fn parts(self, area: String, space: ui.Space) -> List<ui.Part> {
    var all: List<ui.Part> = []
    for i, mark in self.marks { all.push(ui.part("Mark ${i + 1}", mark, 6.0)) }
    return all
}
```

A screen reader reads them like controls, and Tab goes from one to the next. In a browser of ours, these are the headings, texts and links of the page. A test can use them, or a position:

```
test "a click leaves a mark" {
    var window = ui.test(Marks { photo: small_photo(), marks: [] })
    window.click("Photo", Vector2.new(20.0, 30.0))
    assert(window.has("Mark 1"))
    window.press("Clear")
    assert(!window.has("Mark 1"))
}
```

In a test, an area has 400 × 300 units, until `window.resize` says something else. An app that has no area writes neither `draw` nor `parts`, and one without `parts` still has the name of the area.

**What is not there:**

- **Controls inside an area.** They can stand next to it. A browser draws the text fields of a page itself, as they have to look as the page says.
- **Calls to the graphics card.** For 3D, there will be [something else](#a-small-3d-of-our-own).
- **How wide a text is.** A program that arranges text itself, such as a browser, needs more than that, and brings its letters as pictures.

### Who draws the controls

This was the one large decision here:

| | The system does | We do |
|---|---|---|
| Looks | like all other apps there | the same everywhere, in light and dark, with the font of the system |
| Work | five times: GTK, Windows, macOS, Android, and browsers. On Android, that is all Java | once, and a little for each system |
| The same program | does not always do the same. Each system has other controls, and other mistakes | does the same everywhere |
| Screen readers, and writing in Chinese or Arabic | already there | have to be built, with [libraries](#how-the-ui-works) that exist |

**We draw them.** That is also what Flutter does, and Godot's own editor. And it can be changed later: `view` gives a value that does not say who draws it. If somebody wants the real controls of macOS, that can be added without changing any program.

**A browser is the exception.** It gets real buttons and text fields of the page. There, these come for free, and the keyboard of a phone and screen readers know them.

### What is not there

- **It does not look like an app by Microsoft or Apple,** if we draw it.
- **It is not for menus inside a Godot game.** Godot has its own controls, which a script can use.
- **No tool to arrange controls with the mouse.** But a change should be on the screen in less than a second, as in `examples/blocks`.

## Files that belong to a program

Both parts, and `examples/blocks`, lack the same thing: a picture, a font or a sound that comes with the program. On a phone and in a browser, there is no folder next to it. So such files go into the program itself:

```
const LOGO = File.embed("pictures/logo.png")    // Bytes
```

The path starts at the folder of the source. It is read when the program is built, so there is no error later, and it is no [effect](effects.md). With Godot, this is only needed for small things, as Godot packs its models itself.

## A small 3D of our own

For a small game, or one in a browser and on a TV, Godot is too much. SDL already opens the window, and a file in cns-lang can draw models, light and shadows with the graphics card. This does not become realistic, and does not have to.

It comes last. It needs the same vectors as Godot, and it is better to know first what games really use.

## How it works

### What the language needs

| | Why |
|---|---|
| **`Vector2`, `Vector3` and `Vector4`**, with `+`, `-`, `*` and `/` | `a + b * 2.0` instead of three lines. They have 64 bits for each number. *Done* |
| **More for Float**: `sqrt`, `sin`, `cos`, `atan2` and so on | A game needs them in each picture. They come out of our own library, so they give the same on each system, and in tests. *Done* |
| **A variant as a function**, such as `Message.Typed` | Today, one has to write a function around it |
| **Types from outside with a parent** | A CharacterBody3D is also a Node3D. This is only for types of Godot, and not for structs |

The first three are useful for all programs, and also work in the VM.

### How Godot and cns get together

**The library.** Godot's interface is made of [functions in C](https://docs.godotengine.org/en/4.8/engine_details/engine_api/gdextension/what_is_gdextension.html). It loads a library, and calls one function in it, which says what else is there. A program for Android is such a library already since [apps](windows-android-tv.md#android) exist, so `cns` knows how to make one. Godot only loads what is in a list of its own, which its editor writes. `cns` writes it too, so the game also starts if nobody has opened the editor yet.

**Its functions.** Godot 4.8 has 1,069 classes with 17,205 functions, and a list of them with all types, which programs can read. `cns` comes with this list, packed into about half a MB, and only turns into C what a program uses. A new version of Godot needs a new list, and no other work.

**Objects.** For cns, a node is a number that Godot gives to one object, and to no other after it. Before each call, `cns` asks Godot whether there is still something with this number. That is what makes calls safe, and it takes [7 ns](#what-i-tried).

**Tasks.** Those that a script starts never call Godot, so they run on the other cores, as in every [native program](cores.md). In each picture, Godot calls us once, and what has arrived by then goes to its script. So a script always runs from the beginning to the end, and nobody else is in the middle of anything.

**A call in the middle of another one.** When a script hides its node, Godot can tell the same script at once that it is hidden now, while the first function still runs. Then both would change the same fields. So the second call waits until the first one has ended. Godot can also call scripts from other threads, if somebody turns that on. That is an error, as all scripts run in one.

**A node that removes itself** goes away at the end of the picture, which is `queue_free` in Godot. With `free`, it would be gone while its own function still runs.

**The editor.** Godot loads the library there too, for the names and fields. In the editor, only `new` runs, and no other function of a script.

### How the UI works

What draws and listens is SDL, as in `examples/blocks`. It also knows the clipboard, windows for choosing files, and how to write with an input method. The rest are libraries in Rust, which come into `cns-runtime`. All have a licence that fits to ours:

| | |
|---|---|
| [parley](https://github.com/linebender/parley) | puts letters together to lines, also in Arabic or Hindi |
| [taffy](https://github.com/DioxusLabs/taffy) | calculates where everything is |
| [AccessKit](https://github.com/AccessKit/accesskit) | tells screen readers on Linux, Windows, macOS and Android what is there |

A program without `std/ui` has none of this in it.

**An area** is drawn by SDL as well, which uses the graphics card if there is one. `cns` keeps the pictures of the last time there, and compares where the Bytes are, and not what is in them. In a browser, an area is a `<canvas>`, and its `parts` are elements that one does not see.

## What I tried

**The form of a UI works with today's compiler.** With a small stand-in for `std/ui`, the example above runs, and so does a test that presses its buttons. Only `Message.Typed` had to be a function of its own. A script for Godot, and one that waits for a task, work with a stand-in as well. So the language needs little that is new.

**An area has a form that works too.** With a stand-in, the example with the photo runs, where `draw` and `parts` are functions of the trait that one can leave out. The first name for what an area hears was `ui.Input`. That is a [built-in type](language.md#input) already, so it is `ui.Event`.

**A page in tiles is fast enough.** In a native program with SDL, on the laptop below, for a screen of 1920 × 1080:

| | |
|---|---|
| 48 tiles somewhere else, as in scrolling | 2.1 ms |
| fill one tile with a colour | 0.4 ms |
| give one new tile to the graphics card | 0.3 ms |

A picture has 16 ms at 60 a second. A real tile takes longer, as letters have to be put together.

**A program can be a library.** On a phone with Android 15, `examples/blocks` runs as one that a part in Java starts.

**The graphics card.** On a laptop with an Intel HD Graphics 620, a program in cns-lang turned 1,000 cubes in 1.1 ms for each picture, and 8,000 in 8.0 ms. Nearly all of this time was the program itself, and not the card. So one call for each thing is fine for 1,000 of them, and too slow for a forest.

**Vectors.** 1.6 million multiplications of matrices took 1.43 s with an Array for the numbers, 0.46 s with a field for each, and 0.22 s in C. So vectors get fields.

**Godot loads a library by `cns`.** I put one together by hand, with `cns` for the scripts and 400 lines of C around them. A cube turns in Godot 4.8, and its editor knows the new kinds of nodes. Their fields are not in there yet. An error in a script is in Godot's list with the file and the line, and everything else goes on. I tried a wrong List position, functions that call each other without an end, a node that is gone, an error in `new`, and a call from another thread. After each of them, all memory came back.

**The question whether a node is still there takes 7 ns,** so it is in each call. On the same laptop, without a window:

| One call | Without the question | With it |
|---|---|---|
| a function in C that does nothing | 2 ns | |
| `is_processing`, which only looks something up | 6 ns | 12 ns |
| `rotate_y`, which turns a node | 35 ns | 44 ns |
| `rotate_y` for 10,000 nodes in turn | 89 ns | 105 ns |
| `rotate_y` in Godot's own language | | 58 ns, of which the loop takes 20 |

The other way, a call from Godot to a script takes 18 ns more because an error in it must not go any further.

**A new version of the library loads while the editor is open.** I changed it three times, and each time, the new one made all nodes in the editor again. This only works if nothing of the old one is left. At first it stayed, as the runtime had asked the system to free some memory at the end of the thread, and that thread belongs to Godot.

**The real thing is as fast as the trial.** With what `cns build --native` makes, `is_processing` takes 12 ns and `rotate_y` 44 ns, and Godot's own language needs 27 ns for the first. 20,000 nodes with a script that counts take 0.13 to 0.18 microseconds each in a picture, and most of that is Godot itself.

**Whoever closes the editor within a second after it has loaded a library can see it crash.** It writes its own documentation again then, in another thread, and that one goes on with something that is gone. In 3 of 8 tries, this happened without anything of ours being active, and never in 12 tries when I waited for 5 seconds.

## Choices

**Godot, and not Unreal or Unity.** It is open source, its interface is in C, and it runs on a small laptop. Unity's interface is for C#, and Unreal's for C++. Both have terms that can change.

**A library in Godot, and not Godot in our program.** Since version 4.6, the other way is possible too. But then the editor, which most people come for, does not know our scripts.

**Compiled scripts, and not `.cns` files that Godot runs by itself.** Godot could run them in our VM. That would start faster after a change, but be 10 to 30 times [slower](native.md#what-i-measured), and be a second way with mistakes of its own.

**Vectors with 64 bits.** Godot and graphics cards use 32. We calculate with more, and round when we call Godot. That costs a little time and memory. In return, nobody has to turn one kind of number into another all the time, and positions are exact in a large world. For 10,000 trees, there is a List of Float32.

**No operators for structs of one's own.** With them, `a + b` could do anything, and one has to look it up. Vectors are the one case that nearly everybody needs, so the language has them.

**An area gives a list of shapes, and not a pen.** With a pen, as in most other toolkits, a program calls `line_to` and `fill` one after the other. A list is a value like everything in `view`. So a test can look at it, and `cns` can see what is still the same.

**Messages, and not functions that remember variables.** For those, the language would need rules on who owns what they remember. An enum has none of these questions, and a test can compare it.

**Our own UI is not for the web only.** An app could also be a page in a window. Then each has a whole browser in it, or depends on the one that is there.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

**3D:**

1. **A trial.** *Done.* Godot loads a library by `cns`, put together by hand. A cube turns, and a wrong List position does not end the editor. *Measured:* one call to Godot, [with and without the question](#what-i-tried) whether the object is there.
2. **[Vectors](language.md#vectors) and [more for Float](language.md#calculating-with-float),** in the VM and natively. *Done.* *Test:* random calculations give the same in both, in constants, and on each system.
3. **[`[godot]`](language.md#games-with-godot):** scripts, fields in the editor, errors, `cns run --native`, `cns new --godot`. *Done.* *Test:* Godot without a window runs a small game, here and on GitHub. An error in each place leaves it running.
4. **[All functions of Godot](godot-functions.md),** out of its list. *Done.* *Test:* each one compiles. Those with special types are called, and give the same as in Godot's own language. Calls to objects that are gone are errors.
5. **Tasks.** *Test:* the random programs with tasks do the same inside of Godot as outside. Closing the game at any moment leaves nothing behind.
6. **The game: an island of 4 × 4 km,** with mountains, a forest, water, day and night, and somebody who walks through it. *Test:* it never stops to load, on a PC with a graphics card at 60 pictures a second. It also runs on a phone, with simpler light. Somebody plays it.

**UI:**

1. **Files in a program,** and variants as functions.
2. **`std/ui` in the VM,** with `ui.test`, and still without a window. *Test:* apps in tests do what they should, with random clicks too.
3. **The window on Linux:** text, controls, keyboard and mouse. *Test:* pictures of each control stay the same. A list with 100,000 lines scrolls without a break.
4. **[Areas](#an-area-that-the-program-draws),** in tests and in the window. *Test:* pictures of each shape stay the same. A page of 100 screens in tiles scrolls at 60 pictures a second, while tasks paint it. Random events never reach an area that is not there any more.
5. **Screen readers, input methods,** and writing from right to left. *Test:* another program reads the app as a screen reader does, and the parts of an area too. Somebody uses it with one.
6. **Phones and browsers.** *Test:* the same app, from the same source, on a phone, in Firefox and in Chrome.
7. **A real app.** One that somebody uses each day, to find what is missing.

**In this order:**

1. 3D, steps 1 to 3. Only the first of these can fail, and the rest builds on it.
2. [Windows](windows-android-tv.md#steps), with its own steps. Most people play there, so it comes before the island.
3. 3D, steps 4 to 6, with the island. It needs all that a large world needs, and few people and animations, which take the most work.
4. The UI.
5. [A small 3D of our own](#a-small-3d-of-our-own).

## Not known yet

- Whether scripts can use other additions such as Terrain3D with checked types, as these are not in Godot's list.
- How an area scrolls on a phone. There, a page goes on for a moment after the finger has left it, and two fingers make it larger. Each program should not have to build that itself.
- How an area tells an input method where the cursor is, as its window with the characters should be next to it.
- How many shapes an area can have until `draw` after each message is too slow.
- How large a program gets with `std/ui`, and how fast it starts.
- How the island runs on a phone for 100 dollars.
