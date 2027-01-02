extends Node

# What Godot's own language has for the same things. This comes before the scripts after it.
func _ready() -> void:
	for field in ClassDB.class_get_property_list("Lamp", true):
		print("%s: type %d, hint %d" % [field.name, field.type, field.hint])
	for lamp in [$"../Usual", $"../Changed"]:
		print("%s %s %s %s" % [lamp.colour, lamp.tile, lamp.block, lamp.four])
		print("%s %s %s %s %s" % [lamp.part, lamp.tiles, lamp.around, lamp.wall, lamp.turned])
		print("%s %s" % [lamp.table, lamp.flat])
		print(lamp.place)
		print(lamp.view)
	var lamp := $"../Usual"
	var place := Transform3D(Vector3(1, 2, 3), Vector3(4, 5, 6), Vector3(7, 8, 10), Vector3(11, 12, 13))
	print("%s %s" % [lamp.place == place, lamp.place * Vector3(1, 10, 100)])
	lamp.place = place.affine_inverse().affine_inverse().rotated(Vector3.UP, 0)
	lamp.place = Transform3D(Basis(Vector3(-1, -2, -3), Vector3(-4, -5, -6), Vector3(-7, -8, -9)), Vector3(-10, -11, -12))
	lamp.tile = Vector2i(2147483647, -2147483648)
	lamp.colour = Color.RED
	lamp.tile = Vector2(1, 2)
	lamp.colour = 7
	print("%s %s %s" % [lamp.place, lamp.tile, lamp.colour])

	print($"../Cloud".get_aabb())

	var tiles := TileSet.new()
	var source := TileSetAtlasSource.new()
	var picture := PlaceholderTexture2D.new()
	picture.size = Vector2(32, 32)
	source.texture = picture
	source.create_tile(Vector2i(1, 0))
	tiles.add_source(source, 0)
	$"../Ground".tile_set = tiles
	$"../Ground".set_cell(Vector2i(-3, 5), 0, Vector2i(1, 0))
