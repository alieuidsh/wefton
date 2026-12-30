// The grip and the drawing always come from the same frame of the same strip.
import { localJson } from './art.js';

export async function prepareCrew(stage, action) {
    const crew = {};
    await Promise.all(['a', 'b'].map(async man => {
        const base = stage.art.prefix + 'art/packed/';
        const data = await localJson(base + 'haul-' + man + '-' + action + '.json');
        const url = base + data.themes[stage.dark ? 'night' : 'morning'];
        await stage.art.decode(url);
        const image = stage.art.bitmap(url);
        if (data.frames.length > 100 || data.width > 100 || data.height > 100 ||
            image.naturalWidth !== data.width * data.frames.length || image.naturalHeight !== data.height) {
            throw Error('Invalid cable crew strip');
        }
        crew[man] = { data, image, masks: new Map() };
    }));
    stage.state.crewArt = crew;
}

export function worker(strip, pose, tick, left, floor) {
    const { data } = strip;
    const clip = data.clips[pose];
    let t = clip.loop ? tick % clip.ticks : Math.min(clip.ticks - 1, tick);
    let i = clip.start;
    while (i < clip.start + clip.count - 1 && t >= data.frames[i].ticks) t -= data.frames[i++].ticks;
    const frame = data.frames[i];
    const x = left + frame.offset[0], y = floor - data.anchor[1] + frame.offset[1];
    const grips = Object.values(frame.hands).filter(h => h.contact)
        .map(({point: [u,v]}) => [x + u, y + v]).sort((a,b) => a[0] - b[0]);
    return { strip, frame, x, y, grips };
}

export function paintWorker(pen, { strip, frame, x, y }) {
    const { width, height } = strip.data;
    pen.drawImage(strip.image, frame.index*width, 0, width, height, x, y, width, height);
}

// Build holes in the cable's clip, never in a pose. Keep the artist's warm
// finger pixels in front of the line as an open hand comes in to take it.
function fingers({ strip, frame }) {
    if (strip.masks.has(frame.index)) return strip.masks.get(frame.index);
    const canvas = document.createElement('canvas');
    canvas.width = strip.data.width;
    canvas.height = strip.data.height;
    const p = canvas.getContext('2d');
    paintWorker(p, { strip, frame, x: 0, y: 0 });
    const rgba = p.getImageData(0, 0, canvas.width, canvas.height).data;
    const mask = new Path2D();
    for (let y = 0; y < canvas.height; y++) for (let x = 0; x < canvas.width; x++) {
        const k = (y * canvas.width + x) * 4;
        if (rgba[k] < 60 || rgba[k] <= 1.15 * rgba[k+2] || !rgba[k+3]) continue;
        if (Object.values(frame.hands).some(({point:[u,v]}) => Math.abs(x-u)<=6 && Math.abs(y-v)<=6))
            mask.rect(x, y, 1, 1);
    }
    strip.masks.set(frame.index, mask);
    return mask;
}

export function behindFingers(pen, ...people) {
    const clip = new Path2D();
    clip.rect(0, 0, pen.canvas.width, pen.canvas.height);
    for (const person of people) {
        clip.addPath(fingers(person), new DOMMatrix().translate(person.x, person.y));
    }
    pen.clip(clip, 'evenodd');
}
