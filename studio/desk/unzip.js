// The files of a zip archive: stored or deflated entries, as every common packer writes them
// (PKWARE APPNOTE 4.3). No browser objects but the standard streams, which Node has too.

/** More than this unpacked is no project of one person. */
const MOST = 64 * 1024 * 1024;

const inflate = async bytes => new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(new DecompressionStream('deflate-raw'))).arrayBuffer());

/** `[{ name, bytes }]` of what `wanted(name)` accepts. */
export async function unzip(archive, wanted = () => true) {
  const view = new DataView(archive.buffer, archive.byteOffset, archive.byteLength);
  const bad = what => new Error(`zip file: ${what}`);
  let end = archive.length - 22;
  while (end >= 0 && view.getUint32(end, true) !== 0x06054b50) end--;
  if (end < 0) throw bad('no directory in it');
  const count = view.getUint16(end + 10, true), files = [];
  let at = view.getUint32(end + 16, true), all = 0;
  if (count === 0xffff || at === 0xffffffff) throw bad('too large (ZIP64)');
  for (let i = 0; i < count; i++) {
    if (view.getUint32(at, true) !== 0x02014b50) throw bad('its directory is damaged');
    const flags = view.getUint16(at + 8, true), method = view.getUint16(at + 10, true);
    const packed = view.getUint32(at + 20, true), size = view.getUint32(at + 24, true);
    const length = view.getUint16(at + 28, true), skip = view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
    const local = view.getUint32(at + 42, true);
    const name = new TextDecoder().decode(archive.subarray(at + 46, at + 46 + length));
    at += 46 + length + skip;
    if (name.endsWith('/') || !wanted(name)) continue;
    if (flags & 1) throw bad(`${name} is encrypted`);
    if (method !== 0 && method !== 8) throw bad(`${name} is packed in a way that is not read here`);
    all += size;
    if (all > MOST) throw bad('more than 64 MB unpacked');
    const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true);
    const data = archive.slice(start, start + packed);
    const bytes = method ? await inflate(data) : data;
    if (bytes.length !== size) throw bad(`${name} is damaged`);
    files.push({ name, bytes });
  }
  return files;
}
