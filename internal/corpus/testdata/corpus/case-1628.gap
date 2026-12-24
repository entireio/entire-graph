validate_auth_token returns эвристика_оболочки(1), a call to a function
defined in the same file, but no CALLS edge is emitted. Calls to identifiers
with non-ASCII names are dropped. Correct output would have CALLS
validate_auth_token -> эвристика_оболочки.

check: lacks CALLS Python:a.py:function:validate_auth_token -> Python:a.py:function:эвристика_оболочки
