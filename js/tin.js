// All the case layers, feet and grips share a single device-pixel origin.
// Only the courier uses a finer grid, with its own native mouth registration.
import { drawImage, picture, renderWorld, setAttribute } from './scene.js';

const url = (stage, name) => stage.art.prefix + 'art/tin/' + name + '.png';
const layer = (stage, id, part) => url(stage, id + '.' + part + (stage.dark ? '.night' : '.morning'));

export function prepareTin(stage, ids) {
    const { cases, sprites } = stage.art.tin;
    const roles = Object.keys(cases[ids[0]].stops);
    const names = Object.keys(sprites).filter(name => roles.includes(name.split('-')[0]));
    return stage.art.preload([
        ...[...names, 'tip', 'answer'].map(name => url(stage, name)),
        ...ids.flatMap(id => [...cases[id].layers, ...(cases[id].lift ? ['lift'] : [])]
            .map(part => layer(stage, id, part)))
    ]);
}

export function parkPictures(stage) {
    return ['far-park', 'trees-near', 'lawn-low', { id: 'person-back', layer: 'base' },
        ...['phone', 'desktop'].flatMap(key => stage.art.scenes['1'][key].stars.map(([, , size, theme]) =>
            ({ id: 'star-' + Math.min(5, size - 1), theme })))];
}

export function park(stage) {
    const { world, width, art } = stage;
    const g = stage.state.geometry;
    const pixel = stage.cell * stage.pixelRatio;
    const lawn = (g.top + g.height * g.scale) / pixel;
    stage.cacheScenery = true;
    stage.staticVersion = (stage.staticVersion || 0) + 1;
    world.replaceChildren();
    setAttribute(world, 'viewBox', `0 0 ${width} ${stage.height}`);
    if (stage.dark) {
        const key = stage.desktop ? 'desktop' : 'phone';
        for (const [x, y, size, theme] of art.scenes['1'][key].stars) {
            const left = x + (width - art.scenes['1'][key].width) / 2;
            if (y * stage.cell < 72 || y > lawn - 50 || Math.abs(left - width/2) * stage.cell < Math.min(410, innerWidth * .44)) continue;
            picture(stage, world, 'star-' + Math.min(5, size - 1), left, y, 'base', 0, 1, false, theme);
        }
    }
    picture(stage, world, 'far-park', 0, lawn - 16);
    picture(stage, world, 'trees-near', width - 400, lawn - 14);
    for (let x = 0, i = 0; x < width; x += art.manifest['lawn-low'].width, i++) {
        picture(stage, world, 'lawn-low', x, lawn, ['base','variant-b','variant-c'][i%3]);
    }
}

export function caseGeometry(stage, id, scale, left, top) {
    const box = stage.art.tin.cases[id];
    const unit = Math.max(1, Math.floor(scale / 2));
    const crewScale = scale === 3 ? 2 : scale;
    left = Math.round(left);
    top = Math.round(top);
    const native = (x, y) => [Math.round((left + (x + .5) * scale) / unit),
        Math.round((top + y * scale) / unit)];
    const rooms = Object.entries(box.stops).map(([role, [x,y,dir]]) => {
        const point = ([u,v]) => [
            Math.round((left + (x + .5)*scale + dir*(u - 20)*crewScale) / unit),
            Math.round((top + y*scale + (v - 46.5)*crewScale) / unit)
        ];
        const hand = point(stage.art.tin.sprites[role + '-hold'][0].hand);
        const floor = native(x,y)[1] - 1;
        return { role, x, y, dir, point, hand, floor, mark: hand[0] + dir * 68 };
    });
    const deck = box.lift && native(box.lift.x + box.lift.width/2, 0)[0];
    return { ...box, id, left, top, scale, unit, crewScale, rooms, deck };
}

function atCase(stage, pen, draw) {
    const { left, top, scale } = stage.state.geometry;
    pen.save();
    pen.setTransform(scale, 0, 0, scale, left, top);
    draw();
    pen.restore();
}

export function caseLayer(stage, pen, part) {
    const { id, lift } = stage.state.geometry;
    if (part === 'lift' && !lift) return;
    atCase(stage, pen, () => {
        const image = stage.art.bitmap(layer(stage, id, part));
        if (part === 'lift') pen.drawImage(image, lift.x, stage.state.deckY);
        else pen.drawImage(image, 0, 0);
    });
}

export function strip(stage, room, action, age = 0, reverse = false) {
    const name = room.role + '-' + action;
    const frames = stage.art.tin.sprites[name];
    const length = frames.reduce((sum, f) => sum + f.ticks, 0);
    let tick = age % length;
    if (reverse) tick = length - 1 - tick;
    const frame = frames.findIndex(f => (tick -= f.ticks) < 0);
    const data = frames[frame];
    return { name, frame, ...data, hand: room.point(data.hand),
        exit: data.exit && room.point(data.exit), support: data.support && room.point(data.support) };
}

export function watching(stage, room, pointer) {
    if (!pointer.until || stage.reduced) return false;
    const { left, top, scale } = stage.state.geometry;
    const b = stage.root.getBoundingClientRect();
    const x = ((pointer.x - b.left) * stage.pixelRatio - left) / scale;
    const y = ((pointer.y - b.top) * stage.pixelRatio - top) / scale;
    return Math.hypot(x - room.x, y - room.y + 25) < 30;
}

export function paintCrew(stage, pen) {
    atCase(stage, pen, () => {
        stage.state.geometry.rooms.forEach(({x,y,dir}, i) => {
            const { name, frame } = stage.state.crew[i];
            pen.save();
            const { left, top, scale, crewScale } = stage.state.geometry;
            const origin = Math.round(left + (x + .5)*scale - dir*crewScale/2);
            pen.setTransform(dir * crewScale, 0, 0, crewScale, origin, top + y*scale);
            pen.drawImage(stage.art.bitmap(url(stage, name)), 48*frame, 0, 48, 48, -20, -47, 48, 48);
            pen.restore();
        });
    });
}

export function endPiece(stage, pen, name, [x,y], visible = 1) {
    const { width, height, anchor } = stage.art.tin.ends[name];
    const { unit, crewScale: scale } = stage.state.geometry;
    const rows = Math.round(height * visible);
    if (rows <= 0) return;
    pen.drawImage(stage.art.bitmap(url(stage, name)), 0, 0, width, rows,
        x * unit - anchor[0] * scale, y * unit - anchor[1] * scale, width * scale, rows * scale);
}

export function draw(stage, pen) {
    renderWorld(stage, pen);
    // Size the seated figure in device pixels. Rounding the SVG scale
    // separately from its anchor can lift him off the lawn on a short view.
    const g = stage.state.geometry;
    if (!g.id.endsWith('-p')) {
        const { width, height, anchor } = stage.art.manifest['person-back'];
        const size = Math.min(g.left / 221, g.scale / 4);
        const lawn = g.top + g.height*g.scale;
        const image = stage.art.bitmap(stage.art.url('person-back','base',stage.dark));
        const breath = stage.reduced ? 0 : Math.floor(stage.tick / 10) % 2;
        drawImage(pen, image, breath*width, 0, width, height, g.left/2 - anchor[0]*size,
            lawn - anchor[1]*size, width*size, height*size);
    }
    caseLayer(stage, pen, 'back');
    caseLayer(stage, pen, 'rooms');
}
