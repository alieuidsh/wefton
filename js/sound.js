// Screen six's manual switch pauses in place. Nothing is saved across visits,
// and neither a scene transition nor a light cue is allowed to seek the music.
export function connectResume(audio, showPlaying, stopped) {
    let enabled = false;
    let loaded = false;
    let generation = 0;
    let resumeVisible = false;
    const update = () => showPlaying(enabled && !audio.paused);
    function stop() {
        enabled = false;
        resumeVisible = false;
        generation++;
        audio.pause();
        stopped();
        update();
    }
    audio.volume = .7;
    audio.addEventListener('playing', update);
    audio.addEventListener('pause', update);
    audio.addEventListener('ended', stop);
    audio.addEventListener('error', stop);
    addEventListener('pagehide', stop);
    document.addEventListener('visibilitychange', () => {
        if (document.hidden) {
            resumeVisible = enabled;
            audio.pause();
        } else if (resumeVisible && enabled) {
            resumeVisible = false;
            audio.play().catch(stop);
        }
    });
    return {
        async enable(wanted) {
            if (wanted === enabled) return;
            enabled = wanted;
            const request = ++generation;
            if (!enabled) {
                resumeVisible = false;
                audio.pause();
                update();
                return;
            }
            if (!loaded || audio.error) {
                const position = audio.currentTime;
                loaded = true;
                for (const source of audio.querySelectorAll('source')) source.src = source.dataset.src;
                audio.load();
                if (position > 0) audio.currentTime = position;
            }
            const timeout = setTimeout(() => {
                if (request === generation) stop();
            }, 10000);
            try {
                await audio.play();
                if (request !== generation && !enabled) audio.pause();
                update();
            } catch {
                if (request === generation) stop();
            } finally {
                clearTimeout(timeout);
            }
        }
    };
}
