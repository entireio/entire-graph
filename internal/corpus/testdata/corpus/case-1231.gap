.graphignore contains `!both.py`, which should re-include both.py after
.gitignore excludes it, but both.py is absent from the files and symbols. Only
keep.py is indexed. Correct output would include file both.py and the function
both, while generated.py and prod_dump.py stay excluded.

check: lacks file "both.py"
check: lacks symbol Python:both.py:function:both 
