function fitScale(viewport, content) {
  return viewport > 0 && content > viewport ? viewport / content : 1;
}

let sentHeight = -1;
let seen = { width: 0, view: 0, height: 0 };
// Measurements in a row where the content changed with the view's height.
let following = 0;

// The reader's place: the text at the top of what the pane shows, and where it was. `node` is null
// when the whole mail is above the pane: its end. No place at the top of the mail, and `undefined`
// before the first measurement.
let place;
function box(node) {
  const range = document.createRange();
  range.selectNode(node);
  return range.getBoundingClientRect();
}
// The app shows at most `maxHeight` of the mail; the rest scrolls inside the view.
const topOf = (node, height) => node ? box(node).top : Math.min(height, maxHeight);
// The first text between `y` and `end`. An image that grows at the edge would push it away, so an
// image is the place only when no text shows.
function placeAt(y, end) {
  let image = null;
  const find = node => {
    for (const child of node.childNodes) {
      const text = child.nodeType === 3 && child.data.trim();
      if (!text && child.nodeType !== 1) continue;
      const { height, top, bottom } = text ? box(child) : child.getBoundingClientRect();
      // A box without a height can still show its content: floats, `display:contents`.
      if ((height || text) && (bottom <= y || top >= end)) continue;
      if (text) return child;
      if (height && child.nodeName === 'IMG') image ??= child;
      const found = find(child);
      if (found) return found;
    }
    return null;
  };
  return find(document.body) ?? image;
}
// The app keeps the place for the next load of the same mail, as a path of child numbers from the
// body. The first message of a document also clears what the last one left.
function setPlace(next) {
  place = next;
  const path = [];
  for (let node = next?.node; node && node !== document.body; node = node.parentNode) path.unshift([...node.parentNode.childNodes].indexOf(node));
  window.ipc.postMessage(next ? `place ${path.join('.') || 'end'} ${next.top}` : 'place');
}
function savedPlace(saved) {
  if (!saved) return null;
  const [path, top] = saved.split(' ');
  if (path === 'end') return { node: null, top: Number(top) };
  const node = path.split('.').reduce((node, i) => node?.childNodes[i], document.body);
  return node ? { node, top: Number(top) } : null;
}
// The app calls this as the pane scrolls: it shows `shown` px of the view from `y`. Large mail takes
// a while to search, so the place waits until the pane rests.
let resting;
let paneEnd = Infinity;
function readAt(y, shown) {
  paneEnd = y + shown;
  clearTimeout(resting);
  resting = setTimeout(() => {
    if (document.readyState === 'loading') return readAt(y, shown);
    // Text that moved goes first; the pane follows it and the app calls again.
    if (fitMail()) return;
    const height = topOf(null, seen.height);
    const node = y > 0 && y < height ? placeAt(y, y + shown) : null;
    const next = node || (y > 0 && y >= height) ? { node, top: topOf(node, seen.height) } : null;
    if (next?.node !== place?.node || next?.top !== place?.top) setPlace(next);
  }, 100);
}

function fitMail() {
  const body = document.body;
  if (!body) return;
  const root = document.documentElement;
  const rootStyle = root.getAttribute('style');
  // Measure without a page scrollbar. It comes and goes with the view's height and takes width, so
  // the text wrapped anew, the height changed and the view swung between two heights for ever.
  // A bar that the mail always shows stays: its text wraps beside it at every height. The page
  // takes the body's overflow when the root has none.
  const page = getComputedStyle(root).overflowY === 'visible' ? body : root;
  if (getComputedStyle(page).overflowY !== 'scroll') root.style.setProperty('overflow', 'hidden', 'important');
  const fitWidth = () => {
    // Measure without the previous zoom so growing the pane can restore the original size.
    body.style.setProperty('zoom', '1', 'important');
    const scale = fitScale(root.clientWidth, Math.max(root.scrollWidth, body.scrollWidth));
    body.style.setProperty('zoom', String(scale), 'important');
  };
  fitWidth();
  const width = root.clientWidth;
  // The content's height, not the view's: scrollHeight never drops below the view, and a root
  // or body as tall as the view (`height:100%`, `min-height:100vh`) would report it back.
  const view = innerHeight;
  const styles = [rootStyle, body.getAttribute('style')];
  for (const node of [root, body]) {
    const style = getComputedStyle(node);
    for (const [key, auto] of [['height', 'auto'], ['min-height', '0']]) {
      if (Math.abs(parseFloat(style.getPropertyValue(key)) - view) <= 1) node.style.setProperty(key, auto, 'important');
    }
  }
  const height = Math.ceil(root.getBoundingClientRect().height);
  [root, body].forEach((node, i) => styles[i] === null ? node.removeAttribute('style') : node.setAttribute('style', styles[i]));
  // A view shorter than the mail keeps its scrollbar: fit the mail beside it.
  if (root.clientWidth < width) fitWidth();
  // The content changing as only the view's height changes follows the view (`100vh`). Once by
  // chance is an image that loaded meanwhile; again and again would grow without end, so it
  // stops growing and the page scrolls the rest itself. A new width measures afresh.
  if (width !== seen.width) following = 0;
  else if (height !== seen.height) following = view !== seen.view ? following + 1 : 0;
  seen = { width, view, height };
  const changed = height !== sentHeight && (following < 2 || height < sentHeight);
  if (changed) sentHeight = height;
  // How far the reader's text moved, so that the pane follows it. Mail scrolled inside the view stays,
  // and so does a place that the reader has just scrolled away from, below the pane.
  const first = place === undefined;
  if (first) place = savedPlace(root.getAttribute('data-place'));
  const top = place ? topOf(place.node, height) : 0;
  const shift = place ? Math.round(top - place.top) : 0;
  const moved = scrollY || (place?.node && place.top >= paneEnd) ? 0 : shift;
  // Until the app calls again, the pane is where this move puts it.
  paneEnd += moved;
  if (changed || moved) window.ipc.postMessage(`height ${sentHeight}${moved ? ' ' + moved : ''}`);
  if (first || shift) setPlace(place && { node: place.node, top });
  return moved;
}

let fitPending = false;
function scheduleFit() {
  if (fitPending) return;
  fitPending = true;
  requestAnimationFrame(() => { fitPending = false; fitMail(); });
}
addEventListener('DOMContentLoaded', () => {
  scheduleFit();
  // Inline images arrive late; they, fonts and the zoom change the height without a resize. At once,
  // not in the next frame: the pane has to follow the text before the reader sees it move.
  new ResizeObserver(fitMail).observe(document.documentElement);
});
// An image in the shorter of two columns moves its text, but not the document's height.
document.addEventListener('load', fitMail, true);
// The app shows the document on its load event: the height goes first, or the mail jumps a frame later.
addEventListener('load', fitMail);
addEventListener('resize', scheduleFit);

// The view is as tall as the mail, so the reading pane scrolls, not the page. A web view keeps
// wheel and scroll keys, so the app gets those that nothing in the page can use: a scrolling
// box in the mail, or mail over the app's height cap, scrolls first.
function canScroll(node, down) {
  const root = document.documentElement;
  // The root scrolls the view unless the mail hides its overflow.
  const scrolls = node === root
    ? ![root, document.body].some(n => n && /hidden|clip/.test(getComputedStyle(n).overflowY))
    : /auto|scroll/.test(getComputedStyle(node).overflowY);
  return scrolls && (down ? node.scrollTop + node.clientHeight < node.scrollHeight - 1 : node.scrollTop > 0);
}
function scrollPane(e, dy, mode) {
  if (!e.isTrusted || e.composedPath().some(node => node.nodeType === 1 && canScroll(node, dy > 0))) return;
  e.preventDefault();
  window.ipc.postMessage(`wheel ${dy} ${mode}`);
}
addEventListener('wheel', e => {
  if (e.ctrlKey || e.deltaY === 0 || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
  scrollPane(e, e.deltaY, e.deltaMode);
}, { passive: false });
// [distance, DOM deltaMode]: pixels or pages, down positive.
const scrollKeys = { ' ': [1, 2], PageDown: [1, 2], PageUp: [-1, 2], ArrowDown: [40, 0], ArrowUp: [-40, 0], End: [1e9, 0], Home: [-1e9, 0] };
addEventListener('keydown', e => {
  const step = scrollKeys[e.key];
  // Shift+Space pages up; Shift with other keys extends a selection.
  if (!step || e.metaKey || e.ctrlKey || e.altKey || (e.shiftKey && e.key !== ' ')) return;
  if (e.target.closest?.('input,textarea,select,button,summary,[contenteditable]')) return;
  scrollPane(e, e.shiftKey ? -step[0] : step[0], step[1]);
}, true);
