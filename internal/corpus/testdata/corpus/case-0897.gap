requestId is a local const in job.ts and a parameter in job2.ts, and is never
imported or called as the module function there, yet job.ts run/inner and
job2.ts run2/inner get CALLS edges to b/spec.ts requestId (name_only). Only
ctl.ts, which imports requestId, should call it; the shadowed local/parameter
uses should produce no edge.
