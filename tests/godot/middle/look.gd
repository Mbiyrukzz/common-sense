extends Node

var pictures := 0

func _process(_seconds: float) -> void:
	pictures += 1
	if pictures == 6:
		print("Gives: ", $"../Gives".get_combined_minimum_size(), " later")
		print("there: ", ", ".join(get_parent().get_children().map(func(node): return String(node.name))))
