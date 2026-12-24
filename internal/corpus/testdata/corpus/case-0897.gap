requestId is a local const in job.ts and a parameter in job2.ts, and is never
imported or called as the module function there, yet job.ts run/inner and
job2.ts run2/inner get CALLS edges to b/spec.ts requestId (name_only). Only
ctl.ts, which imports requestId, should call it; the shadowed local/parameter
uses should produce no edge.

check: shows CALLS TypeScript:a/job.ts:function:run -> TypeScript:b/spec.ts:function:requestId
check: shows CALLS TypeScript:a/job2.ts:function:run2 -> TypeScript:b/spec.ts:function:requestId
