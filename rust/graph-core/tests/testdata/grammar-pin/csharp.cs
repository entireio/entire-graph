// Valid C# constructs that the pinned grammar must keep.
// pin: class Box
// pin: class Circle
// pin: class Extensions
// pin: class Hidden
// pin: class Point
// pin: class Size
// pin: enum Color
// pin: field Box._value
// pin: field Circle.R
// pin: field Color.Green
// pin: field Color.Red
// pin: interface IShape
// pin: method Box.Box
// pin: method Box.FetchAsync
// pin: method Circle.Area
// pin: method Circle.Unit
// pin: method Extensions.Shout
// pin: method IShape.Area
using System;

namespace Pin;

public interface IShape { double Area(); }

public record Point(int X, int Y);

public record struct Size(int W, int H);

public sealed class Circle : IShape
{
    public required double R { get; init; }
    public double Area() => Math.PI * R * R;
    public static Circle Unit() => new() { R = 1 };
}

public enum Color { Red, Green }

public static class Extensions
{
    public static string Shout(this string s) => s.ToUpperInvariant();
}

public class Box<T> where T : notnull
{
    private readonly T _value;
    public Box(T value) => _value = value;
    public async Task<T> FetchAsync() { await Task.Yield(); return _value; }
}

file class Hidden { }
