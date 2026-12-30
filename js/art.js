// Local images and their artist registration are decoded once as each scene approaches.
export async function localJson(url) {
    const response = await fetch(url, { signal: AbortSignal.timeout(15000) });
    if (!response.ok) throw new Error(`Cannot load ${url}`);
    const reader = response.body.getReader();
    const chunks = [];
    let bytes = 0;
    try {
        for (;;) {
            const { done, value } = await reader.read();
            if (done) break;
            bytes += value.byteLength;
            if (bytes > 8 * 1024 * 1024) throw new Error(`Local manifest is too large: ${url}`);
            chunks.push(value);
        }
    } catch (error) {
        await reader.cancel();
        throw error;
    }
    const contents = new Uint8Array(bytes);
    let offset = 0;
    for (const chunk of chunks) {
        contents.set(chunk, offset);
        offset += chunk.byteLength;
    }
    return JSON.parse(new TextDecoder().decode(contents));
}

export async function loadArt(prefix = '') {
    const { manifest, scenes, tin, groups, crew } = await localJson(prefix + 'art/packed/index.json');
    const art = new ArtStore(prefix, manifest, scenes);
    art.tin = tin;
    for (const [name, boxes] of Object.entries(groups)) {
        const sheet = prefix + 'art/packed/' + name + '.webp';
        for (const [file, box] of Object.entries(boxes)) {
            art.regions.set(prefix + 'art/' + file, { sheet, box });
        }
    }
    // Decode the shared scenery and complete opening poses once. The same
    // ImageBitmaps stay in the store when the animation strips arrive.
    await Promise.all(Object.keys(groups.first).map(file => art.decode(prefix + 'art/' + file)));
    art.crew = crew;
    return art;
}

export class ArtStore {
    constructor(prefix, manifest, scenes) {
        this.prefix = prefix;
        this.manifest = manifest;
        this.scenes = scenes;
        this.regions = new Map();
        this.images = new Map();
        this.loading = new Map();
        this.atlases = new Map();
        this.frames = new Map();
        this.version = 0;
    }

    url(id, layer = 'base', dark = false, forcedTheme) {
        const entry = this.manifest[id];
        if (!entry) throw new Error(`Unknown art: ${id}`);
        const themes = entry.layerThemes?.[layer] || entry.themes;
        const theme = forcedTheme || (themes.includes('shared') ? 'shared' :
            themes.includes('both') ? 'both' : dark ? 'night' : 'morning');
        return `${this.prefix}art/${id}.${layer}.${theme}.${entry.format || 'png'}`;
    }

    bitmap(url) {
        let image = this.images.get(url);
        if (this.regions.has(url)) return image || null;
        if (!image) {
            image = new Image();
            image.onload = () => this.version++;
            image.src = url;
            this.images.set(url, image);
        }
        return image.complete && image.naturalWidth ? image : null;
    }

    wholeFrame(id, frame, dark) {
        const url = this.url(id, 'base', dark);
        const key = url + ':' + frame;
        if (this.frames.has(key)) return this.frames.get(key);
        const bitmap = this.bitmap(url);
        if (!bitmap) return null;
        const entry = this.manifest[id];
        const canvas = document.createElement('canvas');
        canvas.width = entry.width;
        canvas.height = entry.height;
        const pen = canvas.getContext('2d');
        pen.imageSmoothingEnabled = false;
        pen.drawImage(bitmap, frame * entry.width, 0, entry.width, entry.height, 0, 0, entry.width, entry.height);
        if (this.frames.size >= 128) this.frames.delete(this.frames.keys().next().value);
        this.frames.set(key, canvas);
        return canvas;
    }

    async preload(urls) {
        const paths = [...new Set(urls)];
        for (let offset = 0; offset < paths.length; offset += 12) {
            await Promise.all(paths.slice(offset, offset + 12).map(url => this.decode(url)));
        }
    }

    decode(url) {
        if (this.loading.has(url)) return this.loading.get(url);
        const region = this.regions.get(url);
        if (region) {
            const { sheet, box } = region;
            // Crop from one decoded bitmap. Cropping an HTMLImageElement
            // directly can decode the entire WebP again for every region.
            if (!this.atlases.has(sheet)) {
                this.atlases.set(sheet, this.decode(sheet).then(() => createImageBitmap(this.bitmap(sheet))));
            }
            const ready = this.atlases.get(sheet)
                .then(bitmap => createImageBitmap(bitmap, ...box))
                .then(image => { this.images.set(url, image); });
            this.loading.set(url, ready);
            return ready;
        }
        this.bitmap(url);
        let timer;
        const timeout = new Promise((resolve, reject) => {
            timer = setTimeout(() => reject(new Error(`Local image timeout: ${url}`)), 15000);
        });
        const loaded = Promise.race([this.images.get(url).decode(), timeout])
            .catch(error => { throw new Error(`Cannot decode ${url}: ${error.message}`); })
            .finally(() => clearTimeout(timer));
        this.loading.set(url, loaded);
        return loaded;
    }

    async preloadPictures(stage, pictures) {
        const dark = stage.dark || stage.element.classList.contains('history');
        const urls = pictures.flatMap(picture => {
            const { id, layer, theme } = typeof picture === 'string' ? { id: picture } : picture;
            const entry = this.manifest[id];
            if (!entry) throw new Error(`Unknown required picture: ${id}`);
            return (layer ? [layer] : entry.layers || ['base']).map(name => this.url(id, name, dark, theme));
        });
        await this.preload(urls);
    }

    frameAt(id, time, loop = false) {
        const entry = this.manifest[id];
        const times = Array.isArray(entry.ms) ? entry.ms : Array(entry.frames).fill(entry.ms || 100);
        const duration = times.reduce((sum, value) => sum + value, 0);
        if (!duration) return 0;
        const localTime = loop ? time % duration : Math.min(time, duration - 1);
        let end = 0;
        for (let frame = 0; frame < times.length; frame++) {
            end += times[frame];
            if (localTime < end) return frame;
        }
        return 0;
    }

}

// Screen-owned pictures are decoded before the module can paint its first frame.
export async function loadScreenPictures(base, names) {
    const entries = await Promise.all(names.map(async name => {
        const image = new Image();
        image.src = new URL(name, base).href;
        let timer;
        try {
            await Promise.race([image.decode(), new Promise((_, reject) => {
                timer = setTimeout(() => reject(new Error(`Cannot decode local picture: ${name}`)), 15000);
            })]);
        } finally { clearTimeout(timer); }
        return [name, image];
    }));
    return new Map(entries);
}
