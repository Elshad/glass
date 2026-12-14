// Sharp text over RTP (web/rtp-lossless.js): which <video> frames end the lossless picture
// on top, and which pictures may be shown at all.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { changedSince, changes, newer, usable } from '../../web/rtp-lossless.js';

test('RTP timestamps compare across the wrap', () => {
  assert.ok(newer(10, 4));
  assert.ok(!newer(4, 10));
  assert.ok(!newer(7, 7));
  assert.ok(newer(5, 0xffff_fff0), 'just past the wrap is newer');
  assert.ok(!newer(0xffff_fff0, 5));
});

test('the lowest four bits count changes (crate::rtp::stamp)', () => {
  assert.equal(changes(992 + 3), 3);
  assert.equal(changes(0xffff_fff0), 0);
});

test('only a later frame of another picture ends the picture on top', () => {
  const held = 1008 + 3; // the change it shows: count 3
  assert.ok(!changedSince(held, held), 'the change itself, arriving late');
  assert.ok(!changedSince(1200 + 3, held), 'a refinement of it');
  assert.ok(changedSince(1200 + 4, held), 'the next change');
  assert.ok(changedSince(4992 + 9, held), 'a refinement of a later change (the change itself went unseen)');
  assert.ok(!changedSince(800 + 2, held), 'an older frame');
});

test('a picture overtaken on its way, or a part without its whole, is not shown', () => {
  const whole = { x: 0, y: 0, w: 64, h: 32, fw: 64, fh: 32, rtp: 1008 + 3 };
  const part = { ...whole, x: 5, w: 4 };
  assert.ok(usable(whole, undefined, false), 'first picture');
  assert.ok(usable(whole, 1200 + 3, false), 'its picture is on screen');
  assert.ok(usable(whole, 800 + 2, false), 'newer than what is on screen (its change is still coming)');
  assert.ok(!usable(whole, 1200 + 4, false), 'a newer picture is already on screen');
  assert.ok(!usable(part, 1008 + 3, false), 'a part needs the whole picture under it');
  assert.ok(usable(part, 1008 + 3, true));
  assert.ok(!usable({ ...whole, rtp: undefined }, 1000, true), 'names no change: no way to tell');
});
