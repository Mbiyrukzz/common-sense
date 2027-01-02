extends Node

# This calls functions of the scripts before it, and sends them signals.
func _ready() -> void:
	var door := $"../Door"
	for function in ["open", "add", "keeps", "inner", "ready", "get_opened"]:
		print("%s %s" % [function, door.has_method(function)])
	$"../Door/Button".pressed.emit()
	$"../Door/Button".pressed.emit()
	$"../Door/Once".pressed.emit()
	var child := Node.new()
	child.name = "Lamp"
	door.add_child(child)
	# This value does not fit to the function.
	door.emit_signal("told", Vector3.ZERO)
	door.emit_signal("told")
	door.emit_signal("told", &"a name")
	door.note_all()
	print(door.opened)

	print("%s %s" % [door.add(1, 2), door.half(3, true)])
	print("%s %s" % [door.names([1, 2]), typeof(door.names(PackedInt64Array([3])))])
	for value in [null, 9223372036854775807, "größer 😀", [1, [2]], {1: 2}, Vector3.UP, &"name", door]:
		var back = door.back(value)
		print("%s %s" % [typeof(back) == typeof(value), typeof(value) == typeof(back) and back == value])
	print(door.goods({"a": 1}))
	var made: Gradient = door.colours(Color.RED)
	print("%s %s" % [made.colors, made.get_reference_count()])
	print("%s %s" % [door.next_to(door) == get_parent(), door.next_to(null)])
	print(door.key(KEY_SPACE))

	# These show an error each.
	print(door.callv("add", [1]))
	print(door.callv("add", [1, 2, 3]))
	print(door.callv("add", ["1", 2]))
	print(door.callv("next_to", [self]))
	print(door.callv("came", [null]))

	var broken := $"../Broken"
	print("<%s>" % broken.fail(1))
	print("<%s>" % broken.fail(7))
	print("<%s>" % broken.fail(0))
