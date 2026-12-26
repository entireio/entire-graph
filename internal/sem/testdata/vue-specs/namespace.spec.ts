import * as models from './models'
import { helper } from './subject'

function exercise() {
  helper()
  models.useDraft()
  models.inspectDraft()
  {
    const models = { hidden() {} }
    models.hidden()
  }
}
it('exercises a module and a named import', exercise)
it('shadows the module', (models) => models.unused())

import { firstDraft, secondDraft, secondCheck as runCheck, secondSave } from './models'
function exerciseSiblings() {
  firstDraft(1, 2)
  secondDraft()
  runCheck()
  secondSave()
  models.privateSecond()
}
it('covers each exported declarator', exerciseSiblings)

import { secondFlow } from './flow'
it('exercises the sibling in a Flow module', () => secondFlow())
