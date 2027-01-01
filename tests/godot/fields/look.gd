extends Node

var pictures := 0
var kept: Node

func _ready() -> void:
	for field in ClassDB.class_get_property_list("Animal", true):
		var usual: Variant = ClassDB.class_get_property_default_value("Animal", field.name)
		print("%s: type %d, hint %d \"%s\", usually %s" % [field.name, field.type, field.hint, field.hint_string, usual])
	kept = ClassDB.instantiate("Animal")

func _process(_seconds: float) -> void:
	pictures += 1
	var animal := $"../Usual"
	if pictures == 2:
		animal.speed = 7.25
		animal.light = 0.5
		animal.legs = -3
		animal.small = 255
		animal.shy = false
		animal.title = "from outside"
		animal.home = Vector3(4, 5, 6)
		animal.flat = Vector2(7, 8)
		animal.four = Vector4(9, 10, 11, 12)
		animal.mood = 0
		# Too large for its field, so nothing changes.
		animal.small = 256
		$"../Counter".step = -129
		animal.mood = 3
		$"../Counter".step = -2
		# Or something else.
		animal.set("speed", "fast")
		animal.set("title", 5)
		animal.set("home", Vector2(1, 2))
		animal.set("shy", null)
		$"../Fast".set("speed", 7)
		$"../Fast".set("legs", 7.9)
		$"../Fast".set("title", &"a name")
	if pictures == 5:
		print("%s %d %d" % [animal.title, animal.legs, animal.mood])
		print("counted to %d" % $"../Counter".count)
		print("private: %s %s" % ["pictures" in animal, "friends" in animal])
	if pictures == 6:
		var task := WorkerThreadPool.add_task(elsewhere)
		WorkerThreadPool.wait_for_task_completion(task)

# All scripts are in one thread, and nothing happens to them from others.
func elsewhere() -> void:
	var one: Node = ClassDB.instantiate("Animal")
	one.speed = 3.0
	print("made in another thread: %s %s" % [one.get_class(), one.speed])
	one.free()
	print("read in another thread: %s" % kept.speed)
	kept.speed = 5.0
	kept.free()
