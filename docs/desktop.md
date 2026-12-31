# Private desktop (beta)

[繁體中文](desktop.zh-TW.md) · [Features](features.md#try-a-page-or-window)

On Linux, a worker can open programs on a separate desktop for one turn. Check the screenshot or open the saved file to see whether the task succeeded. For examples, run `wefton guide desktop`.

## Test results

We tested commit `d8174a41ab` on 20 desktop tasks the wefton developers had never seen. Codex and Grok each had one try per task using its cheapest model. We also tested Codex’s cheapest model separately on 40 public web tasks.

| Tasks | AI | Correct |
|---|---|---:|
| Private desktop | Codex | 14 / 20 |
| Private desktop | Grok | 15 / 20 |
| Private desktop | Muse | Not tested |
| Web pages | Codex | 30 / 40 |

## What can go wrong

- A program may draw its own buttons without exposing them to accessibility tools. Those buttons won’t appear in `desktop tree`.
- Clicking a row can highlight it without ticking its checkbox. Look for the check mark.
- A program may change the text as you type or keep the field unreadable. If you see `typed, not verified`, check the field before typing again.
- An action can time out after the program has already responded. Check the result before retrying to avoid doing it twice.
