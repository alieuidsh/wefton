import { chapterWords, typeScale } from '../type.js';
import { picture, rectangle, svg, setAttribute, renderWorld } from '../scene.js';
import { act, pose } from '../wefty.js';
export const animals = ['idle', 'look'];
export function pictures() {
    return ['stage', 'far-park', 'lawn', 'lawn-low', 'lawn-low-p', 'person-back', 'person-back-p',
        'band-guitar', 'band-singer', 'band-drummer'];
}
const clamp = (value, low, high) => Math.max(low, Math.min(high, value));

export function measure(stage) {
    const section = stage.element;
    const wide = stage.root.clientWidth >= 1100;
    const short = wide && innerHeight < 800;
    const margin = Math.max(24, Math.ceil((stage.root.clientWidth - 1120) / 2));
    const available = stage.root.clientWidth - margin * 2;
    const { headingBottom } = chapterWords(stage);
    const stageTop = Math.ceil((headingBottom + (wide ? 20 : 12)) / stage.cell);
    const unit = stage.cell * stage.pixelRatio;
    const stageScale = wide ? Math.min(1, Math.floor(stage.width * unit / 770) / unit) :
        Math.max(1, Math.floor(available * devicePixelRatio / 424)) / unit;
    const ground = stageTop + stage.art.manifest.stage.anchor[1] * stageScale;
    const foreground = ground + (wide ? 28 : stage.art.manifest['person-back-p'].anchor[1] + 16);
    const lawn = stage.art.manifest[wide ? 'lawn-low' : 'lawn-low-p'];
    const copyTop = (foreground + Math.max(14, lawn.height - lawn.turf_line) + (short ? 4 : wide ? 15 : 8)) * stage.cell;
    const copy = section.querySelector('.copy');
    copy.style.cssText = `top:${copyTop}px;left:${margin}px;width:${available}px;max-width:none;font-size:${typeScale().body}px;transform:none;text-align:center`;
    const install = section.querySelector('.install');
    install.style.cssText = `top:${copyTop + copy.offsetHeight + 16}px;left:${margin}px;right:${margin}px;gap:24px`;
    const code = install.querySelector('code');
    code.style.maxWidth = 'none';
    code.style.overflowWrap = 'anywhere';
    const note = section.querySelector('.end-note');
    note.style.cssText = `top:${install.offsetTop + install.offsetHeight + (short ? 10 : wide ? 20 : 14)}px;left:${margin}px;right:${margin}px;margin:0`;
    const links = section.querySelector('.end-links');
    links.style.cssText = `top:${note.offsetTop + note.offsetHeight + 12}px;left:${margin}px;right:${margin}px`;
    document.body.style.setProperty('--concert-ground', `${ground * stage.cell}px`);
    const foot = document.querySelector('.origin');
    foot.style.cssText = `background:#0b172c;color:#eef7f4;padding:${short ? 4 : 16}px ${margin}px ${short ? 8 : 24}px;margin:0;line-height:1.7`;
    stage.state.layout = { ground, foreground, wide, margin, install, stageScale };
}

const turf = ['base','variant-b','variant-c'];

function drawSky(stage, ground) {
    // Fixed sky marks; their positions never depend on the scroll clock.
    const colors = ['#8db2d2', '#c4a85d', '#6098c5'];
    for (let index = 0; index < 18; index++) {
        const x = Math.round(stage.width * ((index * .173 + .06) % 1));
        const y = Math.round(12 + (ground - 24) * ((index * .271) % 1));
        rectangle(stage.world, x, y, 1 + index % 2, 1 + index % 2, colors[index % colors.length]);
    }
    rectangle(stage.world, 0, ground, stage.width, stage.height - ground, '#0b172c');
    picture(stage, stage.world, 'far-park', stage.desktop ? 140 : 0, ground, 'base', 0, 1, true);
    // The unlit part of the lawn continues under the stage, meeting the
    // distant trees a few cells above the deck and the audience below.
    const tile = stage.art.manifest['lawn-low'];
    const band = svg('g', { opacity: .23 }, stage.world);
    for (let x = 0, i = 0; x < stage.width; x += tile.width, i++) {
        picture(stage, band, 'lawn-low', x, ground-3, turf[i%3], 0, 1, [0, tile.turf_line]);
    }
}

// On a narrow screen there is more distance between the stage and the
// listener. Repeat the turf alone so there is still just one horizon.
function field(stage, { wide, ground, foreground }) {
    if (wide) return null;
    const canvas = document.createElement('canvas');
    canvas.width = Math.ceil(stage.width);
    canvas.height = Math.floor(foreground-ground-10);
    const pen = canvas.getContext('2d');
    pen.fillStyle = '#0b172c';
    pen.fillRect(0, 0, canvas.width, canvas.height);
    const tiles = turf.map(layer => stage.art.bitmap(stage.art.url('lawn', layer, true)));
    for (let y = 0, i = 0; y < canvas.height; y += 32, i++) {
        pen.globalAlpha = .23 + .12*y/canvas.height;
        for (let x = -(i*91 % tiles[0].width), j = i; x < canvas.width; x += tiles[0].width, j++) {
            pen.drawImage(tiles[j%3], 0, 14, tiles[0].width, 32, x, y, tiles[0].width, 32);
        }
    }
    return canvas;
}

function seats(stage, { wide }) {
    const petX = wide ? Math.round(Math.min(100, stage.width * .12)) : Math.round((stage.width - 270) / 2 + 50);
    const personLeft = petX + (wide ? 60 : 59);
    return { petX, personLeft };
}

function centerStage(stage, { wide, stageScale }) {
    return Math.round(wide ? Math.min(stage.width * .71, stage.width - 228 * stageScale) : stage.width * .5);
}

function buildStage(stage, layout) {
    const { ground, foreground, wide, stageScale } = layout;
    const center = centerStage(stage, layout);
    const left = center - stage.art.manifest.stage.anchor[0];
    const top = ground - stage.art.manifest.stage.anchor[1];
    const lampGroups = Array.from({ length: 4 }, () => []);
    const scenery = svg('g', { 'data-install-stage': '', transform: `translate(${center} ${ground}) scale(${stageScale}) translate(${-center} ${-ground})` }, stage.world);
    picture(stage, scenery, 'stage', center, ground, 'dark', 0, 1, true);
    const back = picture(stage, scenery, 'stage', center, ground, 'lit-back', 0, 1, true);
    lampGroups[0].push(back);
    for (let lamp = 1; lamp <= 4; lamp++) {
        picture(stage, scenery, 'stage', center, ground, `lamp-${lamp}-off`, 0, 1, true);
        for (const layer of [`beam-${lamp}`, `lamp-${lamp}-on`, `floor-${lamp}`]) {
            const node = picture(stage, scenery, 'stage', center, ground, layer, 0, 1, true);
            if (layer.startsWith('beam') || layer.startsWith('floor')) {
                node.dataset.sway = layer.startsWith('beam') ? 'beam' : 'floor';
                node.dataset.homeX = node.getAttribute('x');
            }
            lampGroups[lamp - 1].push(node);
        }
    }
    const flashes = stage.art.manifest.stage.beam_centres.map(centerX =>
        rectangle(scenery, left + centerX - 2, top + 44, 6, 3, '#fff4ce'));
    const hit = rectangle(scenery, left, top, 424, 180, 'transparent');
    hit.dataset.touch = 'stage';
    hit.addEventListener('pointerdown', event => {
        if (stage.reduced) return;
        const x = (event.clientX - stage.root.getBoundingClientRect().left) / stage.cell;
        const localX = (x - center) / stageScale + center - left;
        const centers = stage.art.manifest.stage.beam_centres;
        stage.state.flashLamp = centers.reduce((best, centerX, index) =>
            Math.abs(centerX - localX) < Math.abs(centers[best] - localX) ? index : best, 0);
        stage.state.flashAt = stage.elapsed;
    });
    const band = [];
    for (const [id, lamp] of [['band-guitar', 1], ['band-singer', 2], ['band-drummer', 3]]) {
        const anchor = stage.art.manifest[id].anchor;
        const x = center + (stage.art.manifest.stage.beam_centres[lamp] - 212 - anchor[0]) * stageScale;
        band.push({ x, y: ground - (16 + anchor[1]) * stageScale, frame: 0, scale: stageScale,
            poses: [0,1,2].map(frame => stage.art.wholeFrame(id, frame, true)) });
    }
    const lawn = wide ? 'lawn-low' : 'lawn-low-p';
    for (let x = 0, i = 0; x < stage.width; x += stage.art.manifest[lawn].width, i++) {
        picture(stage, stage.world, lawn, x, foreground, turf[i%3], 0, 1, [0, 8]);
    }
    const person = wide ? 'person-back' : 'person-back-p';
    // The sit drawings occupy x=48..149. Reserve the full frame on desktop.
    const { petX, personLeft } = seats(stage, layout);
    const scale = wide ? stageScale : 1;
    const listener = { x: personLeft, y: foreground + 4 - stage.art.manifest[person].anchor[1] * scale,
        frame: 0, scale, poses: [0,1].map(frame => stage.art.wholeFrame(person, frame, true)),
        lights: [1,2,3,4].map(i => stage.art.bitmap(stage.art.url(person, 'light-'+i, true))) };
    return { lampGroups, flashes, band, listener, petX, ground, foreground };
}

export function build(stage) {
    stage.world.replaceChildren();
    drawSky(stage, stage.state.layout.ground);
    stage.state.field = field(stage, stage.state.layout);
    Object.assign(stage.state, buildStage(stage, stage.state.layout));
}

export function step(stage, time, scroll, pointer) {
    const state = stage.state;
    const unit = Math.round(stage.cell * stage.pixelRatio);
    const arrival = state.feedAt == null ? 0 : time - state.feedAt;
    const sample = stage.reduced ? pose('look', 2) :
        act(stage, arrival >= 1215 ? pointer : { moving: true }, state.petX, state.foreground, unit, state, () => pose('seated'), true);
    state.actor = { ...sample, x: state.petX, floor: state.foreground, unit };
    const lightTime = arrival - 160;
    const lit = stage.reduced ? 4 : clamp(Math.ceil(lightTime / 185), 0, 4);
    const beat = stage.tick % 12;
    state.listener.frame = stage.reduced || beat < 7 ? 0 : 1;
    // The artist registered the reflected light to the first seated pose.
    state.listener.glow = stage.reduced || lit < 4 || beat >= 7 ? 0 : Math.sin(beat*Math.PI/6);
    const serial = Number(stage.element.dataset.copySerial || 0);
    if (serial !== state.copySerial) {
        state.copySerial = serial;
        state.copyAt = time;
    }
    stage.element.dataset.lamps = lit;
    for (let index = 0; index < 4; index++) {
        const sinceCopy = time - (state.copyAt ?? -10000) - index * 170;
        const copyPulse = serial > 0 && sinceCopy >= 0 && sinceCopy < 140;
        const touched = state.flashLamp === index && time - state.flashAt < 180;
        setAttribute(state.flashes[index], 'opacity', !stage.reduced && (copyPulse || touched) ? 1 : 0);
        const power = stage.reduced ? 1 : clamp((lightTime - 185 * index) / 500, 0, 1);
        const sway = stage.reduced ? 0 : Math.round(Math.sin(stage.tick * Math.PI / 23 + index) * 3);
        const wave = Math.cos((stage.tick - index*6)*Math.PI/12);
        for (const node of state.lampGroups[index]) {
            setAttribute(node, 'opacity', node.dataset.sway && !stage.reduced ? power*(.82 + .18*wave) : power);
            if (node.dataset.sway) {
                setAttribute(node, 'x', Number(node.dataset.homeX) + (node.dataset.sway === 'beam' ? sway : 2*sway));
            }
        }
    }
    for (const [i,node] of state.band.entries()) {
        const beat = stage.reduced || lit < 4 ? 0 : [0,1,2,1][(Math.floor(stage.tick / 2) + i * 2) % 4];
        node.frame = beat;
    }
}

export function draw(stage, pen) {
    renderWorld(stage, pen);
    const unit = stage.cell * stage.pixelRatio;
    const lawn = stage.state.field;
    if (lawn) pen.drawImage(lawn, 0, Math.round((stage.state.ground+2)*unit), lawn.width*unit, lawn.height*unit);
    for (const { poses, frame, x, y, scale: factor, glow, lights } of [...stage.state.band, stage.state.listener]) {
        const picture = poses[frame];
        const scale = unit * factor;
        const left = Math.round(x*unit), top = Math.round(y*unit);
        const width = Math.round(picture.width * scale), height = Math.round(picture.height * scale);
        pen.drawImage(picture, left, top, width, height);
        if (glow > 0) {
            pen.save();
            pen.globalAlpha = glow;
            pen.drawImage(lights[Math.floor(stage.tick/12)%4], left, top, width, height);
            pen.restore();
        }
    }
}
