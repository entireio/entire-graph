import { get, put, post, patch, head } from './server-helpers'
function handler() {}
export function read() { get('/service-health', handler) }
export function replace() { put('/replace', handler) }
export function create() { post('/create', handler) }
export function update() { patch('/update', handler) }
export function request() { head('/client-head') }
