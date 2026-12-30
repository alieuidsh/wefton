import { loadArt } from './art.js';
import { createStage, resizeStage, renderStage } from './scene.js';
import { prepareAnimal, stride } from './wefty.js';
import * as one from './screens/s1.js';
import * as two from './screens/s2.js';
import * as three from './screens/s3.js';
import * as four from './screens/s4.js';
import * as five from './screens/s5.js';
import * as six from './screens/s6.js';

const body = document.body;
const base = new URL('../', import.meta.url);
const english = () => document.documentElement.lang === 'en';
const reducedMotion = matchMedia('(prefers-reduced-motion:reduce)');
const systemTheme = matchMedia('(prefers-color-scheme:dark)');
const screens = [one, two, three, four, five, six];
const stages = new Map();
const pointer = { x: 0, y: 0, until: 0 };
let art, sound;
const restDelay = 1500;
let restingAt = performance.now() + restDelay;

function moving() {
    restingAt = performance.now() + restDelay;
    if (pointer.touch) pointer.until = 0;
}
for (const event of ['wheel', 'scroll', 'touchmove', 'resize']) {
    addEventListener(event, moving, { passive: true });
}
let soundWanted = false;
let previousTime = null;
const interval = 1000 / 12;

function isDark() {
    return body.classList.contains('night') || (!body.classList.contains('day') && systemTheme.matches);
}

function labels() {
    const en = english(), dark = isDark();
    document.title = body.dataset[en ? 'en' : 'zh'];
    document.querySelector('[data-theme]').textContent = dark ? (en ? 'Light' : '淺色') : (en ? 'Dark' : '深色');
    const logo = new URL('art/logo-' + (dark ? 'night' : 'morning') + '.svg', base).href;
    document.querySelector('.brand source').srcset = logo;
    document.querySelector('.brand img').src = logo;
    const language = document.querySelector('nav a');
    language.href = new URL(en ? './' : 'en/', base);
    language.textContent = en ? '中文' : 'English';
    soundWords(!document.querySelector('audio').paused);
}

function soundWords(playing) {
    for (const button of document.querySelectorAll('[data-sound]')) {
        button.textContent = playing ? (english() ? 'Mute' : '靜音') : (english() ? 'Play music' : '播放音樂');
    }
}

async function toggleSound() {
    soundWanted = !soundWanted;
    try {
        sound ||= import('./sound.js').then(({ connectResume }) =>
            connectResume(document.querySelector('audio'), soundWords, () => { soundWanted = false; }));
        await (await sound).enable(soundWanted);
    } catch {
        soundWanted = false;
        soundWords(false);
        sound = null;
    }
}

function render(stage, force = false) {
    const bounds = stage.root.getBoundingClientRect();
    if (stage.screen === six && bounds.bottom > 0 && bounds.top < innerHeight) {
        stage.state.feedAt ??= stage.elapsed + (bounds.top < -innerHeight / 4 ? -1500 : 0);
    }
    const top = stage.element.getBoundingClientRect().top;
    stage.advancing = !force;
    const now = performance.now();
    if (pointer.until && now >= pointer.until) pointer.until = 0;
    const resting = now >= restingAt;
    stage.screen.step(stage, stage.reduced ? 6000 : stage.elapsed, { top },
        resting ? pointer : { moving: true });
    renderStage(stage, stage.screen, force);
}

function measure() {
    const desktop = innerWidth >= 1280, tall = innerWidth < 700 && innerHeight > 700;
    body.classList.toggle('reading', innerWidth < 360);
    for (const stage of stages.values()) {
        const grows = stage.screen === one || stage.screen === six;
        const target = stage.screen === one && innerHeight < 700 ? 1 :
            grows && innerWidth >= 1900 ? 2 * innerWidth / 1440 : desktop ? 2 : innerWidth >= 700 ? 1.5 : 1;
        const cell = Math.max(1, Math.round(target * devicePixelRatio)) / devicePixelRatio;
        const options = { desktop, tall, cell, dark: isDark() || stage.element.classList.contains('history'), reduced: reducedMotion.matches };
        stage.element.style.setProperty('--c', cell + 'px');
        resizeStage(stage, options);
        stage.screen.measure(stage);
        resizeStage(stage, options);
    }
}

// Measure all chapters up front so native scrolling and deep links work
// before the pictures arrive. Leave the clock stopped until a full scene
// can be drawn, even if the palette changes during its first decode.
function show(stage) {
    stage.screen.build(stage);
    render(stage, true);
    stage.ready = true;
    stage.element.dataset.sceneReady = 'true';
}

// Draw tick zero with the live layers and registrations, on an independent
// clock. Only the measurements and the output canvas belong to both views.
function still(stage) {
    // A jump across the entry or directly to Install changes the initial
    // stride or lighting even before the animation strips have arrived.
    const top = stage.element.getBoundingClientRect().top;
    const phase = stage.screen === three ? -top >= stride * stage.state.geometry.scrollRange / (2 * stage.state.geometry.length) :
        stage.screen === six && top < -innerHeight / 4;
    if (stage.posterShown && stage.posterPhase === phase) return;
    stage.posterPhase = phase;
    const { geometry, layout } = stage.state;
    const state = { geometry, layout };
    if (stage.screen === two || stage.screen === three) {
        const action = stage.screen === two ? 'reel' : 'haul';
        state.crewArt = {};
        for (const [man, data] of Object.entries(art.crew[action])) {
            const image = art.bitmap(art.prefix + 'art/haul-' + man + '-' + action);
            state.crewArt[man] = { data, image, masks: new Map() };
        }
    }
    const view = { ...stage, poster: true, state, tick: 0, elapsed: 0 };
    view.screen.build(view);
    render(view, true);
    stage.posterShown = true;
    stage.element.dataset.firstFrame = 'true';
}

function load(stage, dark) {
    if (!stage.pending.has(dark)) {
        stage.pending.set(dark, prepare(stage, dark).then(() => {
            stage.decoded.add(dark);
            return dark;
        }));
    }
    return stage.pending.get(dark);
}

// Paint both sides of a boundary immediately. Give the chapter covering
// most of the viewport the network first. Recheck after each decode so a
// jump cannot queue more work for a position the reader has left.
let visit = 0;
async function nearby() {
    const serial = ++visit;
    const queue = [];
    for (const stage of stages.values()) {
        if (stage.ready) continue;
        const { top, bottom } = stage.element.getBoundingClientRect();
        const visible = Math.min(innerHeight, bottom) - Math.max(0, top);
        if (visible <= 0) continue;
        if (stage.decoded.has(stage.dark)) show(stage);
        else {
            still(stage);
            queue.push({ stage, visible });
        }
    }
    for (const { stage } of queue.sort((a, b) => b.visible - a.visible)) {
        const dark = await load(stage, stage.dark);
        if (serial !== visit) return;
        if (!stage.ready && dark === stage.dark) show(stage);
    }
}

function layout() {
    measure();
    for (const stage of stages.values()) {
        stage.ready = stage.posterShown = false;
    }
    nearby().catch(readingView);
}

function tick(now) {
    // Zoom and monitor changes can alter the device grid without firing
    // resize. Rebuild before painting, including a reduced-motion still.
    if (stages.get('1').pixelRatio !== devicePixelRatio) layout();
    // One visible drawing per clock edge. Never fast-forward through
    // a landing, turn or handoff after a delayed animation callback.
    previousTime ??= now;
    if (!document.hidden && now - previousTime >= interval) {
        previousTime += interval * Math.floor((now - previousTime) / interval);
        for (const stage of stages.values()) {
            const b = stage.root.getBoundingClientRect();
            if (!stage.ready || stage.reduced || b.bottom <= 0 || b.top >= innerHeight) continue;
            stage.elapsed = ++stage.tick * interval;
            render(stage);
        }
    }
    requestAnimationFrame(tick);
}

// Keep the current palette (including system CSS) live until every
// on-screen canvas can be repainted in the same task as the page chrome.
let followSystem = !document.documentElement.dataset.palette;
let requested, revision = 0;
async function changePalette(next) {
    const serial = ++revision;
    requested = next;
    const dark = next === 'night';
    const logo = new Image();
    logo.src = new URL('art/logo-' + (dark ? 'night' : 'morning') + '.svg', base);
    await logo.decode();
    while (serial === revision) {
        const missing = [...stages.values()].filter(stage => {
            const b = stage.root.getBoundingClientRect();
            return !stage.element.classList.contains('history') && b.top < innerHeight &&
                b.bottom > 0 && !stage.decoded.has(dark);
        });
        if (missing.length) {
            await Promise.all(missing.map(stage => load(stage, dark)));
            continue; // scroll or resize during the decode
        }
        body.classList.remove('day', 'night');
        body.classList.add(next);
        document.documentElement.dataset.palette = next;
        labels();
        for (const stage of stages.values()) {
            if (stage.element.classList.contains('history') || stage.dark === dark) continue;
            stage.dark = dark;
            stage.ready = stage.posterShown = false;
            delete stage.element.dataset.sceneReady;
            stage.canvas.width = 0;
        }
        await nearby();
        return;
    }
}

function controls() {
    for (const source of document.querySelectorAll('audio source')) source.dataset.src = new URL(source.dataset.src, location.href);
    for (const button of document.querySelectorAll('[data-sound]')) button.addEventListener('click', toggleSound);
    document.querySelector('[data-theme]').addEventListener('click', () => {
        const next = requested === 'night' ? 'day' : 'night';
        followSystem = false;
        try { localStorage.setItem('theme', next); } catch { /* Optional preference. */ }
        changePalette(next).catch(readingView);
    });
    systemTheme.addEventListener('change', () => {
        if (followSystem) changePalette(systemTheme.matches ? 'night' : 'day').catch(readingView);
    });
    document.querySelector('nav a').addEventListener('click', event => {
        if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
        event.preventDefault();
        const next = event.currentTarget.href;
        document.documentElement.lang = english() ? 'zh-Hant-TW' : 'en';
        history.replaceState(history.state, '', next);
        labels();
        if (body.classList.contains('copied')) document.querySelector('[data-copy]').textContent = english() ? 'Copied' : '已複製';
        const hero = stages.get('1');
        if (!hero.ready) {
            if (hero.posterShown) {
                hero.posterShown = false;
                still(hero);
            }
            return;
        }
        one.updateCaption(hero);
        renderStage(hero, one, true);
    });
    document.querySelector('[data-copy]').addEventListener('click', async event => {
        const button = event.currentTarget;
        const text = document.querySelector(english() ? '[data-install] [data-lang=en]' : '[data-install] [data-lang=zh]');
        try {
            await navigator.clipboard.writeText(text.textContent);
            body.classList.add('copied');
            button.textContent = english() ? 'Copied' : '已複製';
            document.querySelector('[data-copy-status]').textContent = button.textContent;
            const section = document.querySelector('.concert');
            section.dataset.copySerial = Number(section.dataset.copySerial || 0) + 1;
        } catch {
            const range = document.createRange();
            range.selectNodeContents(text);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
        }
    });
    function track(event) {
        Object.assign(pointer, { x: event.clientX, y: event.clientY, touch: event.pointerType === 'touch', until: Infinity });
    }
    addEventListener('pointermove', track);
    addEventListener('pointerdown', track);
    addEventListener('pointercancel', () => { pointer.until = 0; });
    // A tap leaves the surface immediately. Keep its location briefly
    // for a resting animal. A swipe cancels it, including kinetic scroll.
    addEventListener('pointerup', event => {
        if (event.pointerType === 'touch') pointer.until = performance.now() >= restingAt ? performance.now() + 2500 : 0;
    });
    document.documentElement.addEventListener('pointerleave', event => {
        if (event.pointerType !== 'touch') pointer.until = 0;
    });
    document.addEventListener('visibilitychange', () => { previousTime = null; });
    reducedMotion.addEventListener('change', layout);
}

async function prepare(stage, dark) {
    const { screen } = stage;
    const view = { ...stage, dark };
    await Promise.all([art.preloadPictures(view, screen.pictures(view)),
        prepareAnimal(art, screen.animals || [], dark), screen.prepare?.(view)]);
}

async function start() {
    requested = document.documentElement.dataset.palette || (systemTheme.matches ? 'night' : 'day');
    document.documentElement.dataset.palette = requested;
    body.classList.add(requested);
    labels();
    const icon = document.querySelector('link[rel=icon]');
    icon.href = icon.href;
    art = await loadArt(base.href);
    for (const element of document.querySelectorAll('[data-screen]')) {
        const stage = createStage(element, art);
        stage.screen = screens[Number(element.dataset.screen) - 1];
        stage.decoded = new Set();
        stage.pending = new Map();
        stages.set(element.dataset.screen, stage);
    }
    dispatchEvent(new Event('player-ready'));
    measure();
    body.classList.add('measured');
    addEventListener('resize', layout);
    addEventListener('scroll', () => nearby().catch(readingView), { passive: true });
    controls();
    await nearby();
    body.classList.add('still');
    // Keep the opening redraw on the settled device grid. No clock ticks
    // or additional chapters are needed between the still and the live case.
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const hero = stages.get('1');
    if (hero.ready) renderStage(hero, one, true);
    body.classList.add('ready');
    window.pageScene = { stages, art };
    requestAnimationFrame(tick);
}

// Navigation cancels pending image decodes after pagehide. Never replace
// the outgoing page with the reading fallback for that cancellation.
let discarded = false;
addEventListener('pagehide', event => { discarded = !event.persisted; });

function readingView(error) {
    if (discarded) return;
    console.error('Local scene data', error);
    const style = document.createElement('link');
    style.rel = 'stylesheet';
    style.href = new URL('css/no-script.css', base);
    document.head.append(style);
}

start().catch(readingView);
