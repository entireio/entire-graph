export function fetchOne(id) { return id }
export function fetchAll() { return [] }
export function unused() { return false }
export function shadowed() { return null }
export function post(path, handler) { return app.post(path, handler) }
export function get(u) { return fetch(u) }
