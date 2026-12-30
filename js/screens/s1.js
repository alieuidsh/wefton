import { headings, typeScale } from '../type.js';
import { free } from '../wefty.js';
import { caseGeometry, parkPictures, prepareTin } from '../tin.js';
import { buildDelivery, stepDelivery, foreground as finish } from '../delivery.js';

export { draw } from '../tin.js';
export { thread } from '../delivery.js';
export const animals = free;
export const pictures = parkPictures;
export const prepare = stage => prepareTin(stage, ['hero', 'hero-p']);

// Cubic_11 cells from the same local font as the page headlines.
const captionLetters = {
    "Fix this, please": {"width":83,"height":13,"path":"M57 0h1v1H57zM0 1h6v1H0zM8 1h1v1H8zM22 1h1v1H22zM26 1h1v1H26zM33 1h1v1H33zM57 1h1v1H57zM0 2h1v1H0zM22 2h1v1H22zM26 2h1v1H26zM57 2h1v1H57zM0 3h1v1H0zM22 3h1v1H22zM26 3h1v1H26zM57 3h1v1H57zM0 4h1v1H0zM8 4h1v1H8zM11 4h1v1H11zM15 4h1v1H15zM21 4h4v1H21zM26 4h1v1H26zM28 4h2v1H28zM33 4h1v1H33zM37 4h3v1H37zM50 4h4v1H50zM57 4h1v1H57zM61 4h3v1H61zM67 4h3v1H67zM73 4h3v1H73zM79 4h3v1H79zM0 5h5v1H0zM8 5h1v1H8zM12 5h1v1H12zM14 5h1v1H14zM22 5h1v1H22zM26 5h2v1H26zM30 5h1v1H30zM33 5h1v1H33zM36 5h1v1H36zM50 5h1v1H50zM54 5h1v1H54zM57 5h1v1H57zM60 5h1v1H60zM64 5h1v1H64zM70 5h1v1H70zM72 5h1v1H72zM78 5h1v1H78zM82 5h1v1H82zM0 6h1v1H0zM8 6h1v1H8zM13 6h1v1H13zM22 6h1v1H22zM26 6h1v1H26zM30 6h1v1H30zM33 6h1v1H33zM37 6h3v1H37zM50 6h1v1H50zM54 6h1v1H54zM57 6h1v1H57zM60 6h5v1H60zM67 6h4v1H67zM73 6h3v1H73zM78 6h5v1H78zM0 7h1v1H0zM8 7h1v1H8zM13 7h1v1H13zM22 7h1v1H22zM26 7h1v1H26zM30 7h1v1H30zM33 7h1v1H33zM40 7h1v1H40zM50 7h1v1H50zM54 7h1v1H54zM57 7h1v1H57zM60 7h1v1H60zM66 7h1v1H66zM70 7h1v1H70zM76 7h1v1H76zM78 7h1v1H78zM0 8h1v1H0zM8 8h1v1H8zM12 8h1v1H12zM14 8h1v1H14zM22 8h1v1H22zM26 8h1v1H26zM30 8h1v1H30zM33 8h1v1H33zM36 8h1v1H36zM40 8h1v1H40zM50 8h1v1H50zM54 8h1v1H54zM57 8h1v1H57zM60 8h1v1H60zM64 8h1v1H64zM66 8h1v1H66zM70 8h1v1H70zM72 8h1v1H72zM76 8h1v1H76zM78 8h1v1H78zM82 8h1v1H82zM0 9h1v1H0zM8 9h1v1H8zM11 9h1v1H11zM15 9h1v1H15zM23 9h2v1H23zM26 9h1v1H26zM30 9h1v1H30zM33 9h1v1H33zM37 9h3v1H37zM43 9h1v1H43zM50 9h4v1H50zM57 9h1v1H57zM61 9h3v1H61zM67 9h4v1H67zM73 9h3v1H73zM79 9h3v1H79zM43 10h1v1H43zM50 10h1v1H50zM42 11h1v1H42zM50 11h1v1H50zM50 12h1v1H50z"},
    "Working": {"width":42,"height":12,"path":"M0 0h1v1H0zM4 0h1v1H4zM8 0h1v1H8zM21 0h1v1H21zM28 0h1v1H28zM0 1h1v1H0zM4 1h1v1H4zM8 1h1v1H8zM21 1h1v1H21zM0 2h1v1H0zM4 2h1v1H4zM8 2h1v1H8zM21 2h1v1H21zM1 3h1v1H1zM4 3h1v1H4zM7 3h1v1H7zM11 3h3v1H11zM16 3h1v1H16zM18 3h2v1H18zM21 3h1v1H21zM24 3h1v1H24zM28 3h1v1H28zM31 3h1v1H31zM33 3h2v1H33zM38 3h4v1H38zM1 4h1v1H1zM3 4h1v1H3zM5 4h1v1H5zM7 4h1v1H7zM10 4h1v1H10zM14 4h1v1H14zM16 4h2v1H16zM21 4h1v1H21zM23 4h1v1H23zM28 4h1v1H28zM31 4h2v1H31zM35 4h1v1H35zM37 4h1v1H37zM41 4h1v1H41zM1 5h1v1H1zM3 5h1v1H3zM5 5h1v1H5zM7 5h1v1H7zM10 5h1v1H10zM14 5h1v1H14zM16 5h1v1H16zM21 5h2v1H21zM28 5h1v1H28zM31 5h1v1H31zM35 5h1v1H35zM37 5h1v1H37zM41 5h1v1H41zM2 6h1v1H2zM6 6h1v1H6zM10 6h1v1H10zM14 6h1v1H14zM16 6h1v1H16zM21 6h1v1H21zM23 6h1v1H23zM28 6h1v1H28zM31 6h1v1H31zM35 6h1v1H35zM37 6h1v1H37zM41 6h1v1H41zM2 7h1v1H2zM6 7h1v1H6zM10 7h1v1H10zM14 7h1v1H14zM16 7h1v1H16zM21 7h1v1H21zM24 7h1v1H24zM28 7h1v1H28zM31 7h1v1H31zM35 7h1v1H35zM37 7h1v1H37zM41 7h1v1H41zM2 8h1v1H2zM6 8h1v1H6zM11 8h3v1H11zM16 8h1v1H16zM21 8h1v1H21zM25 8h1v1H25zM28 8h1v1H28zM31 8h1v1H31zM35 8h1v1H35zM38 8h4v1H38zM41 9h1v1H41zM37 10h1v1H37zM41 10h1v1H41zM38 11h3v1H38z"},
    "Reviewed": {"width":50,"height":9,"path":"M0 0h5v1H0zM20 0h1v1H20zM49 0h1v1H49zM0 1h1v1H0zM5 1h1v1H5zM49 1h1v1H49zM0 2h1v1H0zM5 2h1v1H5zM49 2h1v1H49zM0 3h1v1H0zM5 3h1v1H5zM8 3h3v1H8zM13 3h1v1H13zM17 3h1v1H17zM20 3h1v1H20zM24 3h3v1H24zM29 3h1v1H29zM33 3h1v1H33zM37 3h1v1H37zM40 3h3v1H40zM46 3h4v1H46zM0 4h5v1H0zM7 4h1v1H7zM11 4h1v1H11zM13 4h1v1H13zM17 4h1v1H17zM20 4h1v1H20zM23 4h1v1H23zM27 4h1v1H27zM29 4h1v1H29zM33 4h1v1H33zM37 4h1v1H37zM39 4h1v1H39zM43 4h1v1H43zM45 4h1v1H45zM49 4h1v1H49zM0 5h1v1H0zM2 5h1v1H2zM7 5h5v1H7zM14 5h1v1H14zM16 5h1v1H16zM20 5h1v1H20zM23 5h5v1H23zM30 5h1v1H30zM32 5h1v1H32zM34 5h1v1H34zM36 5h1v1H36zM39 5h5v1H39zM45 5h1v1H45zM49 5h1v1H49zM0 6h1v1H0zM3 6h1v1H3zM7 6h1v1H7zM14 6h1v1H14zM16 6h1v1H16zM20 6h1v1H20zM23 6h1v1H23zM30 6h1v1H30zM32 6h1v1H32zM34 6h1v1H34zM36 6h1v1H36zM39 6h1v1H39zM45 6h1v1H45zM49 6h1v1H49zM0 7h1v1H0zM4 7h1v1H4zM7 7h1v1H7zM11 7h1v1H11zM15 7h1v1H15zM20 7h1v1H20zM23 7h1v1H23zM27 7h1v1H27zM31 7h1v1H31zM35 7h1v1H35zM39 7h1v1H39zM43 7h1v1H43zM45 7h1v1H45zM49 7h1v1H49zM0 8h1v1H0zM5 8h1v1H5zM8 8h3v1H8zM15 8h1v1H15zM20 8h1v1H20zM24 8h3v1H24zM31 8h1v1H31zM35 8h1v1H35zM40 8h3v1H40zM46 8h4v1H46z"},
    "Done": {"width":25,"height":9,"path":"M0 0h5v1H0zM0 1h1v1H0zM5 1h1v1H5zM0 2h1v1H0zM6 2h1v1H6zM0 3h1v1H0zM6 3h1v1H6zM9 3h3v1H9zM14 3h1v1H14zM16 3h2v1H16zM21 3h3v1H21zM0 4h1v1H0zM6 4h1v1H6zM8 4h1v1H8zM12 4h1v1H12zM14 4h2v1H14zM18 4h1v1H18zM20 4h1v1H20zM24 4h1v1H24zM0 5h1v1H0zM6 5h1v1H6zM8 5h1v1H8zM12 5h1v1H12zM14 5h1v1H14zM18 5h1v1H18zM20 5h5v1H20zM0 6h1v1H0zM6 6h1v1H6zM8 6h1v1H8zM12 6h1v1H12zM14 6h1v1H14zM18 6h1v1H18zM20 6h1v1H20zM0 7h1v1H0zM5 7h1v1H5zM8 7h1v1H8zM12 7h1v1H12zM14 7h1v1H14zM18 7h1v1H18zM20 7h1v1H20zM24 7h1v1H24zM0 8h5v1H0zM9 8h3v1H9zM14 8h1v1H14zM18 8h1v1H18zM21 8h3v1H21z"},
    "這個幫我修": {"width":63,"height":11,"path":"M1 0h1v1H1zM5 0h5v1H5zM15 0h1v1H15zM17 0h7v1H17zM28 0h1v1H28zM35 0h1v1H35zM42 0h2v1H42zM46 0h1v1H46zM48 0h1v1H48zM54 0h1v1H54zM57 0h1v1H57zM2 1h1v1H2zM15 1h1v1H15zM17 1h1v1H17zM20 1h1v1H20zM23 1h1v1H23zM26 1h5v1H26zM32 1h5v1H32zM39 1h3v1H39zM46 1h1v1H46zM49 1h1v1H49zM54 1h1v1H54zM57 1h6v1H57zM4 2h7v1H4zM14 2h1v1H14zM17 2h1v1H17zM20 2h1v1H20zM23 2h1v1H23zM28 2h1v1H28zM32 2h1v1H32zM35 2h1v1H35zM41 2h1v1H41zM46 2h1v1H46zM53 2h1v1H53zM56 2h1v1H56zM61 2h1v1H61zM0 3h1v1H0zM14 3h1v1H14zM17 3h7v1H17zM26 3h8v1H26zM35 3h1v1H35zM39 3h11v1H39zM53 3h1v1H53zM56 3h1v1H56zM58 3h1v1H58zM61 3h1v1H61zM1 4h1v1H1zM5 4h5v1H5zM13 4h2v1H13zM17 4h1v1H17zM20 4h1v1H20zM23 4h1v1H23zM28 4h1v1H28zM34 4h2v1H34zM41 4h1v1H41zM46 4h1v1H46zM52 4h2v1H52zM59 4h2v1H59zM14 5h1v1H14zM17 5h1v1H17zM19 5h3v1H19zM23 5h1v1H23zM26 5h9v1H26zM41 5h1v1H41zM46 5h1v1H46zM48 5h1v1H48zM53 5h1v1H53zM55 5h1v1H55zM59 5h1v1H59zM61 5h2v1H61zM0 6h3v1H0zM5 6h5v1H5zM14 6h1v1H14zM17 6h1v1H17zM19 6h1v1H19zM21 6h1v1H21zM23 6h1v1H23zM28 6h1v1H28zM34 6h1v1H34zM41 6h3v1H41zM46 6h1v1H46zM48 6h1v1H48zM53 6h1v1H53zM55 6h1v1H55zM57 6h2v1H57zM2 7h1v1H2zM5 7h1v1H5zM9 7h1v1H9zM14 7h1v1H14zM17 7h1v1H17zM19 7h1v1H19zM21 7h1v1H21zM23 7h1v1H23zM27 7h9v1H27zM39 7h3v1H39zM47 7h1v1H47zM53 7h1v1H53zM55 7h1v1H55zM60 7h2v1H60zM2 8h1v1H2zM5 8h5v1H5zM14 8h1v1H14zM17 8h1v1H17zM19 8h3v1H19zM23 8h1v1H23zM27 8h1v1H27zM31 8h1v1H31zM35 8h1v1H35zM41 8h1v1H41zM47 8h1v1H47zM53 8h1v1H53zM55 8h1v1H55zM57 8h3v1H57zM1 9h1v1H1zM3 9h1v1H3zM14 9h1v1H14zM17 9h1v1H17zM23 9h1v1H23zM27 9h1v1H27zM31 9h1v1H31zM35 9h1v1H35zM41 9h1v1H41zM46 9h1v1H46zM48 9h1v1H48zM53 9h1v1H53zM61 9h2v1H61zM0 10h1v1H0zM4 10h7v1H4zM14 10h1v1H14zM17 10h7v1H17zM27 10h1v1H27zM31 10h1v1H31zM34 10h2v1H34zM40 10h2v1H40zM44 10h2v1H44zM49 10h1v1H49zM53 10h1v1H53zM56 10h5v1H56z"},
    "處理中": {"width":37,"height":11,"path":"M4 0h6v1H4zM17 0h7v1H17zM31 0h1v1H31zM4 1h1v1H4zM13 1h3v1H13zM17 1h1v1H17zM20 1h1v1H20zM23 1h1v1H23zM31 1h1v1H31zM1 2h10v1H1zM14 2h1v1H14zM17 2h7v1H17zM26 2h11v1H26zM1 3h1v1H1zM4 3h1v1H4zM10 3h1v1H10zM14 3h1v1H14zM17 3h1v1H17zM20 3h1v1H20zM23 3h1v1H23zM26 3h1v1H26zM31 3h1v1H31zM36 3h1v1H36zM1 4h8v1H1zM14 4h1v1H14zM17 4h1v1H17zM20 4h1v1H20zM23 4h1v1H23zM26 4h1v1H26zM31 4h1v1H31zM36 4h1v1H36zM1 5h1v1H1zM4 5h1v1H4zM10 5h1v1H10zM13 5h3v1H13zM17 5h7v1H17zM26 5h1v1H26zM31 5h1v1H31zM36 5h1v1H36zM1 6h1v1H1zM3 6h8v1H3zM14 6h1v1H14zM20 6h1v1H20zM26 6h11v1H26zM1 7h1v1H1zM3 7h1v1H3zM5 7h1v1H5zM7 7h1v1H7zM9 7h1v1H9zM14 7h1v1H14zM17 7h7v1H17zM31 7h1v1H31zM0 8h1v1H0zM2 8h2v1H2zM5 8h1v1H5zM7 8h1v1H7zM9 8h2v1H9zM14 8h1v1H14zM20 8h1v1H20zM31 8h1v1H31zM0 9h1v1H0zM4 9h2v1H4zM13 9h3v1H13zM20 9h1v1H20zM31 9h1v1H31zM2 10h2v1H2zM6 10h5v1H6zM17 10h7v1H17zM31 10h1v1H31z"},
    "已審查": {"width": 36, "height": 11, "path": "M0 0h9v1H0zM17 0h1v1H17zM30 0h1v1H30zM8 1h1v1H8zM12 1h11v1H12zM25 1h11v1H25zM8 2h1v1H8zM12 2h1v1H12zM14 2h1v1H14zM17 2h1v1H17zM20 2h1v1H20zM22 2h1v1H22zM28 2h1v1H28zM30 2h1v1H30zM32 2h1v1H32zM0 3h1v1H0zM8 3h1v1H8zM15 3h1v1H15zM17 3h1v1H17zM19 3h1v1H19zM27 3h1v1H27zM30 3h1v1H30zM33 3h1v1H33zM0 4h9v1H0zM12 4h11v1H12zM25 4h11v1H25zM0 5h1v1H0zM15 5h1v1H15zM17 5h1v1H17zM19 5h1v1H19zM27 5h1v1H27zM33 5h1v1H33zM0 6h1v1H0zM14 6h7v1H14zM27 6h7v1H27zM0 7h1v1H0zM12 7h3v1H12zM17 7h1v1H17zM20 7h3v1H20zM27 7h1v1H27zM33 7h1v1H33zM0 8h1v1H0zM9 8h1v1H9zM14 8h7v1H14zM27 8h7v1H27zM0 9h1v1H0zM9 9h1v1H9zM14 9h1v1H14zM17 9h1v1H17zM20 9h1v1H20zM1 10h9v1H1zM14 10h7v1H14zM25 10h11v1H25z"},
    "收到": {"width":24,"height":11,"path":"M3 0h1v1H3zM5 0h1v1H5zM13 0h6v1H13zM23 0h1v1H23zM0 1h1v1H0zM3 1h1v1H3zM5 1h6v1H5zM15 1h1v1H15zM20 1h1v1H20zM23 1h1v1H23zM0 2h1v1H0zM3 2h1v1H3zM5 2h1v1H5zM9 2h1v1H9zM14 2h1v1H14zM20 2h1v1H20zM23 2h1v1H23zM0 3h1v1H0zM3 3h1v1H3zM5 3h1v1H5zM9 3h1v1H9zM13 3h1v1H13zM18 3h1v1H18zM20 3h1v1H20zM23 3h1v1H23zM0 4h1v1H0zM3 4h1v1H3zM5 4h1v1H5zM9 4h1v1H9zM13 4h6v1H13zM20 4h1v1H20zM23 4h1v1H23zM0 5h1v1H0zM3 5h1v1H3zM7 5h1v1H7zM9 5h1v1H9zM15 5h1v1H15zM20 5h1v1H20zM23 5h1v1H23zM0 6h1v1H0zM3 6h1v1H3zM7 6h1v1H7zM9 6h1v1H9zM15 6h1v1H15zM20 6h1v1H20zM23 6h1v1H23zM0 7h1v1H0zM2 7h2v1H2zM8 7h1v1H8zM13 7h6v1H13zM20 7h1v1H20zM23 7h1v1H23zM0 8h2v1H0zM3 8h1v1H3zM8 8h1v1H8zM15 8h1v1H15zM23 8h1v1H23zM3 9h1v1H3zM6 9h2v1H6zM9 9h1v1H9zM15 9h1v1H15zM23 9h1v1H23zM3 10h3v1H3zM10 10h1v1H10zM13 10h6v1H13zM22 10h2v1H22z"}
};

// Opening layout starts here.
const agentPairs = [['Claude Code', 'Codex'], ['Codex', 'Muse'], ['Claude Code', 'GitHub Copilot CLI'], ['Codex', 'Grok Build']];
function fitAgentLabels(stage) {
    const g = stage.state.geometry;
    const pair = agentPairs[(stage.state.courier?.cycle || 0) % agentPairs.length];
    stage.element.querySelectorAll('.shaft-label').forEach((label, i) => {
        const room = g.rooms[i];
        const cell = g.scale / stage.pixelRatio;
        const phone = !!g.lift;
        const x = g.left / stage.pixelRatio + (phone ? 47 : room.x + 4 * room.dir) * cell;
        const offset = phone && g.crewScale < g.scale ? 68 : 70;
        const y = g.top / stage.pixelRatio + (room.y - offset) * cell;
        const width = (phone ? 74 : 66) * cell;
        const size = Math.max(14, Math.min(typeScale().caption + 2, Math.floor(cell * 6)));
        Object.assign(label.style, { left: x+'px', top: y+'px', width: width+'px', fontSize: size+'px' });
        const name = label.querySelector('strong');
        name.textContent = pair[i];
        name.style.fontSize = size + 'px';
        if (name.scrollWidth > width) name.style.fontSize = Math.max(12, size * width / name.scrollWidth) + 'px';
    });
}

function opening(stage, cases) {
    const { phone, column, body } = typeScale();
    const width = stage.root.clientWidth, height = innerHeight;
    const compact = phone && height < 790;
    const single = !phone && height < 850 && width >= 1280;
    const kind = single ? 'single' : !phone ? 'desktop' : stage.tall ? 'tall' : 'phone';
    const explain = headings(stage, kind, compact ? 53 : phone ? 58 : 64, true) + (single || compact ? 8 : 14);
    const set = (name, value) => stage.element.style.setProperty('--' + name, value + 'px');
    set('hero-body', compact ? 15 : body);
    set('hero-sub-width', compact ? width - 24 : phone ? width - 36 : Math.min(column, width - 48));
    set('hero-bottom-width', phone ? width - 36 : Math.min(column, width - 48));
    set('hero-button', phone ? width * .4 : Math.max(112, width * .09));
    set('hero-action-height', single || phone ? 44 : 52);
    set('hero-explain', explain);
    const intro = stage.element.querySelector('.intro');
    const above = explain + intro.querySelector('p').offsetHeight + (compact ? 9 : 14);
    const below = intro.offsetHeight + (phone ? 44 : 52);
    const id = phone ? 'hero-p' : 'hero';
    const box = cases[id];
    const dpr = stage.pixelRatio;
    const scale = Math.max(2, Math.ceil(1.46 * dpr), Math.floor(dpr * Math.min(width / (phone ? 186 : 350),
        (height - above - below) / box.height)));
    const space = Math.max(0, height - above - below - box.height * scale / dpr);
    const top = Math.round((above + space * .45) * dpr);
    const left = Math.round((width * dpr - (box.width - 10) * scale) / 2);
    const lawn = (top + box.height * scale) / dpr;
    const bottom = lawn + (compact ? 19 : 26) + space * .27;
    set('still-unit', scale / dpr);
    set('turf', lawn);
    set('intro', bottom);
    return { id, scale, left, top };
}
// End of opening layout.

export function measure(stage) {
    const { id, scale, left, top } = opening(stage, stage.art.tin.cases);
    stage.state.geometry = caseGeometry(stage, id, scale, left, top);
    fitAgentLabels(stage);
}

export function build(stage) {
    buildDelivery(stage, () => [0,1,0]);
}

export function updateCaption(stage) {
    const { courier: c, geometry: g } = stage.state;
    const en = document.documentElement.lang === 'en';
    const question = !c.from && c.age < c.depart + 6;
    const home = c.phase === 'home';
    const working = c.to && c.age >= c.arrive && c.age < c.arrive + 6;
    const reviewed = c.phase === 'wait' || (c.phase === 'give' && c.from);
    const text = question ? (en ? 'Fix this, please' : '這個幫我修') :
        home ? (en ? 'Done' : '收到') : working ? (en ? 'Working' : '處理中') :
        reviewed ? (en ? 'Reviewed' : '已審查') : '';
    const glyph = captionLetters[text];
    const unit = Math.max(1, Math.round(stage.pixelRatio * typeScale().caption / 11));
    const index = question || home ? 0 : 1;
    const label = stage.element.querySelectorAll('.shaft-label')[index];
    const room = g.rooms[index];
    const y = Math.round((label.offsetTop + label.offsetHeight + 4) * stage.pixelRatio);
    const fits = glyph && !g.lift && y + glyph.height * unit + 4 < g.top + (room.y - 46) * g.scale;
    stage.state.caption = null;
    if (!fits) return;
    const x = g.left + room.x * g.scale - glyph.width * unit / 2;
    stage.state.caption = { text, x, y, unit };
}

export function foreground(stage, pen) {
    finish(stage, pen);
    const caption = stage.state.caption;
    if (!caption) return;
    const { text, x, y, unit } = caption;
    const glyph = captionLetters[text];
    pen.save();
    pen.setTransform(unit, 0, 0, unit, Math.round(x), y);
    pen.fillStyle = '#ffe49a';
    glyph.shape ??= new Path2D(glyph.path);
    pen.fill(glyph.shape);
    pen.restore();
}

export function step(stage, time, scroll, pointer) {
    stepDelivery(stage, pointer);
    const state = stage.state;
    if (state.lastCycle !== state.courier.cycle) {
        fitAgentLabels(stage);
        state.lastCycle = state.courier.cycle;
    }
    updateCaption(stage);
}
