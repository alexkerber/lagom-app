const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');

function element(fields) {
  const node = { nodeType: 1, attribute: null, overflowY: 'visible', scrollTop: 0, inline: {}, ...fields };
  node.style = { setProperty: (key, value, priority) => { node.inline[key] = [value, priority]; node.onStyle?.(key, value, priority); } };
  node.getAttribute = () => node.attribute;
  node.setAttribute = (_, value) => { node.attribute = value; node.inline = {}; };
  node.removeAttribute = () => { node.attribute = null; node.inline = {}; };
  return node;
}

// The root's layout: `content` px of mail; `full` mail sets `html{height:100%}`; `follows` mail
// has a `100vh` block and a 50 px footer.
function fixture(mode = 'full') {
  const events = {};
  const zooms = [];
  const messages = [];
  const observed = [];
  const body = element({ scrollWidth: 800, attribute: 'margin:0', onStyle: (key, value, priority) => key === 'zoom' && zooms.push([key, value, priority]) });
  const root = element({ clientWidth: 400, scrollWidth: 800, clientHeight: 480, scrollHeight: 480, content: 300.2, mode });
  const context = {
    maxHeight: 10000,
    scrollY: 0,
    setTimeout: callback => { callback(); },
    clearTimeout: () => {},
    document: { body, documentElement: root, readyState: 'complete', addEventListener: (name, callback, capture) => { if (capture) events[`${name} inside`] = callback; } },
    innerHeight: 480,
    // Every document first says that it has no place; only the tests of the place read that.
    window: { ipc: { postMessage: message => { if (message !== 'place') messages.push(message); } } },
    addEventListener: (name, callback) => { events[name] = callback; },
    requestAnimationFrame: callback => callback(),
    ResizeObserver: class { constructor(callback) { this.callback = callback; } observe(target) { observed.push([target, this.callback]); } },
  };
  const layout = () => root.mode === 'follows' ? context.innerHeight + 50
    : root.mode === 'full' && root.inline.height?.[0] !== 'auto' ? context.innerHeight : root.content;
  context.getComputedStyle = node => ({
    overflowY: node.overflowY,
    getPropertyValue: key => node === root && key === 'height' ? `${layout()}px` : key === 'height' ? '200px' : '0px',
  });
  root.getBoundingClientRect = () => ({ height: layout() });
  runInNewContext(readFileSync(`${__dirname}/fit.js`, 'utf8'), context);
  return { context, events, zooms, messages, observed, root, body };
}

test('wide mail shrinks; narrow, equal and hidden panes never enlarge it', () => {
  const { context: { fitScale } } = fixture();
  assert.equal(fitScale(400, 800), 0.5);
  assert.equal(fitScale(600, 800), 0.75);
  assert.equal(fitScale(800, 800), 1);
  assert.equal(fitScale(800, 400), 1);
  assert.equal(fitScale(0, 800), 1);
  assert.equal(fitScale(800, 0), 1);
});

test('a finished document reports its height without waiting for a frame', () => {
  const { context, events, messages } = fixture('content');
  context.requestAnimationFrame = () => {};
  events.load();
  assert.deepEqual(messages, ['height 301']);
});

test('a scrollbar that comes and goes with the view height never changes the reported height', () => {
  const { context, events, messages, root, body, zooms } = fixture('content');
  // A classic scrollbar takes 17 px while the view is shorter than the mail; narrower text is taller.
  const bar = () => root.inline.overflow?.[0] !== 'hidden' && context.innerHeight < 300;
  Object.defineProperty(root, 'clientWidth', { get: () => bar() ? 383 : 400 });
  Object.defineProperty(root, 'content', { get: () => bar() ? 330 : 300 });
  for (const view of [480, 280, 300, 280]) { context.innerHeight = view; events.resize(); }
  assert.deepEqual(messages, ['height 300']);
  assert.equal(root.attribute, null, 'the mail keeps its own overflow');
  assert.deepEqual(zooms.at(-1), ['zoom', String(383 / 800), 'important'], 'a short view fits the mail beside its scrollbar');
  // Mail that fits is as wide as the root, with or without the scrollbar.
  for (const node of [root, body]) Object.defineProperty(node, 'scrollWidth', { get: () => root.clientWidth });
  events.resize();
  assert.deepEqual(zooms.at(-1), ['zoom', '1', 'important'], 'mail that fits beside the scrollbar keeps its size');
});

test('mail that always shows its scrollbar is measured beside it', () => {
  for (const node of ['root', 'body']) {
    const f = fixture('content');
    f[node].overflowY = 'scroll';
    Object.defineProperty(f.root, 'content', { get: () => f.root.inline.overflow?.[0] === 'hidden' ? 300 : 330 });
    f.events.load();
    assert.deepEqual(f.messages, ['height 330'], node);
  }
});

test('load, late images and resize measure at original zoom and can restore it', () => {
  const { context, events, zooms } = fixture();
  for (const event of ['DOMContentLoaded', 'load', 'resize']) {
    events[event]();
    assert.deepEqual(zooms.slice(-2), [['zoom', '1', 'important'], ['zoom', '0.5', 'important']]);
  }
  context.document.documentElement.clientWidth = 1000;
  events.resize();
  assert.deepEqual(zooms.at(-1), ['zoom', '1', 'important']);
  context.document.body = null;
  assert.doesNotThrow(events.resize);
});

test('the app hears the content height on load and when a late image grows or shrinks the page', () => {
  for (const mode of ['auto', 'full']) {
    const { context, events, messages, observed, root, body } = fixture(mode);
    events.DOMContentLoaded();
    assert.deepEqual(messages, ['height 301'], `${mode}: the content, not a root as tall as the view`);
    assert.equal(root.attribute, null, 'the measuring styles are gone again');
    assert.equal(body.attribute, 'margin:0');
    assert.equal(observed[0][0], root, 'the whole document is watched, so inline images count');
    context.innerHeight = 301;
    events.resize();
    root.content = 1700;
    observed[0][1]();
    events.load();
    root.content = 900;
    events.resize();
    assert.deepEqual(messages, ['height 301', 'height 1700', 'height 900'], `${mode}: one message per change`);
  }
});

// Mail of `heights` px blocks: null is an image that has not loaded, a number is a paragraph.
function placeFixture(saved = null, heights = [null, 100, 100]) {
  const f = fixture('auto');
  f.context.window.ipc.postMessage = message => f.messages.push(message);
  const blocks = heights.map(height => {
    const block = { nodeType: 1, nodeName: height === null ? 'IMG' : 'P', childNodes: height === null ? [] : [{ nodeType: 3, data: 'text' }], height: height ?? 0, parentNode: f.body };
    for (const text of block.childNodes) text.parentNode = block;
    block.getBoundingClientRect = () => {
      const top = blocks.slice(0, blocks.indexOf(block)).reduce((y, b) => y + b.height, 0);
      return { top, bottom: top + block.height, height: block.height };
    };
    return block;
  });
  f.body.childNodes = blocks;
  f.context.document.createRange = () => ({ selectNode(node) { this.block = node.nodeType === 3 ? node.parentNode : node; }, getBoundingClientRect() { return this.block.getBoundingClientRect(); } });
  Object.defineProperty(f.root, 'content', { configurable: true, get: () => blocks.at(-1).getBoundingClientRect().bottom });
  f.root.getAttribute = name => name === 'data-place' ? saved : null;
  f.load = (height, image = 0) => { blocks[image].height = height; f.events.resize(); return f.messages.splice(0); };
  f.readAt = (y, shown = 150) => { f.context.readAt(y, shown); return f.messages.splice(0); };
  f.blocks = blocks;
  return f;
}

test('the app hears how far an image that loads late moved the text being read', () => {
  const { load, readAt } = placeFixture();
  assert.deepEqual(load(0), ['height 200', 'place'], 'a new document clears the place of the last one');
  assert.deepEqual(load(50), ['height 250'], 'at the top nothing is held');
  assert.deepEqual(readAt(160), ['place 2.0 150']);
  assert.deepEqual(readAt(170), [], 'the same text says nothing new');
  assert.deepEqual(load(350), ['height 550 300', 'place 2.0 450']);
  assert.deepEqual(load(300), ['height 500 -50', 'place 2.0 400']);
  assert.deepEqual(readAt(0), ['place']);
  assert.deepEqual(load(310), ['height 510']);
});

test('text that moved is reported before a new place is taken', () => {
  const { load, readAt, blocks } = placeFixture();
  load(0);
  readAt(120);
  blocks[0].height = 200;
  assert.deepEqual(readAt(130), ['height 400 200', 'place 2.0 300']);
  assert.deepEqual(readAt(330), []);
});

test('mail wholly above the pane is held by its end, up to the cap', () => {
  const { load, readAt } = placeFixture();
  load(100);
  assert.deepEqual(readAt(500, 0), ['place end 300']);
  assert.deepEqual(load(200), ['height 400 100', 'place end 400']);
  assert.deepEqual(load(9700), ['height 9900 9500', 'place end 9900']);
  assert.deepEqual(load(10400), ['height 10600 100', 'place end 10000']);
});

test('an image at the edge is held by the text under it, and by itself when no text shows', () => {
  const { load, readAt } = placeFixture(null, [null, null, 100]);
  load(1600);
  assert.deepEqual(readAt(1550, 100), ['place 2.0 1600']);
  assert.deepEqual(readAt(300), ['place 0 0']);
  assert.deepEqual(load(600, 1), ['height 2300'], 'an image under the reader moves nothing');
});

test('text in the shorter of two columns moves without a new height', () => {
  const { load, readAt, blocks, events, messages, root } = placeFixture();
  load(0);
  Object.defineProperty(root, 'content', { get: () => 2000 });
  load(0);
  readAt(120);
  blocks[0].height = 200;
  events['load inside']();
  assert.deepEqual(messages, ['height 2000 200', 'place 2.0 300']);
});

test('a place that the reader scrolled away from is not held below the pane', () => {
  const { context, load, readAt } = placeFixture(null, [300, null, 600]);
  load(0, 1);
  assert.deepEqual(readAt(310), ['place 2.0 300']);
  context.setTimeout = () => {};
  readAt(100);
  assert.deepEqual(load(250, 1), ['height 1150', 'place 2.0 550'], 'the pane still scrolls');
});

test('text in the second column is found when the first one starts below the pane', () => {
  const { load, readAt, blocks } = placeFixture(null, [null, 100, 100]);
  load(100);
  blocks[1].getBoundingClientRect = () => ({ top: 900, bottom: 1000, height: 100 });
  assert.deepEqual(readAt(220), ['place 2.0 200']);
});

test('content of a box without a height is found', () => {
  const { load, readAt, blocks, root } = placeFixture();
  load(50);
  Object.defineProperty(root, 'content', { get: () => 250 });
  const own = blocks[2].getBoundingClientRect;
  blocks[2].childNodes[0].parentNode = { ...blocks[2], getBoundingClientRect: own };
  blocks[2].getBoundingClientRect = () => ({ top: 0, bottom: 0, height: 0 });
  assert.match(readAt(160)[0], /^place .* 150$/);
});

test('the same mail loaded again finds the place of the last document', () => {
  assert.deepEqual(placeFixture('2.0 100').load(300), ['height 500 300', 'place 2.0 400'], 'images in place at once');
  assert.deepEqual(placeFixture('end 200').load(300), ['height 500 300', 'place end 500']);
  for (const lost of ['', '9.0 100', 'x 100']) assert.deepEqual(placeFixture(lost).load(300), ['height 500', 'place'], lost);
  const { context, load } = placeFixture('2.0 100');
  context.scrollY = 40;
  assert.deepEqual(load(300), ['height 500', 'place 2.0 400'], 'mail that scrolls inside the view');
});

test('a first height of zero is reported', () => {
  const { events, messages, root } = fixture('auto');
  root.content = 0;
  events.DOMContentLoaded();
  assert.deepEqual(messages, ['height 0']);
});

test('an image that loads as the view resizes still counts', () => {
  const { context, events, messages, root } = fixture('auto');
  root.content = 600;
  events.DOMContentLoaded();
  context.innerHeight = 600;
  root.content = 720;
  events.resize();
  assert.deepEqual(messages, ['height 600', 'height 720']);
});

test('content that follows the view height stops growing it', () => {
  const { context, events, messages, observed, root } = fixture('follows');
  events.DOMContentLoaded();
  for (const view of [530, 580, 630, 680]) {
    context.innerHeight = view;
    events.resize();
    observed[0][1]();
  }
  assert.deepEqual(messages, ['height 530', 'height 580']);
  root.clientWidth = 380;
  events.resize();
  assert.equal(messages.at(-1), 'height 730', 'a new width measures afresh');
});

function wheelFixture() {
  const f = fixture('auto');
  f.send = (name, override = {}, path = [f.body, f.root]) => {
    let prevented = false;
    f.events[name]({ isTrusted: true, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, deltaX: 0, deltaY: 40, deltaMode: 0,
      target: { closest: () => null }, composedPath: () => [...path, f.context.document, f.context],
      preventDefault: () => { prevented = true; }, ...override });
    return prevented;
  };
  return f;
}

test('a vertical wheel scrolls the reading pane unless something in the page scrolls that way', () => {
  const { send, messages, root, body } = wheelFixture();
  assert.equal(send('wheel'), true);
  assert.equal(send('wheel', { deltaY: -3, deltaMode: 1 }), true);
  assert.equal(send('wheel', { deltaY: 1, deltaMode: 2 }), true);
  assert.deepEqual(messages, ['wheel 40 0', 'wheel -3 1', 'wheel 1 2']);
  for (const override of [{ isTrusted: false }, { ctrlKey: true }, { deltaX: 50 }, { deltaY: 0 }]) assert.equal(send('wheel', override), false);
  // Mail over the height cap scrolls inside the view, and hands on at its ends.
  root.scrollHeight = 20000;
  assert.equal(send('wheel'), false);
  assert.equal(send('wheel', { deltaY: -40 }), true, 'at the top, up goes to the pane');
  root.scrollTop = 20000 - 480;
  assert.equal(send('wheel'), true, 'at the bottom, down goes to the pane');
  root.scrollTop = 0;
  root.overflowY = 'hidden';
  assert.equal(send('wheel'), true, 'a view the mail will not let scroll hands on');
  // A scrolling box in the mail scrolls first.
  root.overflowY = 'visible';
  root.scrollHeight = 480;
  const box = { ...body, nodeType: 1, overflowY: 'auto', scrollTop: 0, clientHeight: 100, scrollHeight: 300 };
  assert.equal(send('wheel', {}, [box, body, root]), false);
  assert.equal(send('wheel', { deltaY: -40 }, [box, body, root]), true);
});

test('scroll keys page the reading pane, except in controls and with modifiers', () => {
  const { send, messages } = wheelFixture();
  for (const [key, shiftKey] of [[' ', false], [' ', true], ['PageDown', false], ['PageUp', false], ['ArrowDown', false], ['End', false], ['Home', false]]) {
    assert.equal(send('keydown', { key, shiftKey }), true, key);
  }
  assert.deepEqual(messages, ['wheel 1 2', 'wheel -1 2', 'wheel 1 2', 'wheel -1 2', 'wheel 40 0', 'wheel 1000000000 0', 'wheel -1000000000 0']);
  let asked = '';
  const control = { closest: selector => { asked = selector; return {}; } };
  for (const override of [{ key: 'a' }, { key: 'ArrowDown', shiftKey: true }, { key: ' ', metaKey: true }, { key: ' ', target: control }]) {
    assert.equal(send('keydown', override), false);
  }
  assert.ok(asked.split(',').includes('summary'), 'Space still opens a disclosure');
});
