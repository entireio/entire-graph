Ruby's `fetch` method, as in `ENV.fetch("DATABASE_URL")`, is no longer recorded
as an HTTP request unless it is given a URL, or a path on a receiver named as a
client; requests made with `Faraday.get(...)` and similar clients still are. A
Python call that merely takes a string and a function, such as
`bus.subscribe("topic", handler)`, is no longer recorded as a Tornado route.
The route tables of Tornado, Starlette, aiohttp and Flask still are. A function
nested in or right below another one no longer takes its route decorators.
