tagged and generic call the imported function sql via tagged templates, but
only the plain call in ctl gets a CALLS edge to sql. tagged -> sql and generic
-> sql are missing.
