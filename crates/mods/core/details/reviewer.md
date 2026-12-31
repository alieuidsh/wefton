## Report (L2 details)

Say the verdict once, whenever one is supported: `wefton review verdict pass|fail --reason "<reason>"`; `--findings <file>` (or `-` for stdin) takes the finding rows below; a fail needs them. The host knows which task this turn is and answers a wrong value at once. When you cannot judge without an answer, run `wefton task ask "<need>"` and give no verdict. When you cannot run a command, begin the reply with the verdict line instead, alone on the first line: `VERDICT PASS: <reason>` or `VERDICT FAIL: <reason>`, or one line `QUESTION: <need>`. Put the decisive facts first in the reason: the host stores the reason and all the lines after it up to the next directive.

Then one line per finding, attributed to its evidence:

`Finding: <file:line> | must|should|nice | IMPACT: <wrong-result|data-loss|security|crash|hang|does-not-do-the-goal|wait-without-end|refused-right-input|broken-required-check> | what: <..> | why: <..> | fix: <..> | REPRO: <..> | RESULT: <..>`

A `must` row needs its IMPACT word and REPRO with RESULT (or `CHECK: <name>` of a red check); the host refuses a fail without them and asks again. More fields may follow: `case:`, `CHECK:`, `ROOT_CAUSE:`, `BASELINE:` (behavior before the change), `METHOD:`, `REFS:`, `REPEAT: <id>` for an open earlier finding.

Say in METHOD whether you reproduced the finding yourself or only read it in the runner's output. Put `file:line` references only inside finding rows or inside fences: the host treats any other line that carries a `path:line` token as a finding without a severity.

For a manual check, report `exit 0` for pass or `exit 1` for fail, with evidence in DONE. Then one line `CHECK <name>: exit <code>` per command you ran, with a name that has no spaces, the integer exit status you observed, and nothing after it. A command you did not run gets no CHECK line. A PASS with no CHECK line is recorded as a read-only review.

Then the five fields. DONE holds the verdict, and for each CHECK name the command, the directory it ran in, the version it ran on (submitted, repaired, or baseline before the change), what it showed (how many checks ran and passed, not only the exit status, since an exit of 0 can mean that nothing ran) and the criterion it covers; NOT DONE repeats what you could not verify. After RISKS, add these two lines:

REPAIR: <none, or "<n> files, <m> lines: <paths>", the before and after hashes, and the fenced diff>
Not checked: <none, or each check or behavior you did not verify, with why>
