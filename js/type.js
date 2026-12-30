export function typeScale() {
    const phone = innerWidth < 700, large = innerWidth >= 1800;
    return { phone, body: phone ? 16 : large ? 20 : 18,
        caption: phone ? 14 : large ? 18 : 16,
        top: phone ? 32 : 48, column: large ? 840 : 760 };
}

// Both translations reserve the same space. Only visibility changes on switch.
export function headings(stage, kind, top, hero = false) {
    const { phone } = typeScale();
    const large = innerWidth >= 1800;
    let bottom = top;
    for (const node of stage.element.querySelectorAll('.headline')) {
        const visible = node.classList.contains(kind);
        node.style.display = visible ? 'block' : 'none';
        if (!visible) continue;
        const [columns, rows] = node.dataset.units.split(',').map(Number);
        const en = node.dataset.lang === 'en';
        const target = hero ? (phone ? 38 : large ? 68 : innerWidth >= 1400 ? 58 : 50) :
            (phone ? (en ? 30 : 32) : innerHeight < 850 ? 40 : large ? 56 : 48);
        const unit = Math.floor(Math.min(target / (en ? 9 : 11),
            (stage.root.clientWidth - 48) / columns) * devicePixelRatio) / devicePixelRatio;
        Object.assign(node.style, { top: top + 'px', width: columns * unit + 'px', height: rows * unit + 'px' });
        bottom = Math.max(bottom, top + rows * unit);
    }
    return Math.ceil(bottom);
}

export function chapterWords(stage, body) {
    const scale = typeScale();
    const headingBottom = headings(stage, scale.phone ? 'phone' : 'desktop', scale.top);
    const copy = stage.element.querySelector('.copy');
    Object.assign(copy.style, { top: headingBottom + 24 + 'px', maxWidth: scale.column + 'px',
        fontSize: (body ?? scale.body) + 'px' });
    return { headingBottom, bottom: copy.offsetTop + copy.offsetHeight };
}
