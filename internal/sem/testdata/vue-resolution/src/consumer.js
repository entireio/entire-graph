import { default as load } from './loader'
import { get } from './fetcher'
import { post } from './api'

export function loadStuff() { return load() }
export function readStuff() { return get('/client-only') }
export function install() { post('/register', () => true) }
import { put } from './typed'
import { patch } from './barrel'
export function writeStuff() { return put('/typed-client') }
export function editStuff() { return patch('/arrow-client') }
export function registerLocal(get) { get('/shadow-health', () => true) }
