import { chapterWords } from '../type.js';
import { cellLine } from '../scene.js';
import { prepareCrew, worker, paintWorker, behindFingers } from '../haul.js';
import { prepareGround, groundDetails, groundPictures, park, parkPictures, parkStageHeight } from '../park.js';
import { curve } from '../line.js';

const clamp = (value, low, high) => Math.max(low, Math.min(high, value));

// Every scenery cell is filled on the native device grid, including curves.
export function cells(pen, x, y, width, height, color) {
    pen.fillStyle = color;
    pen.fillRect(Math.round(x), Math.round(y), Math.round(width), Math.round(height));
}

function disc(pen, x, y, radius, color) {
    for (let row = -radius; row <= radius; row++) {
        const half = Math.floor(Math.sqrt(radius * radius - row * row));
        cells(pen, x - half, y + row, half * 2 + 1, 1, color);
    }
}

function drum(pen, x, floor, angle) {
    const y = floor - 30;
    for (const side of [-1, 1]) {
        const post = x + side*29;
        const legs = [[post-7,floor-2], [post,y], [post+7,floor-2]];
        cellLine(pen,legs,'#192b42',5);
        cellLine(pen,legs,'#61728b',3);
        cellLine(pen,[legs[0],legs[1]],'#92abb9',1);
        cells(pen,post-11,floor-1,22,2,'#1e3443');
        disc(pen,post,y,3,'#17283f');
        disc(pen,post,y,1,'#abc0c9');
    }
    disc(pen, x, y, 29, '#47392b');
    disc(pen, x-1, y-1, 27, '#e1b770');
    disc(pen, x, y, 26, '#a87a46');
    disc(pen, x, y, 22, '#182c40');
    for (let radius = 7; radius <= 21; radius += 4) {
        const points = Array.from({ length: 97 }, (_, i) => [x + Math.cos(i * Math.PI / 48) * radius, y + Math.sin(i * Math.PI / 48) * radius]);
        cellLine(pen, points, '#536779', 2);
    }
    for (let spoke = 0; spoke < 4; spoke++) {
        const a = angle + spoke * Math.PI / 2;
        const bar = [[x,y], [x + Math.cos(a)*22,y + Math.sin(a)*22]];
        cellLine(pen,bar,'#543d2c',5);
        cellLine(pen,bar,'#b37f47',3);
        cellLine(pen,bar.map(([u,v])=>[u-1,v-1]),'#dfaf6e',1);
        // Seat the pin inside the flange even when the spoke is diagonal.
        const u = x + Math.round(Math.cos(a)*25), v = y + Math.round(Math.sin(a)*25);
        disc(pen, u, v, 2, spoke ? '#e0b66f' : '#ffefb1');
    }
    disc(pen, x, y, 5, '#ba9258');
    disc(pen, x, y, 2, '#394c5e');
}

export const prepare = stage => Promise.all([prepareCrew(stage, 'reel'), prepareGround(stage)]);
export const pictures = stage => [...parkPictures(stage), 'earth', ...groundPictures];

export function measure(stage) {
    const { bottom } = chapterWords(stage);
    const ratio = stage.pixelRatio;
    const unit = Math.max(1, Math.min(Math.floor((innerHeight-bottom-18)*ratio/254),
        Math.floor(stage.root.clientWidth*ratio/314)));
    const width = stage.root.clientWidth * ratio / unit;
    const text = Math.ceil((bottom+18)*ratio/unit);
    const height = Math.max(stage.root.clientHeight*ratio/unit,text+232);
    let floor = Math.round(height-78-Math.max(0,height-text-288)*.35);
    const drumX = Math.max(96,Math.round(width*.246));
    const mouthX = drumX+131;
    const hill = clamp(Math.round((floor-text-182)*.65), 8, 92);
    if (innerWidth < 700) {
        // The stage roof sits 38 cells plus its own height above the hill.
        floor = Math.min(floor, text + 16 + 38 + hill + parkStageHeight(width));
    }
    const deck = Math.round(width*.705);
    stage.state.geometry = { unit, width, height, text, floor, hill, deck, drumX, mouthX, cameraEnd:0 };
}

// Cut away the near wall so the bend and the route below the stage can
// be seen together. The cable follows the same centreline as the lining.
function duct(pen, g) {
    const { mouthX:x, floor:y, width } = g;
    const bore = [[x,y+15],[x,y+32],...curve([x,y+32],[x,y+52],[x+20,y+52]),[width,y+52]];
    for (const [size,color] of [[30,'#314d70'],[24,'#7095b8'],[20,'#060d18']]) {
        cellLine(pen, bore, color, size);
    }
    for (let u=x+54; u<width; u+=94) {
        for (const row of [y+36,y+62]) {
            cells(pen,u,row,9,6,'#243d50');
            cells(pen,u+1,row,6,6,'#547490');
            cells(pen,u+1,row,2,6,'#8daabe');
        }
    }
    cells(pen,x-19,y-3,38,5,'#6f95b2');
    cells(pen,x-18,y-2,36,2,'#b5c8d3');
    cells(pen,x-10,y-3,20,10,'#060d18');
}

export function build(stage) {
    const s = stage.state, g = s.geometry;
    const canvas = document.createElement('canvas');
    canvas.width = Math.ceil(g.width);
    canvas.height = Math.ceil(g.height);
    const pen = canvas.getContext('2d');
    pen.imageSmoothingEnabled = false;
    park(stage, pen, g);
    const earth = pen.createPattern(stage.art.bitmap(stage.art.url('earth','base',true)), 'repeat');
    cells(pen,0,g.floor+17,canvas.width,canvas.height,earth);
    if (innerWidth < 700) groundDetails(stage, pen, canvas.width, canvas.height, g.floor + 68);
    duct(pen,g);
    s.park = canvas;
    // Sample once in cells of arc length. Markings on the jacket, the nose
    // and the wheel all pause together while the two hands trade places.
    const { drumX:h, mouthX:x, floor:y } = g;
    const path = [[h,y-40],[x-39,y-40], ...curve([x-39,y-40],[x,y-40],[x,y]),
        ...curve([x,y+32],[x,y+52],[x+20,y+52]),[Math.ceil(g.width)+10,y+52]];
    const points = [];
    let length = 0;
    for (let i=1; i<path.length; i++) {
        const [a,b]=path[i-1], [u,v]=path[i];
        const distance = Math.hypot(u-a,v-b);
        for (let j=Math.ceil(length); j<length+distance; j++) {
            const t = (j-length)/distance;
            points.push([a+(u-a)*t,b+(v-b)*t]);
        }
        length += distance;
    }
    s.path = points;
    s.entry = points.findIndex(([,v])=>v>=y);
}

export function step(stage) {
    const s = stage.state, { floor, drumX } = s.geometry;
    const t = stage.reduced ? 0 : stage.tick;
    const a = worker(s.crewArt.a, 'wheel', t, drumX-91, floor);
    const b = worker(s.crewArt.b, 'guide', t, drumX+31, floor);
    const cycle = Math.floor(t / 21);
    const angle = (cycle * 30 + a.frame.turn) * Math.PI / 180;
    const feed = cycle * 12 + b.frame.advance;
    const end = s.entry + 16 + feed;
    const route = s.path.slice(0, end+1);
    Object.assign(s, { a, b, angle, feed, route, end });
    Object.assign(stage.canvas.dataset, { angle, feed, headY:route.at(-1)[1] });
}

function jacket(pen, s) {
    const { route, feed, end } = s;
    cellLine(pen,route,'#273950',9);
    cellLine(pen,route,'#8298aa',7);
    cellLine(pen,route.map(([x,y])=>[x-1,y-1]),'#c5d7de',3);
    for (let i=feed%36; i<route.length; i+=36) {
        cellLine(pen,route.slice(i,i+3),'#516a82',6);
        cellLine(pen,route.slice(i+2,i+4),'#ddba6b',5);
    }
    if (end < s.path.length) {
        // A ribbed ferrule points along the tangent, even in the elbow.
        for (let i=0; i<=10; i++) {
            const [x,y] = route[end-10+i];
            const r = i<3 ? 5 : i<7 ? 4 : 3;
            disc(pen,x,y,r,'#475d72');
            disc(pen,x,y,r-1,i%4 ? '#d0dce0' : '#8298aa');
        }
    }
}

export function draw(stage,pen) {
    const s = stage.state, { unit, drumX, floor } = s.geometry;
    pen.save();
    pen.setTransform(unit,0,0,unit,0,0);
    pen.drawImage(s.park,0,0);
    paintWorker(pen,s.b);
    pen.save();
    behindFingers(pen,s.b);
    jacket(pen,s);
    pen.restore();
    drum(pen,drumX,floor,s.angle);
    paintWorker(pen,s.a);
    pen.restore();
}
