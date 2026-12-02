// Just enough PNG reading for the flows' checks on a picture (8-bit RGB or
// RGBA, not interlaced: what zgx's snapshots write). Not a comparison with a
// stored picture: questions a person would ask looking at it (is it see-
// through, does a button show anything on it).
import {readFileSync} from 'node:fs';
import {inflateSync} from 'node:zlib';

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

/** Alpha over the picture's inner part (`inset` of each side left out, so
 *  rounded corners don't count): the least, and the share fully opaque. */
export function opacity(img, inset = 0.15) {
  const {width, height, rgba} = img;
  const x0 = Math.floor(width * inset), x1 = Math.ceil(width * (1 - inset));
  const y0 = Math.floor(height * inset), y1 = Math.ceil(height * (1 - inset));
  let min = 255, opaque = 0, total = 0;
  for (let y = y0; y < y1; y++) for (let x = x0; x < x1; x++) {
    const a = rgba[(y * width + x) * 4 + 3];
    min = Math.min(min, a); total++; if (a === 255) opaque++;
  }
  return {min, opaque: total ? opaque / total : 0};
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
 *  per cent; a blank one is about none. */
export function ink(img, tolerance = 48) {
  const {width, height, rgba} = img;
  const counts = new Map();
  for (let i = 0; i < width * height; i++) {
    if (rgba[i * 4 + 3] < 128) continue;
    const key = ((rgba[i * 4] >> 3) << 10) | ((rgba[i * 4 + 1] >> 3) << 5) | (rgba[i * 4 + 2] >> 3);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  let bg = 0, most = -1;
  for (const [k, c] of counts) if (c > most) { most = c; bg = k; }
  const br = ((bg >> 10) & 31) << 3, bgG = ((bg >> 5) & 31) << 3, bb = (bg & 31) << 3;
  let painted = 0, differ = 0;
  for (let i = 0; i < width * height; i++) {
    if (rgba[i * 4 + 3] < 128) continue;
    painted++;
    if (Math.abs(rgba[i * 4] - br) > tolerance || Math.abs(rgba[i * 4 + 1] - bgG) > tolerance || Math.abs(rgba[i * 4 + 2] - bb) > tolerance) differ++;
  }
  return painted ? differ / painted : 0;
}
