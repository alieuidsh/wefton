// The comparison has no scene clock. Keep the same reading position and
// table rows in both languages, including after a native reload.
const link = document.querySelector('nav a');
const icon = document.querySelector('link[rel=icon]');
icon.href = icon.href;
try {
    const theme = localStorage.getItem('theme');
    if (theme === 'day' || theme === 'night') {
        // The root supplies the sky as well as the browser colour scheme.
        document.documentElement.dataset.palette = theme;
        const logo = new URL('../art/logo-' + (theme === 'day' ? 'morning' : 'night') + '.svg', import.meta.url);
        document.querySelector('source').srcset = logo.href;
        document.querySelector('.logo').src = logo.href;
    }
} catch { /* System colour scheme remains available. */ }
link.addEventListener('click', event => {
    if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const previous = location.href;
    history.replaceState(history.state, '', link.href);
    link.href = previous;
    const en = document.documentElement.lang !== 'en';
    document.documentElement.lang = en ? 'en' : 'zh-Hant-TW';
    document.title = document.querySelector(en ? 'h1 [data-lang=en]' : 'h1 [data-lang=zh]').textContent + ' — wefton';
});
