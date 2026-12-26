import load from './default-list'
import resolve from './default-barrel'
import helper from './default-arrow'
import { fromArrow } from './default-barrel'
export function direct() { load() }
export function viaBarrel() { resolve() }
export function directArrow() { helper() }
export function viaNamedBarrel() { fromArrow() }
import actual from './masked-export'
import common from './common-load'
import property from './common-property'
import { current } from './default-barrel'
export function currentES() { actual() }
export function currentCommon() { common() }
export function currentProperty() { property() }
export function throughCommonBarrel() { current() }
