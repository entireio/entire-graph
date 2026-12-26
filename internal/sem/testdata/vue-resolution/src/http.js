export function get(url) { return fetch(url) }
export function post(url, body) { return fetch(url, { method: 'POST', body }) }
