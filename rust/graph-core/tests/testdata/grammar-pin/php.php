<?php
// Valid PHP constructs that the pinned grammar must keep.
// pin: enum Status
// pin: field Status.Active
// pin: field Status.Legacy
// pin: variable Status.LABELS
// pin: variable Status.DEFAULT
// pin: variable Status.PLAIN
// pin: variable Status.FIRST
// pin: variable Status.TYPED
// pin: variable Status.NULLABLE
// pin: field Status.Late
// pin: variable Status.SECOND
// pin: method Status.label
// pin: enum Plain
// pin: method Plain.describe
// pin: class Box
// pin: variable Box.LIMIT
// pin: method Box.get
// pin: method Box.__construct
// pin: interface HasName
// pin: trait Greets
// pin: method Greets.greet
// pin: function helper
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
