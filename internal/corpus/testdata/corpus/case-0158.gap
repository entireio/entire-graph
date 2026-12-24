Calls to Cyrillic-named functions are not recorded: go calls привет() imported
from док.модуль, and вызов calls привет() in the same file, but there is no
CALLS edge for either, and no IMPORTS edge from main.py to док/модуль.py. A
near-identical case with Latin function names resolves both. Correct output
would show CALLS go -> привет, CALLS вызов -> привет and the file import.
