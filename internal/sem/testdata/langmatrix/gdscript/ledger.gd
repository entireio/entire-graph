class_name Ledger
extends "res://base.gd"

signal changed(value)
const Math = preload("res://math.gd")

func double(n):
    var source = load("res://balance.gd")
    return Math.add(n, n)

func _ready():
    changed.connect(on_changed)

func on_changed(value):
    pass
