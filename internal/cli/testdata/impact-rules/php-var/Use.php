<?php

class R
{
    // A variable receiver's type is not known: no edge.
    public function viaVariable($Owner) { return $Owner::LIMIT; }

    public function viaClass() { return Owner::LIMIT; }
}
