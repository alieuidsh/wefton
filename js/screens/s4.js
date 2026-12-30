import { cord, curve } from '../line.js';
import { chapterWords } from '../type.js';
import { loadScreenPictures } from '../art.js';
import { drawImage } from '../scene.js';
import { prepareGround, groundDetails, groundPictures } from '../park.js';
import { caseGeometry, caseLayer, paintCrew, prepareTin, strip, watching } from '../tin.js';

const artBase = new URL('../../art/packed/', import.meta.url);
// Six breathing phases by four gestures. These are complete
// drawings, including the wrist, the ankle and the cable between them.
const resting = stage => `person-rest-poses.${stage.dark?'night':'morning'}`;
const wholePeople = new Map();

export async function prepare(stage) {
    const name = resting(stage);
    const [, pictures] = await Promise.all([prepareTin(stage, ['hero']), loadScreenPictures(artBase, [name + '.webp']), prepareGround(stage)]);
    const sheet = pictures.get(name + '.webp');
    if (sheet.naturalWidth !== 4*480 || sheet.naturalHeight !== 6*182) throw Error('Invalid resting poses');
    wholePeople.set(name, sheet);
}

export function pictures() { return ['lawn', 'person-socket', ...groundPictures]; }

function groundPicture(stage, g) {
    const canvas = document.createElement('canvas');
    canvas.width = Math.ceil(stage.width);
    canvas.height = Math.ceil(stage.height);
    const pen = canvas.getContext('2d');
    pen.fillStyle = stage.dark ? '#0b172c' : '#c3d8d5';
    pen.fillRect(0, g.floor, canvas.width, canvas.height - g.floor);
    const { width, height } = stage.art.manifest.lawn;
    for (let x = 0; x < canvas.width; x += width) {
        const image = stage.art.bitmap(stage.art.url('lawn', ['base','variant-b','variant-c'][x/width%3], stage.dark));
        pen.drawImage(image, 0, 0, width, 18, x, g.grass, width, 18);
        for (let y = g.grass + 18; y < g.floor; y += 32) {
            const rows = Math.min(32, g.floor - y);
            pen.drawImage(image, 0, 18, width, rows, x, y, width, rows);
        }
        pen.drawImage(image, 0, 50, width, height - 50, x, g.floor, width, height - 50);
    }
    if (innerWidth < 700) groundDetails(stage, pen, canvas.width, canvas.height, g.floor + 42);
    return canvas;
}

export function measure(stage) {
    const words = chapterWords(stage).bottom;
    const wide = innerWidth >= 700;
    const width = stage.root.clientWidth;
    const dpr = stage.pixelRatio, cell = stage.cell;
    const { width: columns, height: rows } = stage.art.tin.cases.hero;
    const personWidth = Math.min(width * (wide ? .67 : .76), innerHeight * 1.12);
    const space = innerHeight - words - personWidth*.20 - (wide ? 102 : 100);
    const scale = Math.max(1, Math.floor(dpr * Math.min(width * (wide ? .64 : .91) / columns, space / rows)));
    const gap = Math.max(0, space - rows*scale/dpr);
    const top = words + (wide ? 26 + gap*.33 : 14);
    const g = caseGeometry(stage, 'hero', scale, (width*dpr - (columns-10)*scale)/2, top*dpr);
    const bottom = (g.top + rows*scale)/dpr;
    const personScale = personWidth / (480*cell);
    const personX = (stage.width - 480*personScale)/2;
    const personY = (bottom + (wide ? 4 : gap*.18)) / cell - 81*personScale;
    const floor = Math.ceil(personY + 186*personScale + 4);
    Object.assign(g, { floor, grass: Math.round((bottom - 12*scale/dpr)/cell), personX, personY, personScale });
    stage.state.geometry = g;
}

export function build(stage) {
    stage.state.ground = groundPicture(stage, stage.state.geometry);
}

export function step(stage, time, scroll, pointer) {
    const state = stage.state;
    const phase = stage.tick % 31;
    state.lift = stage.reduced ? 0 : Math.round(2.5 * (1 - Math.cos(stage.tick / 24 * Math.PI * 2)));
    state.twitch = stage.reduced ? 0 : Math.max(0, Math.min(3, phase - 17, 27 - phase));
    state.lamp = stage.reduced || time % 1300 < 920;
    state.glance ??= [0,0];
    state.crew = state.geometry.rooms.map((room,i) => {
        // Complete the four idle poses, then dip and recover in one-cell
        // steps. A pointer can extend the dip without changing its order.
        const idle = stage.art.tin.sprites[room.role + '-idle'].reduce((sum, f) => sum + f.ticks, 0);
        const t = (stage.tick + 9*i) % (idle + 8);
        const near = watching(stage, room, pointer);
        if (stage.reduced) state.glance[i] = 0;
        else if (stage.advancing) {
            const dip = near || (t >= idle && t < idle + 5);
            state.glance[i] = Math.max(0, Math.min(4, state.glance[i] + (dip ? 1 : -1)));
        }
        const level = state.glance[i];
        if (level > 1) return strip(stage, room, 'look', near && level === 4 ? Math.floor(stage.tick/4) : level - 2);
        return strip(stage, room, 'idle', level || t >= idle ? 0 : t);
    });
}

function port(pen, [x, y]) {
    for (const [radius, color] of [[7,'#071426'],[6,'#6689aa'],[5,'#203c60'],[4,'#071426']]) {
        pen.fillStyle = color;
        for (let row = -radius; row <= radius; row++) {
            const r = Math.round(Math.sqrt(radius*radius - row*row));
            pen.fillRect(x-r, y+row, 2*r+1, 1);
        }
    }
}

export function draw(stage, pen) {
    const s = stage.state, g = s.geometry;
    const unit = Math.round(stage.cell * stage.pixelRatio);
    pen.save();
    pen.setTransform(unit, 0, 0, unit, 0, 0);
    pen.drawImage(s.ground, 0, 0);
    caseLayer(stage, pen, 'back');
    caseLayer(stage, pen, 'rooms');
    paintCrew(stage, pen);
    caseLayer(stage, pen, 'front');

    // Both leads leave the lower bezel. The person drawing includes the
    // entire middle length, from the boot to the plug below the fingers.
    const { personX: x, personY: y, personScale: k } = g;
    const [leftPort, rightPort] = g.rooms.map(room => [
        Math.round((g.left + room.x*g.scale)/unit), Math.round((g.top + 98*g.scale)/unit)]);
    const foot = [x + 3*k, y + 136*k];
    const hand = [x + 479*k, y + 166*k];
    const socketX = hand[0] - 2*k, socketY = hand[1] - 8*k;
    const tail = [socketX + 33*k, socketY + 32*k];
    s.plugs = { foot, hand, leftPort, rightPort, tail };
    port(pen, leftPort);
    port(pen, rightPort);
    for (const [a,b,side] of [[leftPort,foot,-1], [rightPort,tail,1]]) {
        const outside = b[0] + side*16*k;
        const low = (a[1] + b[1]) / 2;
        const span = [(outside + a[0])/2, low];
        const bend = [outside, (low + b[1])/2];
        cord(pen, [...curve(a, [a[0], low], span), ...curve(span, [outside, low], bend),
            ...curve(bend, [outside, b[1]], b)]);
    }
    const person = stage.poster ? stage.art.bitmap(stage.art.prefix + 'art/' + resting(stage)) :
        wholePeople.get(resting(stage));
    drawImage(pen, person, s.twitch*480, s.lift*182, 480, 182, x, y, 480*k, 182*k);
    const socket = stage.art.manifest['person-socket'];
    for (const layer of ['box', s.lamp ? 'lamp-on' : 'lamp-off']) {
        const bitmap = stage.art.bitmap(stage.art.url('person-socket', layer, stage.dark));
        drawImage(pen, bitmap, 0, 0, socket.width, socket.height, socketX, socketY, socket.width*k, socket.height*k);
    }
    pen.restore();
}
