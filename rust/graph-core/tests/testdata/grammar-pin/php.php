<?php
// Valid PHP constructs that the pinned grammar must keep.
// pin: namespace Pin
// pin: enum Pin.Status
// pin: field Pin.Status.Active
// pin: field Pin.Status.Legacy
// pin: variable Pin.Status.LABELS
// pin: variable Pin.Status.DEFAULT
// pin: variable Pin.Status.PLAIN
// pin: variable Pin.Status.FIRST
// pin: variable Pin.Status.TYPED
// pin: variable Pin.Status.NULLABLE
// pin: field Pin.Status.Late
// pin: variable Pin.Status.SECOND
// pin: method Pin.Status.label
// pin: enum Pin.Plain
// pin: method Pin.Plain.describe
// pin: class Pin.Box
// pin: variable Pin.Box.LIMIT
// pin: method Pin.Box.get
// pin: method Pin.Box.__construct
// pin: interface Pin.HasName
// pin: trait Pin.Greets
// pin: method Pin.Greets.greet
// pin: function Pin.helper
namespace Pin;

use Some\Other\{First, Second};

enum Status: string implements HasName {
    use Greets;

    case Active = 'active';
    case Off = 'off';
    #[Deprecated]
    case Legacy = 'legacy';

    const LABELS = ['active' => 'On', 'off' => 'Off'];
    public const DEFAULT = self::Active;
    #[Deprecated]
    final public const PLAIN = 1;
    const FIRST = 1, SECOND = [2, 3];
    const string TYPED = 'typed';
    final public const ?int NULLABLE = null;
    case Late = 'late';

    public function label(): string { return self::LABELS[$this->value]; }
    public function name(): string { return helper($this->value); }
}

enum Plain {
    case One;
    public function describe(): string { return 'plain'; }
}

final class Box {
    const LIMIT = 3;
    public function __construct(private readonly int $size = 0) {}
    public function get(): int { return self::LIMIT; }
}

interface HasName {
    public function name(): string;
}

trait Greets {
    public function greet(): string { return 'hi'; }
}

function helper(string $v): string {
    return match ($v) { 'a' => 'A', default => $v };
}
