Ruby's `fetch` method, as in `ENV.fetch("DATABASE_URL")`, is no longer
recorded as an HTTP request. A Python call that merely takes a string and a
function, such as `bus.subscribe("topic", handler)`, is no longer recorded as
a Tornado route.
