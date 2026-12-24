The interface method Drawable.draw() is not emitted as a symbol, although the
property Drawable.size is. As a result paint(d: Drawable) calling d.draw() is
linked to Circle.draw rather than to the interface member.

check: shows CALLS TypeScript:i.ts:function:paint -> TypeScript:i.ts:method:Circle.draw
