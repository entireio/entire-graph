main.js has require('./a.cjs') inside loadRules, and the file a.cjs.js exists.
CommonJS resolution appends .js, so it resolves to a.cjs.js. The output
records IMPORTS file:main.js -> external:import:./a.cjs as unresolved. Correct
output would show IMPORTS file:main.js -> file:a.cjs.js as import_resolved.

check: shows IMPORTS file:main.js -> external:import:./a.cjs
check: lacks IMPORTS file:main.js -> file:a.cjs.js
