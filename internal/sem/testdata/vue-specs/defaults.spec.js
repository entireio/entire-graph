import publish from './renamed'
import assist from './clauses'

it('follows the default binding across barrels', () => {
  publish()
  assist()
})
