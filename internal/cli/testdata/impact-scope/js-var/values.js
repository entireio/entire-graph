export const LIMIT = 1;

export function afterVarLoop(xs) {
  for (var LIMIT of xs) {}
  return LIMIT;
}

export function afterLetLoop(xs) {
  for (let LIMIT of xs) {}
  return LIMIT;
}
