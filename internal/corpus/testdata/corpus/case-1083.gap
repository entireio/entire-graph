In src/a.rs, a1 and a2 call Boxed::make() (Boxed imported and defined in
util.rs) but no CALLS edge to Boxed.make is recorded. Instead a3 calls
Helper::helper(), where Helper is not imported in a.rs, and it still gets a
CALLS edge to util.rs Helper.helper, so resolution is inverted.
