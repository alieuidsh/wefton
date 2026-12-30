import { chapterWords } from '../type.js';
import { Walk, act, harness, pose, rise, standing, stride } from '../wefty.js';
import { cord, curve } from '../line.js';
import { cells } from './s2.js';
import { cellLine } from '../scene.js';
import { prepareCrew, worker, paintWorker, behindFingers } from '../haul.js';
import { prepareGround, groundDetails, park, parkPictures } from '../park.js';

const clamp = (value, low, high) => Math.max(low, Math.min(high, value));
export const animals = harness;
const soil = ['root-1', 'root-2', 'root-3', 'stone-1', 'stone-2', 'stone-3', 'stone-4',
    'stone-5', 'stone-6', 'fossil-shell', 'lost-coin'];
export const prepare = stage => Promise.all([prepareCrew(stage, 'haul'), prepareGround(stage)]);
export function pictures(stage) { return ['earth', ...soil, ...parkPictures(stage)]; }

export function measure(stage) {
    const phone = innerWidth < 700;
    const { bottom } = chapterWords(stage, phone && innerHeight >= 780 ? 18 : undefined);
    const unit = Math.max(1, Math.min(Math.floor(innerHeight * devicePixelRatio / 290),
        Math.floor((innerHeight - bottom - 45) * devicePixelRatio / 220),
        Math.floor(stage.root.clientWidth * devicePixelRatio / (phone ? 300 : 330))));
    const width = stage.root.clientWidth * devicePixelRatio / unit;
    const height = innerHeight * devicePixelRatio / unit;
    let text = Math.ceil((bottom + 14) * devicePixelRatio / unit);
    let roof = Math.round(text + (height - text - 152) * .60);
    let offset = 0;
    if (phone) {
        // The back lawn starts 34 cells above the roof. Bring the pipe up
        // until the lower turf leaves at most 30% of the screen for soil.
        roof = Math.max(text + 34, Math.ceil(height * .70) - 14 - 152);
        // On tall phones share any remaining room with the title, keeping
        // the last line close to the bank in either translation.
        offset = Math.max(0, Math.round((roof - 34) * unit / devicePixelRatio - bottom - innerHeight * .05));
        for (const node of stage.element.querySelectorAll('.headline, .copy')) {
            if (node.style.display !== 'none') node.style.top = parseFloat(node.style.top) + offset + 'px';
        }
        text = Math.ceil((bottom + offset + 14) * devicePixelRatio / unit);
    }
    const floor = roof + 152;
    const start = Math.round(width * .40);
    const length = stride * clamp(Math.ceil(width * 1.25 / stride), 5, 8);
    const exit = start + length;
    const stop = Math.max(80, Math.floor(Math.min((width - 90) / 2, width - 229)));
    const cameraEnd = exit - stop;
    const journey = exit - Math.max(80, stop - 36);
    const deck = cameraEnd + Math.round(width * .68);
    const scrollRange = stage.reduced ? length * 2 : stage.element.offsetHeight - stage.root.offsetHeight;
    const s = stage.state, old = s.geometry;
    if (old && s.walk && old.width !== width) {
        const offset = s.walk.x - old.start;
        const part = offset % stride;
        const fraction = (offset - part) / old.length;
        const last = offset === old.length ? length : length - stride;
        s.walk.x = start + Math.min(last, stride * Math.round(fraction * length / stride)) + part;
        s.pan = s.rewind = 0;
    }
    s.geometry = { unit, width, height, roof, floor, text, sky: Math.floor(offset * devicePixelRatio / unit), deck, journey, exit, cameraEnd, start, length, scrollRange };
}

export function build(stage) {
    const s = stage.state;
    s.walk ??= new Walk(s.geometry.start);
    s.scene = null;
    s.rewind ??= 0;
}

function travel(s, t) {
    const { walk, geometry: g } = s;
    // A smaller request is a view of the past, never a backwards run.
    if (walk.airborne || walk.x < s.target) {
        const step = walk.advance(g.exit);
        s.landed = t;
        if (walk.x === g.exit) s.arrived = t;
        return step;
    }
    const age = t - (s.landed ?? -100);
    if (walk.x < g.exit) return age <= 2 ? pose('brake', age - 1) : standing(t);
    if (age <= 3) return pose('crouch', age === 2 ? 1 : 0);
    if (age === 4) return pose('brake', 2);
    if (age < 33) return standing(Math.max(0, age - 6));
    // Finish turning on all fours before rising to the full height.
    if (age < 37) return rise(age - 33);
    if (age === 37) return pose('hop');
    if (age < 41) return rise(age - 34);
    return pose('seated');
}

export function step(stage, time, scroll, pointer) {
    const s = stage.state, { geometry: g, walk } = s;
    const at = clamp(-scroll.top, 0, g.scrollRange);
    const delta = at - (s.scrollAt ?? 0);
    s.scrollAt = at;
    s.target = g.start + stride * Math.round(at / g.scrollRange * g.length / stride);
    const camera = () => Math.round((walk.x - g.start) * g.cameraEnd / g.length);
    // Reverse can start before the runner catches up. Forward retraces
    // the view before the runner can pay out more line.
    if (delta < 0 || s.rewind > 0) s.rewind = clamp(s.rewind - delta / 2, 0, camera());
    if (delta < 0) s.browsing = true;
    if (delta > 0 && !s.rewind) s.browsing = false;
    if (s.browsing) s.target = walk.x;
    const settled = !delta && !walk.airborne && walk.x === s.target && !s.pan && !s.rewind;
    s.interruptible = settled && walk.x < g.journey - 80 && s.tick - (s.landed ?? -100) > 2;
    s.finished = settled && s.arrived != null && s.tick - s.arrived >= 84;
    const sample = stage.reduced ? pose('idle') : act(stage, pointer, walk.x - (s.camera || 0),
        g.floor, g.unit, s, t => travel(s, t));
    // A reverse wheel stroke can exceed the entire view. Leave room for
    // the nose and the projecting eye, and for the receiver at the stop.
    const margin = walk.x === g.exit ? 222 : 96;
    const room = Math.max(0, g.width - margin - walk.x + camera());
    const limit = walk.x === g.exit ? Math.min(room, Math.floor(g.width * .035)) : room;
    s.rewind = clamp(s.rewind, 0, limit);
    // The wheel sets the destination. A single large notch still takes
    // several drawings to move the bank, including on the return stroke.
    s.pan = Math.min(s.pan ?? 0, room);
    if (stage.advancing) {
        const distance = s.rewind - s.pan;
        s.pan += Math.sign(distance) * Math.min(10, Math.ceil(Math.abs(distance) / 3), Math.abs(distance));
    }
    s.camera = stage.reduced ? g.cameraEnd : Math.round(camera() - s.pan);
    const x = stage.reduced ? g.exit : walk.x;
    s.actor = { ...sample, name: sample.name + 'Harness', x: x - s.camera, floor: g.floor, unit: g.unit };
    s.pull = stage.reduced ? 100 : s.arrived == null ? -1 : s.tick - s.arrived;
}

// The grassy shoulder of the bank curves down to the open end. Each
// column uses the same turf as the lawn, registered to the world.
function ground(stage, pen, g, camera) {
    const image = id => stage.art.bitmap(stage.art.url(id, 'base', true));
    const mouth = g.journey - camera;
    const width = Math.ceil(g.width), height = Math.ceil(g.height);
    const turf = park(stage, pen, g, camera);
    const earth = pen.createPattern(image('earth'), 'repeat');
    earth.setTransform(new DOMMatrix().translate(-camera, 0));
    const summit = g.roof - 24;
    const edge = mouth - 20;
    const bank = x => {
        const u = clamp((x - edge + 154) / 154, 0, 1);
        return summit + Math.round((g.floor - summit) * (1 - Math.sqrt(1-u*u)));
    };
    cells(pen, 0, g.floor + 14, width, height, earth);
    // Stop the raised bank inside the bore. The lower lawn then runs
    // continuously under the pipe, including the last seven exposed rows.
    cells(pen, 0, g.roof, edge, g.floor - g.roof, earth);
    for (let x = 0; x < Math.min(width, edge); x++) {
        const y = bank(x);
        const tile = turf[Math.floor((camera+x)/240)%3];
        cells(pen, x, y, 1, g.floor - y, earth);
        pen.drawImage(tile, (camera+x)%240, 0, 1, 38, x, y-10, 1, 38);
    }
    // Keep the park sky continuous behind the words as the bank passes.
    cells(pen, 0, g.sky, width, g.text - g.sky, '#12233f');
    if (innerWidth < 700) {
        groundDetails(stage, pen, width, height, g.floor + 18, camera);
        return;
    }
    const start = Math.floor(camera / 49) - 1;
    for (let i = start; i <= start + Math.ceil(width / 49) + 2; i++) {
        const k = (i * 7 + 114) % soil.length;
        const item = image(soil[k]);
        const band = height - g.floor - 18;
        const x = i * 49 - camera + 34;
        const y = g.floor + 16 + Math.round((band - item.height) * (k * 17 % 11) / 10);
        if (band >= item.height) pen.drawImage(item, x, y);
    }
}

function rim(pen, g, mouth, near, plane = mouth) {
    if (mouth >= g.width + 40) return;
    for (let y = -83; y <= 83; y++) {
        const row = g.floor - 76 + y;
        const half = Math.round(33 * Math.sqrt(1 - (y / 83) ** 2));
        const inner = Math.round(26 * Math.sqrt(Math.max(0, 1 - (y / 76) ** 2)));
        const left = mouth - half;
        // Only the part of the near arc on the inside of the cut
        // returns to the foreground. The complete ring is already behind.
        const right = near ? Math.min(plane, mouth - inner) : mouth + half + 1;
        if (right > left) cells(pen, left, row, right - left, 1, '#5f819f');
        if (near || Math.abs(y) > 76) continue;
        cells(pen, mouth - inner, row, 2 * inner + 1, 1, '#060d18');
        cells(pen, mouth + inner + 1, row, 3, 1, '#335474');
    }
}

function pipe(pen, g, camera) {
    const mouth = g.journey - camera;
    const bore = Math.ceil(Math.min(g.width, mouth));
    cells(pen, 0, g.roof, bore, g.floor - g.roof + 1, '#060d18');
    cells(pen, 0, g.roof - 6, bore, 6, '#314d70');
    cells(pen, 0, g.roof - 6, bore, 1, '#597fa2');
    cells(pen, 0, g.floor + 1, bore, 6, '#314d70');
    cells(pen, 0, g.floor + 1, bore, 1, '#7095b8');
    rim(pen, g, mouth, false);
    const first = Math.floor(camera / 96) - 1;
    const last = Math.ceil((camera + g.width) / 96) + 1;
    for (let index = first; index <= last; index++) {
        const x = Math.round(index * 96 - camera);
        if (x + 72 >= mouth) continue;
        if (index % 3 === 1) {
            for (let i = 0; i < 5; i++) {
                const slit = x + 15 + i * 8;
                cells(pen, slit, g.roof - 5, 4, 6, '#90abaf');
                for (let row = 0; row < 28; row++) {
                    cells(pen, slit + row, g.roof + row * 4, 5, 4, 'rgba(151,207,231,' + (.13 - row * .004) + ')');
                }
            }
        }
        cells(pen, x, g.roof, 2, g.floor - g.roof, '#243d50');
        cells(pen, x, g.roof - 5, 2, 5, '#142a42');
        cells(pen, x, g.floor + 2, 2, 5, '#142a42');
        cells(pen, x + 22, g.roof + 38 + (index & 1) * 34, 8, 1, '#10202f');
        cells(pen, x + 29, g.roof + 37 + (index & 1) * 34, 4, 1, '#10202f');
        cells(pen, x + 53, g.floor - 1, 3, 2, '#806e51');
        cells(pen, x + 68, g.floor - 2, 2, 3, '#536477');
        cells(pen, x + 41, g.roof + 1, 2, 8 + (index & 1) * 5, '#35566a');
        cells(pen, x + 40, g.roof + 8 + (index & 1) * 5, 4, 2, '#35566a');
    }
}

function finishCrew(age, reduced) {
    if (reduced) return { b: ['wipe', 18], a: 24 };
    const wipeTicks = 19, interval = 7 * 12;
    const wipe = age % interval, thumb = (age - wipeTicks) % interval;
    // B's wipe includes the release. Later wipes start from the upright
    // end of the clip, raise the hand, then sweep the forehead forwards.
    const b = age < wipeTicks ? ['wipe', age] :
        wipe < wipeTicks ? ['wipe', wipe < 10 ? 17 - wipe : wipe - 1] :
        age % 24 >= 16 ? ['wait', 8] : ['wipe', 18];
    // A straightens during the wipe, then raises his thumb as B lowers
    // his hand. Both men keep their working foot positions.
    const a = age < wipeTicks ? Math.min(age, 6) :
        thumb < 18 ? thumb + 7 : age % 28 >= 20 ? 6 : 24;
    return { b, a };
}

// Tick zero is the last landing. B takes the eye during the first second,
// then eases into the second half of a pull. A steps in to meet a high
// line at phase zero. Only B's draw advances the shared length.
function hauling(stage) {
    const { geometry: g, camera, pull: t, crewArt } = stage.state;
    const x = g.exit - camera + 60;
    const bAt = (name, tick) => worker(crewArt.b, name, tick, x, g.floor);
    const aAt = (name, tick) => worker(crewArt.a, name, tick, x + 71, g.floor);
    const phase = t - 16;
    const wait = stage.reduced ? 0 : stage.tick;
    const finish = t > 64 ? finishCrew(t - 65, stage.reduced) : null;
    const b = t < 0 ? bAt('wait', wait) :
        t < 12 ? bAt('receive', t) :
        t < 24 ? bAt('takeup', t - 12) :
        t <= 64 ? bAt('pull', phase) :
        bAt(...finish.b);
    const a = t < 31 ? aAt('wait', wait) :
        t < 43 ? aAt('step', t - 31) :
        t < 48 ? aAt('join', t - 43) :
        t <= 64 ? aAt('pull', phase) :
        aAt('thumb', finish.a);
    const pay = t < 12 ? 0 : t < 24 ? b.frame.advance :
        t <= 64 ? 44 * Math.floor(phase / 16) + b.frame.advance : 132;
    const hands = [...b.grips, ...a.grips];
    const gripY = hands[0]?.[1] ?? g.floor-40;
    // The first four ticks of take-up remove the short slack freed by
    // the bite. The heavy cable then travels for exactly 48 ticks.
    const draw = Math.max(0, pay - 4);
    return { x, b, a, hands, gripY, pay, head: g.journey - camera - 54 + draw };
}

export function draw(stage, pen) {
    const s = stage.state, g = s.geometry;
    // Ground and pipe need repainting only when the camera changes.
    if (s.scene?.camera !== s.camera) {
        const canvas = document.createElement('canvas');
        canvas.width = Math.ceil(g.width);
        canvas.height = Math.ceil(g.height);
        const context = canvas.getContext('2d');
        context.imageSmoothingEnabled = false;
        ground(stage, context, g, s.camera);
        pipe(context, g, s.camera);
        s.scene = { camera: s.camera, canvas };
    }
    pen.save();
    pen.setTransform(g.unit, 0, 0, g.unit, 0, 0);
    pen.drawImage(s.scene.canvas, 0, 0);
    const h = s.haul = hauling(stage);
    paintWorker(pen, h.b);
    paintWorker(pen, h.a);
    pen.restore();
}

function eye(pen, [x,y]) {
    for (const [r,color] of [[5,'#432e29'],[4,'#e6aa51'],[2,'#342b29']]) {
        for (let j=-r; j<=r; j++) {
            const half = Math.round(Math.sqrt(r*r-j*j));
            cells(pen, x-half, y+j, 1+2*half, 1, color);
        }
    }
    cells(pen, x-2, y-4, 4, 1, '#ffe6a0');
}

function cable(pen, [x,y]) {
    if (x < -6) return;
    for (const [width,color,dy] of [[13,'#475d72',0],[9,'#91a6b6',0],[3,'#d0dce0',-3]]) {
        cellLine(pen, [[0,y+dy],[x-5,y+dy]], color, width);
    }
    for (let k=-10; k<=0; k++) {
        const half = 7 + Math.floor((-10-k)/3);
        cells(pen, x+k, y-half, 1, 2*half+1, k%4 ? '#c8d4cd' : '#61758b');
    }
}

// A free length measured from the outermost closed hand. Each short
// link tips further down than the one before. As the next palm supports
// it the curve flattens. The ground stops the eye first on release.
function tail(route, length, bend, floor) {
    const step = length / 24;
    let [x,y] = route.at(-1);
    for (let i = 0; i < 24; i++) {
        const angle = Math.min(Math.PI/2, bend * (i + .5) / 24);
        const drop = Math.min(floor - y, step * Math.sin(angle));
        y += drop;
        x += Math.sqrt(Math.max(0, step*step - drop*drop));
        route.push([x,y]);
    }
}

// The weighted eye trails the bite at takeoff, then swings forward on
// landing. These offsets follow the crew's hand-over study in native cells.
const runningEye = [[20,24],[18,26],[15,28],[20,24],[24,20],[26,18],[25,19],[23,22]];
const landingEye = [[24,20],[27,19],[28,17],[29,14],[31,12],[31,10],[31,10]];

export function thread(stage) {
    const s = stage.state, { paint: p, geometry: g, pull: t, haul: h } = s;
    const y = g.floor - 6;
    // Only the messenger pays out during the run. The heavy coupling
    // enters from the left when the workers take up the slack.
    const start = [t < 0 ? -12 : Math.max(-12, h.head), y];
    const [rx,ry] = p.ring;
    const [mx,my] = p.mouth;
    const side = /^(run|stand|crouch|brake)/.test(p.name);
    let route;
    if (t < 9) {
        const trail = side ? curve([rx-120,y], [rx-70,y], p.ring) :
            curve([rx-64,y], [rx-22,y], p.ring);
        route = [start, ...trail, ...curve(p.ring, [mx-20, Math.max(ry,my)+10], p.mouth)];
        if (t < 7) {
            const [dx,dy] = t >= 0 ? landingEye[t] : p.name.startsWith('run') ? runningEye[p.frame] : [16,28];
            route.push(...curve(p.mouth, [mx+dx*.76,my+1], [mx+dx,my+dy]));
        } else {
            const [x,v] = h.b.grips[0];
            route.push(...curve(p.mouth, [mx+12,my+2], [x,v]), ...curve([x,v], [x+8,v+1], [x+11,v+8]));
        }
    } else {
        const fall = clamp((t-65)/8,0,1) ** 2;
        const level = g.floor - 40 + 44*fall;
        const first = t < 12 ? h.b.grips[0] : [h.x+8,level];
        if (t < 16) {
            // The lead rests over the shoulder, not threaded through the
            // ring. B lifts it clear as the jaw opens. The free bight falls
            // on the near side and straightens before the cable moves.
            const slip = (t-8)/8;
            const crest = [rx+(first[0]-34-rx)*slip, ry-5 + (y-ry+5)*slip*slip];
            const dip = Math.min(y, my + 10 + 38*slip);
            route = [start, ...curve([Math.max(start[0],rx-120),y], [rx-70,y], crest),
                ...curve(crest, [mx,dip], first)];
        } else {
            const [x,v] = first;
            const mid = [x-34,(v+y)/2];
            route = [start, ...curve([Math.max(x-96,start[0]),y], [x-54,y], mid),
                ...curve(mid, [x-14,v], first)];
        }
        route.push(...h.hands);
        if (!h.hands.length) route.push([h.x+100,level]);
        const last = route.at(-1)[0];
        const length = h.x+22+h.pay-last;
        const bend = t < 25 ? 1.3 + .32*clamp((t-12)/11,0,1) :
            t < 48 ? clamp((42-t)/7,0,1) * Math.min(1, 12/length+.45) :
            Math.min(1.75, (t-48)*4 / length);
        tail(route, length, bend, g.floor+4);
    }
    s.lead = { start, ring: t < 9 ? p.ring : null, route, tip: route.at(-1) };
}

// The head and the loop carried in the teeth project towards us. As
// they meet the opening, the cut runs just behind the shoulder. Let
// the near arc cover the trailing body and lead together, all the way
// to the ground. Once the shoulder clears, only the tail is in the bore.
export function foreground(stage, pen) {
    const { geometry: g, haul: h, camera, lead } = stage.state;
    pen.save();
    pen.setTransform(g.unit, 0, 0, g.unit, 0, 0);
    pen.save();
    if (h.x < g.width) behindFingers(pen, h.a, h.b);
    cable(pen, lead.start);
    cord(pen, lead.route);
    eye(pen, lead.tip);
    pen.restore();
    const mouth = g.journey - camera;
    const shoulder = stage.state.paint.ring[0] - 8;
    // The five-cell eye leads the muzzle into the 33-cell near arc.
    const emerging = lead.ring && lead.tip[0] + 5 >= mouth - 33;
    rim(pen, g, mouth, true, emerging ? Math.min(mouth, shoulder) : mouth);
    pen.restore();
}
