import { act, WeftyCourier } from './wefty.js';
import { carry, foreground as bite } from './line.js';
import { caseLayer, endPiece, paintCrew, park, strip, watching } from './tin.js';

export function buildDelivery(stage, path) {
    park(stage);
    const state = stage.state;
    state.courier ??= new WeftyCourier();
    state.courier.configure(state.geometry, path);
}

function spool(stage, room, c, near) {
    const frame = (action, t, back) => strip(stage, room, action, t, back);
    const home = c.age - c.arrive;
    if (!c.from) {
        if (c.age === 0) return frame('hold');
        if (c.age < 4) return frame('give', 2*(c.age-1));
    }
    if (!c.to && home >= -3) {
        if (home < 2) return frame('take', 2*Math.min(3,home+3));
        if (home < 4) return frame('hold');
        // Follow the winding clip in, then reach back out for the next job.
        return frame('take', 2*Math.max(0,home-7,6-home));
    }
    // The horn is on the floor during payout. Pick it up before looking
    // and park it again before the next handoff.
    if (stage.advancing) {
        const roomToLook = c.to || home < -7;
        const delta = near && roomToLook ? 1 : -1;
        stage.state.horn = Math.max(0, Math.min(4, (stage.state.horn || 0) + delta));
    }
    const horn = stage.state.horn;
    if (horn === 4) return frame('look', stage.tick);
    if (horn) return frame('park', horn - 1, true);
    const winding = c.phase === 'run' && stage.state.visit == null;
    return frame('wind', Math.floor(stage.tick / (winding ? 1 : 4)), !c.to);
}

function helper(stage, room, i, c, near) {
    const frame = (action, t, back) => strip(stage, room, action, t, back);
    const elapsed = Math.max(c.age, stage.tick - stage.state.sent);
    if (i === c.from) {
        if (c.age < 4) return frame('give', 2*Math.max(0,c.age-1));
        if (c.age < 7) return frame('take', 2*(6-c.age));
        if (c.age < 10) return frame('park', c.age-7, true);
        if (i === 2 && c.to !== 1 && elapsed < 23) return frame('stamp', elapsed-10);
    }
    if (i === c.to) {
        // Work on the incoming job during the approach. Put the tool
        // down and close the hand before Wefty releases the clip.
        const t = c.age - c.arrive;
        if (t >= 2) {
            if (c.reject && t < 6) return frame('return', 2*(t-2));
            if (i === 1 && t < 6) return frame('reply', [0,1,3,5][t-2]);
            return frame('hold');
        }
        if (t >= -3) return frame('take', 2*Math.min(3,t+3));
        if (t >= -6) return frame('park', t+6);
        if (i === 1 && t >= -14) return frame('work', elapsed-c.arrive+14);
    }
    if (near) return frame('look', stage.tick);
    if (i === 3 && stage.tick % 35 < 10) return frame('read', stage.tick % 35);
    return frame('idle', stage.tick + 5*i);
}

export function stepDelivery(stage, pointer) {
    const s = stage.state, g = s.geometry, c = s.courier;
    const near = g.rooms.map(room => watching(stage, room, pointer));
    const floor = () => Math.round((g.top + c.y * g.scale) / g.unit) - 1;
    if (!stage.advancing || stage.reduced) c.update(c.tick ?? 0);
    // At home the spool's hover area overlaps the left side of Wefty's
    // face. Let the spool claim a new visit, never interrupt a turn.
    const visitor = s.visit == null && near.some(Boolean) ? {} : pointer;
    const sample = stage.reduced ? c.sample : act(stage, visitor, c.x, floor(), g.unit, c, t => c.update(t));
    s.deckY = c.y;
    s.actor = { ...(s.visit == null && !stage.advancing ? c.sample : sample), x: c.x, floor: floor(), unit: g.unit };
    // Pointer visits pause the courier, but a tool already in motion
    // keeps working. Date the dispatch on the unpaused scene clock.
    if (!c.age || s.sent == null) s.sent = stage.tick - c.age;
    if (c.phase === 'turn' && c.age === c.depart) {
        s.actor.turnReach = 64;
        s.actor.tipY = Math.round((g.rooms[c.from].hand[1] + s.actor.floor - 35) / 2);
    }
    s.crew = g.rooms.map((room,i) => (i ? helper(stage, room, i, c, near[i]) : spool(stage, room, c, near[i])));
    const t = c.age - c.arrive;
    // Contact remains shared for both ticks of take 3 and give 0.
    s.holder = c.age < c.depart ? c.from : t >= 2 ? c.to : -1;
    s.contact = c.phase === 'give' ? c.from : t >= 0 ? c.to : -1;
    s.answer = c.from ? !!c.to || t < 7 : t >= 6;
    s.letter = null;
    if (!c.from && c.to === 1 && t >= 2 && t < 6) {
        const [x,y] = s.crew[c.to].support;
        s.letter = [x + g.rooms[c.to].dir * 3*g.crewScale/g.unit, y - 5*g.crewScale/g.unit];
    }
}

export function thread(stage, pen) {
    const s = stage.state, g = s.geometry, c = s.courier;
    let tip = s.contact >= 0 ? s.crew[s.contact].hand : null;
    const start = s.crew[0].exit;
    const home = c.age - c.arrive;
    if (!c.to && home >= 4) {
        const amount = Math.max(0,Math.min(1,(home-3)/3,(10-home)/3));
        tip = tip.map((v,i) => Math.round(v + (start[i]-v)*amount));
    }
    const sourceFloor = g.rooms[0].floor;
    const guide = g.lift && Math.round((g.left + (g.lift.x + 4)*g.scale) / g.unit);
    caseLayer(stage, pen, 'lift');
    paintCrew(stage, pen);
    const clear = Math.round(19 * g.crewScale / g.unit);
    carry(stage, pen, start, tip, { guide, sourceFloor, clear, shared: c.phase === 'give' || c.phase === 'take' });
}

export function foreground(stage, pen) {
    const { lead, letter, answer, courier } = stage.state;
    bite(stage, pen);
    if (letter) endPiece(stage, pen, 'answer', letter, Math.min(1, (courier.age - courier.arrive - 1)/3));
    if (answer) {
        const visible = courier.to ? 1 : Math.min(1, (courier.arrive + 7 - courier.age)/3);
        endPiece(stage, pen, 'answer', lead.star, visible);
    }
    endPiece(stage, pen, 'tip', lead.star);
    caseLayer(stage, pen, 'front');
}
