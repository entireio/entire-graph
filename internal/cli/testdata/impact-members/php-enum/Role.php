<?php
enum Role {
    case Viewer;
    case Admin;
}
function defaultRole(): Role {
    return Role::Viewer;
}
