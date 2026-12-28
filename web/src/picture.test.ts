import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fitInto } from './picture.ts';

test('large pictures shrink and keep their shape, small ones stay', () => {
  assert.deepEqual(fitInto(8000, 6000), [2560, 1920]);
  assert.deepEqual(fitInto(3000, 9000), [853, 2560]);
  assert.deepEqual(fitInto(1200, 800), [1200, 800]);
  assert.deepEqual(fitInto(20_000, 2), [2560, 1]);
});
