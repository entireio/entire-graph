import { createDraft as open, invoke, modify } from './renamed'
import { hidden, unrelated } from './models'
import { vi as mocker } from 'vitest'

it('exercises the original names', () => {
  open()
  expect(() => invoke()).not.toThrow()
  const stub = mocker.fn(() => hidden())
  expect(stub).not.toHaveBeenCalled()
  jest.fn(function () { unrelated() })
  stub.mockImplementationOnce(() => unrelated())
  modify()
})
