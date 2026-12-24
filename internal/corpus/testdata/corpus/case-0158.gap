Calls to Cyrillic-named functions are not recorded: go calls привет() imported
from док.модуль, and вызов calls привет() in the same file, but there is no
CALLS edge for either, and no IMPORTS edge from main.py to док/модуль.py. A
near-identical case with Latin function names resolves both. Correct output
would show CALLS go -> привет, CALLS вызов -> привет and the file import.

check: lacks IMPORTS file:main.py -> file:док/модуль.py
check: lacks CALLS Python:main.py:function:go -> Python:док/модуль.py:function:привет
check: lacks CALLS Python:док/модуль.py:function:вызов -> Python:док/модуль.py:function:привет
