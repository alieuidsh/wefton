# Pinned-repo three-arm experiment (agent interface)

Pinned repo: wefton at 29fc89651fe203593e9439dbf9e46743018066d7. Eight fixed tasks, five repeats each, rotated arm order.
Arm A: host tools only (grep). Arm B: old surface (find + library find). Arm C: new typed surface (search / relations).
Fixed strategy per kind; pass = answer key file:symbol in arm output; tokens are output bytes divided by 4 (an estimate, not measured model usage). This is a fixed-strategy fixture run, not paired agent sessions: input, output and cached token counts from real agent turns are not measured here, so no interface default is changed on its evidence alone.

| Arm | Pass rate | Median tool calls | Median tokens | Median wrong-tool | Median wall ms |
|---|---|---|---|---|---|
| A | 100% | 1 | 243 | 0 | 65 |
| B | 50% | 1 | 228 | 0 | 650 |
| C | 100% | 1 | 1219 | 0 | 1247 |

Per task (pass rate):

- loc-1: A 100%, B 100%, C 100%
- loc-2: A 100%, B 0%, C 100%
- imp-1: A 100%, B 0%, C 100%
- imp-2: A 100%, B 0%, C 100%
- xsrc-1: A 100%, B 100%, C 100%
- xsrc-2: A 100%, B 100%, C 100%
- edit-1: A 100%, B 100%, C 100%
- edit-2: A 100%, B 0%, C 100%

Reading: C passes every task; B fails loc-2, imp-1, imp-2 and edit-2 because the old surface makes the caller pick the one right sub-tool and merges generic names. A passes by flooding (imp-1 alone: about 300k tokens of grep output). C costs more tokens and wall time than one grep for a known symbol, so the byte budget stays at the 4000 default.
