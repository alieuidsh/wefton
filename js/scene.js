import { painter, placement } from './wefty.js';

const namespace = 'http://www.w3.org/2000/svg';

export function setAttribute(node, name, value) {
    if (node.getAttribute(name) !== String(value)) node.setAttribute(name, value);
}

export function svg(tag, attributes = {}, parent) {
    const node = document.createElementNS(namespace, tag);
    for (const [name, value] of Object.entries(attributes)) setAttribute(node, name, value);
    parent?.append(node);
    return node;
}

export function rectangle(parent, x, y, width, height, fill) {
    return svg('rect', { x, y, width, height, fill }, parent);
}

export function picture(stage, parent, id, x, y, layer = 'base', frame = 0, scale = 1, anchor = true, theme) {
    const entry = stage.art.manifest[id];
    if (!entry) return null;
    const [anchorX, anchorY] = Array.isArray(anchor) ? anchor : anchor ? entry.anchor : [0, 0];
    const node = svg('svg', { x: x - anchorX * scale, y: y - anchorY * scale,
        width: entry.width * scale, height: entry.height * scale,
        viewBox: `0 0 ${entry.width} ${entry.height}`, overflow: 'hidden', 'data-art': id }, parent);
    node.dataset.frame = frame;
    // The hidden SVG is a display list. Only the canvas needs the pixels.
    svg('image', { 'data-src': stage.art.url(id, layer, stage.dark || !!parent.closest('.history'), theme),
        x: 0, y: 0, transform: `translate(${-frame * entry.width} 0)`,
        width: entry.width * (entry.framesByLayer?.[layer] || entry.frames),
        height: entry.height, 'image-rendering': 'pixelated' }, node);
    return node;
}

export function setFrame(node, frame = 0) {
    if (!node) return;
    const image = node.querySelector('image');
    const width = Number(node.getAttribute('viewBox').split(' ')[2]);
    if (image) setAttribute(image, 'transform', `translate(${-frame * width} 0)`);
    node.dataset.frame = frame;
}

export function pattern(stage, parent, id, scale = 1, x = 0, y = 0) {
    const world = parent.closest('.world');
    const key = `tile-${world.dataset.world}-${id}-${scale}-${x}-${y}`;
    if (!world.querySelector(`[id="${key}"]`)) {
        const entry = stage.art.manifest[id];
        const definitions = world.querySelector('defs') || svg('defs', {}, world);
        const tile = svg('pattern', { id: key, patternUnits: 'userSpaceOnUse', x, y,
            width: entry.width * scale, height: entry.height * scale }, definitions);
        svg('image', { 'data-src': stage.art.url(id, 'base', stage.dark || !!world.closest('.history')),
            width: entry.width * scale, height: entry.height * scale }, tile);
    }
    return `url(#${key})`;
}

export function createStage(element, art) {
    const root = element.querySelector('.pipe-scene') || element;
    const canvas = document.createElement('canvas');
    canvas.className = 'scene-canvas';
    canvas.setAttribute('aria-hidden', 'true');
    root.prepend(canvas);
    const stage = { element, root, canvas, world: root.querySelector('.world'), art,
        state: {}, tick: 0, elapsed: 0, pixelRatio: devicePixelRatio };
    const observer = new ResizeObserver(entries => {
        const entry = entries[0];
        const deviceBox = entry.devicePixelContentBoxSize?.[0];
        const width = Math.round(entry.contentRect.width * devicePixelRatio);
        const height = Math.round(entry.contentRect.height * devicePixelRatio);
        // A zoom/DPR change can leave the observer's physical box at the old
        // ratio. Admit it only when it describes the same current CSS box.
        stage.deviceWidth = Math.abs(deviceBox?.inlineSize - width) <= 1 ? deviceBox.inlineSize : width;
        stage.deviceHeight = Math.abs(deviceBox?.blockSize - height) <= 1 ? deviceBox.blockSize : height;
    });
    observer.observe(root, { box: 'device-pixel-content-box' });
    return stage;
}

export function resizeStage(stage, options) {
    Object.assign(stage, options);
    stage.pixelRatio = devicePixelRatio;
    stage.width = stage.root.clientWidth / stage.cell;
    stage.height = stage.root.offsetHeight / stage.cell;
    setAttribute(stage.world, 'viewBox', `0 0 ${stage.width} ${stage.height}`);
}

export function renderStage(stage, screen, force = false) {
    const bounds = stage.root.getBoundingClientRect();
    if (!force && (bounds.bottom < 0 || bounds.top > innerHeight)) return;
    const expectedWidth = Math.round(bounds.width * devicePixelRatio);
    const expectedHeight = Math.round(bounds.height * devicePixelRatio);
    const width = Math.abs(stage.deviceWidth - expectedWidth) <= 1 ? stage.deviceWidth : expectedWidth;
    const height = Math.abs(stage.deviceHeight - expectedHeight) <= 1 ? stage.deviceHeight : expectedHeight;
    if (!width || !height || width * height > 32000000) return;
    const canvas = stage.canvas;
    if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
    }
    const pen = canvas.getContext('2d');
    pen.setTransform(1, 0, 0, 1, 0, 0);
    pen.clearRect(0, 0, width, height);
    pen.imageSmoothingEnabled = false;
    screen.draw(stage, pen);
    if (stage.state.actor) {
        const { name, frame, mirrored, x, floor, lift = 0, unit } = stage.state.actor;
        stage.state.paint = placement(stage.art, { ...stage.state.actor, floor: floor - lift });
        screen.thread?.(stage, pen);
        const paint = painter(stage, pen, unit);
        paint(name, frame, mirrored, x, floor - lift);
        screen.foreground?.(stage, pen);
    }
    stage.element.dataset.compositor = 'device-pixel-canvas';
}

function deviceTransform(node, bounds) {
    const matrix = node.getScreenCTM();
    return matrix && [Math.round(matrix.a * devicePixelRatio), Math.round(matrix.b * devicePixelRatio),
        Math.round(matrix.c * devicePixelRatio), Math.round(matrix.d * devicePixelRatio),
        Math.round((matrix.e - bounds.left) * devicePixelRatio),
        Math.round((matrix.f - bounds.top) * devicePixelRatio)];
}

export function drawImage(pen, image, sourceX, sourceY, sourceWidth, sourceHeight, x, y, width, height) {
    const matrix = pen.getTransform();
    if (matrix.a > 0 && matrix.d > 0 && Math.abs(matrix.b) < .00001 && Math.abs(matrix.c) < .00001) {
        const left = Math.round(matrix.a * x + matrix.e);
        const top = Math.round(matrix.d * y + matrix.f);
        const right = Math.round(matrix.a * (x + width) + matrix.e);
        const bottom = Math.round(matrix.d * (y + height) + matrix.f);
        pen.save();
        pen.setTransform(1, 0, 0, 1, 0, 0);
        pen.drawImage(image, sourceX, sourceY, sourceWidth, sourceHeight, left, top, right - left, bottom - top);
        pen.restore();
    } else {
        pen.drawImage(image, sourceX, sourceY, sourceWidth, sourceHeight, x, y, width, height);
    }
}

function shapePath(node) {
    const number = name => Number(node.getAttribute(name) || 0);
    if (node.localName === 'path') return new Path2D(node.getAttribute('d') || '');
    const path = new Path2D();
    if (node.localName === 'rect') path.rect(number('x'), number('y'), number('width'), number('height'));
    else if (node.localName === 'circle') path.arc(number('cx'), number('cy'), number('r'), 0, Math.PI * 2);
    else return null;
    return path;
}

function canvasPattern(stage, pen, reference) {
    const key = reference.match(/#([^)]*)/);
    const tile = key && document.getElementById(key[1]);
    const image = tile?.querySelector('image');
    const bitmap = image && stage.art.bitmap(image.getAttribute('data-src'));
    if (!bitmap) return null;
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(Number(tile.getAttribute('width'))));
    canvas.height = Math.max(1, Math.round(Number(tile.getAttribute('height'))));
    const tilePen = canvas.getContext('2d');
    tilePen.imageSmoothingEnabled = false;
    tilePen.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    const pattern = pen.createPattern(canvas, 'repeat');
    const transform = new DOMMatrix().translate(Number(tile.getAttribute('x') || 0), Number(tile.getAttribute('y') || 0));
    pattern.setTransform(transform);
    return pattern;
}

function paintShape(stage, pen, node, path) {
    const style = getComputedStyle(node);
    const fill = node.getAttribute('fill') || style.fill;
    const stroke = node.getAttribute('stroke') || style.stroke;
    if (fill && fill !== 'none') {
        pen.fillStyle = fill.includes('url(') ? canvasPattern(stage, pen, fill) || 'transparent' : fill;
        pen.fill(path);
    }
    if (!stroke || stroke === 'none') return;
    pen.strokeStyle = stroke.includes('url(') ? canvasPattern(stage, pen, stroke) || 'transparent' : stroke;
    pen.lineWidth = Number(node.getAttribute('stroke-width') || 1);
    pen.lineJoin = node.getAttribute('stroke-linejoin') || 'miter';
    pen.lineCap = node.getAttribute('stroke-linecap') || 'butt';
    pen.stroke(path);
}

function paintInstructions(stage, pen, node, bounds, opacity = 1, staticOnly = false) {
    if (staticOnly && node.dataset.dynamic === 'true') return;
    if (node.localName === 'defs' || node.getAttribute('display') === 'none' || getComputedStyle(node).display === 'none') return;
    const alpha = opacity * Number(node.getAttribute('opacity') ?? (node.style.opacity || 1));
    if (!alpha) return;
    pen.save();
    const transform = deviceTransform(node, bounds);
    if (transform) pen.setTransform(...transform);
    pen.globalAlpha = alpha;
    if (node.localName === 'image') {
        const bitmap = stage.art.bitmap(node.getAttribute('data-src'));
        const parent = node.parentElement;
        const entry = stage.art.manifest[parent.dataset.art];
        if (bitmap && entry) {
            pen.setTransform(...deviceTransform(parent, bounds));
            const offset = Math.max(0, -(node.transform.baseVal.consolidate()?.matrix.e || 0)) % (entry.frames * entry.width);
            drawImage(pen, bitmap, offset, 0, entry.width, entry.height, 0, 0, entry.width, entry.height);
        }
    } else {
        const path = shapePath(node);
        if (path) paintShape(stage, pen, node, path);
    }
    for (const child of node.children) paintInstructions(stage, pen, child, bounds, alpha, staticOnly);
    pen.restore();
}

function sceneryLayer(stage, bounds) {
    const key = `${stage.staticVersion}:${stage.art.version}:${stage.canvas.width}:${stage.canvas.height}`;
    if (stage.sceneryKey !== key) {
        const canvas = document.createElement('canvas');
        canvas.width = stage.canvas.width;
        canvas.height = stage.canvas.height;
        const pen = canvas.getContext('2d');
        pen.imageSmoothingEnabled = false;
        paintInstructions(stage, pen, stage.world, bounds, 1, true);
        stage.scenery = canvas;
        stage.sceneryKey = key;
    }
    return stage.scenery;
}

export function renderWorld(stage, pen) {
    const bounds = stage.root.getBoundingClientRect();
    if (stage.cacheScenery) {
        pen.drawImage(sceneryLayer(stage, bounds), 0, 0);
        for (const node of stage.world.querySelectorAll('[data-dynamic="true"]')) paintInstructions(stage, pen, node, bounds);
    } else {
        for (const node of stage.root.querySelectorAll('svg.world')) paintInstructions(stage, pen, node, bounds);
    }
}

// A connected line of opaque native cells, including both endpoints and bends.
export function cellLine(pen, points, color, width = 1) {
    if (points.length > 4096 || !Number.isInteger(width) || width < 1 || width > 64 ||
        points.some(point => point.length !== 2 || point.some(value => !Number.isFinite(value) || Math.abs(value) > 32768))) {
        throw new Error('Cell line exceeds the scene bounds');
    }
    pen.fillStyle = color;
    const inset = Math.floor(width / 2);
    for (let index = 1; index < points.length; index++) {
        let [x, y] = points[index - 1].map(Math.round);
        const [endX, endY] = points[index].map(Math.round);
        const dx = Math.abs(endX - x), dy = -Math.abs(endY - y);
        const stepX = x < endX ? 1 : -1, stepY = y < endY ? 1 : -1;
        let error = dx + dy;
        for (;;) {
            pen.fillRect(x - inset, y - inset, width, width);
            if (x === endX && y === endY) break;
            const twice = 2 * error;
            if (twice >= dy) { error += dy; x += stepX; }
            if (twice <= dx) { error += dx; y += stepY; }
        }
    }
}
