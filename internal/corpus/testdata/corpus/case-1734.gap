In f_shadow.js, wrap(require) takes `require` as a parameter, so
require('./lib/config') calls the parameter and not the module loader. The
output still emits IMPORTS file:f_shadow.js -> file:lib/config.js. That import
edge should not exist.

check: shows IMPORTS file:f_shadow.js -> file:lib/config.js
