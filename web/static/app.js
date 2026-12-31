const $ = id => document.getElementById(id);
const message = $('message'), output = $('output'), gpu = $('gpu');
const drafts = new Map();
let panes = [], current, target = 1, index = 0, lastText, lastList = 0;
let busy = false, online = false, canvas = false, reading = false, timer, generation = 0;

function fitKeyboard() {
  const view = window.visualViewport;
  if (!view || view.scale !== 1) return;
  document.documentElement.style.setProperty('--height', view.height + 'px');
  document.documentElement.style.setProperty('--top', view.offsetTop + 'px');
}
window.visualViewport?.addEventListener('resize', fitKeyboard);
window.visualViewport?.addEventListener('scroll', fitKeyboard);
fitKeyboard();

function button(parent, text, action) {
  const b = document.createElement('button');
  b.textContent = text;
  b.addEventListener('click', action);
  // Keep the iOS keyboard open while using a shortcut or sending.
  b.addEventListener('pointerdown', e => {
    if (document.activeElement === message) e.preventDefault();
  });
  $(parent).append(b);
  return b;
}

for (const [i, name] of ['docs','clw','cdx','cc','pi2'].entries()) {
  button('tabs', name, () => choose(i + 1, 0)).dataset.window = i + 1;
}
const keys = { Esc:'Escape', Tab:'Tab', '←':'Left', '↑':'Up', '↓':'Down', '→':'Right', '⌫':'Backspace', '^C':'C-c', '↵':'Enter' };
for (const [text,key] of Object.entries(keys)) {
  button('keys', text, () => write({key})).setAttribute('aria-label', key);
}
$('split').onclick = () => choose(1, index ? 0 : 1);
$('bottom').onclick = () => output.scrollTop = output.scrollHeight;
const atEnd = () => output.scrollHeight - output.scrollTop - output.clientHeight < 38;
output.onscroll = () => $('bottom').hidden = atEnd() || output.hidden;

function view() {
  const showCanvas = canvas && !reading;
  $('reader').hidden = !canvas;
  $('reader').setAttribute('aria-pressed', String(reading));
  gpu.classList.toggle('waiting', !showCanvas);
  output.hidden = showCanvas;
  if (showCanvas) $('bottom').hidden = true;
  else $('bottom').click();
}
$('reader').onclick = () => { reading = !reading; view(); };
gpu.addEventListener('gpui-ready', () => {
  canvas = true;
  gpu.contentWindow.render(lastText ?? '', true);
  view();
});
gpu.addEventListener('gpui-error', () => { canvas = false; view(); });
gpu.className = 'waiting';
gpu.hidden = false;
gpu.src = '/gpui/index.html';

function show(text, reset = false) {
  if (!reset && text === lastText) return;
  const follow = reset || atEnd();
  lastText = text;
  output.textContent = text;
  if (follow) output.scrollTop = output.scrollHeight;
  if (canvas) gpu.contentWindow.render(text, reset);
}

function warn(text) {
  $('notice').textContent = text;
  $('notice').hidden = !text;
}
function controls() {
  const inactive = !online || !current || current.dead || busy;
  $('send').disabled = $('paste').disabled = inactive || !message.value.length;
  $('send').hidden = $('paste').hidden = Boolean(current?.dead);
  $('retry').hidden = !current?.dead;
  $('retry').disabled = busy || !online;
  message.readOnly = Boolean(current?.dead);
  for (const b of $('keys').children) b.disabled = inactive;
}
function resize() {
  message.style.height = 'auto';
  message.style.height = message.scrollHeight + 'px';
  controls();
}
function select(pane) {
  if (current?.id !== pane?.id) {
    if (current) drafts.set(current.id, message.value);
    current = pane;
    message.value = drafts.get(pane?.id) ?? '';
    resize();
    show('', true);
    warn('');
  }
  $('split').hidden = target !== 1 || panes.filter(p => p.window === 1).length < 2;
  $('split').textContent = index ? 'Bottom' : 'Top';
  $('split').title = 'Switch Documents pane';
  for (const tab of $('tabs').children) {
    const num = Number(tab.dataset.window);
    tab.setAttribute('aria-current', String(target === num));
    tab.classList.toggle('dead', panes.some(p => p.window === num && p.dead));
    tab.disabled = !panes.some(p => p.window === num);
  }
}
function choose(num, pane) {
  if (busy) return;
  const choice = panes.find(p => p.window === num && p.index === pane) ?? panes.find(p => p.window === num);
  if (!choice) return;
  target = num;
  index = choice.index;
  select(choice);
  refresh();
}

async function request(path, data) {
  const options = data ? {
    method:'POST', headers:{'Content-Type':'application/json', 'X-Tmux-Request':'1'},
    body:JSON.stringify(data)
  } : {};
  const response = await fetch('/api/' + path, {...options, cache:'no-store', signal:AbortSignal.timeout(data ? 30000 : 8500)});
  const result = await response.json();
  if (!response.ok) throw new Error(result.error || 'Request failed');
  return result;
}
const route = pane => 'pane/' + encodeURIComponent(pane.id);
async function refresh() {
  clearTimeout(timer);
  const ticket = ++generation;
  if (document.hidden) return;
  try {
    if (!current || Date.now() - lastList > 3500) {
      const result = await request('panes');
      if (ticket !== generation) return;
      panes = result.panes;
      lastList = Date.now();
      const pane = panes.find(p => p.window === target && p.index === index);
      select(pane);
      if (!pane) throw new Error('No pane');
    }
    const {text} = await request(route(current));
    if (ticket !== generation) return;
    show(text);
    online = true;
    $('state').textContent = current.dead ? 'Exited' : 'Live';
  } catch {
    if (ticket !== generation) return;
    online = false;
    lastList = 0;
    $('state').textContent = 'Reconnecting';
  } finally {
    if (ticket === generation) {
      $('state').classList.toggle('live', online && !current?.dead);
      controls();
      timer = setTimeout(refresh, online ? 900 : 2500);
    }
  }
}

async function write(data) {
  if (busy || !current || !online) return;
  const pane = current;
  busy = true;
  controls();
  warn('');
  try {
    await request(route(pane), data);
    if (data.text && message.value === data.text && current === pane) {
      message.value = '';
      drafts.delete(pane.id);
      resize();
    }
  } catch {
    warn('Delivery unconfirmed. Check the pane before retrying.');
  } finally {
    busy = false;
    if (data.key === 'Retry') lastList = 0;
    controls();
    refresh();
  }
}
message.oninput = resize;
message.onkeydown = e => {
  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.isComposing) {
    e.preventDefault();
    $('send').click();
  }
};
for (const id of ['send', 'paste', 'retry']) {
  $(id).onpointerdown = e => { if (document.activeElement === message) e.preventDefault(); };
}
$('paste').onclick = () => write({text:message.value, enter:false});
$('send').onclick = () => write({text:message.value, enter:true});
$('retry').onclick = () => write({key:'Retry'});
document.addEventListener('visibilitychange', refresh);
window.addEventListener('pageshow', refresh);
window.addEventListener('online', refresh);
controls();
refresh();
