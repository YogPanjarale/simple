// Writes a PDF: text in the fonts that every reader has, lines and one picture. No browser objects.

const PAGE = [595.28, 841.89], EDGE = 56;
/** Widths of the letters 32 to 126 of Helvetica and Helvetica-Bold, in thousandths (from the font's AFM file). */
const PLAIN = '278 278 355 556 556 889 667 191 333 333 389 584 278 333 278 278 556 556 556 556 556 556 556 556 556 556 278 278 584 584 584 556 1015 667 667 722 722 667 611 778 722 278 500 667 556 833 722 778 667 778 722 667 611 722 667 944 667 667 611 278 278 278 469 556 333 556 556 500 556 556 278 556 556 222 222 500 222 833 556 556 556 556 333 500 278 556 500 722 500 500 500 334 260 334 584'.split(' ').map(Number);
const BOLD = '278 333 474 556 556 889 722 238 333 333 389 584 278 333 278 278 556 556 556 556 556 556 556 556 556 556 333 333 584 584 584 611 975 722 722 722 722 667 611 778 722 278 556 722 611 833 722 778 667 778 722 667 611 722 667 944 667 667 611 333 278 333 584 556 333 556 611 556 611 556 333 611 611 278 278 556 278 889 611 611 611 611 389 556 333 611 556 778 556 556 500 389 280 389 584'.split(' ').map(Number);

/** The letters of the fonts' own table; others are written out or become a question mark. */
const OTHER = { '€': 0x80, '…': 0x85, '‘': 0x91, '’': 0x92, '“': 0x93, '”': 0x94, '•': 0x95, '–': 0x96, '—': 0x97 }, WORDS = { 'Ω': ' ohm', 'μ': 'µ', '✕': 'x', '→': '->', '≥': '>=', '≤': '<=', '−': '-', '\u202f': ' ', '\u00a0': ' ' };
export function codes(text) {
  return [...[...text].map(letter => WORDS[letter] ?? letter).join('')].map(letter => {
    const code = letter.codePointAt(0);
    return OTHER[letter] ?? ((code >= 32 && code < 127) || (code > 160 && code < 256) ? code : 63);
  });
}
export const widthOf = (text, size, bold = false) => codes(text).reduce((sum, code) => sum + ((bold ? BOLD : PLAIN)[code - 32] ?? 556), 0) * size / 1000;

/** Lines no wider than `room`; a word that is wider itself is cut. */
export function wrapped(text, size, room, bold = false) {
  const lines = [];
  let line = '';
  for (let word of text.split(/\s+/).filter(Boolean)) {
    if (line && widthOf(`${line} ${word}`, size, bold) <= room) { line += ` ${word}`; continue; }
    if (line) lines.push(line);
    while (widthOf(word, size, bold) > room) {
      let n = word.length;
      while (n > 1 && widthOf(word.slice(0, n), size, bold) > room) n -= 1;
      lines.push(word.slice(0, n));
      word = word.slice(n);
    }
    line = word;
  }
  return line ? [...lines, line] : lines;
}

const number = value => String(Math.round(value * 100) / 100);
const string = text => `<${codes(text).map(code => code.toString(16).padStart(2, '0')).join('')}>`;

/**
 * `blocks` are those of `report()`; `picture` is `{ bytes, width, height }` of a JPEG, or null.
 * Answers the bytes of the file.
 */
export function pdf(blocks, { title, picture = null }) {
  const pages = [];
  let y = 0, page;
  const room = PAGE[0] - 2 * EDGE;
  const fresh = () => { page = []; pages.push(page); y = PAGE[1] - EDGE; };
  /** Begins another page if this much does not fit. */
  const need = height => { if (y - height < EDGE) fresh(); };
  const write = (text, size, { bold = false, grey = 0, left = 0, gap = 0 } = {}) => {
    const lines = wrapped(text, size, room - left, bold);
    for (const line of lines) {
      need(size * 1.4);
      y -= size * 1.4;
      page.push(`BT ${grey} g /F${bold ? 2 : 1} ${size} Tf ${number(EDGE + left)} ${number(y + size * 0.3)} Td ${string(line)} Tj ET`);
    }
    y -= gap;
  };
  fresh();
  for (const block of blocks) {
    if (block.is === 'title') write(block.text, 20, { bold: true, gap: 2 });
    else if (block.is === 'say') write(block.text, 13, { gap: 6 });
    else if (block.is === 'soft') write(block.text, 9, { grey: 0.35, gap: 5 });
    else if (block.is === 'text') write(block.text, 10.5, { gap: 5 });
    else if (block.is === 'head') {
      // Never alone at the foot of a page.
      need(64);
      y -= 12;
      write(block.text, 13, { bold: true, gap: 4 });
    } else if (block.is === 'picture' && picture) {
      const scale = Math.min(room / picture.width, 300 / picture.height), w = picture.width * scale, h = picture.height * scale;
      need(h + 10);
      y -= h;
      page.push(`q ${number(w)} 0 0 ${number(h)} ${number(EDGE)} ${number(y)} cm /P Do Q`);
      y -= 10;
    } else if (block.is === 'item') {
      need(34);
      write(`${block.mark ? `${block.mark}: ` : ''}${block.title}`, 10.5, { bold: true });
      if (block.text) write(block.text, 10.5);
      if (block.advice) write(`What to do: ${block.advice}`, 10.5);
      y -= 6;
    } else if (block.is === 'list') {
      for (const text of block.items) {
        need(15);
        page.push(`BT 0 g /F1 10.5 Tf ${number(EDGE)} ${number(y - 11.5)} Td ${string('•')} Tj ET`);
        write(text, 10.5, { left: 12, gap: 2 });
      }
      y -= 4;
    }
  }
  pages.forEach((each, i) => { const text = `${i + 1} / ${pages.length}`; each.push(`BT 0.35 g /F1 9 Tf ${number(PAGE[0] - EDGE - widthOf(text, 9))} 32 Td ${string(text)} Tj ET`); });

  // The file: numbered objects, then a table of where each begins.
  const parts = [], starts = [], bytes = text => Uint8Array.from(text, letter => letter.charCodeAt(0));
  let length = 0;
  const put = data => { parts.push(data); length += data.length; };
  const object = (text, stream = null) => {
    starts.push(length);
    put(bytes(`${starts.length} 0 obj\n${text}\n`));
    if (stream) { put(bytes('stream\n')); put(stream); put(bytes('\nendstream\n')); }
    put(bytes('endobj\n'));
  };
  put(bytes('%PDF-1.4\n%\xe2\xe3\xcf\xd3\n'));
  const first = picture ? 7 : 6;
  object('<< /Type /Catalog /Pages 2 0 R /Lang (en) >>');
  object(`<< /Type /Pages /Count ${pages.length} /Kids [${pages.map((_, i) => `${first + 2 * i} 0 R`).join(' ')}] >>`);
  for (const font of ['Helvetica', 'Helvetica-Bold']) object(`<< /Type /Font /Subtype /Type1 /BaseFont /${font} /Encoding /WinAnsiEncoding >>`);
  object(`<< /Title ${string(title)} /Producer (SIMPLE) >>`);
  if (picture) object(`<< /Type /XObject /Subtype /Image /Width ${picture.width} /Height ${picture.height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length ${picture.bytes.length} >>`, picture.bytes);
  for (const [i, each] of pages.entries()) {
    const content = bytes(each.join('\n'));
    object(`<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${PAGE.join(' ')}] /Contents ${first + 2 * i + 1} 0 R /Resources << /Font << /F1 3 0 R /F2 4 0 R >>${picture ? ' /XObject << /P 6 0 R >>' : ''} >> >>`);
    object(`<< /Length ${content.length} >>`, content);
  }
  const table = length;
  put(bytes(`xref\n0 ${starts.length + 1}\n0000000000 65535 f \n${starts.map(at => `${String(at).padStart(10, '0')} 00000 n \n`).join('')}trailer\n<< /Size ${starts.length + 1} /Root 1 0 R /Info 5 0 R >>\nstartxref\n${table}\n%%EOF\n`));
  const file = new Uint8Array(length);
  let at = 0;
  for (const part of parts) { file.set(part, at); at += part.length; }
  return file;
}
