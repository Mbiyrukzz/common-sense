@tool
extends EditorPlugin

var pictures := 0
var version := 1

func _process(_seconds: float) -> void:
	pictures += 1
	if pictures == 50:
		EditorInterface.open_scene_from_path("res://world.tscn")
	if pictures == 100:
		look()
	if pictures in [150, 200, 250, 300]:
		version += 1
		build()
		print("loaded: %d" % GDExtensionManager.reload_extension("res://cns/again.gdextension"))
		look()
	if pictures == 350:
		print("the editor is still open")
		get_tree().quit()

# The last version is the first one again.
func build() -> void:
	var said := []
	var folder := ProjectSettings.globalize_path("res://")
	var command := "cd '%s' && cp versions/%d.cns src/player.cns && \"$CNS\" build --native" % [folder, (version - 1) % 4 + 1]
	var code := OS.execute("sh", ["-c", command], said, true)
	if code != 0:
		print(said[0])

# The player in the scene that is open, and a new one.
func look() -> void:
	var player := EditorInterface.get_edited_scene_root().get_node("Player")
	var fields := []
	for field in ClassDB.class_get_property_list("Player", true):
		fields.append("%s %s" % [field.name, player.get(field.name)])
	var other: Node = ClassDB.instantiate("Player")
	print("version %d: %s; a new one: %s" % [version, ", ".join(fields), other.title])
	other.free()
