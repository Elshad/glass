// Which pastes are files copied in a file manager (web/clip-image.js pastedFiles), sent to the
// computer's clipboard as files, and which are pictures, pasted as a picture.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { pastedFiles } from '../../web/clip-image.js';

const file = (name, type) => ({ name, type });

test('files from a file manager paste as files; a copied picture as a picture', () => {
  assert.equal(pastedFiles([]), false);
  assert.equal(pastedFiles([file('report.pdf', 'application/pdf')]), true);
  assert.equal(pastedFiles([file('a.png', 'image/png'), file('b.png', 'image/png')]), true);
  // One picture: Finder names it in the text when it copied the file.
  assert.equal(pastedFiles([file('photo.png', 'image/png')], 'photo.png'), true);
  assert.equal(pastedFiles([file('image.png', 'image/png')], ''), false);
  assert.equal(pastedFiles([file('image.png', 'image/png')], 'a caption'), false);
});
