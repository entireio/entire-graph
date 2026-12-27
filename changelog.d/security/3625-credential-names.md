Mask credential values under Spanish, French, German, Portuguese, Italian,
Russian, Chinese, Japanese and Korean names in graph output and caches.
Credential words also match inside longer names, including unseparated
Chinese, Japanese and Korean compounds. Metadata such as `token_type`,
`secret_path` and `password_length` stays readable. Masking covers comments
in assignments and individual JavaScript and TypeScript destructuring
defaults, including wrapped values, fallbacks, rest bindings and spreads.
English suffixes such as `dbpassword` remain protected.
The shared core revision invalidates cached records that may still
contain these values.
