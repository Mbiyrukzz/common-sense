extends Node

# What Godot's own language has for the same names.
func _ready() -> void:
	for field in ClassDB.class_get_property_list("Door", true):
		print("%s: type %d, hint %d, %d letters: %s" % [field.name, field.type, field.hint, field.hint_string.length(), field.hint_string.left(60)])
	var paint := StandardMaterial3D.new()
	print(" ".join([KEY_SPACE, KEY_E, KEY_MASK_CTRL | KEY_MASK_SHIFT, Node.PROCESS_MODE_DISABLED, BaseMaterial3D.SHADING_MODE_UNSHADED, paint.shading_mode].map(str)))
	print(" ".join([OK, ERR_FILE_CANT_OPEN, Node.NOTIFICATION_READY, TYPE_VECTOR3, SIDE_BOTTOM].map(str)))
	var door := $"../Usual"
	door.key = KEY_Q
	door.held = KEY_MASK_ALT
	door.mode = Node.PROCESS_MODE_ALWAYS
	print("%s %s %s" % [door.key == KEY_Q, door.held == KEY_MASK_ALT, door.mode])
