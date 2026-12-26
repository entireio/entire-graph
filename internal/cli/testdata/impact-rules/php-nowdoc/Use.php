<?php

class R
{
    // Text in a nowdoc, a heredoc or a multiline string reads nothing.
    public function nowdoc(): string
    {
        return <<<'TXT'
        Owner::LIMIT and $x instanceof Owner
        TXT;
    }

    public function heredoc(): string
    {
        return <<<TXT
        Owner::LIMIT
        TXT;
    }

    public function multiline(): string
    {
        return "first line
        Owner::LIMIT";
    }

    public function code(): int { return Owner::LIMIT; }
}
