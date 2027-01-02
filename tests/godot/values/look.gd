extends Node

# What Godot's own language has for the same things. This comes after the scripts.
func _ready() -> void:
	var chest := $"../Chest"
	var all: Array = chest.get_meta("all")
	var again: Array = chest.get_meta("again")
	for i in all.size():
		var what: String = type_string(typeof(all[i]))
		if typeof(all[i]) == TYPE_OBJECT:
			print("%s %s %s" % [what, all[i].get_class(), all[i] == again[i]])
		elif typeof(all[i]) == TYPE_RID:
			print("%s %s" % [what, all[i] == again[i]])
		else:
			var same: bool = typeof(all[i]) == typeof(again[i]) and var_to_str(all[i]) == var_to_str(again[i])
			print("%s %s %s" % [what, var_to_str(all[i]).replace("\n", " "), same])
	print(chest.get_meta("goods"))
	print("%s %s" % [chest.get_meta("called"), chest.get_meta("group")])
	chest.get_meta("function_again").call("it")
	print(chest.get_meta("signal_again") == chest.visibility_changed)
	print(chest.has_meta("all_others"))
	$"../Before".endless.clear()
	$"../Endless".remove_meta("endless")

	var label := $"../Sign"
	label.structured_text_bidi_override_options = ["an option"]
	label.structured_text_bidi_override = TextServer.STRUCTURED_TEXT_CUSTOM
	label.text = "what it says"
	label.get_minimum_size()
	label.get_line_count()
	print(label.get_meta("parsed", "nobody has asked"))
