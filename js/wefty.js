// The only two wardrobes. The line never belongs to a strip.
export const free = ['stand', 'run', 'brake', 'crouch', 'quarter', 'front', 'hop', 'idle', 'look', 'wave'];
export const harness = free.filter(name => name !== 'wave').map(name => name + 'Harness');
const sheets = new Map();
function id(name) {
    const action = name.replace('Harness', '');
    const dress = name === action ? 'clean' : 'harness';
    const side = ['stand', 'run', 'brake', 'crouch'].includes(action) ? '-right' : '';
    return 'wefty-' + (action === 'hop' ? 'jump' : action) + '-' + dress + side;
}

export function registration(art, name) {
    return art.manifest[id(name)];
}

export async function prepareAnimal(art, names, dark) {
    await Promise.all(names.map(async name => {
        const key = name + dark;
        if (sheets.has(key)) return;
        const entry = registration(art, name);
        const image = new Image();
        image.src = art.url(id(name), 'base', dark);
        let timer;
        try {
            await Promise.race([image.decode(), new Promise((_, reject) => {
                timer = setTimeout(() => reject(new Error('Missing drawing ' + name)), 15000);
            })]);
        } finally { clearTimeout(timer); }
        if (entry.width !== 192 || entry.height !== 208 || image.naturalHeight !== 208 ||
            image.naturalWidth !== entry.frames * 192) throw new Error('Invalid drawing ' + name);
        sheets.set(key, image);
    }));
}

// Registration is in native cells. Both the artist and the line renderer use
// the exact same reflection, origin and support row.
export function placement(art, { name, frame, mirrored, x, floor, unit }) {
    const entry = registration(art, name);
    const left = Math.round(x) - 96;
    const top = Math.round(floor) - (name.startsWith('run') ? 201 : entry.feet[frame]);
    const point = p => p && [left + (mirrored ? 191 - p[0] : p[0]), top + p[1]];
    const mouth = point(entry.mouthByFrame[frame]);
    const eye = name.startsWith('look') ? eyes[frame] :
        name.startsWith('idle') || name === 'wave' ? [89, 94] : [entry.mouthByFrame[frame][0] - 17, entry.mouthByFrame[frame][1] - 16];
    return { name, frame, mirrored, left, top, floorY: floor, unit, mouth,
        eyes: point(eye), ring: point(entry.ringByFrame?.[frame]) };
}

export function painter(stage, pen, unit) {
    const dark = stage.dark || stage.element.classList.contains('history');
    return function paint(name, frame, mirrored, x, floorY) {
        const entry = registration(stage.art, name);
        const sheet = stage.poster ? stage.art.bitmap(stage.art.url(id(name), 'base', dark) + ':' + frame) : sheets.get(name + dark);
        if (!sheet || !Number.isInteger(frame) || frame < 0 || frame >= entry.frames ||
            !Number.isInteger(unit) || unit < 1) throw new Error('Invalid pose ' + name + '/' + frame);
        const left = Math.round(x) - 96;
        const top = Math.round(floorY) - (name.startsWith('run') ? 201 : entry.feet[frame]);
        pen.save();
        pen.setTransform(mirrored ? -unit : unit, 0, 0, unit, (left + (mirrored ? 192 : 0)) * unit, top * unit);
        if (stage.poster) frame = 0;
        pen.drawImage(sheet, frame * 192, 0, 192, 208, 0, 0, 192, 208);
        pen.restore();
    };
}

export function pose(name, frame = 0, mirrored = false) {
    return { name, frame, mirrored };
}

// Indexed by the drawing we enter. The hind pad rolls from column 78
// to 72 on push-off. The next two pictures have 26 and 11 cells of air.
// At touchdown the front pad (113) holds through compression. The rear
// pad (76) stays put through the gather, including the wrap from 7 to 0.
export const steps = Object.freeze([0, 6, 24, 26, 24, 0, 0, 0]);
export const stride = steps.reduce((total, cells) => total + cells);

export class Walk {
    constructor(x) {
        this.x = x;
        this.frame = 4;
    }
    get airborne() { return this.frame >= 1 && this.frame <= 3; }

    // All stops are laid out on landings. A wheel or pointer can request
    // a stop at any time, but it cannot shorten a bound already in progress.
    advance(target) {
        if (this.x === target && !this.airborne) return null;
        const back = target < this.x;
        this.frame = (this.frame + 1) % steps.length;
        this.x += (back ? -1 : 1) * steps[this.frame];
        return pose('run', this.frame, back);
    }
}

const eyes = [[90,85],[95,88],[104,91],[106,93],[106,98],[103,104],[100,111],[95,115],
    [89,118],[83,115],[77,111],[74,106],[73,100],[74,94],[78,89],[84,86]];

function nearby(stage, pointer, x, floor, unit, concert) {
    const s = stage.state;
    const b = stage.root.getBoundingClientRect();
    const px = (pointer.x - b.left) * stage.pixelRatio / unit;
    const py = (pointer.y - b.top) * stage.pixelRatio / unit;
    const [ex, ey] = s.paint?.eyes || [x, floor - 108];
    if (!pointer.until || Math.hypot(px - ex, py - ey) > 200 || x < 0 || x > b.width * stage.pixelRatio / unit) {
        s.nearSince = null;
        return null;
    }
    s.nearSince ??= stage.tick;
    // The concert has no errand to resume. Only turn back to the music
    // after the visitor stops moving, even on a long sweep across the lawn.
    if (concert && (s.cursorX !== pointer.x || s.cursorY !== pointer.y)) {
        s.cursorX = pointer.x;
        s.cursorY = pointer.y;
        s.movedAt = stage.tick;
    }
    const last = concert ? Math.max(s.nearSince, s.movedAt) : s.nearSince;
    if (stage.tick - s.nearSince < 2 || stage.tick - last >= 50) return null;
    return (Math.round(Math.atan2(px - ex, ey - py) * 8 / Math.PI) + 16) % 16;
}

function seated(stage, gaze, concert) {
    const s = stage.state;
    const t = stage.tick;
    let target = gaze ?? (concert ? [2, 3, 2, null, null, 2][Math.floor(t / 6) % 6] : null);
    if (target == null) {
        if (s.gaze == null || s.gaze === 0 || s.gaze === 8) {
            s.gaze = null;
            return pose('idle', Math.floor(t / 3) % 6);
        }
        target = s.gaze < 4 || s.gaze > 12 ? 0 : 8;
    }
    // Enter and leave the dial by a front-facing drawing. The side
    // profiles are at 4 and 12, the two frontal views at 0 and 8.
    s.gaze ??= target <= 4 || target >= 12 ? 0 : 8;
    const delta = (target - s.gaze + 24) % 16 - 8;
    const step = concert ? 1 : 2;
    s.gaze = (s.gaze + Math.max(-step, Math.min(step, delta)) + 16) % 16;
    if (delta || s.stillSince == null) s.stillSince = t;
    if (gaze != null && t - s.stillSince >= 20) s.gaze = (s.gaze + 1) % 16;
    return pose('look', s.gaze);
}

export function rise(i, back = false) {
    const swing = back ? -1 : 1;
    return [pose('brake', 1, back), pose('crouch', 1, back), pose('quarter', 0, back),
        { ...pose('front'), swing },
        { ...pose('hop', 1), swing }, { ...pose('idle', 1), lift: 2, swing }, pose('idle')][i];
}

export function standing(t) {
    return pose('stand', Math.floor(t / 3) % 6);
}

// A visit can occupy a rest between movements. The first scroll input
// cancels even a partly completed rise. Never borrow a tick from a run.
export function act(stage, pointer, x, floor, unit, story, move, concert = false) {
    const s = stage.state;
    if (!stage.advancing && s.sample) return s.sample;
    const canLook = !pointer.moving && (concert || story.interruptible || story.finished);
    if (!canLook) s.visit = s.gaze = s.nearSince = null;
    const gaze = canLook ? nearby(stage, pointer, x, floor, unit, concert) : null;
    if (s.visit == null && gaze != null && !story.walk?.airborne && story.interruptible) {
        s.visit = 0;
        s.back = !!s.sample?.mirrored;
    }
    if (s.visit != null) {
        if (s.visit < 7) return s.sample = rise(s.visit++, s.back);
        if (s.visit === 7 && (gaze != null || s.gaze != null)) return s.sample = seated(stage, gaze);
        s.gaze = null;
        const down = rise(13 - s.visit++, s.back);
        if (s.visit === 14) s.visit = null;
        return s.sample = down;
    }
    story.tick = (story.tick ?? -1) + 1;
    const sample = move(story.tick, gaze);
    if (sample.name === 'seated') return s.sample = seated(stage, gaze, concert);
    s.gaze = null;
    return s.sample = sample;
}

// A leg starts and ends at a grip. A different floor adds two runs with a
// ride between them. Keep the pad roll at six cells even on a short deck.
// Only the airborne part of a bound can take up the difference in distance.
function run(start, end, reach) {
    const distance = Math.abs(end - start);
    const count = Math.max(1, Math.ceil(distance / reach));
    const back = end < start;
    return {
        length: (count - 1) * 8 + 6,
        at(t) {
            const n = Math.floor(t / 8), frame = t % 8;
            const a = Math.round(n * distance / count);
            const b = Math.round((n + 1) * distance / count);
            const air = steps.slice(2, frame + 1).reduce((sum, step) => sum + step, 0);
            const dx = frame ? steps[1] + Math.round(air * (b - a - steps[1]) / (stride - steps[1])) : 0;
            return { ...pose('run', frame, back), x: start + (back ? -1 : 1) * (a + dx) };
        }
    };
}

function turn(t, back) {
    const frame = [0, 0, 1, 1, 0, 0][t];
    return { ...pose('crouch', frame, t < 3 ? back : !back), turnReach: [58,36,13,13,36,58][t] };
}

export class WeftyCourier {
    constructor() {
        this.cycle = this.leg = this.since = 0;
    }

    configure(g, path) {
        const old = this.g;
        this.g = g;
        this.path = path;
        this.plan();
        if (old && (old.id !== g.id || old.scale !== g.scale)) {
            this.since = (this.tick ?? 0) - Math.round(this.progress * (this.length - 1));
        }
    }

    plan() {
        const { rooms, deck } = this.g;
        const path = this.path(this.cycle);
        this.from = path[this.leg];
        this.to = path[this.leg+1];
        this.last = this.leg === path.length - 2;
        const a = rooms[this.from], b = rooms[this.to];
        this.reject = this.to === 2 && path[this.leg + 2] === 1;
        this.ride = a.y !== b.y;
        // One bound to the lift, two across the workshop. On a straight
        // delivery the shorter, unhurried stride fits the same deadline.
        const reach = rooms.length === 2 && !this.ride ? stride : 186;
        this.out = run(a.mark, this.ride ? deck : b.mark, reach);
        this.across = this.ride && run(deck, b.mark, reach);
        this.rideTicks = 8 + 3 * (Math.round(Math.abs(a.y - b.y) / 96) - 1);
        this.depart = 2;
        this.arrive = this.depart + 6 + this.out.length +
            (this.ride ? 1 + this.rideTicks + this.across.length : 0);
        this.length = this.arrive + (this.last ? 10 : rooms.length === 2 ? 9 : 7);
    }

    get interruptible() {
        return this.phase === 'home' && this.age >= this.length - 3;
    }

    update(t) {
        if (t - this.since >= this.length) {
            if (this.last) { this.leg = 0; this.cycle++; }
            else this.leg++;
            this.since = t;
            this.plan();
        }
        this.age = t - this.since;
        this.progress = this.age / (this.length - 1);
        return this.sample = this.move(this.age);
    }

    move(age) {
        const { rooms, deck } = this.g;
        const a = rooms[this.from], b = rooms[this.to];
        const leaving = a.dir > 0, arriving = b.dir > 0;
        const here = (phase, action, x = a.mark, y = a.y) => {
            this.phase = phase;
            this.y = y;
            this.x = action.x ?? x;
            return action;
        };
        if (age < this.depart) return here('give', pose('brake', 2, leaving));
        let t = age - this.depart;
        if (t < 6) return here('turn', turn(t, leaving));
        t -= 6;
        if (t < this.out.length) return here('run', this.out.at(t));
        t -= this.out.length;
        if (this.ride) {
            if (!t) return here('brake', pose('brake', 1, !leaving), deck);
            t--;
            if (t < this.rideTicks) {
                const fraction = (1 - Math.cos(Math.PI * t / (this.rideTicks - 1))) / 2;
                const y = Math.round(a.y + (b.y - a.y) * fraction);
                const pivot = t - Math.floor(this.rideTicks/2) + 3;
                const action = leaving === arriving && pivot >= 0 && pivot < 6 ? turn(pivot, !leaving) :
                    { ...standing(t), mirrored: pivot < 0 ? !leaving : arriving };
                return here('ride', action, deck, y);
            }
            t -= this.rideTicks;
            if (t < this.across.length) return here('run', this.across.at(t), deck, b.y);
            t -= this.across.length;
        }
        if (t < 2) return here('take', pose('brake', t, arriving), b.mark, b.y);
        const pause = t === 2 ? pose('brake', 2) : standing(t - 3);
        return here(this.last ? 'home' : 'wait', { ...pause, mirrored: arriving }, b.mark, b.y);
    }
}
