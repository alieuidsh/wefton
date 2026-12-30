import { cellLine } from './scene.js';

// Endpoints are scene-local points, in the same cells as the drawing.
// A lead and its shadow always follow the same staircase.
export function cord(pen, points) {
    cellLine(pen, points, '#123860', 5);
    cellLine(pen, points, '#359ff4', 3);
}

const segments = 20;
export function curve(a, b, c) {
    return Array.from({ length: segments + 1 }, (_, i) => {
        const u = i / segments, v = 1 - u;
        return a.map((value, k) => v*v*value + 2*u*v*b[k] + u*u*c[k]);
    });
}

function drape([x, y], [end, top], floor, bow = 0) {
    const span = Math.abs(end + bow - x);
    const side = Math.sign(end + bow - x);
    if (!bow && span < 44 && Math.abs(y - top) < 40) {
        return curve([x,y], [(x+end)/2, Math.min(floor, (top+y+span)/2)], [end,top]);
    }
    const turn = Math.min(18, span / 4, Math.max(0, floor - y));
    const last = Math.min(span * .6, 43);
    const knee = [end + bow, top + Math.round((floor - top) * .48)];
    return [[x, y], ...curve([x, floor - turn], [x, floor], [x + side*turn, floor]),
        ...curve([knee[0] - side*last, floor], [knee[0], floor], knee),
        ...curve(knee, [knee[0], top + Math.max(2, 14 - Math.abs(bow))], [end, top])];
}

// The spool pays out sideways. Shorten the hanging arc continuously as
// the clip comes home, down to a little slack between hand and bobbin.
function payout([x,y], [end,top], floor, bow, clear) {
    const span = Math.max(0, end + bow - x);
    // Leave the spool above the parked horn before dropping to the floor.
    const free = Math.max(0,span-clear);
    const drop = Math.min(floor, Math.max(y,top) + free * .48);
    const bend = Math.min(free / 3, 34);
    const lip = [end + bow, drop];
    const edge = x + Math.min(clear,span);
    const mid = [edge + bend, (y + drop)/2];
    return [...curve([x,y], [edge,y], mid),
        ...curve(mid, [edge + bend*1.25,drop], [edge + bend*1.65,drop]),
        ...curve([end + bow - bend,drop], lip, [end + bow,(drop+top)/2]),
        ...curve([end + bow,(drop+top)/2], [end + bow,top+4], [end,top])];
}

function plug([x, y], direction = 1) {
    return [x + 23 * direction, y + 13];
}

// The floor section passes behind the feet. The last few cells from the
// lip to the plug are in front. A dock can keep the plug after release.
export function carry(stage, pen, start, dock, { guide, sourceFloor, clear, shared }) {
    const state = stage.state;
    const p = state.paint;
    const upright = ['idle','look','hop','front','wave'].includes(p.name);
    const side = p.mirrored ? -1 : 1;
    const reach = p.name === 'look' && p.frame !== 8 ? Math.sin(p.frame * Math.PI / 8) : upright ? 0 : side;
    // Only a few cells of inertia at the clip. The hanging length bends
    // towards the anchor, regardless of which way he is looking.
    const previous = state.lead;
    const target = Math.sign(state.actor.swing ?? reach) || previous?.target || 1;
    let swing = previous?.swing ?? target;
    if (previous?.tick !== stage.tick) swing += Math.max(-.4, Math.min(.4, target - swing));
    // The line lies on the near edge of the floor. Its full five-cell
    // width can pass under a paw without changing depth inside the fur.
    const floor = Math.round(state.actor.floor) + 3;
    const onLift = guide && state.actor.floor > sourceFloor;
    const anchor = onLift ? guide : start[0];
    const star = dock || plug(p.mouth, side);
    let bend;
    let bow = 0;
    if (!dock) {
        if (upright) {
            const chinUp = p.name === 'look' && [15,0,1].includes(p.frame);
            const drop = chinUp ? 21 : 16;
            star[0] = p.mouth[0] + Math.round(3*swing);
            star[1] = p.mouth[1] + drop;
            bend = [p.mouth[0], star[1] - 4];
            bow = Math.round(Math.max(-12, Math.min(12, (anchor - star[0]) * .2)));
        } else if (state.actor.turnReach) {
            star[0] = state.actor.x + side * state.actor.turnReach;
            star[1] = state.actor.tipY ?? state.actor.floor - 35;
            bend = [p.mouth[0], star[1]];
        }
    }
    // The last bit of slack approaches the top of the envelope from
    // the spool side. Keep it visible beside the paper as it winds in.
    if (!onLift && state.answer && !upright) {
        const gap = Math.max(0, star[0] - anchor);
        bow = -Math.round(Math.min(19, gap*.58, Math.max(0, (130 - gap)*.32)));
    }
    // In a cutaway there is just one thread. The guide sits at the open
    // edge of the upper floor. Pay it out down the back of the lift.
    const points = [];
    if (onLift) {
        const from = [guide, sourceFloor + 3];
        points.push(...payout(start, from, from[1], 0, clear), ...drape(from, star, floor, bow));
    } else {
        points.push(...payout(start, star, floor, bow, clear));
    }
    const bite = !dock || shared ? p.mouth : null;
    // Bring the hanging end forward only where it touches the floor.
    // A short span from the spool stays entirely on the near side.
    let front = null;
    if ((upright || state.actor.turnReach) && !dock) {
        const ground = points.findLastIndex(([, y]) => y >= floor - .5);
        const split = Math.max(0, ground);
        front = points.splice(split + 1);
        front.unshift(points[split]);
    }
    state.lead = { start, star, bite, bend, front, tick: stage.tick, swing, target };
    pen.save();
    pen.setTransform(p.unit, 0, 0, p.unit, 0, 0);
    cord(pen, points);
    pen.restore();
}

export function foreground(stage, pen) {
    const { paint: p, lead: { star, bite, bend, front } } = stage.state;
    const [x, y] = star;
    pen.save();
    pen.setTransform(p.unit, 0, 0, p.unit, 0, 0);
    if (front) cord(pen, front);
    if (bite) {
        cord(pen, curve(bite, bend || [x, bite[1]], star));
    }
    pen.restore();
}
