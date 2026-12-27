A JavaScript or TypeScript `fetch` or `axios.<verb>` call now gets a `CALLS`
edge to the Express route handler that serves it when the method matches
(GET when none is stated), a route parameter (`:id`, `{id}`, `<id>`) takes
one literal or interpolated segment, and a base URL is a `const` string of
the same file or one imported from a relative module. A call two routes
could serve, a URL with more than one computed segment or another host, and
a route of another method get no edge, including the edge the shared route
endpoint used to give regardless of method.
