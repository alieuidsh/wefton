import { headings, typeScale } from '../type.js';
import { free } from '../wefty.js';
import { caseGeometry, parkPictures, prepareTin } from '../tin.js';
import { buildDelivery, stepDelivery } from '../delivery.js';

export { draw } from '../tin.js';
export { thread, foreground } from '../delivery.js';
export const animals = free;
export const pictures = parkPictures;
export const prepare = stage => prepareTin(stage, ['house', 'house-p']);

export function measure(stage) {
    const { phone, caption } = typeScale();
    const dpr = stage.pixelRatio;
    const id = phone ? 'house-p' : 'house';
    const box = stage.art.tin.cases[id];
    const width = stage.root.clientWidth;
    // Use the one-line title on both layouts. Reserve the edge of the
    // lawn and the seated person's margin before choosing a whole cell.
    const copy = stage.element.querySelector('.copy');
    const y = headings(stage, 'desktop', phone ? 18 : 26) + (phone ? 10 : 12);
    Object.assign(copy.style, { top: y+'px', fontSize: typeScale().body+'px' });
    const above = y + copy.offsetHeight + (phone ? 12 : 14);
    const available = innerHeight - above - (phone ? 18 : 24);
    const scale = Math.max(2, Math.ceil(1.46*dpr), Math.floor(dpr * Math.min(
        width / (phone ? 186 : 396), available / box.height)));
    const cell = scale / dpr;
    const left = (width*dpr - (box.width-10)*scale) / 2;
    const top = (above + Math.max(0, available - box.height*cell) / 2) * dpr;
    const g = stage.state.geometry = caseGeometry(stage, id, scale, left, top);
    const lawn = g.top / dpr + box.height*cell;
    stage.element.style.setProperty('--turf', lawn + 'px');
    stage.element.querySelectorAll('.caption').forEach((label, i) => {
        const room = g.rooms[i];
        const x = phone ? 48 : room.x + 7*room.dir;
        const y = room.y - (phone ? 77 : 74);
        Object.assign(label.style, {
            left: (g.left/dpr + x*cell) + 'px', top: (g.top/dpr + y*cell) + 'px',
            width: (phone ? 77 : 97)*cell + 'px', fontSize: Math.min(caption, Math.max(13,Math.floor(cell*7.8)))+'px',
            lineHeight: phone ? '1.15' : '1.25', letterSpacing: phone ? '-.25px' : 'normal'
        });
    });
}

// A failed review goes straight back to the workshop. Archive every
// third reply, after it has passed review.
function review(cycle) {
    const path = [0,1,2];
    if (cycle % 2 === 0) path.push(1,2);
    if (cycle % 3 === 2) path.push(3);
    return [...path,0];
}

export function build(stage) {
    buildDelivery(stage, review);
}

export function step(stage, time, scroll, pointer) {
    stepDelivery(stage, pointer);
}
