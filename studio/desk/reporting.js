// The report as a page over the circuit, and as a PDF that is made here.
import { pdf } from './pdf.js';

const LOOKS = ['fill', 'fill-opacity', 'stroke', 'stroke-width', 'stroke-opacity', 'stroke-linecap', 'stroke-linejoin', 'stroke-dasharray', 'opacity', 'display', 'visibility', 'font-size', 'font-weight', 'text-anchor', 'dominant-baseline', 'letter-spacing', 'paint-order', 'stop-color', 'stop-opacity', 'filter', 'clip-path', 'mask'];

/** A copy of a drawing that needs no style sheet: looks are written on it, canvases become pictures. */
export function still(svg, piece) {
  const copy = svg.cloneNode(true), from = [svg, ...svg.querySelectorAll('*')], to = [copy, ...copy.querySelectorAll('*')];
  for (const [i, element] of from.entries()) {
    if (!(element instanceof SVGElement)) continue;
    const style = getComputedStyle(element);
    // As attributes: the page's own rules forbid styles that are written into elements.
    for (const name of LOOKS) to[i].setAttribute(name, style.getPropertyValue(name));
    if (element.localName !== 'foreignObject') continue;
    const canvas = element.querySelector('canvas'), image = document.createElementNS('http://www.w3.org/2000/svg', 'image');
    for (const name of ['x', 'y', 'width', 'height']) image.setAttribute(name, element.getAttribute(name));
    image.setAttribute('preserveAspectRatio', 'none');
    if (canvas?.width) image.setAttribute('href', canvas.toDataURL());
    to[i].replaceWith(image);
  }
  for (const mark of copy.querySelectorAll('.pin, .spot, .ring')) mark.remove();
  copy.setAttribute('viewBox', [piece.x, piece.y, piece.w, piece.h].join(' '));
  copy.removeAttribute('id');
  copy.removeAttribute('tabindex');
  copy.setAttribute('font-family', 'sans-serif');
  return copy;
}

const addressOf = copy => URL.createObjectURL(new Blob([new XMLSerializer().serializeToString(copy)], { type: 'image/svg+xml' }));

/** A drawing as pixels, `{ bytes, width, height }`, that fit into `most`. Without `ground` it stays clear. */
async function pixels(copy, { w, h }, { most: [wide, high], ground, type, quality }) {
  const scale = Math.min(wide / w, high / h), width = Math.round(w * scale), height = Math.round(h * scale);
  copy.setAttribute('width', width);
  copy.setAttribute('height', height);
  const url = addressOf(copy), image = new Image();
  try {
    image.src = url;
    await image.decode();
    const canvas = Object.assign(document.createElement('canvas'), { width, height }), paper = canvas.getContext('2d');
    if (ground) { paper.fillStyle = ground; paper.fillRect(0, 0, width, height); }
    paper.drawImage(image, 0, 0, width, height);
    const file = await new Promise(done => canvas.toBlob(done, type, quality));
    return { bytes: new Uint8Array(await file.arrayBuffer()), width, height };
  } finally { URL.revokeObjectURL(url); }
}
/** For paper: a JPEG on white. */
const jpeg = (copy, size) => pixels(copy, size, { most: [1600, 1200], ground: 'white', type: 'image/jpeg', quality: 0.9 });
/** For the list of projects: the bytes of a small WebP. */
export const thumbnail = async (svg, piece) => (await pixels(still(svg, piece), piece, { most: [320, 200], type: 'image/webp', quality: 0.8 })).bytes;

/** `gather()` answers `{ blocks, name }`; `piece()` is the part of the drawing that shows everything. */
export function createReporting({ $, make, session, svg, body, gather, piece, buttons }) {
  let open = null, went = false, from = null;
  const behind = [body.querySelector('header'), body.querySelector('main')];
  function show(button) {
    went = session.now.running;
    if (went) session.pause();
    from = button;
    open = gather();
    const page = $('report-page');
    page.replaceChildren();
    for (const block of open.blocks) {
      if (block.is === 'title') { const title = make('h1', block.text, page); title.id = 'h-report'; title.tabIndex = -1; }
      else if (block.is === 'say') make('p', block.text, page).className = 'say';
      else if (block.is === 'soft') make('p', block.text, page).className = 'soft';
      else if (block.is === 'text') make('p', block.text, page);
      else if (block.is === 'head') make('h2', block.text, page);
      else if (block.is === 'list') { const list = make('ul', '', page); for (const text of block.items) make('li', text, list); }
      else if (block.is === 'picture') {
        const { w, h } = piece(), copy = still(svg, piece()), image = make('img', '', page);
        copy.setAttribute('width', w);
        copy.setAttribute('height', h);
        image.className = 'picture';
        image.alt = `The circuit ${open.name}`;
        image.addEventListener('load', () => URL.revokeObjectURL(image.src), { once: true });
        image.src = addressOf(copy);
      }
      else if (block.is === 'item') {
        const item = make('section', '', page);
        item.className = block.mark;
        make('b', `${block.mark}: ${block.title}`, item);
        if (block.text) make('p', block.text, item);
        if (block.advice) make('p', `What to do: ${block.advice}`, item);
      }
    }
    $('report-says').textContent = '';
    $('report').hidden = false;
    $('report').scrollTop = 0;
    for (const element of behind) element.inert = true;
    $('h-report').focus({ preventScroll: true });
  }
  function shut() {
    if (!open) return;
    open = null;
    $('report').hidden = true;
    $('report-page').replaceChildren();
    for (const element of behind) element.inert = false;
    if (went) session.run();
    from?.focus();
  }
  for (const button of buttons) button.addEventListener('click', () => show(button));
  $('report-shut').addEventListener('click', shut);
  addEventListener('keydown', event => { if (event.key === 'Escape' && open) { event.stopPropagation(); shut(); } }, true);
  $('report-pdf').addEventListener('click', async () => {
    const { blocks, name } = open;
    let picture = null, says = '';
    try { picture = await jpeg(still(svg, piece()), piece()); } catch { says = ' This browser did not let the picture in.'; }
    const link = document.createElement('a'), file = `${name.replace(/[^\p{L}\p{N} _-]/gu, '').trim() || 'circuit'} report.pdf`;
    link.href = URL.createObjectURL(new Blob([pdf(blocks, { title: name, picture })], { type: 'application/pdf' }));
    link.download = file;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    $('report-says').textContent = `Saved as ${file}.${says}`;
  });
  return { shut };
}
