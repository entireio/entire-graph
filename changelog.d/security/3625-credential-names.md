Mask credential values under Spanish, French, German, Portuguese, Italian,
Russian, Chinese, Japanese and Korean names in graph output and caches.
Credential words also match inside longer names, including unseparated
Chinese, Japanese and Korean compounds. Settings such as `token_type`,
`token_url` and `password_length` stay readable. Masking covers comments
in assignments and individual JavaScript and TypeScript destructuring
defaults, and retains English suffixes such as `dbpassword`.
The shared core revision invalidates cached records that may still
contain these values.
