import { it } from 'vitest'
import { createDraft, useDraft, unused, hidden, unrelated } from './models'
import { submit } from './plain'
import { dormantDraft, helper } from './subject'
import { mapRow, loopRow, namedRow, inactive } from './iteration'

const runLater = withSetup.bind(null, () => useDraft())
function withSetup(run) { run() }

it('executes only invoked bindings', () => {
  withSetup.bind(null, () => dormantDraft())
  const pending = withSetup.bind(null, () => unused())
  const now = withSetup.bind(null, () => createDraft())
  now()
  withSetup.bind(null, () => submit())()
  runLater()
  ;(function (run) { helper(); run() }).bind(() => hidden(), () => mapRow())()
  ;(run => run()).bind(null, () => inactive())
  {
    const pending = () => {}
    pending()
  }
})

it('uses lexical receivers', () => {
  local.bind(null, () => unrelated())
  function local(run) { run() }
  const withSetup = { bind(name, cb) { cb() } }
  withSetup.bind('ready', () => loopRow())
  const runLater = local.bind(null, namedRow)
  runLater()
})
