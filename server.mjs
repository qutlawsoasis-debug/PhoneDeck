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
const PORT = Number(process.env.PD_PORT) || 8777; // PD_PORT — только для разработки
const VERSION = '1.4.1';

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
    autoUpdate: c.autoUpdate !== false,
    adminMode: c.adminMode === true,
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
  const types = ['hotkey', 'sound', 'sp_stop', 'sp_pause', 'chat'];
  const out = {
    id: typeof b.id === 'string' && /^[\w-]{1,20}$/.test(b.id) ? b.id : uid(),
    label: String(b.label ?? '').slice(0, 30),
    icon: String(b.icon ?? '').slice(0, 24),
    color: /^#[0-9a-f]{6}$/i.test(b.color) ? b.color : '#334155',
    type: types.includes(b.type) ? b.type : 'hotkey',
  };
  // пустое сочетание допустимо (кнопку ещё настраивают), а вот неизвестные клавиши — нет
  if (out.type === 'hotkey') { out.keys = String(b.keys ?? '').toLowerCase().slice(0, 60); if (out.keys) comboToVks(out.keys); }
  if (out.type === 'sound') { out.sound = String(b.sound ?? '').slice(0, 200); }
  if (out.type === 'chat') {
    out.text = String(b.text ?? '').replace(/\r/g, '').slice(0, 250);
    out.scope = b.scope === 'team' ? 'team' : 'all';
  }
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
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Threading;
[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume {
  int f0(); int f1(); int f2(); int f3(); int f4(); int f5(); int f6(); int f7(); int f8(); int f9(); int f10();
  int SetMute([MarshalAs(UnmanagedType.Bool)] bool bMute, Guid ctx);
  int GetMute([MarshalAs(UnmanagedType.Bool)] out bool pbMute);
  int f13();
  int VolumeStepUp(Guid ctx);
  int VolumeStepDown(Guid ctx);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice { int Activate(ref Guid id, int clsCtx, IntPtr act, [MarshalAs(UnmanagedType.IUnknown)] out object iface); }
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator { int f0(); int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice dev); }
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumerator {}

public static class K {
  [StructLayout(LayoutKind.Explicit)]
  struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public KEYBDINPUT ki; [FieldOffset(8)] public MOUSEINPUT mi; }
  [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public UIntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public UIntPtr extra; }
  [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] p, int cb);
  [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
  [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vk);
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint acc, bool inh, uint pid);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("advapi32.dll")] static extern bool OpenProcessToken(IntPtr h, uint acc, out IntPtr t);
  [DllImport("advapi32.dll")] static extern bool GetTokenInformation(IntPtr t, int cls, out int info, int len, out int ret);
  static uint Ext(byte v){ return (v>=0xA6 && v<=0xB7) || (v>=0x21 && v<=0x2E) || v==0x6F || v==0xA3 || v==0xA5 || v==0x5B || v==0x5C ? 1u : 0u; }
  static void SendKey(byte v, bool up) {
    uint flags = Ext(v) | (up ? 2u : 0u);
    byte scan = (byte)MapVirtualKey(v, 0);
    if (IntPtr.Size == 8) {
      var arr = new INPUT[1];
      arr[0].type = 1; arr[0].ki.wVk = v; arr[0].ki.wScan = scan; arr[0].ki.dwFlags = flags;
      if (SendInput(1, arr, Marshal.SizeOf(typeof(INPUT))) == 1) return;
    }
    keybd_event(v, scan, flags, UIntPtr.Zero);
  }
  public static void ReleaseMods() {
    byte[] mods = { 0xA2, 0xA3, 0xA0, 0xA1, 0xA4, 0xA5, 0x5B, 0x5C };
    bool any = false;
    foreach (var v in mods) if ((GetAsyncKeyState(v) & 0x8000) != 0) { SendKey(v, true); any = true; }
    if (any) Thread.Sleep(15);
  }
  public static void Press(byte[] vks){
    foreach(var v in vks) SendKey(v, false);
    Thread.Sleep(55);
    for(int i=vks.Length-1;i>=0;i--) SendKey(vks[i], true);
  }
  public static bool Volume(byte vk){
    IMMDeviceEnumerator en = null; IMMDevice dev = null; object o = null;
    try {
      en = (IMMDeviceEnumerator)(new MMDeviceEnumerator());
      if (en.GetDefaultAudioEndpoint(0, 0, out dev) != 0 || dev == null) return false;
      Guid iid = typeof(IAudioEndpointVolume).GUID;
      if (dev.Activate(ref iid, 23, IntPtr.Zero, out o) != 0 || o == null) return false;
      var ep = (IAudioEndpointVolume)o;
      if (vk == 0xAF) return ep.VolumeStepUp(Guid.Empty) == 0;
      if (vk == 0xAE) return ep.VolumeStepDown(Guid.Empty) == 0;
      if (vk == 0xAD) { bool m; return ep.GetMute(out m) == 0 && ep.SetMute(!m, Guid.Empty) == 0; }
      return false;
    } catch { return false; }
    finally {
      if (o != null) Marshal.ReleaseComObject(o);
      if (dev != null) Marshal.ReleaseComObject(dev);
      if (en != null) Marshal.ReleaseComObject(en);
    }
  }
  // 1 — процесс с правами администратора, 0 — обычный, -1 — токен не открыть (значит, выше наших прав)
  static int Elevated(IntPtr proc){ IntPtr t; if(!OpenProcessToken(proc,8,out t)) return -1; int e=0,r; GetTokenInformation(t,20,out e,4,out r); CloseHandle(t); return e!=0?1:0; }
  public static bool SelfElevated(){ return Elevated(System.Diagnostics.Process.GetCurrentProcess().Handle)==1; }
  // Имя окна на переднем плане, если оно запущено с правами выше наших (тогда Windows отбросит нажатия), иначе ""
  public static string BlockedForeground(){
    uint pid; GetWindowThreadProcessId(GetForegroundWindow(), out pid); if(pid==0) return "";
    IntPtr h=OpenProcess(0x1000,false,pid); int e = h==IntPtr.Zero ? -1 : Elevated(h); if(h!=IntPtr.Zero) CloseHandle(h);
    if(e==0) return "";
    try { return System.Diagnostics.Process.GetProcessById((int)pid).ProcessName; } catch { return "game"; }
  }
  public static string ForegroundName(){
    uint pid; GetWindowThreadProcessId(GetForegroundWindow(), out pid); if(pid==0) return "";
    try { return System.Diagnostics.Process.GetProcessById((int)pid).ProcessName; } catch { return ""; }
  }
}
"@
Add-Type -AssemblyName System.Windows.Forms
$script:mediaMgr = $null
$script:mediaTried = $false
$script:asTaskGeneric = $null
function Invoke-Media([int]$vk) {
  if (-not $script:mediaTried) {
    $script:mediaTried = $true
    try {
      Add-Type -AssemblyName System.Runtime.WindowsRuntime
      $script:asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation\`1' })[0]
      $null = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType=WindowsRuntime]
      $op = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]::RequestAsync()
      $script:mediaMgr = $script:asTaskGeneric.MakeGenericMethod([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]).Invoke($null, @($op)).GetAwaiter().GetResult()
    } catch {}
  }
  if (-not $script:mediaMgr -or -not $script:asTaskGeneric) { return $false }
  try {
    $s = $script:mediaMgr.GetCurrentSession()
    if (-not $s) { $all = @($script:mediaMgr.GetSessions()); if ($all.Count -gt 0) { $s = $all[0] } }
    if (-not $s) { return $false }
    $op = switch ($vk) {
      0xB3 { $s.TryTogglePlayPauseAsync() }
      0xB0 { $s.TrySkipNextAsync() }
      0xB1 { $s.TrySkipPreviousAsync() }
      0xB2 { $s.TryStopAsync() }
      default { $null }
    }
    if (-not $op) { return $false }
    return [bool]$script:asTaskGeneric.MakeGenericMethod([bool]).Invoke($null, @($op)).GetAwaiter().GetResult()
  } catch { return $false }
}
function Test-AntiCheat {
  $svc = Get-Service -Name 'FACEIT' -ErrorAction SilentlyContinue
  if ($svc -and $svc.Status -eq 'Running' -and (Get-Process -Name 'cs2' -ErrorAction SilentlyContinue)) { return 'FACEIT' }
  return ''
}
# Сообщение в чат CS2: открыть чат (Y или U), вставить текст из буфера, Enter. Прошлый текст в буфере возвращаем.
function Send-Chat([int]$key, [string]$text) {
  $old = $null; try { if ([Windows.Forms.Clipboard]::ContainsText()) { $old = [Windows.Forms.Clipboard]::GetText() } } catch {}
  [Windows.Forms.Clipboard]::SetDataObject($text, $true, 6, 30)
  [K]::ReleaseMods()
  [K]::Press([byte[]]@($key)); Start-Sleep -Milliseconds 250
  [K]::ReleaseMods()
  [K]::Press([byte[]]@(0x11, 0x56)); Start-Sleep -Milliseconds 180
  [K]::Press([byte[]]@(0x0D)); Start-Sleep -Milliseconds 250
  if ($null -ne $old) { try { [Windows.Forms.Clipboard]::SetDataObject($old, $true, 3, 20) } catch {} }
}
$self = [K]::SelfElevated()
[Console]::Out.WriteLine($(if ($self) { 'elevated' } else { 'normal' })); [Console]::Out.Flush()
while (($raw = [Console]::In.ReadLine()) -ne $null) {
  if (-not $raw) { continue }
  $id = ''; $l = $raw
  if ($raw -match '^#([0-9]+):(.*)$') { $id = $Matches[1] + ':'; $l = $Matches[2] }
  $fg = if ($self) { '' } else { [K]::BlockedForeground() }
  if ($l.StartsWith('chat:')) {
    $parts = $l.Split(':', 3)
    $name = [K]::ForegroundName()
    if ($name -notmatch '^(cs2|csgo)$') { [Console]::Out.WriteLine($id + 'notgame:' + $name) }
    elseif ($fg) { [Console]::Out.WriteLine($id + 'uipi:' + $fg) }
    elseif (Test-AntiCheat) { [Console]::Out.WriteLine($id + 'anticheat:' + (Test-AntiCheat)) }
    else {
      try { Send-Chat ([int]$parts[1]) ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($parts[2]))); [Console]::Out.WriteLine($id + 'ok') }
      catch { [Console]::Out.WriteLine($id + 'fail:' + $_.Exception.Message) }
    }
  }
  else {
    $vks = [byte[]]($l -split ',' | ForEach-Object { [int]$_ })
    if ($vks.Length -eq 1 -and $vks[0] -in 0xAD, 0xAE, 0xAF -and [K]::Volume($vks[0])) {
      [Console]::Out.WriteLine($id + 'ok')
    } elseif ($vks.Length -eq 1 -and $vks[0] -in 0xB0, 0xB1, 0xB2, 0xB3 -and (Invoke-Media ([int]$vks[0]))) {
      [Console]::Out.WriteLine($id + 'ok')
    } elseif ($fg) {
      [Console]::Out.WriteLine($id + 'uipi:' + $fg)
    } else {
      $ac = Test-AntiCheat
      if ($ac) { [K]::Press($vks); [Console]::Out.WriteLine($id + 'anticheat:' + $ac) }
      else { [K]::Press($vks); [Console]::Out.WriteLine($id + 'ok') }
    }
  }
  [Console]::Out.Flush()
}
`;

let keyProc = null, keysElevated = false, keySeq = 0;
const keyWaiters = new Map();
function startKeyProc() {
  const enc = Buffer.from(PS_SCRIPT, 'utf16le').toString('base64');
  keyProc = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', enc], {
    stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true,
  });
  let first = true, buf = '';
  keyProc.stdout.on('data', (d) => {
    buf += d.toString();
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
      if (!line) continue;
      if (first) { first = false; keysElevated = line === 'elevated'; continue; }
      const m = line.match(/^(\d+):(.*)$/);
      if (m) {
        const w = keyWaiters.get(m[1]);
        if (w) { keyWaiters.delete(m[1]); clearTimeout(w.t); w.resolve(m[2]); }
      } else {
        const firstKey = keyWaiters.keys().next().value;
        if (firstKey) { const w = keyWaiters.get(firstKey); keyWaiters.delete(firstKey); clearTimeout(w.t); w.resolve(line); }
      }
    }
  });
  keyProc.stderr.on('data', (d) => {
    const s = d.toString().trim();
    if (s && !s.startsWith('#< CLIXML') && !s.startsWith('<Objs')) console.error('[keys]', s);
  });
  // если PowerShell умер раньше, чем пришёл 'exit', запись в stdin даст EPIPE — не роняем из-за этого сервер
  keyProc.stdin.on('error', () => {});
  keyProc.on('exit', () => {
    keyProc = null;
    for (const w of keyWaiters.values()) { clearTimeout(w.t); w.resolve('ok'); }
    keyWaiters.clear();
    setTimeout(startKeyProc, 1000);
  });
}
startKeyProc();

function keyCommand(line) {
  if (!keyProc) throw new Error('Модуль клавиш перезапускается, попробуй ещё раз');
  const id = String(++keySeq);
  return new Promise((resolve) => {
    const w = { resolve, t: setTimeout(() => { keyWaiters.delete(id); resolve('ok'); }, 5000) };
    keyWaiters.set(id, w);
    keyProc.stdin.write(`#${id}:${line}\n`);
  });
}
function checkReply(reply) {
  if (reply.startsWith('uipi:')) {
    const name = reply.slice(5);
    const e = new Error(`${name === 'game' ? 'Игра' : name} запущена от администратора, и Windows не пропускает нажатия. ` +
      'Включи «Поверх игр от администратора» в окне PhoneDeck на вкладке «Подключение»');
    e.code = 'UIPI'; throw e;
  }
  if (reply.startsWith('anticheat:')) {
    const name = reply.slice(10);
    throw new Error(`Античит ${name} блокирует эмуляцию клавиш, пока запущена игра — громкость, музыка и Soundpad работают, а горячие клавиши и чат CS2 античит не пропускает`);
  }
  if (reply.startsWith('notgame:')) throw new Error('Сообщение отправляется, только когда на экране CS2. Переключись в игру и нажми ещё раз');
  if (reply.startsWith('fail:')) throw new Error('Не получилось отправить сообщение: ' + reply.slice(5));
}
async function pressCombo(combo) {
  checkReply(await keyCommand(comboToVks(combo).join(',')));
}
// Переносы строк в чате CS2: обычный Enter отправил бы сообщение, поэтому меняем его на U+2028
async function sendChat(text, scope) {
  if (!text.trim()) throw new Error('У кнопки не задан текст сообщения');
  const payload = Buffer.from(text.replace(/\n/g, ' '), 'utf8').toString('base64');
  checkReply(await keyCommand(`chat:${scope === 'team' ? 0x55 : 0x59}:${payload}`));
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
  if (b.type === 'chat') return sendChat(b.text || '', b.scope);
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

// ---------- обновление программы ----------
// Проверяем последний релиз на GitHub при запуске и раз в 6 часов. Если вышла новая версия,
// скачиваем zip, сверяем SHA-256 из API, распаковываем и отдаём отдельному скрипту:
// он ждёт, пока этот процесс завершится, копирует файлы поверх (кроме config.json) и запускает PhoneDeck снова.
const REPO = 'qutlawsoasis-debug/PhoneDeck';
const IS_RELEASE = fs.existsSync(path.join(DIR, '.release')); // в папке разработки (git) сами себя не обновляем
let update = { state: 'idle', latest: null, url: null, digest: null, page: null, checkedAt: 0, error: '' };

function isNewer(a, b) {
  const pa = String(a).split(/[.-]/).map((x) => parseInt(x, 10) || 0), pb = String(b).split(/[.-]/).map((x) => parseInt(x, 10) || 0);
  for (let i = 0; i < 3; i++) if ((pa[i] || 0) !== (pb[i] || 0)) return (pa[i] || 0) > (pb[i] || 0);
  return false;
}

async function checkUpdate() {
  if (update.state === 'downloading' || update.state === 'installing') return;
  update.state = 'checking';
  try {
    const r = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, {
      headers: { Accept: 'application/vnd.github+json', 'User-Agent': 'PhoneDeck-updater' }, signal: AbortSignal.timeout(10000),
    });
    if (!r.ok) throw new Error(`GitHub ответил ${r.status}`);
    const j = await r.json();
    const latest = String(j.tag_name || '').replace(/^v/, '');
    const asset = (j.assets || []).find((a) => /^PhoneDeck-[\w.-]+-windows\.zip$/.test(a.name));
    update = { ...update, latest, url: asset?.browser_download_url || null, digest: asset?.digest || null, page: j.html_url || null, checkedAt: Date.now(), error: '' };
    update.state = isNewer(latest, VERSION) && update.url ? 'available' : 'uptodate';
  } catch (e) {
    update = { ...update, state: 'error', error: 'Не получилось проверить обновления: ' + e.message, checkedAt: Date.now() };
  }
  maybeAutoInstall();
}
setTimeout(checkUpdate, 10000);
setInterval(checkUpdate, 6 * 3600 * 1000);

// Ставим само, только когда пультом никто не пользуется: перезапуск занимает несколько секунд
let autoT = null;
function maybeAutoInstall() {
  clearTimeout(autoT);
  if (!IS_RELEASE || !config.autoUpdate || update.state !== 'available') return;
  autoT = setTimeout(() => { if (!clients.size && update.state === 'available') installUpdate().catch(() => {}); }, clients.size ? 0 : 30000);
}

const UPDATER_PS1 = `param([string]$Src, [string]$Dst, [int]$ProcId, [string]$Work)
for ($i = 0; $i -lt 80; $i++) { if (-not (Get-Process -Id $ProcId -ErrorAction SilentlyContinue)) { break }; Start-Sleep -Milliseconds 250 }
Start-Sleep -Seconds 2
robocopy "$Src" "$Dst" /E /XF config.json /R:5 /W:1 /NFL /NDL /NJH /NJS /NP | Out-Null
Start-Process powershell.exe -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-File',"\`"$Dst\\PhoneDeck.ps1\`"",'-Background','-Updated'
Start-Sleep -Seconds 1
Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
`;

async function installUpdate() {
  if (!IS_RELEASE) throw new Error('Это папка разработки — обновляй через git');
  if (update.state === 'downloading' || update.state === 'installing') return;
  if (!update.url || !update.url.startsWith(`https://github.com/${REPO}/releases/download/`)) throw new Error('Обновление не найдено');
  update.state = 'downloading';
  try {
    const r = await fetch(update.url, { headers: { 'User-Agent': 'PhoneDeck-updater' }, signal: AbortSignal.timeout(300000) });
    if (!r.ok) throw new Error(`архив не скачался (${r.status})`);
    const buf = Buffer.from(await r.arrayBuffer());
    if (update.digest && update.digest.startsWith('sha256:')) {
      const hash = crypto.createHash('sha256').update(buf).digest('hex');
      if (hash !== update.digest.slice(7).toLowerCase()) throw new Error('контрольная сумма архива не совпала');
    }
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'phonedeck-update-'));
    const zip = path.join(work, 'update.zip'), out = path.join(work, 'x');
    fs.writeFileSync(zip, buf);
    const q = (s) => s.replace(/'/g, "''");
    await ps(`Expand-Archive -LiteralPath '${q(zip)}' -DestinationPath '${q(out)}' -Force`, 180000);
    const src = path.join(out, 'PhoneDeck');
    if (!fs.existsSync(path.join(src, 'server.mjs')) || !fs.existsSync(path.join(src, 'PhoneDeck.ps1'))) throw new Error('в архиве не та структура');
    const script = path.join(work, 'apply.ps1');
    fs.writeFileSync(script, '﻿' + UPDATER_PS1, 'utf8');
    update.state = 'installing';
    // Запуск через «cmd /c start»: обычный detached-процесс Windows убивает вместе со скрытым node,
    // а процесс, запущенный через start, живёт дальше и успевает заменить файлы.
    const cmdline = `"start "" /b powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "${script}" ` +
      `-Src "${src}" -Dst "${DIR}" -ProcId ${process.pid} -Work "${work}""`;
    const child = spawn('cmd.exe', ['/d', '/s', '/c', cmdline], { detached: true, stdio: 'ignore', windowsHide: true, windowsVerbatimArguments: true });
    child.on('error', (e) => console.error('Не запустился установщик обновления:', e.message));
    child.unref();
    console.log(`Ставлю обновление ${update.latest}, перезапускаюсь`);
    setTimeout(() => process.exit(0), 600);
  } catch (e) {
    update = { ...update, state: 'error', error: 'Обновление не установилось: ' + e.message };
    throw e;
  }
}

// ---------- режим «поверх игр от администратора» ----------
// Игры, запущенные от администратора (например, если так запущен Steam), не принимают нажатия от обычных программ —
// Windows их молча отбрасывает (UIPI). Решение: PhoneDeck запускается через задачу Планировщика с наивысшими правами.
// Задачу создаём один раз (одно окно UAC), дальше PhoneDeck.ps1 сам перезапускается через неё без вопросов.
const TASK = 'PhoneDeck';
const qps = (s) => String(s).replace(/'/g, "''");

// Процесс, запущенный через «cmd /c start», переживает выход node (обычный detached — нет)
function launchDetached(psCommand) {
  const enc = Buffer.from(psCommand, 'utf16le').toString('base64');
  const cmdline = `"start "" /b powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -EncodedCommand ${enc}"`;
  const child = spawn('cmd.exe', ['/d', '/s', '/c', cmdline], { detached: true, stdio: 'ignore', windowsHide: true, windowsVerbatimArguments: true });
  child.on('error', (e) => console.error('Не запустился фоновый процесс:', e.message));
  child.unref();
}
function runElevated(psCommand) {
  const enc = Buffer.from(psCommand, 'utf16le').toString('base64');
  return ps(`Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile','-EncodedCommand','${enc}'`, 180000);
}
let taskCache = null, taskAt = 0;
async function adminTaskExists(fresh) {
  if (fresh || taskCache === null || Date.now() - taskAt > 20000) {
    taskCache = (await ps(`if (Get-ScheduledTask -TaskName '${TASK}' -ErrorAction SilentlyContinue) { 'yes' }`)) === 'yes';
    taskAt = Date.now();
  }
  return taskCache;
}
const waitMe = () => `while (Get-Process -Id ${process.pid} -ErrorAction SilentlyContinue) { Start-Sleep -Milliseconds 250 }; Start-Sleep -Seconds 2; `;

async function enableAdminMode() {
  const ps1 = path.join(DIR, 'PhoneDeck.ps1');
  await runElevated(
    `$a = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "${qps(ps1)}" -Background' -WorkingDirectory '${qps(DIR)}'\n` +
    `$p = New-ScheduledTaskPrincipal -UserId ("$env:USERDOMAIN\\$env:USERNAME") -LogonType Interactive -RunLevel Highest\n` +
    `$s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew\n` +
    `Register-ScheduledTask -TaskName '${TASK}' -Description 'PhoneDeck с правами администратора: нажатия доходят до игр, запущенных от администратора' -Action $a -Principal $p -Settings $s -Force | Out-Null`);
  if (!(await adminTaskExists(true))) return { ok: false, error: 'Windows не дал прав администратора — окно подтверждения закрыли?' };
  config.adminMode = true; saveConfig();
  launchDetached(waitMe() + `Start-ScheduledTask -TaskName '${TASK}'`);
  return { ok: true };
}

async function disableAdminMode() {
  const cmd = `Unregister-ScheduledTask -TaskName '${TASK}' -Confirm:$false -ErrorAction SilentlyContinue`;
  if (await adminTaskExists(true)) { if (keysElevated) await ps(cmd); else await runElevated(cmd); }
  if (await adminTaskExists(true)) return { ok: false, error: 'Не получилось удалить задачу — окно подтверждения закрыли?' };
  config.adminMode = false; saveConfig();
  // explorer.exe запускает файл с обычными правами, даже если мы сами сейчас от администратора
  const bat = ['Запустить PhoneDeck.bat', 'start.bat'].map((f) => path.join(DIR, f)).find((f) => fs.existsSync(f));
  if (bat) launchDetached(waitMe() + `Start-Process explorer.exe -ArgumentList '"${qps(bat)}"'`);
  return { ok: true };
}

const STARTUP_LNK =path.join(os.homedir(), 'AppData', 'Roaming', 'Microsoft', 'Windows', 'Start Menu', 'Programs', 'Startup', 'PhoneDeck.lnk');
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
function broadcast(data) {
  for (const res of clients) {
    try { res.write(`data: ${data}\n\n`); }
    catch { clients.delete(res); }
  }
}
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
  const host = req.headers.host || '';
  const hostOk = host === `localhost:${PORT}` || host === `127.0.0.1:${PORT}`;
  const isLocal = fromLoopback && hostOk && (!origin || origin === `http://localhost:${PORT}` || origin === `http://127.0.0.1:${PORT}`);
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
      req.socket.setNoDelay(true);
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store', Connection: 'keep-alive' });
      res.write('data: {"type":"hello"}\n\n');
      clients.add(res);
      lastNow = ''; nowTick();
      const drop = () => { clients.delete(res); maybeAutoInstall(); };
      req.on('close', drop);
      res.on('error', drop);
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
        update: { ...update, current: VERSION, isRelease: IS_RELEASE, auto: config.autoUpdate },
        admin: { mode: config.adminMode, elevated: keysElevated, task: await adminTaskExists() },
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
        autoUpdate: typeof body.autoUpdate === 'boolean' ? body.autoUpdate : config.autoUpdate,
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
    if (p === '/api/adminmode') {
      const r = body.on ? await enableAdminMode() : await disableAdminMode();
      if (!r.ok) return json(res, 400, { error: r.error });
      json(res, 200, { ok: true, restarting: true });
      setTimeout(() => process.exit(0), 500);
      return;
    }
    if (p === '/api/update/check') { await checkUpdate(); return json(res, 200, { update: { ...update, current: VERSION, isRelease: IS_RELEASE, auto: config.autoUpdate } }); }
    if (p === '/api/update/install') {
      if (update.state !== 'available') await checkUpdate();
      if (update.state !== 'available') return json(res, 400, { error: update.error || 'Новой версии нет' });
      installUpdate().catch(() => {});
      return json(res, 200, { ok: true });
    }
    if (p === '/api/quit') { json(res, 200, { ok: true }); setTimeout(() => process.exit(0), 200); return; }
    return json(res, 404, { error: 'нет такого' });
  } catch (e) {
    console.error('[http]', p, e.message);
    return json(res, 500, { error: e.message });
  }
});

// Держим keep-alive дольше пула браузера (45–60 с), чтобы POST с телефона не попадал в момент закрытия сокета
server.keepAliveTimeout = 65000;
server.headersTimeout = 66000;

server.on('error', (e) => {
  if (e.code === 'EADDRINUSE') { console.error('PhoneDeck уже запущен (порт занят).'); process.exit(2); }
  throw e;
});
server.listen(PORT, '0.0.0.0', () => {
  console.log(`PhoneDeck: настройки http://localhost:${PORT}/settings`);
  for (const ip of lanIps()) console.log(`Телефон: http://${ip}:${PORT}/?t=${config.token}`);
});
