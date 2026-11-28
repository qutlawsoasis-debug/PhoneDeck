// PhoneDeck — пульт с телефона: Soundpad + горячие клавиши (Discord, медиа).
// Обычно запускается через PhoneDeck.ps1 (значок в трее). Вручную: node server.mjs
import http from 'node:http';
import net from 'node:net';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn, execFile } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB = path.join(DIR, 'web');
const CONFIG_PATH = path.join(DIR, 'config.json');
const PORT = 8777;
const VERSION = '1.0.1';

// ---------- конфиг ----------
const uid = () => crypto.randomBytes(4).toString('hex');
const DEFAULT_BUTTONS = [
  { label: 'Микрофон',   icon: 'mic',         color: '#5cc8ff', type: 'hotkey', keys: 'ctrl+shift+f9' },
  { label: 'Звук',       icon: 'headphones',  color: '#a98bff', type: 'hotkey', keys: 'ctrl+shift+f10' },
  { label: 'Стоп',       icon: 'stop',        color: '#ff6b5b', type: 'sp_stop' },
  { label: 'Музыка',     icon: 'play-pause',  color: '#ffb547', type: 'hotkey', keys: 'media_play_pause' },
  { label: 'Тише',       icon: 'volume-down', color: '#f2f2ee', type: 'hotkey', keys: 'volume_down' },
  { label: 'Громче',     icon: 'volume-up',   color: '#f2f2ee', type: 'hotkey', keys: 'volume_up' },
];

function loadConfig() {
  let c = {};
  if (fs.existsSync(CONFIG_PATH)) {
    try { c = JSON.parse(fs.readFileSync(CONFIG_PATH, 'utf8')); }
    catch {
      // битый файл не затираем молча: откладываем в сторону, чтобы кнопки можно было восстановить руками
      const bad = path.join(DIR, `config.bad-${Date.now()}.json`);
      try { fs.renameSync(CONFIG_PATH, bad); console.error(`config.json не читается, сохранён как ${path.basename(bad)}`); } catch {}
    }
  }
  const cfg = {
    token: c.token || crypto.randomBytes(6).toString('hex'),
    columns: [3, 4, 5].includes(c.columns) ? c.columns : 4,
    showSounds: c.showSounds !== false,
    buttons: Array.isArray(c.buttons) ? c.buttons : DEFAULT_BUTTONS.map((b) => ({ id: uid(), ...b })),
  };
  return cfg;
}
let config = loadConfig();
saveConfig();
// запись через временный файл: при сбое посреди записи старый config.json остаётся целым
function saveConfig() {
  const tmp = CONFIG_PATH + '.tmp';
  fs.writeFileSync(tmp, JSON.stringify(config, null, 2));
  fs.renameSync(tmp, CONFIG_PATH);
}

function cleanButton(b) {
  const types = ['hotkey', 'sound', 'sp_stop', 'sp_pause'];
  const out = {
    id: typeof b.id === 'string' && /^[\w-]{1,20}$/.test(b.id) ? b.id : uid(),
    label: String(b.label ?? '').slice(0, 30),
    icon: String(b.icon ?? '').slice(0, 24),
    color: /^#[0-9a-f]{6}$/i.test(b.color) ? b.color : '#334155',
    type: types.includes(b.type) ? b.type : 'hotkey',
  };
  if (out.type === 'hotkey') { out.keys = String(b.keys ?? '').toLowerCase().slice(0, 60); comboToVks(out.keys); }
  if (out.type === 'sound') { out.sound = String(b.sound ?? '').slice(0, 200); }
  return out;
}

// ---------- клавиши (через постоянный процесс PowerShell) ----------
const VK = {
  ctrl: 0x11, shift: 0x10, alt: 0x12, win: 0x5b,
  space: 0x20, enter: 0x0d, tab: 0x09, esc: 0x1b, backspace: 0x08,
  insert: 0x2d, delete: 0x2e, home: 0x24, end: 0x23, pageup: 0x21, pagedown: 0x22,
  up: 0x26, down: 0x28, left: 0x25, right: 0x27,
  numpad_mul: 0x6a, numpad_add: 0x6b, numpad_sub: 0x6d, numpad_dot: 0x6e, numpad_div: 0x6f,
  volume_mute: 0xad, volume_down: 0xae, volume_up: 0xaf,
  media_next: 0xb0, media_prev: 0xb1, media_stop: 0xb2, media_play_pause: 0xb3,
  ';': 0xba, '=': 0xbb, ',': 0xbc, '-': 0xbd, '.': 0xbe, '/': 0xbf, '`': 0xc0, '[': 0xdb, '\\': 0xdc, ']': 0xdd, "'": 0xde,
};
for (let i = 1; i <= 24; i++) VK['f' + i] = 0x6f + i;
for (let c = 65; c <= 90; c++) VK[String.fromCharCode(c).toLowerCase()] = c;
for (let d = 0; d <= 9; d++) { VK[String(d)] = 0x30 + d; VK['numpad' + d] = 0x60 + d; }

function comboToVks(combo) {
  if (!combo) throw new Error('Не задана комбинация клавиш');
  return combo.split('+').map((k) => {
    const v = VK[k.trim()];
    if (v === undefined) throw new Error(`Неизвестная клавиша: ${k}`);
    return v;
  });
}

const PS_SCRIPT = `
$ProgressPreference = 'SilentlyContinue'
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Threading;
public static class K {
  [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
  static uint Ext(byte v){ return (v>=0xA6 && v<=0xB7) || (v>=0x21 && v<=0x2E) || v==0x6F ? 1u : 0u; }
  public static void Press(byte[] vks){
    foreach(var v in vks) keybd_event(v,(byte)MapVirtualKey(v,0),Ext(v),UIntPtr.Zero);
    Thread.Sleep(40);
    for(int i=vks.Length-1;i>=0;i--) keybd_event(vks[i],(byte)MapVirtualKey(vks[i],0),Ext(vks[i])|2u,UIntPtr.Zero);
  }
}
"@
while (($l = [Console]::In.ReadLine()) -ne $null) {
  if ($l) { [K]::Press([byte[]]($l -split ',' | ForEach-Object { [int]$_ })) }
}
`;

let keyProc = null;
function startKeyProc() {
  const enc = Buffer.from(PS_SCRIPT, 'utf16le').toString('base64');
  keyProc = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', enc], {
    stdio: ['pipe', 'ignore', 'pipe'], windowsHide: true,
  });
  keyProc.stderr.on('data', (d) => {
    const s = d.toString().trim();
    if (s && !s.startsWith('#< CLIXML') && !s.startsWith('<Objs')) console.error('[keys]', s);
  });
  // если PowerShell умер раньше, чем пришёл 'exit', запись в stdin даст EPIPE — не роняем из-за этого сервер
  keyProc.stdin.on('error', () => {});
  keyProc.on('exit', () => { keyProc = null; setTimeout(startKeyProc, 1000); });
}
startKeyProc();

function pressCombo(combo) {
  const vks = comboToVks(combo);
  if (!keyProc) throw new Error('Модуль клавиш перезапускается, попробуй ещё раз');
  keyProc.stdin.write(vks.join(',') + '\n');
}

// ---------- Soundpad (named pipe) ----------
// Один запрос — одно соединение с pipe. Короткие ответы («R-200», «PLAYING», «12345») приходят одним куском,
// список звуков (XML) может прийти несколькими — его дочитываем до закрывающего тега.
function soundpadRaw(cmd, timeoutMs) {
  return new Promise((resolve, reject) => {
    const sock = net.connect('\\\\.\\pipe\\sp_remote_control');
    const isList = cmd.startsWith('GetSoundlist');
    let buf = '', finished = false;
    const done = (err) => { if (finished) return; finished = true; clearTimeout(t); clearTimeout(ct); sock.destroy(); err ? reject(err) : resolve(buf); };
    const t = setTimeout(() => (buf ? done() : done(new Error('Soundpad не ответил'))), timeoutMs);
    // к несуществующему pipe Windows подключается «вечно» — не ждём дольше 400 мс
    const ct = setTimeout(() => done(new Error('Soundpad не запущен')), 400);
    sock.on('connect', () => { clearTimeout(ct); sock.write(cmd); });
    sock.on('data', (d) => {
      buf += d.toString('utf8');
      const tail = buf.trimEnd();
      if (!isList || tail.endsWith('</Soundlist>') || /<Soundlist\s*\/>$/.test(tail)) done();
    });
    sock.on('error', () => done(new Error('Soundpad не запущен')));
  });
}
// Все обращения к Soundpad идут строго по очереди: pipe не любит параллельные соединения
let spQueue = Promise.resolve();
function soundpad(cmd, timeoutMs = 2000) {
  const run = spQueue.then(() => soundpadRaw(cmd, timeoutMs));
  spQueue = run.catch(() => {});
  return run;
}

const decodeXml = (s) => s.replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');

async function getSounds() {
  const xml = await soundpad('GetSoundlist()');
  const sounds = [];
  for (const m of xml.matchAll(/<Sound\s([^>]*?)\/?>/g)) {
    const a = {};
    for (const x of m[1].matchAll(/(\w+)="([^"]*)"/g)) a[x[1]] = decodeXml(x[2]);
    const title = a.title || path.basename(a.url || '', path.extname(a.url || '')) || `Звук ${a.index}`;
    sounds.push({ index: Number(a.index), title, duration: a.duration || '' });
  }
  return sounds;
}

let lastPlayed = { index: 0, title: '' };
async function playSound(index, title) {
  const r = await soundpad(`DoPlaySound(${index})`);
  if (!r.startsWith('R-200')) throw new Error('Soundpad не смог включить звук');
  if (!title) title = (await getSounds().catch(() => [])).find((s) => s.index === index)?.title || '';
  lastPlayed = { index, title };
  nowTick();
}

// «Сейчас играет»: пока к серверу подключён хоть один пульт, раз в секунду спрашиваем Soundpad
let lastNow = '', ticking = false;
async function nowTick() {
  if (!clients.size || ticking) return;
  ticking = true;
  try { await nowTickInner(); } finally { ticking = false; }
}
async function nowTickInner() {
  let now;
  try {
    const status = (await soundpad('GetPlayStatus()', 800)).trim();
    if (status === 'PLAYING' || status === 'PAUSED') {
      const pos = Number(await soundpad('GetPlaybackPositionInMs()', 800)) || 0;
      const dur = Number(await soundpad('GetPlaybackDurationInMs()', 800)) || 0;
      now = { type: 'now', status: status.toLowerCase(), pos, dur, title: lastPlayed.title };
    } else now = { type: 'now', status: 'stopped' };
  } catch { now = { type: 'now', status: 'off' }; }
  const key = JSON.stringify({ ...now, pos: now.status === 'playing' ? 0 : now.pos });
  // играющий трек шлём каждый тик (для синхронизации прогресса), остальное — только при изменении
  if (now.status === 'playing' || key !== lastNow) { lastNow = key; broadcast(JSON.stringify(now)); }
}
setInterval(nowTick, 1000);

async function runButton(b) {
  if (b.type === 'hotkey') return pressCombo(b.keys);
  if (b.type === 'sp_stop') return void (await soundpad('DoStopSound()'));
  if (b.type === 'sp_pause') return void (await soundpad('DoTogglePause()'));
  if (b.type === 'sound') {
    const s = (await getSounds()).find((x) => x.title === b.sound);
    if (!s) throw new Error(`Звук «${b.sound}» не найден в Soundpad`);
    return playSound(s.index, s.title);
  }
}

// ---------- система: брандмауэр, автозапуск ----------
function ps(command, timeout = 15000) {
  return new Promise((resolve) => {
    execFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', `$ProgressPreference='SilentlyContinue'; ${command}`],
      { windowsHide: true, timeout }, (err, stdout) => resolve(err ? '' : stdout.trim()));
  });
}

async function firewallStatus() {
  const out = await ps(`
    $b = @(Get-NetFirewallRule -DisplayName 'Node.js JavaScript Runtime' -ErrorAction SilentlyContinue | Where-Object { $_.Action -eq 'Block' -and $_.Enabled -eq 'True' }).Count
    $a = @(Get-NetFirewallRule -DisplayName 'PhoneDeck ${PORT}' -ErrorAction SilentlyContinue).Count
    "$b,$a"`);
  const [blocked, allowed] = out.split(',').map(Number);
  return { blocked: blocked > 0, allowed: allowed > 0, ok: !(blocked > 0) && allowed > 0 };
}

let fwCache = null, fwAt = 0;
async function firewallStatusCached() {
  if (!fwCache || Date.now() - fwAt > 20000) { fwCache = await firewallStatus(); fwAt = Date.now(); }
  return fwCache;
}

function fixFirewall() {
  fwCache = null;
  const inner = `Get-NetFirewallRule -DisplayName 'Node.js JavaScript Runtime' -ErrorAction SilentlyContinue | Where-Object Action -eq Block | Remove-NetFirewallRule; ` +
    `Get-NetFirewallRule -DisplayName 'PhoneDeck ${PORT}' -ErrorAction SilentlyContinue | Remove-NetFirewallRule; ` +
    `New-NetFirewallRule -DisplayName 'PhoneDeck ${PORT}' -Direction Inbound -Protocol TCP -LocalPort ${PORT} -RemoteAddress LocalSubnet -Action Allow -Profile Any | Out-Null`;
  const enc = Buffer.from(inner, 'utf16le').toString('base64');
  // Окно UAC подтверждает сам пользователь
  // ждём, пока человек ответит на окно UAC: до 3 минут
  return ps(`Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile','-EncodedCommand','${enc}'`, 180000);
}

const STARTUP_LNK = path.join(os.homedir(), 'AppData', 'Roaming', 'Microsoft', 'Windows', 'Start Menu', 'Programs', 'Startup', 'PhoneDeck.lnk');
async function setAutostart(on) {
  if (!on) { try { fs.unlinkSync(STARTUP_LNK); } catch {} return; }
  const target = path.join(DIR, 'PhoneDeck.ps1').replace(/'/g, "''");
  const lnk = STARTUP_LNK.replace(/'/g, "''");
  await ps(`$s=(New-Object -ComObject WScript.Shell).CreateShortcut('${lnk}'); $s.TargetPath='powershell.exe'; ` +
    `$s.Arguments='-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "${target}" -Background'; ` +
    `$s.WorkingDirectory='${DIR.replace(/'/g, "''")}'; $s.IconLocation='${path.join(DIR, 'icon.ico').replace(/'/g, "''")}'; $s.WindowStyle=7; $s.Save()`);
}

// ---------- живые обновления для телефона (SSE) ----------
const clients = new Set();
function broadcast(data) { for (const res of clients) res.write(`data: ${data}\n\n`); }
setInterval(() => broadcast('{"type":"ping"}'), 25000);

// ---------- HTTP ----------
function json(res, code, obj) {
  res.writeHead(code, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
  res.end(JSON.stringify(obj));
}
function readBody(req) {
  return new Promise((resolve) => {
    let b = '';
    req.on('data', (d) => { b += d; if (b.length > 200000) req.destroy(); });
    req.on('end', () => { try { resolve(JSON.parse(b || '{}')); } catch { resolve({}); } });
  });
}
function lanIps() {
  return Object.values(os.networkInterfaces()).flat()
    .filter((i) => i && i.family === 'IPv4' && !i.internal && !i.address.startsWith('169.254')).map((i) => i.address);
}
function sendFile(res, file, type, cache = 'no-cache') {
  res.writeHead(200, { 'Content-Type': type, 'Cache-Control': cache });
  res.end(fs.readFileSync(path.join(WEB, file)));
}
function pairLinks() {
  return lanIps().map((ip) => ({
    ip,
    app: `phonedeck://pair?h=${ip}:${PORT}&t=${config.token}`,
    web: `http://${ip}:${PORT}/?t=${config.token}`,
  }));
}
// приложение на телефоне открывает страницу из file:// — ему нужен CORS
const CORS = {
  'Access-Control-Allow-Origin': '*',
  'Access-Control-Allow-Headers': 'Content-Type, X-Token',
  'Access-Control-Allow-Methods': 'GET, POST, OPTIONS',
  'Access-Control-Max-Age': '600',
};

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://x');
  const p = url.pathname;
  const fromLoopback = ['127.0.0.1', '::1', '::ffff:127.0.0.1'].includes(req.socket.remoteAddress);
  // Доверяем «своим» только запросам со страницы настроек: без чужого Origin и с правильным Host.
  // Иначе любой сайт, открытый на этом ПК, мог бы слать POST на localhost (CSRF / DNS rebinding).
  const origin = req.headers.origin;
  const hostOk = /^(localhost|127\.0\.0\.1):8777$/.test(req.headers.host || '');
  const isLocal = fromLoopback && hostOk && (!origin || /^http:\/\/(localhost|127\.0\.0\.1):8777$/.test(origin));
  const tokenOk = req.headers['x-token'] === config.token || url.searchParams.get('t') === config.token;
  const authed = isLocal || tokenOk;

  try {
    if (p.startsWith('/api/')) {
      for (const [k, v] of Object.entries(CORS)) res.setHeader(k, v);
      if (req.method === 'OPTIONS') { res.writeHead(204); return res.end(); }
    }

    // страницы и статика
    if (p === '/' || p === '/index.html') return sendFile(res, 'deck.html', 'text/html; charset=utf-8');
    if (p === '/icon.svg') return sendFile(res, 'icon.svg', 'image/svg+xml', 'max-age=86400');
    if (/^\/fonts\/[\w.-]+\.woff2$/.test(p) && fs.existsSync(path.join(WEB, p))) return sendFile(res, p.slice(1), 'font/woff2', 'max-age=604800');
    if (p === '/manifest.json') {
      res.writeHead(200, { 'Content-Type': 'application/manifest+json' });
      return res.end(JSON.stringify({ name: 'PhoneDeck', short_name: 'PhoneDeck', display: 'standalone', orientation: 'any',
        background_color: '#0b0d10', theme_color: '#0b0d10', start_url: '/', icons: [{ src: '/icon.svg', sizes: 'any', type: 'image/svg+xml' }] }));
    }
    if (p === '/settings') {
      if (!isLocal) return json(res, 403, { error: 'Настройки открываются только на ПК: http://localhost:8777/settings' });
      return sendFile(res, 'settings.html', 'text/html; charset=utf-8');
    }

    if (!p.startsWith('/api/')) { res.writeHead(404); return res.end(); }
    if (!authed) return json(res, 401, { error: 'Ключ не подходит. Отсканируй QR-код в настройках на ПК заново' });

    if (p === '/api/hello') return json(res, 200, { name: os.hostname(), version: VERSION });

    // для телефона и ПК
    if (p === '/api/state') {
      let sounds = [], soundpadOk = true;
      try { sounds = await getSounds(); } catch { soundpadOk = false; }
      return json(res, 200, { buttons: config.buttons, columns: config.columns, showSounds: config.showSounds, sounds, soundpadOk });
    }
    if (p === '/api/events') {
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store', Connection: 'keep-alive' });
      res.write('data: {"type":"hello"}\n\n');
      clients.add(res);
      lastNow = ''; nowTick();
      req.on('close', () => clients.delete(res));
      return;
    }
    if (p === '/api/admin' && req.method === 'GET') {
      if (!isLocal) return json(res, 403, { error: 'только с ПК' });
      return json(res, 200, {
        links: pairLinks(),
        name: os.hostname(),
        version: VERSION,
        firewall: await firewallStatusCached(),
        autostart: fs.existsSync(STARTUP_LNK),
        phones: clients.size,
      });
    }
    if (req.method !== 'POST') return json(res, 405, { error: 'POST' });
    const body = await readBody(req);

    if (p === '/api/press') {
      const b = config.buttons.find((x) => x.id === body.id);
      if (!b) return json(res, 404, { error: 'Кнопка не найдена — обнови пульт' });
      await runButton(b);
      return json(res, 200, { ok: true });
    }
    if (p === '/api/play') {
      const i = Number(body.index);
      if (!Number.isInteger(i) || i < 1) return json(res, 400, { error: 'плохой индекс' });
      await playSound(i);
      return json(res, 200, { ok: true });
    }
    if (p === '/api/stop') { await soundpad('DoStopSound()'); return json(res, 200, { ok: true }); }
    if (p === '/api/pause') { await soundpad('DoTogglePause()'); return json(res, 200, { ok: true }); }

    // дальше — только с ПК (настройки)
    if (!isLocal) return json(res, 403, { error: 'только с ПК' });

    if (p === '/api/config') {
      const next = {
        ...config,
        columns: [3, 4, 5].includes(body.columns) ? body.columns : config.columns,
        showSounds: typeof body.showSounds === 'boolean' ? body.showSounds : config.showSounds,
        buttons: Array.isArray(body.buttons) ? body.buttons.slice(0, 60).map(cleanButton) : config.buttons,
      };
      config = next; saveConfig(); broadcast('{"type":"changed"}');
      return json(res, 200, { ok: true, buttons: config.buttons });
    }
    if (p === '/api/test') {
      const b = cleanButton(body.button || {});
      const delay = Math.min(Math.max(Number(body.delay) || 0, 0), 10) * 1000;
      if (delay) { setTimeout(() => runButton(b).catch((e) => console.error(e.message)), delay); return json(res, 200, { ok: true }); }
      await runButton(b);
      return json(res, 200, { ok: true });
    }
    if (p === '/api/firewall') { await fixFirewall(); return json(res, 200, { firewall: await firewallStatus() }); }
    if (p === '/api/autostart') { await setAutostart(!!body.on); return json(res, 200, { autostart: fs.existsSync(STARTUP_LNK) }); }
    if (p === '/api/token') {
      config.token = crypto.randomBytes(6).toString('hex'); saveConfig();
      for (const c of clients) c.end(); clients.clear();
      return json(res, 200, { ok: true });
    }
    if (p === '/api/quit') { json(res, 200, { ok: true }); setTimeout(() => process.exit(0), 200); return; }
    return json(res, 404, { error: 'нет такого' });
  } catch (e) {
    return json(res, 500, { error: e.message });
  }
});

server.on('error', (e) => {
  if (e.code === 'EADDRINUSE') { console.error('PhoneDeck уже запущен (порт занят).'); process.exit(2); }
  throw e;
});
server.listen(PORT, '0.0.0.0', () => {
  console.log(`PhoneDeck: настройки http://localhost:${PORT}/settings`);
  for (const ip of lanIps()) console.log(`Телефон: http://${ip}:${PORT}/?t=${config.token}`);
});
