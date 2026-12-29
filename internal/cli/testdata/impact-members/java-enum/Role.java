enum Role {
    Viewer, Admin
}

class Access {
    Role defaultRole() {
        return Role.Viewer;
    }
}
