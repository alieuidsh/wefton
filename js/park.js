// The same unlit Greenwich stage, skyline, star chart and turf at both
// ends of the duct. All coordinates are world cells, including on a pan.
const stageWidth = width => Math.min(272, Math.floor(width * .56));
const stageHeight = width => Math.round(width * 156 / 272);
export const parkStageHeight = width => stageHeight(stageWidth(width));

export function parkPictures(stage) {
    const stars = stage.art.scenes['1'].desktop.stars;
    return ['far-park', 'trees-near', 'stage-dark', 'lawn', ...stars.map(([, , size, theme]) =>
        ({ id: 'star-' + Math.min(5, size - 1), theme }))];
}

function hillHeight(g, x) {
    const f = Math.max(0, Math.min(1, (x/g.width-.055)/.375));
    return Math.round(g.hill * f*f*(3-2*f));
}

export function park(stage, pen, g, camera = 0) {
    const { art } = stage;
    const image = (id, layer = 'base', theme) => art.bitmap(art.url(id, layer, true, theme));
    const { width, floor, text, deck } = g;
    const horizon = floor - 45 - (g.hill || 0);
    pen.fillStyle = '#12233f';
    pen.fillRect(0, 0, Math.ceil(width), floor);
    const w = Math.min(stageWidth(width), Math.floor((horizon - text - 6) * 272 / 156));
    const h = stageHeight(w);
    const left = deck - camera - Math.floor(w/2), top = horizon - h + 7;
    const chart = art.scenes['1'].desktop;
    const drift = Math.round((g.cameraEnd - camera) / 6);
    for (const [u,v,size,theme] of chart.stars) {
        const x = Math.round(u * width / chart.width) + drift;
        const y = Math.round(text + v / 168 * (horizon - text));
        const star = image('star-' + Math.min(5, size-1), 'base', theme);
        // A tall phone can show a strip of the chart above the title too.
        if (g.sky && x >= 0 && x < width && v + size < g.sky) {
            pen.drawImage(star, 0, 0, size, size, x, v, size, size);
        }
        if (y < horizon - 32) pen.drawImage(star, 0, 0, size, size, x, y, size, size);
    }
    const skyline = floor - 45;
    const far = image('far-park'), trees = image('trees-near');
    for (let x = drift - far.width; x < width; x += far.width) pen.drawImage(far, x, skyline - far.height + 6);
    pen.drawImage(trees, Math.round(width) - trees.width + 2*drift, skyline - trees.height + 6);
    pen.drawImage(image('stage-dark'), left, top, w, h);
    pen.fillStyle = '#0b172c';
    pen.fillRect(0, floor, Math.ceil(width), Math.ceil(g.height - floor));
    const layers = ['base','variant-b','variant-c'];
    const tiles = layers.map(layer => image('lawn', layer));
    const size = tiles[0].width;
    for (let i = Math.floor(camera/size); i*size-camera < width; i++) {
        const left = i*size-camera;
        const tile = tiles[i%3];
        if (!g.hill) {
            pen.drawImage(tile, left, floor - 50);
            continue;
        }
        // The stage stands on a rise beyond the reel. Extend only the
        // middle turf band so the grass and roots keep their own scale.
        for (let u=0; u<size; u++) {
            const x = left+u;
            const rise = hillHeight(g, x);
            const top = floor-50-rise;
            pen.drawImage(tile, u, 0, 1, 50, x, top, 1, 50);
            for (let v=0; v<rise; v+=32) {
                const height = Math.min(32, rise-v);
                pen.drawImage(tile, u, 18, 1, height, x, top+50+v, 1, height);
            }
            pen.drawImage(tile, u, 50, 1, 46, x, floor, 1, 46);
        }
    }
    return tiles;
}

export const groundPictures = ['root-1', 'stone-4', 'root-2', 'stone-1',
    'fossil-shell', 'stone-6', 'root-3', 'lost-coin'];

export function groundDetails(stage, pen, width, height, top, camera = 0) {
    const { art } = stage;
    const { floor, cameraEnd = 0 } = stage.state.geometry;
    if (stage.element.dataset.screen === '3') {
        // Space the two finds across each resting view, in world coordinates.
        for (const bank of [0, cameraEnd]) {
            for (const [name, left, depth] of buried[3]) {
                const image = art.bitmap(findUrl(stage, name));
                const y = Math.round(top + (height - top - image.height) * depth);
                if (y >= top && y + image.height < height) pen.drawImage(image, bank + left - camera, y);
            }
        }
        return;
    }
    // Omit a tile that would straddle either resting view. Test in world
    // coordinates so no stone appears or disappears as the bank moves.
    const edges = [0, width, cameraEnd, cameraEnd + width];
    const first = Math.floor(camera / 76) - 1;
    const last = Math.ceil((camera + width) / 76);
    for (let row = 0; top + row * 66 < height; row++) {
        for (let col = first; col < last; col++) {
            const index = (col + 3 * row + 8) % groundPictures.length;
            const id = index === 7 && row !== 1 ? 'stone-1' : groundPictures[index];
            const image = art.bitmap(art.url(id, 'base', stage.dark));
            const x = col * 76 + (col * 19 + row * 29 + 76) % 41 - camera;
            const y = top + row * 66 + (col * 7 + index * 11 + 27) % 27;
            if (y + image.height >= height ||
                edges.some(edge => x + camera < edge && edge < x + camera + image.width)) continue;
            if (id === 'lost-coin') pen.globalAlpha = .43;
            pen.drawImage(image, x, y);
            pen.globalAlpha = 1;
        }
    }
    for (const [name, left, depth] of buried[stage.element.dataset.screen]) {
        const image = art.bitmap(findUrl(stage, name));
        const x = left - camera;
        const y = Math.min(floor + depth, height - image.height - 4);
        if (y >= top || name === 'beetle-root' && y >= floor) pen.drawImage(image, x, y);
    }
}

// Offsets from the local floor, in the same world cells as the turf.
// Keep the two finds at the far end of the pan beside the receiving crew.
const buried = {
    2: [['teapot', 110, 97]],
    3: [['key', 33, .25], ['snail-shell', 204, .72]],
    4: [['beetle-root', 117, 12], ['mole', 61, 84]]
};

const findUrl = (stage, name) =>
    stage.art.prefix + 'art/buried-' + name + '.base.' + (stage.dark ? 'night' : 'morning') + '.png';

export function prepareGround(stage) {
    return stage.art.preload(buried[stage.element.dataset.screen].map(([name]) => findUrl(stage, name)));
}
