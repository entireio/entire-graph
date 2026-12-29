// Valid Kotlin constructs that the pinned grammar must keep.
// pin: class Both
// pin: method Both.go
// pin: class Swapped
// pin: method Swapped.go
// pin: class Stacked
// pin: method Stacked.go
// pin: interface Marked
// pin: method Marked.run
// pin: enum Flagged
// pin: class Visible
// pin: class Plain
// pin: class Shape
// pin: class Shape.Circle
// pin: class Registry
// pin: class Registry.Companion
// pin: method Registry.Companion.create
// pin: class Point
// pin: field Point.x
// pin: interface Action
// pin: class Singleton
// pin: function top
// pin: function shout
// pin: method Generic.map
// pin: class Lone
// pin: class AfterLone
// pin: method AfterLone.go
package pin

annotation class Tag(val v: String)
annotation class Other

@Tag("x") @Other class Both {
    fun go(): Int = top()
}

@Other @Tag("x") class Swapped {
    fun go(): Int = top()
}

@Tag("x")
@Other
@Suppress("unused")
class Stacked {
    fun go(): Int = top()
}

@Tag("x") @Other interface Marked {
    fun run()
}

@Tag("x") @Other enum class Flagged { ON, OFF }

@Tag("x") @Other public class Visible

@Tag("x") public class Lone
@Tag("x") class AfterLone {
    fun go(): Int = top()
}

class Plain {
    @Tag("x") @Other fun annotated() {}
}

sealed class Shape {
    data class Circle(val r: Double) : Shape()
}

class Registry {
    companion object {
        fun create(): Registry = Registry()
    }
}

data class Point(val x: Int, val y: Int)

fun interface Action {
    fun run()
}

object Singleton {
    const val NAME = "s"
}

class Generic<T>(private val value: T) {
    fun <R> map(f: (T) -> R): R = f(value)
}

fun top(): Int = 1

fun String.shout(): String = uppercase()
