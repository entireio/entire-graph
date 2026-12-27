<?php

class K
{
    const MAX = 1;
    public static $MAX = 2;

    public function own(): int { return self::MAX; }
}

class Child extends K
{
    public function inherited(): int { return self::MAX; }
}

class Reader
{
    public function qualified(): int { return Child::MAX; }
}
