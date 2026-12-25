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

// E reaches I0 only through I2, which D's walk visited second.
class E implements I2
{
    public function read(): int { return self::LIMIT; }
}
