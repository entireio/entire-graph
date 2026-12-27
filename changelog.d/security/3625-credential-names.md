Mask credential values under Spanish, French, German, Portuguese, Italian,
Russian, Chinese, Japanese and Korean names in graph output and caches.
Credential words also match inside longer names, while settings such as
`token_type` and `password_length` stay readable. Masking also covers
commented assignments and renamed JavaScript and TypeScript defaults,
and retains English suffixes such as `dbpassword`.
The shared core revision invalidates cached records that may still
contain these values.
