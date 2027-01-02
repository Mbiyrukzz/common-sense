extends Node

# This comes before the scripts after it, and leaves something for them.
var endless := []

func _ready() -> void:
	var chest := $"../Chest"
	var names: Array[StringName] = [&"first", &"second"]
	chest.set_meta("typed", names)
	chest.set_meta("mixed_keys", {1: "one", "text": "a text", &"name": &"a name", ^"path": ^"a/path"})
	var gone := Node.new()
	chest.set_meta("gone", gone)
	gone.free()
	chest.set_meta("somebody", chest)
	chest.set_meta("picture", Gradient.new())
	chest.set_meta("function", Callable(self, "told"))
	chest.set_meta("signal", Signal(chest, "visibility_changed"))
	endless.append(endless)
	$"../Endless".set_meta("endless", endless)

func told(what: String) -> void:
	print("somebody has told ", what)
