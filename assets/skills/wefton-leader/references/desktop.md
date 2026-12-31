# Private desktop (beta)

Some programs expose no controls to accessibility tools or don’t let you verify typed text. Check the screenshot or saved file before repeating an action.

On Linux, use these commands only in a worker turn with the private desktop enabled. It is enabled automatically when the packages listed by doctor are installed. No setup variant is needed. The display lasts for the turn and cannot access the person’s desktop. The clipboard is private to this turn. After `desktop start`, launch other window programs normally.
- `wefton desktop start --app "python3 'my form.py' --title Demo"` — Open the form. The first reply includes controls and a screenshot. Put program flags and quoted file names after `--app`.
- `wefton desktop tree` — Refresh controls and values if needed. Keep using e5 or its full ref while that control exists.
- `wefton desktop find Monday` — Find the day field. Suppose it is e5.
- `wefton desktop batch -` — Send two lines on stdin, `e5 type Friday` then `click Save`. Check the saved result. Up to 24 steps, including a wait for the “Save as” dialog. Check the picture before resuming a stopped step.
- `wefton desktop act e5 click` — One step also returns changes and a picture. Target a ref, 40,60 or the front window. `e5 type Friday` replaces a single-line entry and inserts at the caret elsewhere. Use `--append` for the end or `--replace` for the whole field. Without a ref, type sends keys. Check the field before Return. Use key ctrl+a, press Return, double-click, right-click, drag to, scroll, set, select or menu "File > Save as".
- `wefton desktop shot --area 0,0,400,200` — Enlarge a region. Omit `--area` for the full picture. For a drawn area, click in original coordinates. Avoid sensitive content.
- `wefton desktop stop` — Save work first. Get approval before irreversible actions.

More topics for `wefton guide` — [Read or work a web page](web.md).
