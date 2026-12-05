import test from 'node:test';
import assert from 'node:assert/strict';
import { encodeQrMatrix } from '../qrEncoder';

function assertFinderPattern(matrix: boolean[][], topR: number, leftC: number) {
  for (let dr = 0; dr < 7; dr++) {
    for (let dc = 0; dc < 7; dc++) {
      const dist = Math.max(Math.abs(dr - 3), Math.abs(dc - 3));
      const expectedDark = dist !== 2;
      assert.equal(
        matrix[topR + dr][leftC + dc],
        expectedDark,
        `Finder mismatch at (${topR + dr},${leftC + dc})`
      );
    }
  }
}

test('encodes short payload into valid Version 1 (21x21) ISO 18004 QR code', () => {
  const result = encodeQrMatrix('HELLO-SILICA');
  assert.equal(result.version, 1);
  assert.equal(result.size, 21);
  assert.equal(result.matrix.length, 21);
  assert.equal(result.matrix[0].length, 21);
  assertFinderPattern(result.matrix, 0, 0);
  assertFinderPattern(result.matrix, 0, 14);
  assertFinderPattern(result.matrix, 14, 0);
  // Fixed dark module at (4*version + 9, 8) = (13, 8)
  assert.equal(result.matrix[13][8], true);
  // Timing patterns along row 6 / col 6 between finders
  for (let i = 8; i < 13; i++) {
    assert.equal(result.matrix[6][i], i % 2 === 0);
    assert.equal(result.matrix[i][6], i % 2 === 0);
  }
  assert.ok(result.svg.startsWith('<svg '));
  assert.ok(result.svg.includes('viewBox="0 0 29 29"'));
});

test('encodes ephemeral pairing URI into scannable multi-block QR without truncating bytes', () => {
  const uri = 'clusterd://pair?master=192.168.1.42:3000&rpc=50055&code=0123456789abcdef0123456789abcdef';
  const result = encodeQrMatrix(uri);
  assert.ok(result.version >= 4 && result.version <= 6);
  assert.equal(result.size, result.version * 4 + 17);
  assertFinderPattern(result.matrix, 0, 0);
  assertFinderPattern(result.matrix, 0, result.size - 7);
  assertFinderPattern(result.matrix, result.size - 7, 0);
  assert.equal(result.matrix[result.size - 8][8], true);

  // Different ephemeral codes must yield distinct matrices
  const other = encodeQrMatrix(
    'clusterd://pair?master=192.168.1.42:3000&rpc=50055&code=fedcba9876543210fedcba9876543210'
  );
  assert.notDeepEqual(result.matrix, other.matrix);
});
