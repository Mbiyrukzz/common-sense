# All functions of Godot

This is step 4 of [3D](3d-and-native-ui.md#steps). Before it, a program could call 9,767 of the 15,227 functions that Godot has for games. The others get or give something that cns-lang had no type for, and are the error E0369. This says what these types look like. The [steps](#steps) say how far it is.

## What is missing

Each line needs those above it:

| | Opens | Then there are |
|---|---|---|
| before | | 9,767 |
| 1. [Names for numbers](#names-for-numbers), and RID | 3,084 | 12,851 |
| 2. [Colours, areas and places](#colours-areas-and-places) | 940 | 13,791 |
| 3. [Lists](#lists) | 800 | 14,591 |
| 4. [What can be anything](#what-can-be-anything) | 511 | 15,102 |
| 5. [Signals](#signals) | 122 | 15,224 |

Three functions are left. They get or give an address in C, and are for those who extend Godot itself. They stay an error, which says so.

## Names for numbers

Godot has 704 kinds of them in these functions, such as the keys of a keyboard or how something is drawn. They have the names from its documentation:

```
paint.set_shading_mode(godot.BaseMaterial3D.SHADING_MODE_UNSHADED)
if godot.Input.is_key_pressed(godot.KEY_SPACE) { self.jump() }

match scene.save("user://game.scn") {
    godot.OK => print("saved")
    godot.ERR_FILE_CANT_WRITE => print("the disk is full")
    _ => print("something else")
}
```

- **Each kind is a type of its own,** such as `godot.BaseMaterial3D.ShadingMode` or `godot.Key`. So a key in the place of a mouse button is an error of the compiler. A program only has to write the type for a field or a parameter.
- **A `match` needs a `_`,** as for an Int, because a newer Godot can give a number that has no name here.
- **`to_int(key)` gives the number,** and `godot.Key.from(32)` makes one out of a number.
- **Some can be together,** such as the keys that are held with another one. These have `|` and `&`, and `has`: `held.has(godot.KEY_MASK_CTRL)`.
- **They can be in the editor:** a field with such a type shows the names there.

**An RID** stands for something inside of Godot's drawing or physics. A program gets it from one function and gives it to others. It can only compare it, and ask `is_valid()`.

## Colours, areas and places

These are structs in `godot`, with the fields that Godot has:

| | Fields |
|---|---|
| `Color` | `r`, `g`, `b`, `a`, from 0.0 to 1.0 |
| `Rect2`, `AABB` | `position`, `size` |
| `Plane` | `normal`, `d` |
| `Quaternion` | `x`, `y`, `z`, `w` |
| `Basis` | `x`, `y`, `z`, which are Vector3 |
| `Transform2D` | `x`, `y`, `origin` |
| `Transform3D` | `basis`, `origin` |
| `Projection` | `x`, `y`, `z`, `w`, which are Vector4 |
| `Vector2i`, `Vector3i`, `Vector4i`, `Rect2i` | as without the `i`, but with whole numbers |

```
lamp.set_color(godot.Color.new(1.0, 0.8, 0.5))
let place = self.node.get_global_transform()
let ahead = place.at(Vector3.new(0.0, 0.0, -2.0))
```

They can be compared, and those with whole numbers can be a key of a Map. What one calculates with them most is there too, in cns-lang itself: a point in a Transform3D, one after another, the way back, and a colour between two others. Everything else has a function of Godot, or comes when a game needs it. Godot has 32 bits for each of these numbers, as for vectors.

## Lists

An Array with a type and all of Godot's packed arrays are a List here:

| Godot | Here |
|---|---|
| `Array[Node]` | `List<godot.Node>` |
| `PackedStringArray` | `List<String>` |
| `PackedInt32Array`, `PackedInt64Array` | `List<Int>` |
| `PackedFloat32Array`, `PackedFloat64Array` | `List<Float>` |
| `PackedVector2Array` and others | `List<Vector2>` |
| `PackedColorArray` | `List<godot.Color>` |
| `PackedByteArray` | `Bytes` |

Each call copies all of it. So a program that builds a landscape out of 100,000 points should do that once, and not for each picture. A number that does not fit into 32 bits stops the call with R0001, as elsewhere.

## What can be anything

Some functions take or give a value of any type, a *Variant*. That is an enum here, like [`Json`](language.md#json):

```
mesh.set_meta("price", godot.Variant.Int(20))
match mesh.get_meta("price") {
    Int(price) => print(price)
    _ => print("it has none")
}
```

- **An `Array` without a type is a `List<godot.Variant>`.**
- **A `Dictionary` is a `godot.Dictionary`.** Its keys can be anything too, so it is no Map. `get("position")` gives an Option.
- **Functions that take any number of values** get a list: `node.call("open", [godot.Variant.Int(3)])`.
- An object in a Variant is a `godot.Object`. `godot.Node3D.from(object)` gives it as what it is.

## Signals

Something has happened, such as a click on a button, and Godot tells everybody who wants to know:

```
fn ready(self) {
    if let Some(button) = self.node.get_node("Start") {
        button.connect("pressed", godot.Callable.new(self, "start"))
    }
}

fn start(mut self) { ... }
```

- **The compiler looks whether the script has this function,** and whether Godot can give all of its parameters. A wrong name is an error before the game starts.
- **Only functions without `private` can be called this way.** Scripts in Godot's own language can call them too, as in `$Player.start()`.
- If the values of the signal do not fit to the parameters, Godot shows an error, and the function is not called.
- If the function is in the middle of a change, the call [waits](language.md#what-a-script-cannot-do), as for those that Godot calls today.

A script can also have signals of its own, which others connect to in the editor. They come with the [island](3d-and-native-ui.md#steps), if it needs them.

## How it works

**The list** gets the names with their numbers, which Godot writes as well. So nobody writes any of them by hand, and a new version of Godot needs no work.

**Structs and numbers** go over as they are, without a copy in between. For lists, texts and Variants, Godot has functions that make and remove them. As for texts today, all that can stop the program is done first, and only then does anything get its form for Godot. So nothing is left over after an error.

**Nothing changes for programs without these types,** and a call with numbers takes as long as today: 12 ns.

## Steps

Each is finished with its tests and its part in the language reference before the next one starts.

1. **Names for numbers, and RID.** *Done.* They are in the [language reference](language.md#names-for-numbers).
2. **Colours, areas and places.** *Done,* also in the [language reference](language.md#colours-areas-and-places).
3. **[Lists](language.md#lists-from-godot).** *Done.*
4. **[What can be anything](language.md#what-can-be-anything).** *Done,* together with the lists, as both need the same C.
5. **[Signals](language.md#signals).** *Done.*

*Test, for all of them:* a program calls each function that can be called, one after the other, and all of it compiles. For each type, a game without a window gives values to Godot and gets them back, and Godot's own language prints the same: also the largest and smallest numbers, an empty list, and an object that is none. Each call to an object that is gone is R0041. An error in the middle of a call leaves nothing behind, as the memory is watched.

## Choices

**The names of numbers are as in Godot.** `godot.KEY_SPACE` is not how cns-lang writes a variant, which would be `Key.Space`. But all lessons and the documentation have the long name, and one can search for it. The same holds for its functions.

**A Dictionary is a type of its own.** `Map<String, Variant>` would be nicer to use, but an error if a key is no text, and some of Godot's have numbers.

**A script lets others call all functions that are not `private`.** The other way would be a word in front of each such function. But all fields that are not `private` are in the editor already.
