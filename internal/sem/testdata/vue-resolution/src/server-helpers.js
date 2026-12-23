/*
export function get(url) { return fetch(url) }
const router = axios.create()
*/
const sample = `
export function put(url) { return axios.put(url) }
const app = axios.create()
`
export function get(path, handler) { register(path, handler) }
export function put(path, handler) { register(path, handler) }
export function post(path, handler) { return router.post(path, handler) }
export function patch(path, handler) { return app.patch(path, handler) }

const client = axios.create({ baseURL: '/api' })
export function head(path) { return client.head(path) }
