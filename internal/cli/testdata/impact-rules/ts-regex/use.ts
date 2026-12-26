import * as ns from './c';

// A regular expression after `)` is text, not a namespace read.
export function matches(s: string) { if (s) /ns.LIMIT/.test(s); }

export function reads() { return ns.LIMIT; }
