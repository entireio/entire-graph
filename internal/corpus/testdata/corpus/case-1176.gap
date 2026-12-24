outer calls save() directly (line 5) but there is no CALLS edge outer -> save,
while a spurious outer -> helper edge is recorded even though helper is only
called inside the nested load closure.
