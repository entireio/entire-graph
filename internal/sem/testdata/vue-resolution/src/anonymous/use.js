import loader from './loader'
import custom from './loader'
import indirect from './bridge'
import { fetchRemote } from './bridge'
export function direct() { loader() }
export function alias() { custom() }
export function viaBarrel() { indirect() }
export function viaNamedBarrel() { fetchRemote() }
