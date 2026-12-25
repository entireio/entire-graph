<?php

interface I0
{
    const LIMIT = 1;
}

interface I1 extends I0 {}

interface I2 extends I0 {}

class D implements I1, I2
{
    public function read(): int { return self::LIMIT; }
}

// A constant an interface declares is inherited, and an inherited constant
// is not resolved: no edge.
class E implements I2
{
    public function read(): int { return self::LIMIT; }
}
