`import Base from './EsmBase'` followed by `class Esm extends Base` is linked
to `external:type:Base`, although the import resolves to EsmBase.ts, which has
`export default class EsmBase`. Correct output would resolve EXTENDS/INHERITS
to `TypeScript:EsmBase.ts:class:EsmBase`.

check: shows EXTENDS TypeScript:Esm.ts:class:Esm -> external:type:Base
check: lacks EXTENDS TypeScript:Esm.ts:class:Esm -> TypeScript:EsmBase.ts:class:EsmBase
