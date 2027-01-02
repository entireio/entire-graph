Commands start faster in repositories with many folders below `.git`, such
as scratch files a tool left in a linked worktree's Git directory. The
safety check still covers every entry, but no longer reopens each folder's
parents from the filesystem root.
