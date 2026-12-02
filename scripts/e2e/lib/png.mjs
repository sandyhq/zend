// Just enough PNG reading for the flows' checks on a picture (8-bit RGB or
// RGBA, not interlaced: what zgx's snapshots write). Not a comparison with a
// stored picture: questions a person would ask looking at it (is it see-
// through, does a button show anything on it).
import {readFileSync} from 'node:fs';
import {deflateSync, inflateSync} from 'node:zlib';

export function decode(path) {
  const buf = readFileSync(path);
  let pos = 8, width = 0, height = 0, depth = 0, type = 0, interlace = 0;
  const idat = [];
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos);
    const kind = buf.toString('latin1', pos + 4, pos + 8);
    const data = buf.subarray(pos + 8, pos + 8 + len);
    if (kind === 'IHDR') {
      width = data.readUInt32BE(0); height = data.readUInt32BE(4);
      depth = data[8]; type = data[9]; interlace = data[12];
    } else if (kind === 'IDAT') idat.push(data);
    else if (kind === 'IEND') break;
    pos += 12 + len;
  }
  if (depth !== 8 || (type !== 6 && type !== 2) || interlace) throw new Error(`${path}: unsupported PNG (depth ${depth}, type ${type})`);
  const bpp = type === 6 ? 4 : 3;
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * bpp;
  const out = Buffer.alloc(width * height * 4);
  let prev = Buffer.alloc(stride);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    const line = Buffer.from(raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1)));
    for (let i = 0; i < stride; i++) {
      const a = i >= bpp ? line[i - bpp] : 0, b = prev[i], c = i >= bpp ? prev[i - bpp] : 0;
      let v = line[i];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += (a + b) >> 1;
      else if (filter === 4) { const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c); v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c; }
      line[i] = v & 255;
    }
    for (let x = 0; x < width; x++) {
      const o = (y * width + x) * 4;
      out[o] = line[x * bpp]; out[o + 1] = line[x * bpp + 1]; out[o + 2] = line[x * bpp + 2];
      out[o + 3] = bpp === 4 ? line[x * bpp + 3] : 255;
    }
    prev = line;
  }
  return {width, height, rgba: out};
}

/** Whether the pixel at x, y lies inside a box of the picture's size with
 *  corners rounded by `radius`, at least `margin` pixels in from its edge
 *  (its antialiased rim left out). */
function inside(width, height, x, y, radius, margin) {
  const px = x + 0.5, py = y + 0.5;
  if (px < margin || py < margin || px > width - margin || py > height - margin) return false;
  const r = Math.min(radius, width / 2, height / 2);
  const cx = px < r ? r : px > width - r ? width - r : px;
  const cy = py < r ? r : py > height - r ? height - r : py;
  return Math.hypot(px - cx, py - cy) <= r - margin;
}

/** Alpha over the whole picture up to its rounded corners (`radius`, the
 *  box's rounding: only what lies outside that curve is left out, and the
 *  antialiased rim of `margin` pixels): the least, and the share fully
 *  opaque. */
export function opacity(img, {radius = 16, margin = 1} = {}) {
  const {width, height, rgba} = img;
  let min = 255, opaque = 0, total = 0;
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    if (!inside(width, height, x, y, radius, margin)) continue;
    const a = rgba[(y * width + x) * 4 + 3];
    min = Math.min(min, a); total++; if (a === 255) opaque++;
  }
  return {min: total ? min : 0, opaque: total ? opaque / total : 0};
}

/** The part of a picture inside `box` (x, y, w, h in the picture's pixels). */
export function crop(img, box) {
  const x0 = Math.max(0, Math.round(box.x)), y0 = Math.max(0, Math.round(box.y));
  const w = Math.min(img.width - x0, Math.round(box.w)), h = Math.min(img.height - y0, Math.round(box.h));
  const rgba = Buffer.alloc(Math.max(0, w * h) * 4);
  for (let y = 0; y < h; y++) img.rgba.copy(rgba, y * w * 4, ((y0 + y) * img.width + x0) * 4, ((y0 + y) * img.width + x0 + w) * 4);
  return {width: w, height: h, rgba};
}

/** How much of the picture is ink: the share of its painted pixels (alpha
 *  over 0) that differ clearly (by more than `tolerance` in a channel) from
 *  its commonest colour, its background. A label drawn on a button is a few
 *  per cent; a blank one is about none. With `radius`, only the pixels
 *  inside the box rounded by it, `margin` in from its edge, count: a
 *  button's corners show what is behind it, which is not its label. */
export function ink(img, {tolerance = 48, radius = null, margin = 2} = {}) {
  const {width, height, rgba} = img;
  const counts = new Map();
  const counted = i => rgba[i * 4 + 3] >= 128 &&
    (radius === null || inside(width, height, i % width, Math.floor(i / width), radius, margin));
  for (let i = 0; i < width * height; i++) {
    if (!counted(i)) continue;
    const key = ((rgba[i * 4] >> 3) << 10) | ((rgba[i * 4 + 1] >> 3) << 5) | (rgba[i * 4 + 2] >> 3);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  let bg = 0, most = -1;
  for (const [k, c] of counts) if (c > most) { most = c; bg = k; }
  const br = ((bg >> 10) & 31) << 3, bgG = ((bg >> 5) & 31) << 3, bb = (bg & 31) << 3;
  let painted = 0, differ = 0;
  for (let i = 0; i < width * height; i++) {
    if (!counted(i)) continue;
    painted++;
    if (Math.abs(rgba[i * 4] - br) > tolerance || Math.abs(rgba[i * 4 + 1] - bgG) > tolerance || Math.abs(rgba[i * 4 + 2] - bb) > tolerance) differ++;
  }
  return painted ? differ / painted : 0;
}

/** `top` drawn over `base` (source-over) with its top left at x, y. */
export function over(base, top, x, y) {
  const out = {width: base.width, height: base.height, rgba: Buffer.from(base.rgba)};
  const x0 = Math.round(x), y0 = Math.round(y);
  for (let ty = 0; ty < top.height; ty++) {
    const by = y0 + ty;
    if (by < 0 || by >= base.height) continue;
    for (let tx = 0; tx < top.width; tx++) {
      const bx = x0 + tx;
      if (bx < 0 || bx >= base.width) continue;
      const t = (ty * top.width + tx) * 4, b = (by * base.width + bx) * 4;
      const a = top.rgba[t + 3] / 255;
      if (a === 0) continue;
      const ba = out.rgba[b + 3] / 255, oa = a + ba * (1 - a);
      for (let c = 0; c < 3; c++)
        out.rgba[b + c] = Math.round((top.rgba[t + c] * a + out.rgba[b + c] * ba * (1 - a)) / oa);
      out.rgba[b + 3] = Math.round(oa * 255);
    }
  }
  return out;
}

const CRC = new Int32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c;
});
function crc32(buf) {
  let c = -1;
  for (const b of buf) c = CRC[(c ^ b) & 255] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
}

/** The picture as a PNG file (8-bit RGBA). */
export function encode(img) {
  const {width, height, rgba} = img;
  const raw = Buffer.alloc((width * 4 + 1) * height);
  for (let y = 0; y < height; y++) rgba.copy(raw, y * (width * 4 + 1) + 1, y * width * 4, (y + 1) * width * 4);
  const chunk = (kind, data) => {
    const head = Buffer.alloc(8); head.writeUInt32BE(data.length, 0); head.write(kind, 4, 'latin1');
    const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), data])), 0);
    return Buffer.concat([head, data, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0); ihdr.writeUInt32BE(height, 4); ihdr[8] = 8; ihdr[9] = 6;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}
