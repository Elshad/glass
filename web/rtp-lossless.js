// Sharp text over RTP: the host's exact picture of a still screen (a PNG, full colour),
// kept on top of a <video> until the screen really changes, as the worker does on the
// canvas (VideoStream.onLossless). A <video> decodes on its own, so which picture a frame
// shows comes from its RTP timestamp: the host puts the count of changes in its lowest four
// bits (crate::rtp::stamp), and a refinement of a still picture keeps the count.
// requestVideoFrameCallback reads it per frame; frames that go by unseen don't matter, as
// any later one carries the count too.

/** This browser can read a <video>'s frames as they're shown. */
export const supported = typeof HTMLVideoElement !== 'undefined' && 'requestVideoFrameCallback' in HTMLVideoElement.prototype;

/** RTP timestamp `a` is after `b` (they wrap at 2^32). */
export function newer(a, b) {
  const d = (a - b) >>> 0;
  return d !== 0 && d < 0x80000000;
}

/** The picture (count of changes, wrapping) a frame shows. */
export const changes = (ts) => ts & 0xf;

/** Frame `ts` shows a newer picture than the change stamped `rtp`. */
export function changedSince(ts, rtp) {
  return newer(ts, rtp) && changes(ts) !== changes(rtp);
}

/**
 * Whether a picture can be shown: not when a frame showing a newer picture than the change
 * it names (`rtp`) is already on screen (`shown`), nor a part without the whole picture it
 * belongs to.
 */
export function usable(h, shown, base) {
  if (h.rtp === undefined) return false;
  if (shown !== undefined && changedSince(shown, h.rtp)) return false;
  const whole = h.x === 0 && h.y === 0 && h.w === h.fw && h.h === h.fh;
  return base || whole;
}

export class LosslessOverlay {
  constructor(video, { colorSpace = 'srgb', log = () => {} } = {}) {
    this.video = video;
    this.log = log;
    this.colorSpace = colorSpace;
    this.canvas = document.createElement('canvas');
    this.canvas.className = 'lossless hidden';
    this.canvas.setAttribute('aria-hidden', 'true');
    this.ctx = null;
    this.reset();
    // Right after its video, so CSS hides it with it (video.hidden + canvas.lossless).
    video.after(this.canvas);
    this.resizes = new ResizeObserver(() => this.held !== undefined && this.place());
    this.resizes.observe(video);
    const step = (_now, md) => {
      this.frame(md.rtpTimestamp);
      video.requestVideoFrameCallback(step);
    };
    video.requestVideoFrameCallback(step);
  }

  /** A new connection (or track): its timestamps start somewhere else. */
  reset() {
    this.hide();
    this.base = false; // holds a whole picture, which parts can be drawn on
    this.shown = undefined; // timestamp of the newest frame on screen
    this.unsupported = false;
  }

  get showing() {
    return this.held !== undefined;
  }

  frame(ts) {
    if (ts === undefined) {
      // Not from WebRTC, or not told: any frame could be a change.
      if (!this.unsupported) this.log('warn', 'lossless refresh: no RTP timestamps on <video> frames; not shown');
      this.unsupported = true;
      this.hide();
      return;
    }
    if (this.shown === undefined || newer(ts, this.shown)) this.shown = ts;
    if (this.held !== undefined && changedSince(ts, this.held)) this.hide();
  }

  /** A lossless picture (header `h`, see crate::lossless::Header). False if it can't be used. */
  onLossless(h, bitmap) {
    if (this.unsupported) {
      bitmap.close();
      return true; // nothing to show it with; asking again wouldn't help
    }
    const base = this.base && this.canvas.width === h.fw && this.canvas.height === h.fh;
    if (!usable(h, this.shown, base)) {
      bitmap.close();
      return false;
    }
    if (!base) {
      this.canvas.width = h.fw;
      this.canvas.height = h.fh;
      this.base = true;
    }
    this.ctx ??= this.canvas.getContext('2d', { alpha: false, colorSpace: this.colorSpace });
    this.ctx.drawImage(bitmap, h.x, h.y);
    bitmap.close();
    const was = this.held !== undefined;
    this.held = h.rtp;
    if (!was) {
      this.place();
      this.canvas.classList.remove('hidden');
    }
    return true;
  }

  /** One pixel of the picture on top, so tests can check it's exact. */
  pixel(x, y) {
    return [...this.ctx.getImageData(x, y, 1, 1).data.slice(0, 3)];
  }

  hide() {
    this.held = undefined;
    this.canvas.classList.add('hidden');
  }

  /** Over its video's box; object-fit letterboxes it the same way. */
  place() {
    const v = this.video;
    const s = this.canvas.style;
    s.left = `${v.offsetLeft}px`;
    s.top = `${v.offsetTop}px`;
    s.width = `${v.offsetWidth}px`;
    s.height = `${v.offsetHeight}px`;
  }
}
